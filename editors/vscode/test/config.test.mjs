import assert from 'node:assert/strict';
import { describe, it } from 'node:test';
import { loadConfigModule } from './helpers.mjs';

const configMod = await loadConfigModule();
const {
  DEFAULT_AMOUNT_COLUMN,
  DEFAULT_LSP_PATH,
  DEFAULT_PLUGIN_MODE,
  MAX_AMOUNT_COLUMN,
  MIN_AMOUNT_COLUMN,
  RELEVANT_CONFIG_KEYS,
  buildInitializationOptions,
  buildLspArgs,
  findExecutable,
  formatStartupErrorMessage,
  isBinaryNotFoundError,
  isRelevantConfigChange,
  normalizeAmountColumn,
  normalizePluginMode,
  resolveExtensionConfig,
} = configMod;

describe('config normalization and CLI argument construction', () => {
  it('resolves defaults when raw settings are omitted or blank', () => {
    const cfg = resolveExtensionConfig({
      lspPath: '   ',
      entryFile: '   ',
      args: undefined,
      amountColumn: undefined,
      plugins: undefined,
    });

    assert.deepEqual(cfg, {
      lspPath: DEFAULT_LSP_PATH,
      entryFile: undefined,
      args: [],
      amountColumn: DEFAULT_AMOUNT_COLUMN,
      plugins: DEFAULT_PLUGIN_MODE,
    });

    assert.deepEqual(buildLspArgs(cfg), ['lsp', '--amount-column', '52', '--plugins', 'read']);
    assert.equal(buildInitializationOptions(cfg), undefined);
  });

  it('builds CLI args and initializationOptions for fully customized settings', () => {
    const cfg = resolveExtensionConfig({
      lspPath: '  /usr/local/bin/zhang  ',
      entryFile: '  ledgers/main.bean  ',
      args: ['--root', '/srv/ledger', '', 42],
      amountColumn: 64,
      plugins: 'ALL',
    });

    assert.deepEqual(cfg, {
      lspPath: '/usr/local/bin/zhang',
      entryFile: 'ledgers/main.bean',
      args: ['--root', '/srv/ledger'],
      amountColumn: 64,
      plugins: 'all',
    });

    assert.deepEqual(buildLspArgs(cfg), [
      'lsp',
      '--amount-column',
      '64',
      '--plugins',
      'all',
      '--entry',
      'ledgers/main.bean',
      '--root',
      '/srv/ledger',
    ]);
    assert.deepEqual(buildInitializationOptions(cfg), { entryFile: 'ledgers/main.bean' });
  });

  it('clamps and truncates amountColumn safely within [0, 200]', () => {
    assert.equal(normalizeAmountColumn(-5), MIN_AMOUNT_COLUMN);
    assert.equal(normalizeAmountColumn(0), 0);
    assert.equal(normalizeAmountColumn(52.9), 52);
    assert.equal(normalizeAmountColumn(200), MAX_AMOUNT_COLUMN);
    assert.equal(normalizeAmountColumn(999), MAX_AMOUNT_COLUMN);
    assert.equal(normalizeAmountColumn(Number.NaN), DEFAULT_AMOUNT_COLUMN);
    assert.equal(normalizeAmountColumn(Number.POSITIVE_INFINITY), DEFAULT_AMOUNT_COLUMN);
    assert.equal(normalizeAmountColumn('60'), DEFAULT_AMOUNT_COLUMN);
  });

  it('normalizes plugin modes and falls back to read on invalid values', () => {
    assert.equal(normalizePluginMode('off'), 'off');
    assert.equal(normalizePluginMode(' Read '), 'read');
    assert.equal(normalizePluginMode('ALL'), 'all');
    assert.equal(normalizePluginMode('write'), 'read');
    assert.equal(normalizePluginMode(''), 'read');
    assert.equal(normalizePluginMode(null), 'read');
  });

  it('detects relevant configuration changes accurately', () => {
    for (const key of RELEVANT_CONFIG_KEYS) {
      assert.equal(
        isRelevantConfigChange((section) => section === key),
        true,
        `expected ${key} to trigger restart`,
      );
    }
    assert.equal(
      isRelevantConfigChange((section) => section === 'editor.tabSize'),
      false,
    );
  });

  it('classifies ENOENT and formats user-friendly startup error messages', () => {
    const direct = Object.assign(new Error('spawn zhang ENOENT'), { code: 'ENOENT' });
    const wrapped = new Error('launch failed', { cause: direct });
    const messageOnly = new Error('spawn ENOENT');
    const other = new Error('permission denied');

    assert.equal(isBinaryNotFoundError(direct), true);
    assert.equal(isBinaryNotFoundError(wrapped), true);
    assert.equal(isBinaryNotFoundError(messageOnly), true);
    assert.equal(isBinaryNotFoundError(other), false);
    assert.equal(isBinaryNotFoundError(null), false);

    const notFoundMsg = formatStartupErrorMessage('zhang', direct);
    assert.match(notFoundMsg, /was not found/);
    assert.match(notFoundMsg, /zhang\.lsp\.path/);

    const genericMsg = formatStartupErrorMessage('/opt/zhang', other);
    assert.match(genericMsg, /Failed to start/);
    assert.match(genericMsg, /permission denied/);
  });

  it('resolves executables across direct paths, PATH entries, and Windows PATHEXT', () => {
    const existing = new Set(['/usr/local/bin/zhang', 'C:\\tools\\zhang.EXE']);
    const check = (candidate) => existing.has(candidate);

    assert.equal(findExecutable('/usr/local/bin/zhang', { platform: 'linux', isExecutableFile: check }), '/usr/local/bin/zhang');
    assert.equal(findExecutable('/missing/zhang', { platform: 'linux', isExecutableFile: check }), undefined);
    assert.equal(
      findExecutable('zhang', {
        platform: 'linux',
        env: { PATH: '/opt/bin:/usr/local/bin' },
        isExecutableFile: check,
      }),
      '/usr/local/bin/zhang',
    );
    assert.equal(
      findExecutable('zhang', {
        platform: 'linux',
        env: { PATH: '/opt/bin' },
        isExecutableFile: check,
      }),
      undefined,
    );
    assert.equal(
      findExecutable('zhang', {
        platform: 'win32',
        env: { PATH: 'C:\\tools', PATHEXT: '.EXE;.CMD' },
        isExecutableFile: (candidate) => candidate.replace(/\//g, '\\') === 'C:\\tools\\zhang.EXE',
      })?.replace(/\//g, '\\'),
      'C:\\tools\\zhang.EXE',
    );
  });
});
