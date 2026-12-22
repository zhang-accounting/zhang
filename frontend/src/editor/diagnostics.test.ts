import { ChangeSet } from '@codemirror/state';
import assert from 'node:assert/strict';
import { test } from 'node:test';
import type { LedgerError } from '../utils/ledger-errors.ts';
import {
  docFromText,
  filterServerErrorsForFile,
  mapDiagnosticsThroughChanges,
  mapServerErrorsToDiagnostics,
  mapWasmDiagnostics,
  mergeDiagnostics,
  normalizeLedgerFilePath,
  normalizeLf,
  restoreMissingServerDiagnostics,
  shouldRestoreServerDiagnosticsOnClean,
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
      span: { start: 999, end: 1050, content: '2026-04-02 * "午饭"\n  Expenses:餐饮 50 CNY', filename: 'main.zhang', line: 2, column: 1 },
    },
  ];

  const mappedServer = mapServerErrorsToDiagnostics(serverErrors, text, (e) => `Ledger: ${e.error_type}`, 'Ledger');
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

test('mapDiagnosticsThroughChanges drops deleted server error transaction instead of marking the next transaction', () => {
  const metroBlock = '2026-04-11 * "Metro" "Unbalanced"\n  Expenses:Transit 100.00 CNY\n  Assets:Bank -80.00 CNY\n';
  const nextBlock = '2026-04-14 * "Bookstore" "Valid"\n  Expenses:Books 50.00 CNY\n  Assets:Bank -50.00 CNY\n';
  const text = `; header\n${metroBlock}\n${nextBlock}`;

  const serverErrors: LedgerError[] = [
    {
      id: 'err-metro',
      error_type: 'UnbalancedTransaction',
      metas: {},
      span: { start: 0, end: 0, content: metroBlock.trimEnd(), filename: 'data/2026/04.zhang', line: 2, column: 1 },
    },
  ];

  const initial = mapServerErrorsToDiagnostics(serverErrors, text, (e) => e.error_type, 'Ledger');
  assert.equal(initial.length, 1);
  assert.equal(text.slice(initial[0].from, initial[0].to), '2026-04-11 * "Metro" "Unbalanced"');

  // Delete the entire Metro transaction block.
  const delFrom = text.indexOf(metroBlock);
  const delTo = delFrom + metroBlock.length;
  const changes = ChangeSet.of({ from: delFrom, to: delTo, insert: '' }, text.length);

  const afterDelete = mapDiagnosticsThroughChanges(initial, changes, true);
  assert.equal(afterDelete.dropped, true);
  assert.equal(afterDelete.items.length, 0, 'deleted errored transaction must not jump onto the next transaction');
});

test('mapDiagnosticsThroughChanges keeps server diagnostics accurate on 600+ line files edited at both top and bottom', () => {
  const lines: string[] = [];
  for (let i = 1; i <= 620; i++) {
    if (i === 41) {
      lines.push('2026-04-11 * "Metro" "Unbalanced"');
    } else {
      lines.push(`; filler line ${i}`);
    }
  }
  const text = `${lines.join('\n')}\n`;

  const serverErrors: LedgerError[] = [
    {
      id: 'err-41',
      error_type: 'UnbalancedTransaction',
      metas: {},
      span: { start: 0, end: 0, content: '2026-04-11 * "Metro" "Unbalanced"', filename: 'big.zhang', line: 41, column: 1 },
    },
  ];

  const initial = mapServerErrorsToDiagnostics(serverErrors, text, (e) => e.error_type, 'Ledger');
  assert.equal(initial.length, 1);
  assert.equal(text.slice(initial[0].from, initial[0].to), '2026-04-11 * "Metro" "Unbalanced"');

  // Simultaneously insert 3 lines at the very top and append 3 lines at the very bottom of a 620-line file.
  const topInsert = '; top 1\n; top 2\n; top 3\n';
  const bottomInsert = '; tail 1\n; tail 2\n; tail 3\n';
  const changes = ChangeSet.of(
    [
      { from: 0, to: 0, insert: topInsert },
      { from: text.length, to: text.length, insert: bottomInsert },
    ],
    text.length,
  );
  const updatedText = `${topInsert}${text}${bottomInsert}`;
  const mapped = mapDiagnosticsThroughChanges(initial, changes, true);
  assert.equal(mapped.dropped, false);
  assert.equal(mapped.items.length, 1);
  assert.equal(updatedText.slice(mapped.items[0].from, mapped.items[0].to), '2026-04-11 * "Metro" "Unbalanced"');
});

