import assert from 'node:assert/strict';
import { test } from 'node:test';
import { EditorState } from '@codemirror/state';
import {
  buildHoverDom,
  filterDocumentSymbols,
  findFoldRangeForLine,
  foldingRangesField,
  isDefinitionModifier,
  isExactCompletionMatch,
  mapFoldingRangesThroughChanges,
  resolveDefinitionTarget,
  resolveLiveSymbolLine,
  resolveOutlineKeyAction,
  setFoldingRangesEffect,
  shouldTriggerCompletion,
  toCodeMirrorCompletionResult,
} from './lsp.ts';
import type { WasmCompletionList, WasmDocumentSymbol, WasmFoldingRange } from './protocol.ts';

test('shouldTriggerCompletion guards IME composition and blank/indented whitespace while allowing explicit trigger', () => {
  const state = EditorState.create({
    doc: '2026-04-12 * "Coffee"\n  Assets:Bank\n  \n\n2026-04-12 open ',
  });

  // Never triggers while IME composition is active (even explicit).
  assert.equal(shouldTriggerCompletion(state.doc, 29, false, true), false);
  assert.equal(shouldTriggerCompletion(state.doc, 29, true, true), false);

  // Implicit typing after non-whitespace characters triggers completion.
  const bankLine = state.doc.line(2);
  assert.equal(shouldTriggerCompletion(state.doc, bankLine.from + 9, false, false), true); // after "Assets:"
  assert.equal(shouldTriggerCompletion(state.doc, bankLine.to, false, false), true); // after "Assets:Bank"

  // Implicit typing on empty line or indented whitespace does NOT pop up.
  const indentedBlank = state.doc.line(3);
  assert.equal(shouldTriggerCompletion(state.doc, indentedBlank.to, false, false), false);
  const emptyLine = state.doc.line(4);
  assert.equal(shouldTriggerCompletion(state.doc, emptyLine.from, false, false), false);
  const afterSpace = state.doc.line(5);
  assert.equal(shouldTriggerCompletion(state.doc, afterSpace.to, false, false), false);

  // Explicit Ctrl+Space always triggers even on blank/whitespace lines.
  assert.equal(shouldTriggerCompletion(state.doc, indentedBlank.to, true, false), true);
  assert.equal(shouldTriggerCompletion(state.doc, emptyLine.from, true, false), true);
  assert.equal(shouldTriggerCompletion(state.doc, afterSpace.to, true, false), true);
});

test('toCodeMirrorCompletionResult preserves worker order, filter=false, detail, and exact UTF-16 [from, to] range', () => {
  const list: WasmCompletionList = {
    from: 2,
    to: 8,
    is_incomplete: false,
    items: [
      { label: 'Assets:招行:活期', kind: 'account', detail: '招商银行 · CNY', insert_text: 'Assets:招行:活期' },
      { label: '#travel', kind: 'tag', detail: null, insert_text: '#travel' },
    ],
  };

  const result = toCodeMirrorCompletionResult(list, 20);
  assert.ok(result);
  assert.equal(result.from, 2);
  assert.equal(result.to, 8);
  assert.equal(result.filter, false);
  assert.equal(result.options.length, 2);
  assert.deepEqual(result.options[0], {
    label: 'Assets:招行:活期',
    detail: '招商银行 · CNY',
    type: 'account',
    apply: 'Assets:招行:活期',
  });
  assert.deepEqual(result.options[1], {
    label: '#travel',
    detail: undefined,
    type: 'tag',
    apply: '#travel',
  });

  // Clamps out-of-bounds ranges safely and returns null for empty lists.
  const clamped = toCodeMirrorCompletionResult({ ...list, from: 99, to: 120 }, 10);
  assert.ok(clamped);
  assert.equal(clamped.from, 10);
  assert.equal(clamped.to, 10);
  assert.equal(toCodeMirrorCompletionResult({ ...list, items: [] }, 10), null);
});

