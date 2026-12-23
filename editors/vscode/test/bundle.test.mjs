import assert from 'node:assert/strict';
import {
  chmodSync,
  existsSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  rmSync,
  statSync,
  unlinkSync,
  writeFileSync,
} from 'node:fs';
import { createRequire, Module } from 'node:module';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { describe, it } from 'node:test';
import { extensionRoot } from './helpers.mjs';

const distBundlePath = resolve(extensionRoot, 'dist/extension.js');

function loadBundledExtensionWithMockVscode(mockVscode) {
  const require = createRequire(import.meta.url);
  const originalLoad = Module._load;
  delete require.cache[distBundlePath];

  Module._load = function patchedLoad(request, parent, isMain) {
    if (request === 'vscode') {
      return mockVscode;
    }
    return originalLoad.call(this, request, parent, isMain);
  };

  try {
    return require(distBundlePath);
  } finally {
    Module._load = originalLoad;
  }
}

function writeFakeLspBinary(targetPath, options) {
  mkdirSync(dirname(targetPath), { recursive: true });
  const script = `#!/usr/bin/env node
const fs = require('node:fs');
const opts = ${JSON.stringify(options)};
if (opts.ignoreSigterm) {
  process.on('SIGTERM', () => {});
}
const pid = process.pid;
if (opts.spawnLogFile) {
  fs.appendFileSync(opts.spawnLogFile, JSON.stringify({ pid, argv: process.argv.slice(2) }) + '\\n');
}
let buf = Buffer.alloc(0);
function send(msg) {
  const body = Buffer.from(JSON.stringify(msg), 'utf8');
  process.stdout.write('Content-Length: ' + body.length + '\\r\\n\\r\\n');
  process.stdout.write(body);
}
function spawnIndex() {
  if (!opts.spawnLogFile || !fs.existsSync(opts.spawnLogFile)) return 1;
  return fs.readFileSync(opts.spawnLogFile, 'utf8').trim().split('\\n').filter(Boolean).length;
}
process.stdin.on('data', (chunk) => {
  buf = Buffer.concat([buf, chunk]);
  while (true) {
    const sep = buf.indexOf('\\r\\n\\r\\n');
    if (sep === -1) return;
    const header = buf.slice(0, sep).toString('ascii');
    const match = header.match(/Content-Length:\\s*(\\d+)/i);
    if (!match) return;
    const len = Number(match[1]);
    const total = sep + 4 + len;
    if (buf.length < total) return;
    const msg = JSON.parse(buf.slice(sep + 4, total).toString('utf8'));
    buf = buf.slice(total);
    if (msg.method === 'initialize') {
      if (opts.logFile) {
        fs.appendFileSync(
          opts.logFile,
          JSON.stringify({ pid, argv: process.argv.slice(2), initOptions: msg.params?.initializationOptions ?? null }) + '\\n',
        );
      }
      const idx = spawnIndex();
      if (opts.initErrorOnRestart && idx > 1) {
        send({
          jsonrpc: '2.0',
          id: msg.id,
          error: { code: -32603, message: 'simulated restart initialize failure' },
        });
        return;
      }
      if (opts.hangInit || (opts.hangOnRestart && idx > 1)) {
        return;
      }
      const delay = opts.slowOnRestartMs && idx > 1 ? opts.slowOnRestartMs : (opts.initDelayMs || 0);
      const reply = () => {
        send({
          jsonrpc: '2.0',
          id: msg.id,
          result: { capabilities: { textDocumentSync: 2, documentFormattingProvider: true } },
        });
        if (opts.crashAfterInitMs && (!opts.crashOnlyFirst || idx === 1)) {
          setTimeout(() => process.exit(1), opts.crashAfterInitMs);
        }
      };
      if (delay > 0) {
        setTimeout(reply, delay);
      } else {
        reply();
      }
    } else if (msg.method === 'shutdown') {
      send({ jsonrpc: '2.0', id: msg.id, result: null });
    } else if (msg.method === 'exit') {
      process.exit(0);
    }
  }
});
`;
  writeFileSync(targetPath, script, 'utf8');
  chmodSync(targetPath, 0o755);
}

function readJsonLines(filePath) {
  if (!existsSync(filePath)) {
    return [];
  }
  return readFileSync(filePath, 'utf8')
    .trim()
    .split('\n')
    .filter(Boolean)
    .map((line) => JSON.parse(line));
}

function isPidAlive(pid) {
  try {
    process.kill(pid, 0);
    return true;
  } catch {
    return false;
  }
}

