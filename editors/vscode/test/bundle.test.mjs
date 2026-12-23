import assert from 'node:assert/strict';
import { chmodSync, existsSync, mkdtempSync, readFileSync, rmSync, statSync, writeFileSync } from 'node:fs';
import { createRequire, Module } from 'node:module';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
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

describe('bundled dist/extension.js module verification', () => {
  it('exists, exports activate/deactivate, and gracefully handles missing binary on activate', async () => {
    assert.ok(existsSync(distBundlePath), 'dist/extension.js must be built before running tests');
    assert.ok(statSync(distBundlePath).size > 0, 'dist/extension.js must be non-empty');

    const registeredCommands = [];
    const errorNotifications = [];
    const outputLines = [];
    const watcherGlobs = [];
    let watcherDisposed = false;
    let configChangeHandler;

    class StubBase {}
    const mockVscodeBase = {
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
      Disposable: {
        from: (...items) => ({
          dispose: () => items.forEach((item) => item?.dispose?.()),
        }),
      },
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
        showErrorMessage: async (message, ...items) => {
          errorNotifications.push({ message, items });
          return undefined;
        },
        showWarningMessage: async () => undefined,
        showInformationMessage: async () => undefined,
      },
      commands: {
        registerCommand: (id, handler) => {
          registeredCommands.push({ id, handler });
          return { dispose: () => {} };
        },
        executeCommand: async () => undefined,
      },
      workspace: {
        workspaceFolders: [],
        getConfiguration: () => ({
          get: (key) => {
            const values = {
              'lsp.path': '/nonexistent/zhang-binary-for-unit-test',
              'lsp.entryFile': '',
              'lsp.args': [],
              'format.amountColumn': 52,
              'lsp.plugins': 'read',
            };
            return values[key];
          },
        }),
        createFileSystemWatcher: (glob) => {
          watcherGlobs.push(glob);
          return {
            onDidCreate: () => ({ dispose: () => {} }),
            onDidChange: () => ({ dispose: () => {} }),
            onDidDelete: () => ({ dispose: () => {} }),
            dispose: () => {
              watcherDisposed = true;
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
        createDiagnosticCollection: () => ({
          set: () => {},
          delete: () => {},
          clear: () => {},
          dispose: () => {},
        }),
      },
      env: {
        language: 'en',
        appName: 'Visual Studio Code',
      },
      version: '1.85.0',
    };
    const mockVscode = new Proxy(mockVscodeBase, {
      get(target, prop) {
        if (prop in target) {
          return target[prop];
        }
        return StubBase;
      },
    });

    const ext = loadBundledExtensionWithMockVscode(mockVscode);
    assert.equal(typeof ext.activate, 'function');
    assert.equal(typeof ext.deactivate, 'function');

    const subscriptions = [];
    await ext.activate({ subscriptions });

    assert.ok(
      registeredCommands.some((cmd) => cmd.id === 'zhang.lsp.restart'),
      'activate must register zhang.lsp.restart command',
    );
    assert.equal(typeof configChangeHandler, 'function', 'activate must subscribe to configuration changes');
    assert.deepEqual(watcherGlobs, [], 'missing binary should fail before allocating file watchers');
    assert.equal(watcherDisposed, false);

    assert.equal(errorNotifications.length, 1, 'missing binary must show exactly one actionable error notification');
    assert.match(errorNotifications[0].message, /was not found/);
    assert.ok(errorNotifications[0].items.includes('Open Settings'));
    assert.ok(outputLines.some((line) => line.includes('/nonexistent/zhang-binary-for-unit-test')));

    await assert.doesNotReject(() => ext.deactivate());
  });

  it('starts over stdio, forwards CLI args and initializationOptions, restarts, and deactivates cleanly', async () => {
    const tempDir = mkdtempSync(join(tmpdir(), 'zhang-vscode-mock-lsp-'));
    const logFile = join(tempDir, 'invocations.jsonl');
    const mockBin = join(tempDir, 'fake-zhang');
    const mockScript = `#!/usr/bin/env node
const fs = require('node:fs');
const logFile = ${JSON.stringify(logFile)};
let buf = Buffer.alloc(0);
function send(msg) {
  const body = Buffer.from(JSON.stringify(msg), 'utf8');
  process.stdout.write('Content-Length: ' + body.length + '\\r\\n\\r\\n');
  process.stdout.write(body);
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
      fs.appendFileSync(logFile, JSON.stringify({ argv: process.argv.slice(2), initOptions: msg.params?.initializationOptions ?? null }) + '\\n');
      send({ jsonrpc: '2.0', id: msg.id, result: { capabilities: { textDocumentSync: 2 } } });
    } else if (msg.method === 'shutdown') {
      send({ jsonrpc: '2.0', id: msg.id, result: null });
    } else if (msg.method === 'exit') {
      process.exit(0);
    }
  }
});
`;
    writeFileSync(mockBin, mockScript, 'utf8');
    chmodSync(mockBin, 0o755);

    try {
      const watcherGlobs = [];
      let watcherDisposeCount = 0;
      const registeredCommands = new Map();
      const errorNotifications = [];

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
              this.event = () => ({ dispose: () => {} });
            }
            fire() {}
            dispose() {}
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
              appendLine: () => {},
              append: () => {},
              show: () => {},
              clear: () => {},
              dispose: () => {},
            }),
            showErrorMessage: async (message, ...items) => {
              errorNotifications.push({ message, items });
              return undefined;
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
            workspaceFolders: [],
            getConfiguration: () => ({
              get: (key) => {
                const values = {
                  'lsp.path': mockBin,
                  'lsp.entryFile': 'ledgers/main.zhang',
                  'lsp.args': ['--root', tempDir],
                  'format.amountColumn': 60,
                  'lsp.plugins': 'off',
                };
                return values[key];
              },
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
            onDidChangeConfiguration: () => ({ dispose: () => {} }),
            onDidOpenTextDocument: () => ({ dispose: () => {} }),
            onDidCloseTextDocument: () => ({ dispose: () => {} }),
            onDidChangeTextDocument: () => ({ dispose: () => {} }),
            onDidSaveTextDocument: () => ({ dispose: () => {} }),
            onWillSaveTextDocument: () => ({ dispose: () => {} }),
            textDocuments: [],
          },
          languages: {
            createDiagnosticCollection: () => ({ set: () => {}, delete: () => {}, clear: () => {}, dispose: () => {} }),
            registerDocumentFormattingEditProvider: () => ({ dispose: () => {} }),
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

      const ext = loadBundledExtensionWithMockVscode(mockVscode);
      await ext.activate({ subscriptions: [] });

      assert.equal(errorNotifications.length, 0);
      assert.deepEqual(watcherGlobs, ['**/*.{zhang,bean,beancount,bc}']);

      const restartHandler = registeredCommands.get('zhang.lsp.restart');
      assert.equal(typeof restartHandler, 'function');
      await restartHandler();
      assert.equal(watcherDisposeCount, 1, 'restart must dispose the previous file watcher');

      await ext.deactivate();
      assert.equal(watcherDisposeCount, 2, 'deactivate must dispose the active file watcher');

      const records = readFileSync(logFile, 'utf8')
        .trim()
        .split('\n')
        .map((line) => JSON.parse(line));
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
    } finally {
      rmSync(tempDir, { recursive: true, force: true });
    }
  });
});