test('toCodeMirrorCompletionResult suppresses automatic popup on exact insert_text match while keeping explicit trigger', () => {
  const cases: Array<{ doc: string; list: WasmCompletionList }> = [
    {
      doc: '  Expenses:Food 10 USD',
      list: {
        from: 19,
        to: 22,
        is_incomplete: false,
        items: [
          { label: 'USD', kind: 'commodity', detail: null, insert_text: 'USD' },
          { label: 'USDT', kind: 'commodity', detail: 'operating currency', insert_text: 'USDT' },
        ],
      },
    },
    {
      doc: '2026-04-12 * "a" #trip',
      list: {
        from: 17,
        to: 22,
        is_incomplete: false,
        items: [
          { label: '#trip', kind: 'tag', detail: null, insert_text: '#trip' },
          { label: '#trip-2026-tokyo', kind: 'tag', detail: null, insert_text: '#trip-2026-tokyo' },
        ],
      },
    },
    {
      doc: '2026-04-12 * "a" ^inv-2',
      list: {
        from: 17,
        to: 23,
        is_incomplete: false,
        items: [
          { label: '^inv-2', kind: 'link', detail: null, insert_text: '^inv-2' },
          { label: '^inv-22', kind: 'link', detail: null, insert_text: '^inv-22' },
        ],
      },
    },
    {
      doc: '  Expenses:Food 10 CNY',
      list: {
        from: 19,
        to: 22,
        is_incomplete: false,
        items: [{ label: 'CNY', kind: 'commodity', detail: 'operating currency', insert_text: 'CNY' }],
      },
    },
  ];

  for (const { doc, list } of cases) {
    assert.equal(isExactCompletionMatch(list, doc), true, doc);
    assert.equal(toCodeMirrorCompletionResult(list, doc.length, { explicit: false, docText: doc }), null, `auto popup should be suppressed for ${doc}`);
    assert.ok(toCodeMirrorCompletionResult(list, doc.length, { explicit: true, docText: doc }), `explicit Ctrl+Space should still open for ${doc}`);
  }

  // Non-exact prefix (e.g. new tag #trip-2 when #trip-2026-tokyo exists) is NOT suppressed,
  // and selectOnOpen: false prevents Enter from rewriting it.
  const partialDoc = '2026-04-12 * "a" #trip-2';
  const partialList: WasmCompletionList = {
    from: 17,
    to: 24,
    is_incomplete: false,
    items: [{ label: '#trip-2026-tokyo', kind: 'tag', detail: null, insert_text: '#trip-2026-tokyo' }],
  };
  assert.equal(isExactCompletionMatch(partialList, partialDoc), false);
  assert.ok(toCodeMirrorCompletionResult(partialList, partialDoc.length, { explicit: false, docText: partialDoc }));
});

test('isDefinitionModifier restricts macOS to Cmd and non-macOS to Ctrl', () => {
  assert.equal(isDefinitionModifier({ metaKey: true, ctrlKey: false, altKey: false, shiftKey: false }, true), true);
  assert.equal(isDefinitionModifier({ metaKey: false, ctrlKey: true, altKey: false, shiftKey: false }, true), false);
  assert.equal(isDefinitionModifier({ metaKey: false, ctrlKey: true, altKey: false, shiftKey: false }, false), true);
  assert.equal(isDefinitionModifier({ metaKey: true, ctrlKey: false, altKey: false, shiftKey: false }, false), false);
  assert.equal(isDefinitionModifier({ metaKey: true, ctrlKey: false, altKey: true, shiftKey: false }, true), false);
  assert.equal(isDefinitionModifier({ metaKey: false, ctrlKey: true, altKey: false, shiftKey: true }, false), false);
});

test('resolveLiveSymbolLine resolves latest shifted open/commodity lines from live document symbols', () => {
  const symbols: WasmDocumentSymbol[] = [
    { kind: 'commodity', name: 'USD', detail: null, date: '2026-01-01', start: 0, end: 24, header_end: 24, start_line: 8, end_line: 8 },
    { kind: 'open', name: 'Assets:Bank', detail: 'CNY', date: '2024-01-01', start: 25, end: 55, header_end: 55, start_line: 12, end_line: 12 },
    { kind: 'open', name: 'Assets:Bank', detail: 'CNY, USD', date: '2026-01-01', start: 56, end: 90, header_end: 90, start_line: 17, end_line: 17 },
  ];
  assert.equal(resolveLiveSymbolLine('Assets:Bank', symbols), 17);
  assert.equal(resolveLiveSymbolLine('USD', symbols), 8);
  assert.equal(resolveLiveSymbolLine('"USD"', symbols), 8);
  assert.equal(resolveLiveSymbolLine('Assets:Other', symbols), null);
});