async function waitFor(predicate, timeoutMs = 4000, intervalMs = 25) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    if (predicate()) {
      return;
    }
    await new Promise((r) => setTimeout(r, intervalMs));
  }
  assert.ok(predicate(), `Condition was not met within ${timeoutMs} ms`);
}

function createMockVscodeHarness(initialSettings, options = {}) {
  const settings = { ...initialSettings };
  const registeredCommands = new Map();
  const errorNotifications = [];
  const outputLines = [];
  const watcherGlobs = [];
  const registeredSelectors = [];
  let watcherDisposeCount = 0;
  let configChangeHandler;

  class StubBase {}
  const mockVscode = new Proxy(
    {
      Uri: {
        file: (fsPath) => ({ scheme: 'file', fsPath, toString: () => `file://${fsPath}` }),
        parse: (value) => ({ scheme: 'file', fsPath: value, toString: () => value }),
      },
      CompletionItem: class CompletionItem extends StubBase {},
      CodeLens: class CodeLens extends StubBase {},
      DocumentLink: class DocumentLink extends StubBase {},
      Diagnostic: class Diagnostic extends StubBase {},
      CallHierarchyItem: class CallHierarchyItem extends StubBase {},
      TypeHierarchyItem: class TypeHierarchyItem extends StubBase {},
      InlayHint: class InlayHint extends StubBase {},
      TreeItem: class TreeItem extends StubBase {},
      EventEmitter: class EventEmitter {
        constructor() {
          this.listeners = [];
          this.event = (listener) => {
            this.listeners.push(listener);
            return { dispose: () => {} };
          };
        }
        fire(data) {
          for (const listener of this.listeners) {
            listener(data);
          }
        }
        dispose() {
          this.listeners = [];
        }
      },
      Disposable: { from: (...items) => ({ dispose: () => items.forEach((i) => i?.dispose?.()) }) },
      DiagnosticSeverity: { Error: 0, Warning: 1, Information: 2, Hint: 3 },
      DiagnosticTag: { Unnecessary: 1, Deprecated: 2 },
      CompletionItemKind: {},
      SymbolKind: {},
      CodeActionKind: { Empty: '' },
      FoldingRangeKind: { Comment: 1, Imports: 2, Region: 3 },
      OverviewRulerLane: { Left: 1, Center: 2, Right: 4, Full: 7 },
      StatusBarAlignment: { Left: 1, Right: 2 },
      ConfigurationTarget: { Global: 1, Workspace: 2, WorkspaceFolder: 3 },
      window: {
        createOutputChannel: (name) => ({
          name,
          appendLine: (line) => outputLines.push(line),
          append: (line) => outputLines.push(line),
          show: () => {},
          clear: () => {},
          dispose: () => {},
        }),
        showErrorMessage: (message, ...items) => {
          errorNotifications.push({ message, items });
          if (options.neverResolveErrorNotification) {
            return new Promise(() => {});
          }
          return Promise.resolve(undefined);
        },
        showWarningMessage: async () => undefined,
        showInformationMessage: async () => undefined,
      },
      commands: {
        registerCommand: (id, handler) => {
          registeredCommands.set(id, handler);
          return { dispose: () => {} };
        },
        executeCommand: async () => undefined,
      },
      workspace: {
        workspaceFolders: (options.workspaceFolders ?? []).map((fsPath, index) => ({
          uri: { scheme: 'file', fsPath, toString: () => `file://${fsPath}` },
          name: `folder-${index}`,
          index,
        })),
        getConfiguration: () => ({
          get: (key) => settings[key],
        }),
        createFileSystemWatcher: (glob) => {
          watcherGlobs.push(glob);
          return {
            onDidCreate: () => ({ dispose: () => {} }),
            onDidChange: () => ({ dispose: () => {} }),
            onDidDelete: () => ({ dispose: () => {} }),
            dispose: () => {
              watcherDisposeCount += 1;
            },
          };
        },
        onDidChangeConfiguration: (listener) => {
          configChangeHandler = listener;
          return { dispose: () => {} };
        },
        onDidOpenTextDocument: () => ({ dispose: () => {} }),
        onDidCloseTextDocument: () => ({ dispose: () => {} }),
        onDidChangeTextDocument: () => ({ dispose: () => {} }),
        onDidSaveTextDocument: () => ({ dispose: () => {} }),
        onWillSaveTextDocument: () => ({ dispose: () => {} }),
        textDocuments: [],
      },
      languages: {
        createDiagnosticCollection: () => ({ set: () => {}, delete: () => {}, clear: () => {}, dispose: () => {} }),
        registerDocumentFormattingEditProvider: (selector) => {
          registeredSelectors.push(selector);
          return { dispose: () => {} };
        },
        registerDocumentRangeFormattingEditProvider: () => ({ dispose: () => {} }),
        registerCompletionItemProvider: () => ({ dispose: () => {} }),
        registerHoverProvider: () => ({ dispose: () => {} }),
        registerDefinitionProvider: () => ({ dispose: () => {} }),
        registerFoldingRangeProvider: () => ({ dispose: () => {} }),
        registerDocumentSymbolProvider: () => ({ dispose: () => {} }),
        registerDocumentSemanticTokensProvider: () => ({ dispose: () => {} }),
      },
      env: { language: 'en', appName: 'Visual Studio Code' },
      version: '1.85.0',
    },
    {
      get(target, prop) {
        return prop in target ? target[prop] : StubBase;
      },
    },
  );

  return {
    mockVscode,
    settings,
    registeredCommands,
    errorNotifications,
    outputLines,
    watcherGlobs,
    registeredSelectors,
    getWatcherDisposeCount: () => watcherDisposeCount,
    fireConfigChange: (changedKey) => {
      assert.equal(typeof configChangeHandler, 'function', 'configuration listener must be registered');
      configChangeHandler({
        affectsConfiguration: (section) => section === changedKey,
      });
    },
  };
}