test('mapServerErrorsToDiagnostics handles stale line numbers after a failed server reload without misattributing', () => {
  const metroSource = '2026-04-11 * "Metro" "Unbalanced"\n  Expenses:Transit 100.00 CNY\n  Assets:Bank -80.00 CNY';
  const staleError: LedgerError = {
    id: 'err-metro',
    error_type: 'UnbalancedTransaction',
    metas: {},
    span: { start: 0, end: 0, content: metroSource, filename: 'data/2026/04.zhang', line: 2, column: 1 },
  };

  // Case A: User inserted lines above Metro and introduced a syntax error, so server reload failed and still reports line 2.
  const shiftedDoc = [
    '; header',
    '2026-04-01 * "Acme" "Salary"',
    '  Assets:Bank 100.00 CNY',
    '  Income:Salary -100.00 CNY',
    '',
    metroSource,
    '2026-04-15 open ???',
  ].join('\n');

  const relocated = mapServerErrorsToDiagnostics([staleError], shiftedDoc, (e) => e.error_type, 'Ledger', false);
  assert.equal(relocated.length, 1);
  assert.equal(shiftedDoc.slice(relocated[0].from, relocated[0].to), '2026-04-11 * "Metro" "Unbalanced"');

  // Case B: User deleted Metro and introduced a syntax error, so reload failed and server still returns stale error at line 2.
  const deletedDoc = ['; header', '2026-04-01 * "Acme" "Salary"', '  Assets:Bank 100.00 CNY', '2026-04-15 open ???'].join('\n');
  const omitted = mapServerErrorsToDiagnostics([staleError], deletedDoc, (e) => e.error_type, 'Ledger', false);
  assert.equal(omitted.length, 0, 'stale error whose source is gone must not be placed on Acme');

  // Case C: Error without source text during failed reload is omitted when allowUnverifiedLine=false.
  const noSourceError: LedgerError = {
    id: 'err-nosrc',
    error_type: 'UnbalancedTransaction',
    metas: {},
    span: { start: 0, end: 0, content: '', filename: 'data/2026/04.zhang', line: 2, column: 1 },
  };
  assert.equal(mapServerErrorsToDiagnostics([noSourceError], deletedDoc, (e) => e.error_type, 'Ledger', false).length, 0);
});

test('shouldRestoreServerDiagnosticsOnClean triggers only when returning to the same saved snapshot', () => {
  const saved = '2026-04-11 * "Metro"\n  Expenses:Transit 100 CNY\n';

  // Initial load: clean -> clean, saved changed from null.
  assert.equal(shouldRestoreServerDiagnosticsOnClean(false, false, null, saved), false);
  // First keystroke: clean -> dirty (must not fire during typing).
  assert.equal(shouldRestoreServerDiagnosticsOnClean(false, true, saved, saved), false);
  // Subsequent keystrokes: dirty -> dirty.
  assert.equal(shouldRestoreServerDiagnosticsOnClean(true, true, saved, saved), false);
  // Save completed: dirty -> clean, but `saved` changed to the newly written file.
  assert.equal(shouldRestoreServerDiagnosticsOnClean(true, false, saved, `${saved}; edited\n`), false);
  // Undo or Discard back to the exact saved snapshot: dirty -> clean with identical `saved`.
  assert.equal(shouldRestoreServerDiagnosticsOnClean(true, false, saved, saved), true);
});

test('deleting an errored transaction and restoring the saved snapshot restores its server diagnostic', () => {
  const metroBlock = '2026-04-11 * "Metro" "Unbalanced"\n  Expenses:Transit 100.00 CNY\n  Assets:Bank -80.00 CNY\n';
  const saved = `; header\n${metroBlock}\n2026-04-14 * "Bookstore"\n  Expenses:Books 50.00 CNY\n  Assets:Bank -50.00 CNY\n`;
  const serverErrors: LedgerError[] = [
    {
      id: 'err-metro',
      error_type: 'UnbalancedTransaction',
      metas: {},
      span: { start: 0, end: 0, content: metroBlock.trimEnd(), filename: 'data/2026/04.zhang', line: 2, column: 1 },
    },
  ];

  const initial = mapServerErrorsToDiagnostics(serverErrors, saved, (e) => e.error_type, 'Ledger');
  assert.equal(initial.length, 1);

  const delFrom = saved.indexOf(metroBlock);
  const delTo = delFrom + metroBlock.length;
  const deleteChanges = ChangeSet.of({ from: delFrom, to: delTo, insert: '' }, saved.length);
  const afterDelete = mapDiagnosticsThroughChanges(initial, deleteChanges, true);
  assert.equal(afterDelete.dropped, true);
  assert.equal(afterDelete.items.length, 0);

  // Returning to the saved snapshot (via Undo or Discard) triggers a clean re-map of server errors.
  assert.equal(shouldRestoreServerDiagnosticsOnClean(true, false, saved, saved), true);
  const restored = mapServerErrorsToDiagnostics(serverErrors, saved, (e) => e.error_type, 'Ledger');
  assert.equal(restored.length, 1);
  assert.equal(saved.slice(restored[0].from, restored[0].to), '2026-04-11 * "Metro" "Unbalanced"');
});

