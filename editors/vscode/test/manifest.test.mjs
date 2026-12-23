import assert from 'node:assert/strict';
import { existsSync, readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { describe, it } from 'node:test';
import { extensionRoot, loadConfigModule, repoRoot } from './helpers.mjs';

const pkg = JSON.parse(readFileSync(resolve(extensionRoot, 'package.json'), 'utf8'));
const configMod = await loadConfigModule();

function extractRustTokenKindNames() {
  const convertRs = readFileSync(resolve(repoRoot, 'zhang-cli/src/lsp/convert.rs'), 'utf8');
  assert.match(
    convertRs,
    /TokenKind::NAMES\.iter\(\)\.map\(\|&name\|\s*SemanticTokenType::new\(name\)\)/,
    'zhang-cli/src/lsp/convert.rs must publish TokenKind::NAMES as its semantic tokens legend',
  );

  const tokensRs = readFileSync(resolve(repoRoot, 'zhang-syntax/src/tokens.rs'), 'utf8');
  const match = tokensRs.match(/pub const NAMES:\s*&'static \[&'static str\]\s*=\s*&\[([\s\S]*?)\];/);
  assert.ok(match, 'Could not locate TokenKind::NAMES in zhang-syntax/src/tokens.rs');

  const names = [...match[1].matchAll(/"([^"]+)"/g)].map((m) => m[1]);
  assert.equal(names.length, 16, `Expected 16 TokenKind::NAMES entries, found ${names.length}`);
  return names;
}

describe('package.json manifest and semantic token alignment', () => {
  it('aligns contributes.semanticTokenScopes strictly with all 16 zhang lsp token names', () => {
    const expectedNames = extractRustTokenKindNames();
    const expectedSorted = [...expectedNames].sort();

    const scopeEntries = pkg.contributes?.semanticTokenScopes;
    assert.ok(Array.isArray(scopeEntries) && scopeEntries.length >= 2, 'semanticTokenScopes must cover zhang and beancount');

    const byLang = new Map(scopeEntries.map((entry) => [entry.language, entry.scopes]));
    for (const lang of ['zhang', 'beancount']) {
      const scopes = byLang.get(lang);
      assert.ok(scopes && typeof scopes === 'object', `Missing semanticTokenScopes entry for language "${lang}"`);
      const actualKeys = Object.keys(scopes);
      assert.deepEqual([...actualKeys].sort(), expectedSorted, `Mismatch in semanticTokenScopes keys for "${lang}"`);
      assert.deepEqual(actualKeys, expectedNames, `Keep semanticTokenScopes keys in canonical TokenKind::NAMES order for "${lang}"`);

      for (const tokenName of expectedNames) {
        const mapped = scopes[tokenName];
        assert.ok(
          Array.isArray(mapped) && mapped.length > 0 && mapped.every((s) => typeof s === 'string' && s.trim().length > 0),
          `Token "${tokenName}" in "${lang}" must map to at least one non-empty TextMate scope`,
        );
      }
    }

    const builtinTypes = new Set(['comment', 'string', 'number', 'operator']);
    const expectedCustomTypes = expectedNames.filter((name) => !builtinTypes.has(name));
    const declaredTypes = (pkg.contributes?.semanticTokenTypes ?? []).map((entry) => entry.id);
    assert.deepEqual(declaredTypes, expectedCustomTypes, 'semanticTokenTypes must declare every custom token type');
  });

  it('contributes zhang and beancount languages, grammars, and restart command', () => {
    const languages = new Map((pkg.contributes?.languages ?? []).map((l) => [l.id, l]));
    assert.deepEqual(languages.get('zhang')?.extensions, ['.zhang']);
    assert.deepEqual(languages.get('beancount')?.extensions, ['.bean', '.beancount', '.bc']);

    for (const lang of ['zhang', 'beancount']) {
      const confPath = languages.get(lang)?.configuration;
      assert.equal(confPath, './language-configuration.json');
      assert.ok(existsSync(resolve(extensionRoot, confPath)), `Missing ${confPath}`);
    }

    const grammars = new Map((pkg.contributes?.grammars ?? []).map((g) => [g.language, g]));
    for (const lang of ['zhang', 'beancount']) {
      const grammar = grammars.get(lang);
      assert.ok(grammar, `Missing grammar for ${lang}`);
      assert.equal(grammar.scopeName, 'source.zhang');
      assert.ok(existsSync(resolve(extensionRoot, grammar.path)), `Missing grammar file ${grammar.path}`);
    }

    const commands = pkg.contributes?.commands ?? [];
    assert.ok(
      commands.some((cmd) => cmd.command === configMod.RESTART_COMMAND_ID),
      `Missing command ${configMod.RESTART_COMMAND_ID}`,
    );
  });

  it('declares complete configuration schema matching src/config.ts defaults and bounds', () => {
    const props = pkg.contributes?.configuration?.properties;
    assert.ok(props, 'Missing contributes.configuration.properties');

    assert.equal(props['zhang.lsp.path']?.type, 'string');
    assert.equal(props['zhang.lsp.path']?.default, configMod.DEFAULT_LSP_PATH);

    assert.equal(props['zhang.lsp.entryFile']?.type, 'string');
    assert.equal(props['zhang.lsp.entryFile']?.default, '');
    assert.equal(props['zhang.lsp.entryFile']?.scope, 'window');

    assert.equal(props['zhang.lsp.args']?.type, 'array');
    assert.equal(props['zhang.lsp.args']?.items?.type, 'string');
    assert.deepEqual(props['zhang.lsp.args']?.default, []);

    assert.equal(props['zhang.format.amountColumn']?.type, 'integer');
    assert.equal(props['zhang.format.amountColumn']?.default, configMod.DEFAULT_AMOUNT_COLUMN);
    assert.equal(props['zhang.format.amountColumn']?.minimum, configMod.MIN_AMOUNT_COLUMN);
    assert.equal(props['zhang.format.amountColumn']?.maximum, configMod.MAX_AMOUNT_COLUMN);
    assert.equal(props['zhang.format.amountColumn']?.scope, 'window');

    assert.equal(props['zhang.lsp.plugins']?.type, 'string');
    assert.deepEqual(props['zhang.lsp.plugins']?.enum, [...configMod.VALID_PLUGIN_MODES]);
    assert.equal(props['zhang.lsp.plugins']?.default, configMod.DEFAULT_PLUGIN_MODE);

    assert.equal(pkg.contributes?.configurationDefaults?.['[zhang]']?.['editor.semanticHighlighting.enabled'], true);
    assert.equal(pkg.contributes?.configurationDefaults?.['[beancount]']?.['editor.semanticHighlighting.enabled'], true);
  });

  it('configures .vscodeignore to package only runtime files', () => {
    const ignoreText = readFileSync(resolve(extensionRoot, '.vscodeignore'), 'utf8');
    const lines = ignoreText
      .split(/\r?\n/)
      .map((line) => line.trim())
      .filter((line) => line.length > 0 && !line.startsWith('#'));

    assert.equal(lines[0], '**', '.vscodeignore should deny-by-default with **');
    for (const required of ['!dist/extension.js', '!package.json', '!README.md', '!language-configuration.json', '!syntaxes/*.tmLanguage.json']) {
      assert.ok(lines.includes(required), `.vscodeignore must explicitly include ${required}`);
    }
    assert.ok(!lines.some((line) => line.includes('node_modules') && line.startsWith('!')));
    assert.ok(!lines.some((line) => line.includes('src') && line.startsWith('!')));
  });
});
