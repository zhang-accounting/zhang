import * as vscode from 'vscode';
import {
  CloseAction,
  ErrorAction,
  LanguageClient,
  type LanguageClientOptions,
  type ServerOptions,
} from 'vscode-languageclient/node';
import {
  CONFIG_SECTION,
  LEDGER_FILE_WATCH_GLOB,
  RESTART_COMMAND_ID,
  type ResolvedExtensionConfig,
  buildInitializationOptions,
  buildLspArgs,
  findExecutable,
  formatStartupErrorMessage,
  isBinaryNotFoundError,
  isRelevantConfigChange,
  resolveExtensionConfig,
} from './config.js';

let activeClient: LanguageClient | undefined;
let activeWatcher: vscode.FileSystemWatcher | undefined;
let outputChannel: vscode.OutputChannel | undefined;
let lifecycleQueue: Promise<void> = Promise.resolve();
let isDeactivating = false;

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

async function stopActiveClient(): Promise<void> {
  const client = activeClient;
  activeClient = undefined;

  const watcher = activeWatcher;
  activeWatcher = undefined;
  watcher?.dispose();

  if (!client) {
    return;
  }

  if (client.isRunning()) {
    try {
      await client.stop();
    } catch (err) {
      outputChannel?.appendLine(`Error while stopping Zhang language server: ${String(err)}`);
    }
  }
}

async function notifyStartupFailure(lspPath: string, err: unknown): Promise<void> {
  const message = formatStartupErrorMessage(lspPath, err);
  outputChannel?.appendLine(message);
  if (err instanceof Error && err.stack) {
    outputChannel?.appendLine(err.stack);
  }

  const settingsQuery = isBinaryNotFoundError(err) ? 'zhang.lsp.path' : 'zhang.lsp';
  const choice = await vscode.window.showErrorMessage(message, 'Open Settings', 'Retry');
  if (choice === 'Open Settings') {
    await vscode.commands.executeCommand('workbench.action.openSettings', settingsQuery);
  } else if (choice === 'Retry' && !isDeactivating) {
    void enqueueLifecycle(() => restartLanguageServer());
  }
}

async function startLanguageServer(): Promise<void> {
  if (isDeactivating) {
    return;
  }

  const config = readConfig();
  const args = buildLspArgs(config);
  const initializationOptions = buildInitializationOptions(config);

  outputChannel?.appendLine(`Starting Zhang language server: ${config.lspPath} ${args.join(' ')}`);

  if (!findExecutable(config.lspPath)) {
    const missingErr = Object.assign(new Error(`spawn ${config.lspPath} ENOENT`), { code: 'ENOENT' });
    await notifyStartupFailure(config.lspPath, missingErr);
    return;
  }

  const watcher = vscode.workspace.createFileSystemWatcher(LEDGER_FILE_WATCH_GLOB);
  let isStarted = false;

  // Omitting `transport` uses stdio (`StreamMessageReader`/`StreamMessageWriter`) without
  // appending `--stdio`, which `zhang lsp` does not take because it always speaks stdio.
  const serverOptions: ServerOptions = {
    command: config.lspPath,
    args,
  };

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
        if (isStarted && !isDeactivating) {
          return { action: CloseAction.Restart };
        }
        return { action: CloseAction.DoNotRestart, handled: true };
      },
    },
  };

  const client = new LanguageClient('zhang', 'Zhang Language Server', serverOptions, clientOptions);
  activeClient = client;
  activeWatcher = watcher;

  try {
    await client.start();
    if (!client.isRunning()) {
      throw new Error('Language server process exited before initialization completed.');
    }
    isStarted = true;
  } catch (err) {
    await stopActiveClient();
    await notifyStartupFailure(config.lspPath, err);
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