test('deleting an errored transaction does not misattribute its warning onto a sibling transaction with an identical header line', () => {
  const unbalancedMetro = '2026-04-11 * "Metro" "Commute"\n  Expenses:Transit 100.00 CNY\n  Assets:Bank -80.00 CNY';
  const validMetro = '2026-04-11 * "Metro" "Commute"\n  Expenses:Transit 50.00 CNY\n  Assets:Bank -50.00 CNY';

  const staleError: LedgerError = {
    id: 'err-metro-1',
    error_type: 'UnbalancedTransaction',
    metas: {},
    span: { start: 0, end: 0, content: unbalancedMetro, filename: 'main.zhang', line: 2, column: 1 },
  };

  // Flow B: user deleted the unbalanced Metro, left an unfinished syntax line, and saved (reload failed).
  // The valid Metro shifted onto line 2 with the exact same header line.
  const docAfterFailedReload = `; header\n${validMetro}\n\n2026-04-15 open ???\n`;
  assert.equal(
    mapServerErrorsToDiagnostics([staleError], docAfterFailedReload, (e) => e.error_type, 'Ledger', false).length,
    0,
    'failed reload must not mark valid sibling transaction sharing the same header line',
  );

  // Flow C: user deleted the unbalanced Metro (unsaved) and an external reload refreshed errors.
  const docAfterDirtyDelete = `; header\n${validMetro}\n`;
  assert.equal(
    mapServerErrorsToDiagnostics([staleError], docAfterDirtyDelete, (e) => e.error_type, 'Ledger', true).length,
    0,
    'external reload while dirty must not mark valid sibling transaction sharing the same header line',
  );

  // Control: editing a posting of the unbalanced transaction (without deleting it) keeps the mapped diagnostic in place.
  const originalDoc = `; header\n${unbalancedMetro}\n\n${validMetro}\n`;
  const initial = mapServerErrorsToDiagnostics([staleError], originalDoc, (e) => e.error_type, 'Ledger');
  assert.equal(initial.length, 1);
  const amountPos = originalDoc.indexOf('100.00');
  const postingEdit = ChangeSet.of({ from: amountPos, to: amountPos + 6, insert: '95.00' }, originalDoc.length);
  const afterPostingEdit = mapDiagnosticsThroughChanges(initial, postingEdit, true);
  assert.equal(afterPostingEdit.dropped, false);
  assert.equal(afterPostingEdit.items.length, 1);
});

test('restoreMissingServerDiagnostics restores a deleted error after Undo even when other unsaved edits remain', () => {
  const metroBlock = '2026-04-11 * "Metro" "Commute"\n  Expenses:Transit 100.00 CNY\n  Assets:Bank -80.00 CNY';
  const validTwin = '2026-04-11 * "Metro" "Commute"\n  Expenses:Transit 50.00 CNY\n  Assets:Bank -50.00 CNY';
  const otherErrorLine = '2026-04-01 open Assets:Duplicate CNY';
  const errors: LedgerError[] = [
    {
      id: 'err-metro',
      error_type: 'UnbalancedTransaction',
      metas: {},
      span: { start: 0, end: 0, content: metroBlock, filename: 'main.zhang', line: 3, column: 1 },
    },
  ];

  // User added an unsaved comment at line 1, deleted Metro, then pressed Undo (so file is still dirty and Metro shifted to line 4).
  const dirtyDocAfterUndo = `; unsaved edit\n${otherErrorLine}\n\n${metroBlock}\n\n${validTwin}\n`;
  const existingOtherDiag = {
    from: dirtyDocAfterUndo.indexOf(otherErrorLine),
    to: dirtyDocAfterUndo.indexOf(otherErrorLine) + otherErrorLine.length,
    severity: 'warning' as const,
    source: 'Ledger',
    message: 'AccountAlreadyOpen',
    markClass: 'cm-zhang-diag-ledger',
  };

  const restored = restoreMissingServerDiagnostics([existingOtherDiag], errors, dirtyDocAfterUndo, (e) => e.error_type, 'Ledger');
  assert.ok(restored, 'deleted server diagnostic must be restored after Undo on a dirty buffer');
  assert.equal(restored.length, 2, 'existing diagnostics must be preserved alongside the restored diagnostic');
  assert.equal(dirtyDocAfterUndo.slice(restored[1].from, restored[1].to), '2026-04-11 * "Metro" "Commute"');

  // Calling again once restored returns null (no redundant dispatch).
  assert.equal(
    restoreMissingServerDiagnostics(restored, errors, dirtyDocAfterUndo, (e) => e.error_type, 'Ledger'),
    null,
  );

  // If Metro is still deleted and only the valid twin remains, Undo of an unrelated edit must not falsely mark the twin.
  const dirtyDocTwinOnly = `; unsaved edit\n${otherErrorLine}\n\n${validTwin}\n`;
  assert.equal(
    restoreMissingServerDiagnostics([existingOtherDiag], errors, dirtyDocTwinOnly, (e) => e.error_type, 'Ledger'),
    null,
  );
});

