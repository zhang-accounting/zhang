import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { describe, it } from 'node:test';
import { extensionRoot } from './helpers.mjs';

function collectGrammarRegexes(node, path, out) {
  if (Array.isArray(node)) {
    node.forEach((item, index) => collectGrammarRegexes(item, `${path}[${index}]`, out));
    return;
  }
  if (!node || typeof node !== 'object') {
    return;
  }
  for (const field of ['match', 'begin', 'end', 'while']) {
    if (typeof node[field] === 'string') {
      out.push({ path: `${path}.${field}`, pattern: node[field] });
    }
  }
  for (const [key, value] of Object.entries(node)) {
    if (typeof value === 'object' && value !== null) {
      collectGrammarRegexes(value, `${path}.${key}`, out);
    }
  }
}

function collectIncludes(node, out) {
  if (Array.isArray(node)) {
    node.forEach((item) => collectIncludes(item, out));
    return;
  }
  if (!node || typeof node !== 'object') {
    return;
  }
  if (typeof node.include === 'string' && node.include.startsWith('#')) {
    out.push(node.include.slice(1));
  }
  for (const value of Object.values(node)) {
    if (typeof value === 'object' && value !== null) {
      collectIncludes(value, out);
    }
  }
}

describe('language-configuration.json and TextMate fallback grammar', () => {
  it('validates language-configuration.json structure and regexes', () => {
    const langConfig = JSON.parse(readFileSync(resolve(extensionRoot, 'language-configuration.json'), 'utf8'));

    assert.equal(langConfig.comments?.lineComment, ';');
    assert.ok(Array.isArray(langConfig.brackets) && langConfig.brackets.length >= 3);
    assert.ok(Array.isArray(langConfig.autoClosingPairs) && langConfig.autoClosingPairs.length >= 4);
    assert.ok(Array.isArray(langConfig.surroundingPairs) && langConfig.surroundingPairs.length >= 4);

    assert.doesNotThrow(() => new RegExp(langConfig.wordPattern));
    const indentRe = new RegExp(langConfig.indentationRules.increaseIndentPattern);
    assert.equal(indentRe.test('2026-01-01 * "Coffee"'), true);
    assert.equal(indentRe.test('2026-01-01 09:30 ! "Lunch"'), true);
    assert.equal(indentRe.test('2026-01-01 txn "Groceries"'), true);
    assert.equal(indentRe.test('2026-01-01 open Assets:Cash CNY'), false);
  });

  it('compiles every TextMate regex cleanly and resolves every #include', () => {
    const grammar = JSON.parse(readFileSync(resolve(extensionRoot, 'syntaxes/zhang.tmLanguage.json'), 'utf8'));

    assert.equal(grammar.scopeName, 'source.zhang');
    assert.ok(grammar.repository && typeof grammar.repository === 'object');

    const includes = [];
    collectIncludes(grammar, includes);
    assert.ok(includes.length > 0);
    for (const ref of includes) {
      assert.ok(Object.hasOwn(grammar.repository, ref), `Unresolved grammar include #${ref}`);
    }

    const regexes = [];
    collectGrammarRegexes(grammar, 'grammar', regexes);
    assert.ok(regexes.length >= 12, `Expected at least 12 grammar regexes, found ${regexes.length}`);

    for (const { path, pattern } of regexes) {
      assert.doesNotThrow(() => new RegExp(pattern), `Invalid regex at ${path}: ${pattern}`);
    }

    // Spot-check key fallback rules against representative Zhang and Beancount lines.
    const accountRe = new RegExp(grammar.repository.accounts.patterns[0].match);
    assert.equal(accountRe.test('  Assets:Bank:Checking  100.00 CNY'), true);
    assert.equal(accountRe.test('  Assets:银行:招商  100.00 CNY'), true);

    const directiveRe = new RegExp(grammar.repository.directives.patterns[0].match);
    for (const kw of ['open', 'balance', 'budget-add', 'budget-transfer', 'option', 'pushtag']) {
      assert.equal(directiveRe.test(`2026-01-01 ${kw} foo`), true, `Expected directive regex to match ${kw}`);
    }

    const tagRe = new RegExp(grammar.repository.tags.patterns[0].match);
    assert.equal(tagRe.test('2026-01-01 * "Trip" #tokyo-2026'), true);

    const linkRe = new RegExp(grammar.repository.links.patterns[0].match);
    assert.equal(linkRe.test('2026-01-01 * "Invoice" ^inv-42'), true);

    const dateRe = new RegExp(grammar.repository.dates.patterns[0].match);
    assert.equal(dateRe.test('2026-01-01 12:34:56 * "Timestamp"'), true);
  });
});