test('resolveOutlineKeyAction ignores IME composition Enter and wraps ArrowUp/ArrowDown', () => {
  assert.deepEqual(resolveOutlineKeyAction({ key: 'Enter', isComposing: true }, 0, 5), { type: 'ignore' });
  assert.deepEqual(resolveOutlineKeyAction({ key: 'Enter', keyCode: 229 }, 0, 5), { type: 'ignore' });
  assert.deepEqual(resolveOutlineKeyAction({ key: 'ArrowDown', isComposing: true }, 0, 5), { type: 'ignore' });
  assert.deepEqual(resolveOutlineKeyAction({ key: 'ArrowDown', isComposing: false }, 4, 5), { type: 'move', index: 0 });
  assert.deepEqual(resolveOutlineKeyAction({ key: 'ArrowUp', isComposing: false }, 0, 5), { type: 'move', index: 4 });
  assert.deepEqual(resolveOutlineKeyAction({ key: 'Enter', isComposing: false }, 2, 5), { type: 'select', index: 2 });
  assert.deepEqual(resolveOutlineKeyAction({ key: 'Escape', isComposing: false }, 2, 5), { type: 'close' });
});

test('foldingRangesField maps folding ranges through document edits and resolves per-line fold spans', () => {
  const doc = '2026-04-12 * "Lunch"\n  Expenses:Food 35 CNY\n  Assets:Cash -35 CNY\n';
  let state = EditorState.create({
    doc,
    extensions: [foldingRangesField],
  });

  const line1 = state.doc.line(1);
  const line3 = state.doc.line(3);
  const initialRanges: WasmFoldingRange[] = [{ start: line1.to, end: line3.to, start_line: 1, end_line: 3, kind: 'transaction' }];

  state = state.update({ effects: setFoldingRangesEffect.of(initialRanges) }).state;
  assert.deepEqual(findFoldRangeForLine(state.field(foldingRangesField), line1.from, line1.to, state.doc.length), {
    from: line1.to,
    to: line3.to,
  });
  assert.equal(findFoldRangeForLine(state.field(foldingRangesField), state.doc.line(2).from, state.doc.line(2).to, state.doc.length), null);

  // Prepending a comment line shifts the cached fold range synchronously via tr.changes without flicker.
  const prefix = '; header comment\n';
  const tr = state.update({ changes: { from: 0, to: 0, insert: prefix } });
  const shifted = mapFoldingRangesThroughChanges(initialRanges, tr.changes);
  assert.equal(shifted.length, 1);
  assert.equal(shifted[0].start, line1.to + prefix.length);
  assert.equal(shifted[0].end, line3.to + prefix.length);

  const nextState = tr.state;
  const shiftedLine2 = nextState.doc.line(2);
  assert.deepEqual(findFoldRangeForLine(nextState.field(foldingRangesField), shiftedLine2.from, shiftedLine2.to, nextState.doc.length), {
    from: line1.to + prefix.length,
    to: line3.to + prefix.length,
  });

  // Deleting the whole folded region drops the stale range cleanly.
  const cleared = nextState.update({ changes: { from: 0, to: nextState.doc.length, insert: '' } }).state;
  assert.deepEqual(cleared.field(foldingRangesField), []);
});

test('filterDocumentSymbols filters by name, detail, kind, date, and line number', () => {
  const symbols: WasmDocumentSymbol[] = [
    { kind: 'option', name: 'operating_currency', detail: 'CNY', date: null, start: 0, end: 30, header_end: 30, start_line: 1, end_line: 1 },
    { kind: 'open', name: 'Assets:招行:活期', detail: 'CNY', date: '2026-01-01', start: 31, end: 65, header_end: 65, start_line: 3, end_line: 3 },
    { kind: 'transaction', name: '星巴克', detail: '拿铁咖啡', date: '2026-04-12', start: 67, end: 140, header_end: 90, start_line: 5, end_line: 8 },
  ];

  assert.equal(filterDocumentSymbols(symbols, '').length, 3);
  assert.deepEqual(
    filterDocumentSymbols(symbols, '招行').map((s) => s.start_line),
    [3],
  );
  assert.deepEqual(
    filterDocumentSymbols(symbols, '拿铁').map((s) => s.start_line),
    [5],
  );
  assert.deepEqual(
    filterDocumentSymbols(symbols, 'option').map((s) => s.start_line),
    [1],
  );
  assert.deepEqual(
    filterDocumentSymbols(symbols, '2026-04').map((s) => s.start_line),
    [5],
  );
  assert.deepEqual(
    filterDocumentSymbols(symbols, 'L5').map((s) => s.start_line),
    [5],
  );
  assert.deepEqual(filterDocumentSymbols(symbols, 'nonexistent'), []);
});