test('mapServerErrorsToDiagnostics matches and relocates multi-line directives cleanly on CRLF files', () => {
  const metroCrlf = '2026-04-11 * "Metro" "Commute"\r\n  Expenses:Transit 100.00 CNY\r\n  Assets:Bank -80.00 CNY';
  const crlfDoc = `; header\r\n${metroCrlf}\r\n`;
  const serverErrors: LedgerError[] = [
    {
      id: 'err-crlf',
      error_type: 'UnbalancedTransaction',
      metas: {},
      span: { start: 0, end: 0, content: metroCrlf, filename: 'main.zhang', line: 2, column: 1 },
    },
  ];

  // Match at reported line in CRLF text (no trailing \r included in range).
  const direct = mapServerErrorsToDiagnostics(serverErrors, crlfDoc, (e) => e.error_type, 'Ledger');
  assert.equal(direct.length, 1);
  assert.equal(crlfDoc.slice(direct[0].from, direct[0].to), '2026-04-11 * "Metro" "Commute"');

  // Relocate in shifted CRLF text with exact UTF-16 offsets (no \r shift drift).
  const shiftedCrlfDoc = `; added 1\r\n; added 2\r\n; header\r\n${metroCrlf}\r\n`;
  const relocated = mapServerErrorsToDiagnostics(serverErrors, shiftedCrlfDoc, (e) => e.error_type, 'Ledger', false);
  assert.equal(relocated.length, 1);
  assert.equal(shiftedCrlfDoc.slice(relocated[0].from, relocated[0].to), '2026-04-11 * "Metro" "Commute"');

  // LF-normalized editor buffer matches CRLF server span cleanly.
  const lfDoc = normalizeLf(crlfDoc);
  const inLf = mapServerErrorsToDiagnostics(serverErrors, lfDoc, (e) => e.error_type, 'Ledger');
  assert.equal(inLf.length, 1);
  assert.equal(lfDoc.slice(inLf[0].from, inLf[0].to), '2026-04-11 * "Metro" "Commute"');
});

