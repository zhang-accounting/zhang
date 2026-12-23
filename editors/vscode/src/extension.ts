import { type ChildProcess, spawn } from 'node:child_process';
import * as vscode from 'vscode';
import {
  CloseAction,
  ErrorAction,
  LanguageClient,
  type LanguageClientOptions,
  type ServerOptions,
  State,
} from 'vscode-languageclient/node';
import {
  CONFIG_SECTION,
  CrashRestartTracker,
  LEDGER_FILE_WATCH_GLOB,
  MAX_CRASH_RESTARTS,
  RESTART_COMMAND_ID,
  type ResolvedExtensionConfig,
  buildInitializationOptions,
  buildLspArgs,
  findExecutable,
  formatStartupErrorMessage,
  isBinaryNotFoundError,
  isRelevantConfigChange,
  resolveExtensionConfig,
  resolveStartupTimeoutMs,
} from './config.js';

const STOP_TIMEOUT_MS = 2_000;
const STARTING_SETTLE_GRACE_MS = 500;
const KILL_GRACE_MS = 300;

interface ClientSession {
  client: ZhangLanguageClient;
  watcher: vscode.FileSystemWatcher;
  processes: Set<ChildProcess>;
  disposed: boolean;
  isStarted: boolean;
}

/**
 * Thin `LanguageClient` subclass whose `stop()` is a safe no-op when the client is not
 * currently in `State.Running`, avoiding unhandled rejections from `vscode-languageclient`
 * when a server exits or times out during initialization.
 */
class ZhangLanguageClient extends LanguageClient {
  override async stop(timeout?: number): Promise<void> {
    if (this.state !== State.Running) {
      return;
    }
    await super.stop(timeout);
  }
}

let activeSession: ClientSession | undefined;
let outputChannel: vscode.OutputChannel | undefined;
let lifecycleQueue: Promise<void> = Promise.resolve();
let isDeactivating = false;

function getPrimaryWorkspaceRoot(): string | undefined {
  const folder = vscode.workspace.workspaceFolders?.[0];
  if (folder && folder.uri.scheme === 'file' && folder.uri.fsPath) {
    return folder.uri.fsPath;
  }
  return undefined;
}

function readConfig(): ResolvedExtensionConfig {
  const cfg = vscode.workspace.getConfiguration(CONFIG_SECTION);
  return resolveExtensionConfig({
    lspPath: cfg.get('lsp.path'),
    entryFile: cfg.get('lsp.entryFile'),
    args: cfg.get('lsp.args'),
    amountColumn: cfg.get('format.amountColumn'),
    plugins: cfg.get('lsp.plugins'),
  });
}

function enqueueLifecycle(task: () => Promise<void>): Promise<void> {
  const next = lifecycleQueue.then(task, task);
  lifecycleQueue = next.catch(() => {
    // Keep the lifecycle queue alive even if an operation fails.
  });
  return next;
}

function isProcessAlive(child: ChildProcess): boolean {
  if (child.exitCode !== null || child.signalCode !== null || child.killed) {
    return false;
  }
  if (child.pid === undefined) {
    return false;
  }
  try {
    process.kill(child.pid, 0);
    return true;
  } catch {
    return false;
  }
}

async function terminateProcess(child: ChildProcess): Promise<void> {
  if (child.exitCode !== null || child.signalCode !== null) {
    return;
  }

  await new Promise<void>((resolveExit) => {
    let settled = false;
    const finish = () => {
      if (settled) {
        return;
      }
      settled = true;
      clearTimeout(escalateTimer);
      clearTimeout(finalTimer);
      child.off('exit', finish);
      child.off('close', finish);
      resolveExit();
    };

    child.once('exit', finish);
    child.once('close', finish);

    try {
      child.kill('SIGTERM');
    } catch {
      finish();
      return;
    }

    const escalateTimer = setTimeout(() => {
      if (isProcessAlive(child)) {
        try {
          child.kill('SIGKILL');
        } catch {
          // Process already exited.
        }
      }
    }, KILL_GRACE_MS);

    const finalTimer = setTimeout(finish, KILL_GRACE_MS * 2);
  });
}

async function terminateSessionProcesses(session: ClientSession): Promise<void> {
  const procs = [...session.processes];
  session.processes.clear();
  await Promise.all(procs.map((proc) => terminateProcess(proc)));
}

