import assert from 'node:assert/strict';
import { test } from 'node:test';
import { applyTextChanges, computeLineDiffChanges, selectionLineRange } from './line-diff.ts';

test('identical documents produce zero changes', () => {
  const doc = '2026-04-12 * "Coffee"\n  Expenses:Food   35.00 CNY\n';
  assert.deepEqual(computeLineDiffChanges(doc, doc), []);
});

test('formatting whitespace edits only the spacing span on changed lines', () => {
  const before = [
    '; header comment',
    '2026-04-12 09:30 * "星巴克" "拿铁 😀"',
    '  Expenses:餐饮:咖啡   35.00 CNY',
    '  Assets:招商银行   -35.00 CNY ; lunch',
    '',
  ].join('\n');

  const after = [
    '; header comment',
    '2026-04-12 09:30 * "星巴克" "拿铁 😀"',
    '  Expenses:餐饮:咖啡                              35.00 CNY',
    '  Assets:招商银行                                -35.00 CNY ; lunch',
    '',
  ].join('\n');

  const changes = computeLineDiffChanges(before, after);
  assert.equal(changes.length, 2, 'only the two posting lines change');
  assert.equal(applyTextChanges(before, changes), after);
  // Each edit inserts only spaces rather than replacing the account name or amount.
  for (const change of changes) {
    assert.match(change.insert, /^ +$/);
  }
});

test('multi-hunk line additions and deletions round-trip accurately', () => {
  const before = ['line 1', 'line 2 old', 'line 3', 'line 4', 'line 5 old', 'line 6'].join('\n');
  const after = ['line 1', 'line 2 new', 'line 2.5 inserted', 'line 3', 'line 4', 'line 6'].join('\n');

  const changes = computeLineDiffChanges(before, after);
  assert.equal(applyTextChanges(before, changes), after);
  // Unchanged middle lines ("line 3\nline 4\n") must not be replaced.
  assert.equal(changes.length, 2);
});

test('selectionLineRange maps non-empty selections and excludes trailing column-0 line', () => {
  // 'line1\nline2\nline3\n' starts at offsets 0, 6, 12, 18
  const lineStarts = [0, 6, 12, 18];
  const doc = {
    lineAt(pos: number) {
      let line = 1;
      for (let i = 1; i < lineStarts.length; i++) {
        if (pos >= lineStarts[i]) line = i + 1;
      }
      return { number: line, from: lineStarts[line - 1] };
    },
  };

  assert.equal(selectionLineRange(doc, 3, 3), null);
  assert.deepEqual(selectionLineRange(doc, 0, 5), { startLine: 1, endLine: 1 });
  // Selecting "line1\n" ends at offset 6 (column 0 of line 2): should format only line 1.
  assert.deepEqual(selectionLineRange(doc, 0, 6), { startLine: 1, endLine: 1 });
  // Selecting into line 2 includes both line 1 and line 2.
  assert.deepEqual(selectionLineRange(doc, 2, 8), { startLine: 1, endLine: 2 });
  // Reversed selection handles [to, from] cleanly.
  assert.deepEqual(selectionLineRange(doc, 14, 7), { startLine: 2, endLine: 3 });
});