test('full directive matching rejects valid transactions that extend an errored prefix with extra postings or trailing tokens', () => {
  const incompleteMetro = '2026-04-11 * "Metro" "Commute"\n  Expenses:Transit 100.00 CNY';
  const completedMetro = `${incompleteMetro}\n  Assets:Bank -100.00 CNY`;
  const completedWithComment = `${incompleteMetro}\n  ; balancing leg\n  Assets:Bank -100.00 CNY`;
  const errIncomplete: LedgerError = {
    id: 'err-inc',
    error_type: 'UnbalancedTransaction',
    metas: {},
    span: { start: 0, end: 0, content: incompleteMetro, filename: 'main.zhang', line: 2, column: 1 },
  };

  // Same line or 28 lines away: extra indented posting means this is a different (completed) transaction.
  assert.equal(mapServerErrorsToDiagnostics([errIncomplete], `; header\n${completedMetro}\n`, (e) => e.error_type, 'Ledger', false).length, 0);
  const filler = Array.from({ length: 28 }, (_, i) => `; filler ${i}`).join('\n');
  assert.equal(mapServerErrorsToDiagnostics([errIncomplete], `${filler}\n${completedMetro}\n`, (e) => e.error_type, 'Ledger', false).length, 0);
  assert.equal(mapServerErrorsToDiagnostics([errIncomplete], `; header\n${completedWithComment}\n`, (e) => e.error_type, 'Ledger', false).length, 0);

  // Extra price syntax on last line (`@ 7.00 CNY`) must not match the shorter errored posting.
  const withoutPrice = '2026-04-11 * "FX"\n  Expenses:Travel 10.00 USD\n  Assets:Bank -70.00 CNY';
  const withPrice = '2026-04-11 * "FX"\n  Expenses:Travel 10.00 USD\n  Assets:Bank -70.00 CNY @ 7.00 CNY';
  const errFx: LedgerError = {
    id: 'err-fx',
    error_type: 'UnbalancedTransaction',
    metas: {},
    span: { start: 0, end: 0, content: withoutPrice, filename: 'main.zhang', line: 1, column: 1 },
  };
  assert.equal(mapServerErrorsToDiagnostics([errFx], `${withPrice}\n`, (e) => e.error_type, 'Ledger', false).length, 0);

  // `balance ...` must not match `balance ... with pad ...`.
  const balanceOnly = '2026-04-11 balance Assets:Bank 100.00 CNY';
  const balanceWithPad = '2026-04-11 balance Assets:Bank 100.00 CNY with pad Equity:Open';
  const errBal: LedgerError = {
    id: 'err-bal',
    error_type: 'BalanceCheckError',
    metas: {},
    span: { start: 0, end: 0, content: balanceOnly, filename: 'main.zhang', line: 1, column: 1 },
  };
  assert.equal(mapServerErrorsToDiagnostics([errBal], `${balanceWithPad}\n`, (e) => e.error_type, 'Ledger', false).length, 0);

  // Controls: trailing inline comments, whitespace, EOF without newline, and adjacent top-level directive still match.
  assert.equal(mapServerErrorsToDiagnostics([errIncomplete], `; header\n${incompleteMetro} ; inline note`, (e) => e.error_type, 'Ledger', false).length, 1);
  assert.equal(mapServerErrorsToDiagnostics([errIncomplete], `; header\n${incompleteMetro} // slash note\n`, (e) => e.error_type, 'Ledger', false).length, 1);
  assert.equal(
    mapServerErrorsToDiagnostics(
      [errIncomplete],
      `; header\n${incompleteMetro}\n  ; trailing comment\n\n2026-04-12 open Assets:Cash\n`,
      (e) => e.error_type,
      'Ledger',
      false,
    ).length,
    1,
  );
  assert.equal(
    mapServerErrorsToDiagnostics([errIncomplete], `; header\n${incompleteMetro}\n2026-04-12 open Assets:Cash\n`, (e) => e.error_type, 'Ledger', false).length,
    1,
  );
});

test('restoreMissingServerDiagnostics deduplicates by server error identity when editing a header and pressing Undo repeatedly', () => {
  const metroBlock = '2026-04-11 * "Metro" "Commute"\n  Expenses:Transit 100.00 CNY\n  Assets:Bank -80.00 CNY';
  const doc = `; unsaved edit\n${metroBlock}\n`;
  const errors: LedgerError[] = [
    {
      id: 'err-metro-uuid',
      error_type: 'UnbalancedTransaction',
      metas: {},
      span: { start: 0, end: 0, content: metroBlock, filename: 'main.zhang', line: 2, column: 1 },
    },
  ];

  let active = mapServerErrorsToDiagnostics(errors, doc, (e) => e.error_type, 'Ledger');
  assert.equal(active.length, 1);
  const fullFrom = active[0].from;
  const fullTo = active[0].to;

  // Simulate 3 rounds of Backspace at the end of the header line followed by Undo on a dirty buffer.
  for (let round = 0; round < 3; round++) {
    const deleteLastChar = ChangeSet.of({ from: fullTo - 1, to: fullTo, insert: '' }, doc.length);
    active = mapDiagnosticsThroughChanges(active, deleteLastChar, true).items;
    assert.equal(active.length, 1);
    assert.equal(active[0].to, fullTo - 1, 'deletion shortens the CM6 diagnostic range by 1');

    const undoInsert = ChangeSet.of({ from: fullTo - 1, to: fullTo - 1, insert: '"' }, doc.length - 1);
    active = mapDiagnosticsThroughChanges(active, undoInsert, true).items;
    // After CM6 maps `to` with bias -1, `to` stays shortened until reconciliation restores the full range.
    const reconciled = restoreMissingServerDiagnostics(active, errors, doc, (e) => e.error_type, 'Ledger');
    assert.ok(reconciled, `round ${round + 1}: shortened range must be updated in place`);
    assert.equal(reconciled.length, 1, `round ${round + 1}: must never accumulate duplicate diagnostics`);
    assert.equal(reconciled[0].from, fullFrom);
    assert.equal(reconciled[0].to, fullTo);
    active = reconciled;
  }
});