async function waitForClientToLeaveStarting(client: ZhangLanguageClient, timeoutMs: number): Promise<void> {
  if (client.state !== State.Starting) {
    return;
  }
  await new Promise<void>((resolveWait) => {
    let settled = false;
    const done = () => {
      if (settled) {
        return;
      }
      settled = true;
      clearTimeout(timer);
      disposable.dispose();
      resolveWait();
    };
    const disposable = client.onDidChangeState((event) => {
      if (event.newState !== State.Starting) {
        done();
      }
    });
    const timer = setTimeout(done, timeoutMs);
    if (client.state !== State.Starting) {
      done();
    }
  });
}

async function stopSession(session: ClientSession, forceImmediate = false): Promise<void> {
  session.disposed = true;
  if (activeSession === session) {
    activeSession = undefined;
  }
  session.watcher.dispose();

  if (forceImmediate) {
    await terminateSessionProcesses(session);
    return;
  }

  if (session.client.state === State.Starting) {
    await waitForClientToLeaveStarting(session.client, STARTING_SETTLE_GRACE_MS);
  }

  if (session.client.state === State.Running) {
    try {
      await session.client.stop(STOP_TIMEOUT_MS);
    } catch (err) {
      outputChannel?.appendLine(`Error while stopping Zhang language server: ${String(err)}`);
    }
  }

  await terminateSessionProcesses(session);
}

async function stopActiveClient(): Promise<void> {
  const session = activeSession;
  if (!session) {
    return;
  }
  await stopSession(session, false);
}

async function showActionableErrorNotification(message: string, settingsQuery: string): Promise<void> {
  try {
    const choice = await vscode.window.showErrorMessage(message, 'Open Settings', 'Retry');
    if (choice === 'Open Settings') {
      await vscode.commands.executeCommand('workbench.action.openSettings', settingsQuery);
    } else if (choice === 'Retry' && !isDeactivating) {
      void enqueueLifecycle(() => restartLanguageServer());
    }
  } catch (notifyErr) {
    outputChannel?.appendLine(`Failed to display error notification: ${String(notifyErr)}`);
  }
}

function notifyStartupFailure(lspPath: string, err: unknown): void {
  const message = formatStartupErrorMessage(lspPath, err);
  outputChannel?.appendLine(message);
  if (err instanceof Error && err.stack) {
    outputChannel?.appendLine(err.stack);
  }
  const settingsQuery = isBinaryNotFoundError(err) ? 'zhang.lsp.path' : 'zhang.lsp';
  void showActionableErrorNotification(message, settingsQuery);
}

function notifyCrashLimitExceeded(lspPath: string): void {
  const message = `The Zhang language server ("${lspPath}") crashed ${MAX_CRASH_RESTARTS + 1} times within 3 minutes and will not be automatically restarted.`;
  outputChannel?.appendLine(message);
  void showActionableErrorNotification(message, 'zhang.lsp');
}

function spawnServerProcess(
  session: ClientSession,
  executablePath: string,
  args: string[],
  cwd: string | undefined,
): Promise<ChildProcess> {
  if (session.disposed || activeSession !== session || isDeactivating) {
    return Promise.reject(new Error('Zhang language server session was stopped before launch.'));
  }

  return new Promise<ChildProcess>((resolveSpawn, rejectSpawn) => {
    const child = spawn(executablePath, args, {
      cwd,
      stdio: ['pipe', 'pipe', 'pipe'],
    });
    session.processes.add(child);

    const untrack = () => {
      session.processes.delete(child);
    };
    child.once('exit', untrack);
    child.once('close', untrack);

    let settled = false;
    const onError = (err: Error) => {
      untrack();
      if (!settled) {
        settled = true;
        child.off('spawn', onSpawn);
        rejectSpawn(err);
      }
    };
    const onSpawn = () => {
      if (!settled) {
        settled = true;
        child.off('error', onError);
        if (session.disposed || activeSession !== session || isDeactivating) {
          void terminateProcess(child);
          rejectSpawn(new Error('Zhang language server session was stopped during spawn.'));
          return;
        }
        resolveSpawn(child);
      }
    };

    child.once('error', onError);
    child.once('spawn', onSpawn);
  });
}

async function startClientWithTimeout(session: ClientSession, timeoutMs: number): Promise<void> {
  const startPromise = session.client.start();
  // Attach a catch handler to the shared `_onStart` promise inside `vscode-languageclient`
  // so connection-close during startup cannot leave an orphaned unhandled rejection.
  void session.client.start().catch(() => {});

  let timedOut = false;
  let timer: ReturnType<typeof setTimeout> | undefined;

  const timeoutPromise = new Promise<never>((_resolve, reject) => {
    timer = setTimeout(() => {
      timedOut = true;
      reject(new Error(`Language server initialization timed out after ${timeoutMs} ms.`));
    }, timeoutMs);
  });

  try {
    await Promise.race([startPromise, timeoutPromise]);
    if (!session.client.isRunning()) {
      throw new Error('Language server process exited before initialization completed.');
    }
  } catch (err) {
    if (timedOut) {
      void startPromise.catch(() => {});
    }
    throw err;
  } finally {
    if (timer !== undefined) {
      clearTimeout(timer);
    }
  }
}