describe('bundled dist/extension.js module verification', () => {
  it('never blocks lifecycle when error notifications stay open (missing binary -> config fix -> restart -> deactivate)', async () => {
    assert.ok(existsSync(distBundlePath), 'dist/extension.js must be built before running tests');
    assert.ok(statSync(distBundlePath).size > 0, 'dist/extension.js must be non-empty');

    const tempDir = mkdtempSync(join(tmpdir(), 'zhang-vscode-nonblock-'));
    const logFile = join(tempDir, 'init.jsonl');
    const spawnLogFile = join(tempDir, 'spawn.jsonl');
    const healthyBin = join(tempDir, 'fake-zhang');
    writeFakeLspBinary(healthyBin, { logFile, spawnLogFile });

    try {
      const harness = createMockVscodeHarness(
        {
          'lsp.path': '/nonexistent/zhang-binary-for-unit-test',
          'lsp.entryFile': '',
          'lsp.args': [],
          'format.amountColumn': 52,
          'lsp.plugins': 'read',
        },
        { neverResolveErrorNotification: true },
      );

      const ext = loadBundledExtensionWithMockVscode(harness.mockVscode);
      assert.equal(typeof ext.activate, 'function');
      assert.equal(typeof ext.deactivate, 'function');

      // activate must complete immediately even though showErrorMessage never resolves.
      await ext.activate({ subscriptions: [] });
      assert.equal(harness.errorNotifications.length, 1);
      assert.match(harness.errorNotifications[0].message, /was not found/);
      assert.ok(harness.errorNotifications[0].items.includes('Open Settings'));

      // Fixing zhang.lsp.path and triggering configuration change must start the server while the old toast is still open.
      harness.settings['lsp.path'] = healthyBin;
      harness.fireConfigChange('zhang.lsp.path');
      await waitFor(() => readJsonLines(logFile).length === 1);

      // Manual restart must also proceed without blocking.
      const restartHandler = harness.registeredCommands.get('zhang.lsp.restart');
      assert.equal(typeof restartHandler, 'function');
      await restartHandler();
      await waitFor(() => readJsonLines(logFile).length === 2);

      // Deactivate must stop cleanly without hanging.
      await ext.deactivate();
      const pids = readJsonLines(spawnLogFile).map((entry) => entry.pid);
      await waitFor(() => pids.every((pid) => !isPidAlive(pid)));
    } finally {
      rmSync(tempDir, { recursive: true, force: true });
    }
  });

  it('resolves workspace-relative paths, forwards CLI args and initializationOptions, restarts, and deactivates cleanly', async () => {
    const tempDir = mkdtempSync(join(tmpdir(), 'zhang-vscode-relpath-'));
    const logFile = join(tempDir, 'invocations.jsonl');
    const spawnLogFile = join(tempDir, 'spawn.jsonl');
    const mockBin = join(tempDir, 'bin', 'fake-zhang');
    writeFakeLspBinary(mockBin, { logFile, spawnLogFile });

    try {
      const harness = createMockVscodeHarness(
        {
          'lsp.path': './bin/fake-zhang',
          'lsp.entryFile': 'ledgers/main.zhang',
          'lsp.args': ['--root', tempDir],
          'format.amountColumn': 60,
          'lsp.plugins': 'off',
        },
        { workspaceFolders: [tempDir] },
      );

      const ext = loadBundledExtensionWithMockVscode(harness.mockVscode);
      await ext.activate({ subscriptions: [] });

      assert.equal(harness.errorNotifications.length, 0);
      assert.deepEqual(harness.watcherGlobs, ['**/*.{zhang,bean,beancount,bc}']);
      assert.ok(harness.registeredSelectors.length >= 1, 'formatting provider should register with documentSelector');
      const selector = harness.registeredSelectors[0];
      assert.ok(selector.some((entry) => entry.scheme === 'file' && entry.language === 'zhang'));
      assert.ok(selector.some((entry) => entry.scheme === 'file' && entry.language === 'beancount'));
      assert.ok(selector.some((entry) => entry.scheme === 'untitled' && entry.language === 'zhang'));
      assert.ok(
        !selector.some((entry) => entry.scheme === 'untitled' && entry.language === 'beancount'),
        'untitled beancount buffers should not attach to LSP before saving',
      );

      const restartHandler = harness.registeredCommands.get('zhang.lsp.restart');
      await restartHandler();
      assert.equal(harness.getWatcherDisposeCount(), 1, 'restart must dispose the previous file watcher');

      await ext.deactivate();
      assert.equal(harness.getWatcherDisposeCount(), 2, 'deactivate must dispose the active file watcher');

      const records = readJsonLines(logFile);
      assert.equal(records.length, 2, 'initial start + restart should invoke server twice');
      for (const rec of records) {
        assert.deepEqual(rec.argv, [
          'lsp',
          '--amount-column',
          '60',
          '--plugins',
          'off',
          '--entry',
          'ledgers/main.zhang',
          '--root',
          tempDir,
        ]);
        assert.deepEqual(rec.initOptions, { entryFile: 'ledgers/main.zhang' });
      }

      const pids = readJsonLines(spawnLogFile).map((entry) => entry.pid);
      await waitFor(() => pids.every((pid) => !isPidAlive(pid)));
    } finally {
      rmSync(tempDir, { recursive: true, force: true });
    }
  });

  it('expands leading ~ in zhang.lsp.path for both pre-check and spawn', async () => {
    const tempHome = mkdtempSync(join(tmpdir(), 'zhang-vscode-tilde-'));
    const logFile = join(tempHome, 'init.jsonl');
    const spawnLogFile = join(tempHome, 'spawn.jsonl');
    const tildeBin = join(tempHome, 'tools', 'fake-zhang');
    writeFakeLspBinary(tildeBin, { logFile, spawnLogFile });

    const prevHome = process.env.HOME;
    process.env.HOME = tempHome;
    try {
      const harness = createMockVscodeHarness({
        'lsp.path': '~/tools/fake-zhang',
        'lsp.entryFile': '',
        'lsp.args': [],
        'format.amountColumn': 52,
        'lsp.plugins': 'read',
      });

      const ext = loadBundledExtensionWithMockVscode(harness.mockVscode);
      await ext.activate({ subscriptions: [] });

      assert.equal(harness.errorNotifications.length, 0);
      assert.equal(readJsonLines(logFile).length, 1);

      await ext.deactivate();
      const pids = readJsonLines(spawnLogFile).map((entry) => entry.pid);
      await waitFor(() => pids.every((pid) => !isPidAlive(pid)));
    } finally {
      if (prevHome === undefined) {
        delete process.env.HOME;
      } else {
        process.env.HOME = prevHome;
      }
      rmSync(tempHome, { recursive: true, force: true });
    }
  });

  it('caps repeated post-init crashes at 4 restarts and surfaces an actionable error', async () => {
    const tempDir = mkdtempSync(join(tmpdir(), 'zhang-vscode-crash-cap-'));
    const spawnLogFile = join(tempDir, 'spawn.jsonl');
    const crashingBin = join(tempDir, 'crashing-zhang');
    writeFakeLspBinary(crashingBin, { spawnLogFile, crashAfterInitMs: 25 });

    try {
      const harness = createMockVscodeHarness(
        {
          'lsp.path': crashingBin,
          'lsp.entryFile': '',
          'lsp.args': [],
          'format.amountColumn': 52,
          'lsp.plugins': 'read',
        },
        { neverResolveErrorNotification: true },
      );

      const ext = loadBundledExtensionWithMockVscode(harness.mockVscode);
      await ext.activate({ subscriptions: [] });

      // Wait until the crash-limit notification appears (1 initial launch + 4 auto-restarts = 5 total launches).
      await waitFor(
        () => harness.errorNotifications.some((n) => /crashed 5 times/.test(n.message) && n.items.includes('Open Settings')),
        6000,
      );

      // Wait briefly and confirm the restart loop has completely stopped.
      await new Promise((r) => setTimeout(r, 250));
      const spawns = readJsonLines(spawnLogFile);
      assert.equal(spawns.length, 5, `expected 1 initial + 4 restarts = 5 spawns, got ${spawns.length}`);
      assert.equal(harness.getWatcherDisposeCount(), 1, 'hitting crash cap must dispose the file watcher');

      await ext.deactivate();
      await waitFor(() => spawns.every((entry) => !isPidAlive(entry.pid)));
    } finally {
      rmSync(tempDir, { recursive: true, force: true });
    }
  });

  it('leaks zero processes when manually restarted while an auto-restart is still in Starting state', async () => {
    const tempDir = mkdtempSync(join(tmpdir(), 'zhang-vscode-mid-restart-'));
    const spawnLogFile = join(tempDir, 'spawn.jsonl');
    const flakyBin = join(tempDir, 'flaky-zhang');
    const healthyBin = join(tempDir, 'healthy-zhang');
    const healthyLog = join(tempDir, 'healthy-init.jsonl');

    // First process crashes shortly after init; auto-restart takes 250 ms to answer initialize.
    writeFakeLspBinary(flakyBin, { spawnLogFile, crashAfterInitMs: 20, crashOnlyFirst: true, slowOnRestartMs: 250 });
    writeFakeLspBinary(healthyBin, { spawnLogFile, logFile: healthyLog });

    try {
      const harness = createMockVscodeHarness({
        'lsp.path': flakyBin,
        'lsp.entryFile': '',
        'lsp.args': [],
        'format.amountColumn': 52,
        'lsp.plugins': 'read',
      });

      const ext = loadBundledExtensionWithMockVscode(harness.mockVscode);
      await ext.activate({ subscriptions: [] });

      // Wait until the auto-restarted 2nd process has spawned and is in Starting state.
      await waitFor(() => readJsonLines(spawnLogFile).length >= 2);

      // Switch to healthy binary and manually trigger restart while the old client is Starting.
      harness.settings['lsp.path'] = healthyBin;
      const restartHandler = harness.registeredCommands.get('zhang.lsp.restart');
      await restartHandler();
      await waitFor(() => readJsonLines(healthyLog).length === 1);

      const allSpawns = readJsonLines(spawnLogFile);
      const healthyPid = readJsonLines(healthyLog)[0].pid;
      const stalePids = allSpawns.map((s) => s.pid).filter((pid) => pid !== healthyPid);

      await waitFor(() => stalePids.every((pid) => !isPidAlive(pid)), 3000);
      assert.equal(isPidAlive(healthyPid), true, 'new healthy server should stay running');

      await ext.deactivate();
      await waitFor(() => !isPidAlive(healthyPid), 3000);
    } finally {
      rmSync(tempDir, { recursive: true, force: true });
    }
  });

  it('times out a hung initialize handshake, kills the hung server, and keeps the lifecycle queue responsive', async () => {
    const tempDir = mkdtempSync(join(tmpdir(), 'zhang-vscode-timeout-'));
    const spawnLogFile = join(tempDir, 'spawn.jsonl');
    const healthyLog = join(tempDir, 'healthy.jsonl');
    const hungBin = join(tempDir, 'hung-zhang');
    const healthyBin = join(tempDir, 'healthy-zhang');

    writeFakeLspBinary(hungBin, { spawnLogFile, hangInit: true });
    writeFakeLspBinary(healthyBin, { spawnLogFile, logFile: healthyLog });

    const prevTimeout = process.env.ZHANG_LSP_STARTUP_TIMEOUT_MS;
    process.env.ZHANG_LSP_STARTUP_TIMEOUT_MS = '500';

    try {
      const harness = createMockVscodeHarness(
        {
          'lsp.path': hungBin,
          'lsp.entryFile': '',
          'lsp.args': [],
          'format.amountColumn': 52,
          'lsp.plugins': 'read',
        },
        { neverResolveErrorNotification: true },
      );

      const ext = loadBundledExtensionWithMockVscode(harness.mockVscode);
      await ext.activate({ subscriptions: [] });

      assert.equal(harness.errorNotifications.length, 1, 'hung initialize must emit exactly one actionable timeout notification');
      assert.match(harness.errorNotifications[0].message, /timed out/);
      assert.ok(harness.errorNotifications[0].items.includes('Open Settings'));
      const hungPids = readJsonLines(spawnLogFile).map((s) => s.pid);
      assert.equal(hungPids.length, 1);
      await waitFor(() => !isPidAlive(hungPids[0]), 3000);

      // Switching to a healthy binary must immediately recover without reloading the window.
      harness.settings['lsp.path'] = healthyBin;
      harness.fireConfigChange('zhang.lsp.path');
      await waitFor(() => readJsonLines(healthyLog).length === 1);

      await ext.deactivate();
      const allPids = readJsonLines(spawnLogFile).map((s) => s.pid);
      await waitFor(() => allPids.every((pid) => !isPidAlive(pid)), 3000);
    } finally {
      if (prevTimeout === undefined) {
        delete process.env.ZHANG_LSP_STARTUP_TIMEOUT_MS;
      } else {
        process.env.ZHANG_LSP_STARTUP_TIMEOUT_MS = prevTimeout;
      }
      rmSync(tempDir, { recursive: true, force: true });
    }
  });

  it('escalates to SIGKILL when a hung server ignores SIGTERM', async () => {
    const tempDir = mkdtempSync(join(tmpdir(), 'zhang-vscode-sigkill-'));
    const spawnLogFile = join(tempDir, 'spawn.jsonl');
    const stubbornBin = join(tempDir, 'stubborn-zhang');
    writeFakeLspBinary(stubbornBin, { spawnLogFile, hangInit: true, ignoreSigterm: true });

    const prevTimeout = process.env.ZHANG_LSP_STARTUP_TIMEOUT_MS;
    process.env.ZHANG_LSP_STARTUP_TIMEOUT_MS = '400';

    try {
      const harness = createMockVscodeHarness(
        {
          'lsp.path': stubbornBin,
          'lsp.entryFile': '',
          'lsp.args': [],
          'format.amountColumn': 52,
          'lsp.plugins': 'read',
        },
        { neverResolveErrorNotification: true },
      );

      const ext = loadBundledExtensionWithMockVscode(harness.mockVscode);
      await ext.activate({ subscriptions: [] });

      const pids = readJsonLines(spawnLogFile).map((s) => s.pid);
      assert.equal(pids.length, 1);
      await waitFor(() => !isPidAlive(pids[0]), 2000);
      assert.equal(harness.errorNotifications.length, 1);

      await ext.deactivate();
    } finally {
      if (prevTimeout === undefined) {
        delete process.env.ZHANG_LSP_STARTUP_TIMEOUT_MS;
      } else {
        process.env.ZHANG_LSP_STARTUP_TIMEOUT_MS = prevTimeout;
      }
      rmSync(tempDir, { recursive: true, force: true });
    }
  });

  it('aborts a hung initialize immediately on deactivate without waiting for the full startup timeout', async () => {
    const tempDir = mkdtempSync(join(tmpdir(), 'zhang-vscode-abort-deactivate-'));
    const spawnLogFile = join(tempDir, 'spawn.jsonl');
    const hungBin = join(tempDir, 'hung-zhang');
    writeFakeLspBinary(hungBin, { spawnLogFile, hangInit: true });

    const prevTimeout = process.env.ZHANG_LSP_STARTUP_TIMEOUT_MS;
    process.env.ZHANG_LSP_STARTUP_TIMEOUT_MS = '10000';

    const unhandled = [];
    const onUnhandled = (reason) => unhandled.push(reason);
    process.on('unhandledRejection', onUnhandled);

    try {
      const harness = createMockVscodeHarness({
        'lsp.path': hungBin,
        'lsp.entryFile': '',
        'lsp.args': [],
        'format.amountColumn': 52,
        'lsp.plugins': 'read',
      });

      const ext = loadBundledExtensionWithMockVscode(harness.mockVscode);
      const activatePromise = ext.activate({ subscriptions: [] });

      await waitFor(() => readJsonLines(spawnLogFile).length === 1, 3000);
      const hungPid = readJsonLines(spawnLogFile)[0].pid;

      const t0 = Date.now();
      await Promise.all([ext.deactivate(), activatePromise]);
      const elapsedMs = Date.now() - t0;

      assert.ok(elapsedMs < 1500, `deactivate should abort hung startup quickly, took ${elapsedMs} ms`);
      await waitFor(() => !isPidAlive(hungPid), 2000);
      assert.equal(harness.errorNotifications.length, 0, 'intentional deactivate abort must not show error popups');
      await new Promise((r) => setTimeout(r, 50));
      assert.equal(unhandled.length, 0, `expected zero unhandled rejections, got: ${String(unhandled[0])}`);
    } finally {
      process.off('unhandledRejection', onUnhandled);
      if (prevTimeout === undefined) {
        delete process.env.ZHANG_LSP_STARTUP_TIMEOUT_MS;
      } else {
        process.env.ZHANG_LSP_STARTUP_TIMEOUT_MS = prevTimeout;
      }
      rmSync(tempDir, { recursive: true, force: true });
    }
  });

  it('times out a crash auto-restart that hangs on initialize and recovers cleanly on manual restart', async () => {
    const tempDir = mkdtempSync(join(tmpdir(), 'zhang-vscode-autorestart-timeout-'));
    const spawnLogFile = join(tempDir, 'spawn.jsonl');
    const healthyLog = join(tempDir, 'healthy.jsonl');
    const flakyBin = join(tempDir, 'flaky-hang-restart-zhang');
    const healthyBin = join(tempDir, 'healthy-zhang');

    writeFakeLspBinary(flakyBin, { spawnLogFile, crashAfterInitMs: 25, crashOnlyFirst: true, hangOnRestart: true });
    writeFakeLspBinary(healthyBin, { spawnLogFile, logFile: healthyLog });

    const prevTimeout = process.env.ZHANG_LSP_STARTUP_TIMEOUT_MS;
    process.env.ZHANG_LSP_STARTUP_TIMEOUT_MS = '500';

    const unhandled = [];
    const onUnhandled = (reason) => unhandled.push(reason);
    process.on('unhandledRejection', onUnhandled);

    try {
      const harness = createMockVscodeHarness(
        {
          'lsp.path': flakyBin,
          'lsp.entryFile': '',
          'lsp.args': [],
          'format.amountColumn': 52,
          'lsp.plugins': 'read',
        },
        { neverResolveErrorNotification: true },
      );

      const ext = loadBundledExtensionWithMockVscode(harness.mockVscode);
      await ext.activate({ subscriptions: [] });

      // Wait for crash -> auto-restart spawn -> auto-restart timeout notification.
      await waitFor(
        () => harness.errorNotifications.some((n) => /restart timed out/.test(n.message) && n.items.includes('Open Settings')),
        4000,
      );
      assert.equal(harness.errorNotifications.length, 1, 'auto-restart timeout should emit strictly one error notification');

      const spawnsBeforeFix = readJsonLines(spawnLogFile);
      assert.equal(spawnsBeforeFix.length, 2);
      await waitFor(() => spawnsBeforeFix.every((entry) => !isPidAlive(entry.pid)), 2000);

      // Manual restart to a healthy server must recover immediately.
      harness.settings['lsp.path'] = healthyBin;
      const restartHandler = harness.registeredCommands.get('zhang.lsp.restart');
      await restartHandler();
      await waitFor(() => readJsonLines(healthyLog).length === 1, 3000);

      await ext.deactivate();
      const allSpawns = readJsonLines(spawnLogFile);
      await waitFor(() => allSpawns.every((entry) => !isPidAlive(entry.pid)), 2000);
      await new Promise((r) => setTimeout(r, 50));
      assert.equal(unhandled.length, 0, `expected zero unhandled rejections, got: ${String(unhandled[0])}`);
    } finally {
      process.off('unhandledRejection', onUnhandled);
      if (prevTimeout === undefined) {
        delete process.env.ZHANG_LSP_STARTUP_TIMEOUT_MS;
      } else {
        process.env.ZHANG_LSP_STARTUP_TIMEOUT_MS = prevTimeout;
      }
      rmSync(tempDir, { recursive: true, force: true });
    }
  });

  it('surfaces a single startup failure notification and cleans up when crash auto-restart fails initialize', async () => {
    const tempDir = mkdtempSync(join(tmpdir(), 'zhang-vscode-autorestart-initerr-'));
    const spawnLogFile = join(tempDir, 'spawn.jsonl');
    const healthyLog = join(tempDir, 'healthy.jsonl');
    const flakyBin = join(tempDir, 'flaky-initerr-zhang');
    const healthyBin = join(tempDir, 'healthy-zhang');

    writeFakeLspBinary(flakyBin, { spawnLogFile, crashAfterInitMs: 25, crashOnlyFirst: true, initErrorOnRestart: true });
    writeFakeLspBinary(healthyBin, { spawnLogFile, logFile: healthyLog });

    const unhandled = [];
    const onUnhandled = (reason) => unhandled.push(reason);
    process.on('unhandledRejection', onUnhandled);

    try {
      const harness = createMockVscodeHarness(
        {
          'lsp.path': flakyBin,
          'lsp.entryFile': '',
          'lsp.args': [],
          'format.amountColumn': 52,
          'lsp.plugins': 'read',
        },
        { neverResolveErrorNotification: true },
      );

      const ext = loadBundledExtensionWithMockVscode(harness.mockVscode);
      await ext.activate({ subscriptions: [] });

      await waitFor(
        () =>
          harness.errorNotifications.some(
            (n) => /simulated restart initialize failure/.test(n.message) && n.items.includes('Open Settings'),
          ),
        4000,
      );
      await new Promise((r) => setTimeout(r, 100));
      assert.equal(harness.errorNotifications.length, 1, 'auto-restart initialize failure must emit strictly one notification');
      assert.equal(harness.getWatcherDisposeCount(), 1, 'failed auto-restart must dispose the file watcher');

      const spawnsBeforeFix = readJsonLines(spawnLogFile);
      assert.equal(spawnsBeforeFix.length, 2);
      await waitFor(() => spawnsBeforeFix.every((entry) => !isPidAlive(entry.pid)), 2000);

      // Recovery via manual restart still works cleanly with the failed toast open.
      harness.settings['lsp.path'] = healthyBin;
      const restartHandler = harness.registeredCommands.get('zhang.lsp.restart');
      await restartHandler();
      await waitFor(() => readJsonLines(healthyLog).length === 1, 3000);

      await ext.deactivate();
      const allSpawns = readJsonLines(spawnLogFile);
      await waitFor(() => allSpawns.every((entry) => !isPidAlive(entry.pid)), 2000);
      await new Promise((r) => setTimeout(r, 50));
      assert.equal(unhandled.length, 0, `expected zero unhandled rejections, got: ${String(unhandled[0])}`);
    } finally {
      process.off('unhandledRejection', onUnhandled);
      rmSync(tempDir, { recursive: true, force: true });
    }
  });

  it('surfaces a single missing-binary notification when the executable is removed before crash auto-restart', async () => {
    const tempDir = mkdtempSync(join(tmpdir(), 'zhang-vscode-autorestart-enoent-'));
    const spawnLogFile = join(tempDir, 'spawn.jsonl');
    const removableBin = join(tempDir, 'removable-zhang');

    writeFakeLspBinary(removableBin, { spawnLogFile, crashAfterInitMs: 120, crashOnlyFirst: true });

    const unhandled = [];
    const onUnhandled = (reason) => unhandled.push(reason);
    process.on('unhandledRejection', onUnhandled);

    try {
      const harness = createMockVscodeHarness(
        {
          'lsp.path': removableBin,
          'lsp.entryFile': '',
          'lsp.args': [],
          'format.amountColumn': 52,
          'lsp.plugins': 'read',
        },
        { neverResolveErrorNotification: true },
      );

      const ext = loadBundledExtensionWithMockVscode(harness.mockVscode);
      await ext.activate({ subscriptions: [] });

      // Remove the binary while the server is running so the crash auto-restart hits ENOENT.
      unlinkSync(removableBin);

      await waitFor(
        () => harness.errorNotifications.some((n) => /was not found/.test(n.message) && n.items.includes('Open Settings')),
        4000,
      );
      await new Promise((r) => setTimeout(r, 100));
      assert.equal(harness.errorNotifications.length, 1, 'auto-restart ENOENT must emit strictly one notification');
      assert.equal(harness.getWatcherDisposeCount(), 1, 'failed auto-restart must dispose the file watcher');

      await ext.deactivate();
      const allSpawns = readJsonLines(spawnLogFile);
      await waitFor(() => allSpawns.every((entry) => !isPidAlive(entry.pid)), 2000);
      await new Promise((r) => setTimeout(r, 50));
      assert.equal(unhandled.length, 0, `expected zero unhandled rejections, got: ${String(unhandled[0])}`);
    } finally {
      process.off('unhandledRejection', onUnhandled);
      rmSync(tempDir, { recursive: true, force: true });
    }
  });
});