test('dialect comment prefixes (# and beancount *) preserve errors without misclassifying flagged postings', () => {
  const balanceLine = '2026-02-02 balance Assets:Cash 999.00 CNY';
  const errBal: LedgerError = {
    id: 'err-bal-comment',
    error_type: 'AccountBalanceCheckError',
    metas: {},
    span: { start: 0, end: 0, content: balanceLine, filename: 'main.zhang', line: 1, column: 1 },
  };

  // Indented `#` comment after balance/note/close/pad must keep the error in both dialects.
  assert.equal(mapServerErrorsToDiagnostics([errBal], `${balanceLine}\n  # c\n`, (e) => e.error_type, 'Ledger', true, 'zhang').length, 1);
  assert.equal(mapServerErrorsToDiagnostics([errBal], `${balanceLine}\n  # c\n`, (e) => e.error_type, 'Ledger', true, 'beancount').length, 1);

  // Indented `*` comment in beancount keeps the error; trailing `#` and beancount `*` inline comments also match.
  assert.equal(mapServerErrorsToDiagnostics([errBal], `${balanceLine}\n  * c\n`, (e) => e.error_type, 'Ledger', true, 'beancount').length, 1);
  assert.equal(mapServerErrorsToDiagnostics([errBal], `${balanceLine} # inline\n`, (e) => e.error_type, 'Ledger', true, 'zhang').length, 1);
  assert.equal(mapServerErrorsToDiagnostics([errBal], `${balanceLine} * inline\n`, (e) => e.error_type, 'Ledger', true, 'beancount').length, 1);

  // Non-transaction directives (e.g. balance/note/close/pad) cannot have postings, so indented `#`/`*`
  // comments whose body starts with an account name must still be treated as comments in beancount.
  assert.equal(
    mapServerErrorsToDiagnostics([errBal], `${balanceLine}\n  # Assets:Cash recounted by hand\n`, (e) => e.error_type, 'Ledger', true, 'beancount').length,
    1,
  );
  assert.equal(
    mapServerErrorsToDiagnostics([errBal], `${balanceLine}\n  * Assets:Cash recounted by hand\n`, (e) => e.error_type, 'Ledger', true, 'beancount').length,
    1,
  );

  // Guard: indented `# Assets:...` (beancount posting flag) and `* Assets:...` (both dialects) are real postings, not comments.
  const incompleteMetro = '2026-04-11 * "Metro" "Commute"\n  Expenses:Transit 100.00 CNY';
  const errIncomplete: LedgerError = {
    id: 'err-inc-flag',
    error_type: 'UnbalancedTransaction',
    metas: {},
    span: { start: 0, end: 0, content: incompleteMetro, filename: 'main.bean', line: 1, column: 1 },
  };
  assert.equal(
    mapServerErrorsToDiagnostics([errIncomplete], `${incompleteMetro}\n  # Assets:Bank -100.00 CNY\n`, (e) => e.error_type, 'Ledger', false, 'beancount')
      .length,
    0,
    'beancount #-flagged posting must be treated as a continuation body, not a comment',
  );
  assert.equal(
    mapServerErrorsToDiagnostics([errIncomplete], `${incompleteMetro}\n  * Assets:Bank -100.00 CNY\n`, (e) => e.error_type, 'Ledger', false, 'beancount')
      .length,
    0,
    'beancount *-flagged posting must be treated as a continuation body, not a comment',
  );
  assert.equal(
    mapServerErrorsToDiagnostics([errIncomplete], `${incompleteMetro}\n  * Assets:Bank -100.00 CNY\n`, (e) => e.error_type, 'Ledger', false, 'zhang').length,
    0,
    'zhang *-flagged posting must be treated as a continuation body, not a comment',
  );
  // Indented `#` comment followed by an actual balancing posting still rejects the completed transaction.
  assert.equal(
    mapServerErrorsToDiagnostics([errIncomplete], `${incompleteMetro}\n  # comment\n  Assets:Bank -100.00 CNY\n`, (e) => e.error_type, 'Ledger', false, 'zhang')
      .length,
    0,
  );
});