test('resolveDefinitionTarget handles same-file, cross-file normalization, and missing files', () => {
  const knownFiles = ['main.zhang', 'data/accounts.zhang', 'data/2026/04.zhang'];

  assert.deepEqual(resolveDefinitionTarget({ start: 2, end: 13, file: './main.zhang', line: 4 }, 'main.zhang', knownFiles), { kind: 'same-file', line: 4 });

  assert.deepEqual(resolveDefinitionTarget({ start: 2, end: 13, file: 'data\\accounts.zhang', line: 12 }, 'data/2026/04.zhang', knownFiles), {
    kind: 'other-file',
    file: 'data/accounts.zhang',
    line: 12,
  });

  assert.deepEqual(resolveDefinitionTarget({ start: 2, end: 13, file: 'external/other.zhang', line: 7 }, 'main.zhang', knownFiles), {
    kind: 'missing-file',
    file: 'external/other.zhang',
    line: 7,
  });
});

test('buildHoverDom renders account, commodity, directive, and option cards safely via textContent', async () => {
  const { GlobalRegistrator } = await import('@happy-dom/global-registrator');
  GlobalRegistrator.register();

  const labels = {
    statusOpen: 'Open',
    statusClosed: 'Closed',
    alias: 'Alias',
    opened: 'Opened',
    closed: 'Closed',
    currencies: 'Currencies',
    balance: 'Balance',
    commodity: 'Commodity',
    precision: 'Precision',
    latestPrice: 'Latest price',
    directive: 'Directive',
    option: 'Option',
    goToDefinitionHint: 'Ctrl+Click or F12 to go to definition',
  };

  try {
    const accountDom = buildHoverDom(
      {
        kind: 'account',
        name: 'Assets:Bank',
        status: 'Open',
        open_date: '2026-01-01',
        close_date: null,
        alias: '<b>招商银行</b>',
        currencies: ['CNY', 'USD'],
        balances: [{ number: '1234.50', commodity: 'CNY' }],
      },
      labels,
    );
    assert.ok(accountDom.textContent?.includes('Assets:Bank'));
    assert.ok(accountDom.textContent?.includes('Open'));
    assert.ok(accountDom.textContent?.includes('<b>招商银行</b>'));
    assert.equal(accountDom.querySelector('b'), null, 'must escape HTML via textContent');
    assert.ok(accountDom.textContent?.includes('1234.50 CNY'));
    assert.ok(accountDom.querySelector('.cm-zhang-hover-hint'), 'should show definition hint when hasDefinition is true');

    const noDefAccountDom = buildHoverDom(
      {
        kind: 'account',
        name: 'Assets:Implicit',
        status: 'Open',
        open_date: null,
        close_date: null,
        alias: null,
        currencies: [],
        balances: [],
      },
      labels,
      false,
    );
    assert.equal(noDefAccountDom.querySelector('.cm-zhang-hover-hint'), null, 'must hide definition hint when account has no definition');

    const noDefCommodityDom = buildHoverDom(
      {
        kind: 'commodity',
        name: 'CNY',
        precision: 2,
        latest_price: null,
      },
      labels,
      false,
    );
    assert.equal(noDefCommodityDom.querySelector('.cm-zhang-hover-hint'), null, 'must hide definition hint when commodity has no definition');

    const closedAccountDom = buildHoverDom(
      {
        kind: 'account',
        name: 'Assets:Legacy',
        status: 'Close',
        open_date: '2024-01-01',
        close_date: '2025-12-31',
        alias: null,
        currencies: [],
        balances: [],
      },
      labels,
    );
    assert.ok(closedAccountDom.textContent?.includes('Closed'));
    assert.ok(closedAccountDom.textContent?.includes('2025-12-31'));

    const commodityDom = buildHoverDom(
      {
        kind: 'commodity',
        name: 'USD',
        precision: 2,
        latest_price: { date: '2026-04-10', number: '7.25', commodity: 'CNY' },
      },
      labels,
    );
    assert.ok(commodityDom.textContent?.includes('USD'));
    assert.ok(commodityDom.textContent?.includes('7.25 CNY (2026-04-10)'));

    const directiveDom = buildHoverDom(
      {
        kind: 'directive',
        name: 'open',
        syntax: 'DATE open ACCOUNT [COMMODITIES]',
        description: 'Open an account for postings.',
      },
      labels,
    );
    assert.ok(directiveDom.textContent?.includes('DATE open ACCOUNT'));
    assert.ok(directiveDom.textContent?.includes('Open an account for postings.'));

    const optionDom = buildHoverDom(
      {
        kind: 'option',
        name: 'operating_currency',
        syntax: 'option "operating_currency" "CNY"',
        description: 'Primary reporting currency.',
      },
      labels,
    );
    assert.ok(optionDom.textContent?.includes('Option'));
    assert.ok(optionDom.textContent?.includes('Primary reporting currency.'));
  } finally {
    await GlobalRegistrator.unregister();
  }
});