async function startLanguageServer(): Promise<void> {
  if (isDeactivating) {
    return;
  }

  const config = readConfig();
  const workspaceRoot = getPrimaryWorkspaceRoot();
  const args = buildLspArgs(config);
  const initializationOptions = buildInitializationOptions(config);

  const resolvedExecutable = findExecutable(config.lspPath, { cwd: workspaceRoot });
  if (!resolvedExecutable) {
    outputChannel?.appendLine(`Starting Zhang language server failed: "${config.lspPath}" not found`);
    const missingErr = Object.assign(new Error(`spawn ${config.lspPath} ENOENT`), { code: 'ENOENT' });
    notifyStartupFailure(config.lspPath, missingErr);
    return;
  }

  outputChannel?.appendLine(`Starting Zhang language server: ${resolvedExecutable} ${args.join(' ')}`);

  const watcher = vscode.workspace.createFileSystemWatcher(LEDGER_FILE_WATCH_GLOB);
  const crashTracker = new CrashRestartTracker();
  const session: ClientSession = {
    client: undefined as unknown as ZhangLanguageClient,
    watcher,
    processes: new Set<ChildProcess>(),
    disposed: false,
    isStarted: false,
  };

  // Spawning via a ServerOptions factory uses stdio without appending `--stdio`
  // (which `zhang lsp` does not accept) and lets us track and terminate child processes cleanly.
  const serverOptions: ServerOptions = () => spawnServerProcess(session, resolvedExecutable, args, workspaceRoot);

  const clientOptions: LanguageClientOptions = {
    documentSelector: [
      { scheme: 'file', language: 'zhang' },
      { scheme: 'file', language: 'beancount' },
      { scheme: 'untitled', language: 'zhang' },
      { scheme: 'untitled', language: 'beancount' },
    ],
    initializationOptions,
    outputChannel,
    synchronize: {
      fileEvents: watcher,
    },
    initializationFailedHandler: () => false,
    errorHandler: {
      error: (_error, _message, count) => ({
        action: count !== undefined && count <= 3 ? ErrorAction.Continue : ErrorAction.Shutdown,
      }),
      closed: () => {
        if (session.disposed || activeSession !== session || isDeactivating || !session.isStarted) {
          return { action: CloseAction.DoNotRestart, handled: true };
        }
        if (crashTracker.recordCrash(Date.now())) {
          return { action: CloseAction.Restart };
        }
        session.disposed = true;
        if (activeSession === session) {
          activeSession = undefined;
        }
        session.watcher.dispose();
        notifyCrashLimitExceeded(config.lspPath);
        return { action: CloseAction.DoNotRestart, handled: true };
      },
    },
  };

  const client = new ZhangLanguageClient('zhang', 'Zhang Language Server', serverOptions, clientOptions);
  session.client = client;
  activeSession = session;

  try {
    const startupTimeoutMs = resolveStartupTimeoutMs();
    await startClientWithTimeout(session, startupTimeoutMs);
    if (session.disposed || activeSession !== session || isDeactivating) {
      await stopSession(session, false);
      return;
    }
    session.isStarted = true;
  } catch (err) {
    await stopSession(session, true);
    if (!isDeactivating) {
      notifyStartupFailure(config.lspPath, err);
    }
  }
}

async function restartLanguageServer(): Promise<void> {
  await stopActiveClient();
  await startLanguageServer();
}

export async function activate(context: vscode.ExtensionContext): Promise<void> {
  isDeactivating = false;
  outputChannel = vscode.window.createOutputChannel('Zhang Language Server');
  context.subscriptions.push(outputChannel);

  const restartCommand = vscode.commands.registerCommand(RESTART_COMMAND_ID, () =>
    enqueueLifecycle(() => restartLanguageServer()),
  );
  context.subscriptions.push(restartCommand);

  const configWatcher = vscode.workspace.onDidChangeConfiguration((event) => {
    if (isRelevantConfigChange((section) => event.affectsConfiguration(section))) {
      void enqueueLifecycle(() => restartLanguageServer());
    }
  });
  context.subscriptions.push(configWatcher);

  await enqueueLifecycle(() => startLanguageServer());
}

export async function deactivate(): Promise<void> {
  isDeactivating = true;
  await enqueueLifecycle(() => stopActiveClient());
}
