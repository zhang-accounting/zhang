import assert from 'node:assert/strict';
import { test } from 'node:test';
import type { LedgerError } from '../utils/ledger-errors.ts';
import {
  docFromText,
  filterServerErrorsForFile,
  mapServerErrorsAcrossEdits,
  mapServerErrorsToDiagnostics,
  mapWasmDiagnostics,
  mergeDiagnostics,
  normalizeLedgerFilePath,
} from './diagnostics.ts';

test('filterServerErrorsForFile matches normalized paths and skips other files', () => {
  assert.equal(normalizeLedgerFilePath('./data\\2026\\04.zhang'), 'data/2026/04.zhang');

  const errors: LedgerError[] = [
    { id: '1', error_type: 'UnbalancedTransaction', metas: {}, span: { start: 0, end: 10, content: '', filename: 'data/2026/04.zhang', line: 5, column: 1 } },
    { id: '2', error_type: 'AccountDoesNotExist', metas: {}, span: { start: 0, end: 10, content: '', filename: './data/2026/04.zhang', line: 9, column: 3 } },
    { id: '3', error_type: 'AccountClosed', metas: {}, span: { start: 0, end: 10, content: '', filename: 'data/2026/03.zhang', line: 2, column: 1 } },
    { id: '4', error_type: 'PluginError', metas: {}, span: null },
  ];

  const matched = filterServerErrorsForFile(errors, 'data/2026/04.zhang');
  assert.deepEqual(
    matched.map((e) => e.id),
    ['1', '2'],
  );
});

test('mapWasmDiagnostics clamps UTF-16 ranges and expands empty spans', () => {
  const doc = docFromText('2026-04-12 bad\n');
  const diags = mapWasmDiagnostics(
    [
      { start: 11, end: 14, line: 1, column: 12, severity: 'error', message: 'unexpected token' },
      { start: 999, end: 999, line: 1, column: 999, severity: 'warning', message: 'eof' },
      { start: 0, end: 0, line: 1, column: 1, severity: 'error', message: 'zero width' },
    ],
    doc,
    'Syntax',
  );

  assert.equal(diags[0].from, 11);
  assert.equal(diags[0].to, 14);
  assert.equal(diags[0].source, 'Syntax');
  assert.equal(diags[0].markClass, 'cm-zhang-diag-syntax');

  assert.equal(diags[1].from, doc.length);
  assert.equal(diags[1].to, doc.length);

  assert.equal(diags[2].from, 0);
  assert.equal(diags[2].to, 1);
});

test('mapServerErrorsToDiagnostics and mergeDiagnostics keep syntax and ledger errors distinct', () => {
  const text = ['2026-04-01 open Assets:招商银行 CNY', '2026-04-02 * "午饭"', '  Expenses:餐饮 50 CNY', '2026-04-03 ???'].join('\n');
  const doc = docFromText(text);

  const serverErrors: LedgerError[] = [
    {
      id: 'srv-1',
      error_type: 'UnbalancedTransaction',
      metas: {},
      span: { start: 999, end: 1050, content: '', filename: 'main.zhang', line: 2, column: 1 },
    },
  ];

  const mappedServer = mapServerErrorsToDiagnostics(serverErrors, doc, (e) => `Ledger: ${e.error_type}`, 'Ledger');
  assert.equal(mappedServer.length, 1);
  assert.equal(mappedServer[0].from, doc.line(2).from);
  assert.equal(mappedServer[0].to, doc.line(2).to);
  assert.equal(mappedServer[0].severity, 'warning');
  assert.equal(mappedServer[0].source, 'Ledger');
  assert.equal(mappedServer[0].markClass, 'cm-zhang-diag-ledger');

  const mappedSyntax = mapWasmDiagnostics(
    [{ start: doc.line(4).from, end: doc.line(4).to, line: 4, column: 1, severity: 'error', message: 'syntax error' }],
    doc,
    'Syntax',
  );

  const merged = mergeDiagnostics(mappedSyntax, mappedServer);
  assert.equal(merged.length, 2);
  assert.equal(merged[0].source, 'Ledger');
  assert.equal(merged[1].source, 'Syntax');
  assert.ok(merged[0].from < merged[1].from);
});

test('mapServerErrorsAcrossEdits keeps server diagnostics pinned to original directive after insertions and deletions above it', () => {
  const saved = [
    '; header',
    '2026-04-01 * "Acme" "Salary"',
    '  Assets:Bank 100.00 CNY',
    '  Income:Salary -100.00 CNY',
    '',
    '2026-04-11 * "Metro" "Unbalanced"',
    '  Expenses:Transit 100.00 CNY',
    '  Assets:Bank -80.00 CNY',
    '',
  ].join('\n');

  const serverErrors: LedgerError[] = [
    {
      id: 'err-metro',
      error_type: 'UnbalancedTransaction',
      metas: {},
      span: { start: 0, end: 0, content: '', filename: 'data/2026/04.zhang', line: 6, column: 1 },
    },
  ];

  // Insert 4 lines at the top: "Metro" moves from line 6 to line 10 while "Acme" moves onto line 6.
  const insertedAbove = ['; added 1', '; added 2', '; added 3', '; added 4', saved].join('\n');
  const afterInsert = mapServerErrorsAcrossEdits(serverErrors, saved, insertedAbove, (e) => e.error_type, 'Ledger');
  assert.equal(afterInsert.length, 1);
  assert.equal(insertedAbove.slice(afterInsert[0].from, afterInsert[0].to), '2026-04-11 * "Metro" "Unbalanced"');

  // Delete lines above: "Metro" moves from line 6 up to line 2.
  const deletedAbove = ['; header', '2026-04-11 * "Metro" "Unbalanced"', '  Expenses:Transit 100.00 CNY', '  Assets:Bank -80.00 CNY', ''].join('\n');
  const afterDelete = mapServerErrorsAcrossEdits(serverErrors, saved, deletedAbove, (e) => e.error_type, 'Ledger');
  assert.equal(afterDelete.length, 1);
  assert.equal(deletedAbove.slice(afterDelete[0].from, afterDelete[0].to), '2026-04-11 * "Metro" "Unbalanced"');

  // Edit below the error: original directive stays untouched.
  const editedBelow = `${saved}\n2026-04-15 open ???\n`;
  const afterBelow = mapServerErrorsAcrossEdits(serverErrors, saved, editedBelow, (e) => e.error_type, 'Ledger');
  assert.equal(afterBelow.length, 1);
  assert.equal(editedBelow.slice(afterBelow[0].from, afterBelow[0].to), '2026-04-11 * "Metro" "Unbalanced"');
});
