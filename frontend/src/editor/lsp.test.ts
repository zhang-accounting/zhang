import assert from 'node:assert/strict';
import { test } from 'node:test';
import { EditorState } from '@codemirror/state';
import { EditorView, keymap } from '@codemirror/view';
import {
  buildHoverDom,
  extractDefinitionSymbolAtPos,
  filterDocumentSymbols,
  findFoldRangeForLine,
  foldingRangesField,
  isDefinitionModifier,
  isExactCompletionMatch,
  mapFoldingRangesThroughChanges,
  resolveDefinitionFallbackAtPos,
  resolveDefinitionTarget,
  resolveLiveSymbolLine,
  resolveOutlineKeyAction,
  setFoldingRangesEffect,
  shouldFollowOutlinePointer,
  shouldInterceptCompletionTab,
  shouldTriggerCompletion,
  toCodeMirrorCompletionResult,
  zhangCompletionExtension,
  zhangDefinitionExtension,
} from './lsp.ts';
import type { EditorWorkerRequest, EditorWorkerResponse, WasmCompletionList, WasmDefinition, WasmDocumentSymbol, WasmFoldingRange } from './protocol.ts';
import { type CompleteQueryOutcome, EditorWorkerClient, type WorkerLike } from './worker-client.ts';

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

test('shouldInterceptCompletionTab intercepts active and pending completable states without hijacking indentation', () => {
  assert.equal(shouldInterceptCompletionTab('active', true, true, true, true), true);
  assert.equal(shouldInterceptCompletionTab('active', true, true, true, false), true);
  assert.equal(shouldInterceptCompletionTab('pending', true, true, false, true), true);
  assert.equal(shouldInterceptCompletionTab('pending', true, false, true, true), true);
  assert.equal(shouldInterceptCompletionTab('pending', true, false, true, false), false);
  assert.equal(shouldInterceptCompletionTab('pending', true, false, false, true), false);
  assert.equal(shouldInterceptCompletionTab(null, true, false, true, true), false);
  assert.equal(shouldInterceptCompletionTab('active', false, true, true, true), false);
  assert.equal(shouldInterceptCompletionTab('pending', false, true, true, true), false);
});

test('zhangCompletionExtension Tab accepts during pending re-query and falls back to indent when no candidate applies', async () => {
  const { GlobalRegistrator } = await import('@happy-dom/global-registrator');
  GlobalRegistrator.register();

  try {
    let ver = 1;
    let indentFallbackCalls = 0;
    const delayedResolvers: Array<(list: WasmCompletionList) => void> = [];
    const mockClient = {
      nextVersion: () => ver++,
      complete: async (source: string) => {
        if (source.includes('Assets:Che')) {
          return {
            from: 2,
            to: source.length,
            is_incomplete: false,
            items: [{ label: 'Assets:Checking', kind: 'account', detail: 'CNY', insert_text: 'Assets:Checking' }],
          } satisfies WasmCompletionList;
        }
        if (source.includes('; note-one1')) {
          return new Promise<WasmCompletionList>((resolve) => {
            delayedResolvers.push(resolve);
          });
        }
        if (source.includes('10 CNY')) {
          return {
            from: source.indexOf('CNY'),
            to: source.length,
            is_incomplete: false,
            items: [{ label: 'CNY', kind: 'commodity', detail: 'operating currency', insert_text: 'CNY' }],
          } satisfies WasmCompletionList;
        }
        if (source.includes('Assets:None1')) {
          return {
            from: 2,
            to: source.length,
            is_incomplete: false,
            items: [],
          } satisfies WasmCompletionList;
        }
        return {
          from: 2,
          to: source.length,
          is_incomplete: false,
          items: [
            { label: 'Assets:Cash', kind: 'account', detail: 'CNY', insert_text: 'Assets:Cash' },
            { label: 'Assets:Checking', kind: 'account', detail: 'CNY', insert_text: 'Assets:Checking' },
          ],
        } satisfies WasmCompletionList;
      },
    } as unknown as EditorWorkerClient;

    const host = document.createElement('div');
    document.body.appendChild(host);
    const view = new EditorView({
      parent: host,
      state: EditorState.create({
        doc: '  Assets:Ch',
        selection: { anchor: 11 },
        extensions: [
          zhangCompletionExtension({ client: mockClient, dialect: 'zhang' }),
          keymap.of([
            {
              key: 'Tab',
              run: (v) => {
                indentFallbackCalls += 1;
                const line = v.state.doc.lineAt(v.state.selection.main.head);
                v.dispatch({
                  changes: { from: line.from, to: line.from, insert: '  ' },
                  selection: { anchor: v.state.selection.main.head + 2 },
                });
                return true;
              },
            },
          ]),
        ],
      }),
    });
    view.focus();

    // 1. Type 'e' -> transitions autocomplete into `pending` (before CM6's 100ms activateOnTypingDelay),
    // then immediately press Tab at 0ms -> accepts Assets:Checking without indenting.
    view.dispatch({
      changes: { from: 11, to: 11, insert: 'e' },
      selection: { anchor: 12 },
      userEvent: 'input.type',
    });
    view.contentDOM.dispatchEvent(new KeyboardEvent('keydown', { key: 'Tab', bubbles: true, cancelable: true }));
    await new Promise((resolve) => setTimeout(resolve, 25));

    assert.equal(indentFallbackCalls, 0, 'Tab during pending completion must never fall through to line indent');
    assert.equal(view.state.doc.toString(), '  Assets:Checking');

    // 2. Pending Tab with empty candidates falls back to line indentation when doc/selection/focus are unchanged.
    view.dispatch({
      changes: { from: 0, to: view.state.doc.length, insert: '  Assets:None' },
      selection: { anchor: 13 },
    });
    view.dispatch({
      changes: { from: 13, to: 13, insert: '1' },
      selection: { anchor: 14 },
      userEvent: 'input.type',
    });
    view.contentDOM.dispatchEvent(new KeyboardEvent('keydown', { key: 'Tab', bubbles: true, cancelable: true }));
    await new Promise((resolve) => setTimeout(resolve, 25));

    assert.equal(indentFallbackCalls, 0);
    assert.equal(view.state.doc.toString(), '    Assets:None1');
    assert.equal(view.state.selection.main.head, 16);

    // Second immediate Tab after fallback indentation hits default indent keymap without swallowing.
    view.contentDOM.dispatchEvent(new KeyboardEvent('keydown', { key: 'Tab', bubbles: true, cancelable: true }));
    assert.equal(indentFallbackCalls, 1);
    assert.equal(view.state.doc.toString(), '      Assets:None1');

    // 3. Pending Tab on an exact-match suppressed token (e.g. `10 CNY`) falls back to line indentation.
    view.dispatch({
      changes: { from: 0, to: view.state.doc.length, insert: '  Expenses:Food 10 CN' },
      selection: { anchor: 21 },
    });
    view.dispatch({
      changes: { from: 21, to: 21, insert: 'Y' },
      selection: { anchor: 22 },
      userEvent: 'input.type',
    });
    view.contentDOM.dispatchEvent(new KeyboardEvent('keydown', { key: 'Tab', bubbles: true, cancelable: true }));
    await new Promise((resolve) => setTimeout(resolve, 25));
    assert.equal(view.state.doc.toString(), '    Expenses:Food 10 CNY');

    // 4. Pending Tab where user keeps typing before async complete returns empty -> must NOT indent late.
    delayedResolvers.length = 0;
    view.dispatch({
      changes: { from: 0, to: view.state.doc.length, insert: '; note-one' },
      selection: { anchor: 10 },
    });
    view.dispatch({
      changes: { from: 10, to: 10, insert: '1' },
      selection: { anchor: 11 },
      userEvent: 'input.type',
    });
    view.contentDOM.dispatchEvent(new KeyboardEvent('keydown', { key: 'Tab', bubbles: true, cancelable: true }));
    await new Promise((resolve) => setTimeout(resolve, 5));
    assert.equal(delayedResolvers.length, 1, 'expected pending complete call');
    // User types '!' before complete finishes.
    view.dispatch({
      changes: { from: 11, to: 11, insert: '!' },
      selection: { anchor: 12 },
      userEvent: 'input.type',
    });
    delayedResolvers[0]({ from: 11, to: 11, is_incomplete: false, items: [] });
    await new Promise((resolve) => setTimeout(resolve, 25));
    assert.equal(view.state.doc.toString(), '; note-one1!', 'must not apply late indentation after user typed more text');

    // 5. On a blank line (no completion pending/active), Tab still falls through to normal indentation.
    view.dispatch({
      changes: { from: 0, to: view.state.doc.length, insert: '' },
      selection: { anchor: 0 },
    });
    view.contentDOM.dispatchEvent(new KeyboardEvent('keydown', { key: 'Tab', bubbles: true, cancelable: true }));
    assert.equal(indentFallbackCalls, 2);
    assert.equal(view.state.doc.toString(), '  ');

    // 6. With a non-empty selection, Tab falls through to range indentation even if completion was pending.
    view.dispatch({
      changes: { from: 0, to: view.state.doc.length, insert: 'Assets:Ch' },
      selection: { anchor: 0, head: 9 },
    });
    view.contentDOM.dispatchEvent(new KeyboardEvent('keydown', { key: 'Tab', bubbles: true, cancelable: true }));
    assert.equal(indentFallbackCalls, 3);

    view.destroy();
    host.remove();
  } finally {
    await GlobalRegistrator.unregister();
  }
});

test('pending Tab with slow worker (50ms) and concurrent 100ms auto-complete at 60ms/80ms accepts completion with zero indents', async () => {
  const { GlobalRegistrator } = await import('@happy-dom/global-registrator');
  GlobalRegistrator.register();

  try {
    class DelayedMockWorker implements WorkerLike {
      onmessage: ((event: { data: EditorWorkerResponse }) => void) | null = null;
      onerror: ((event: { message?: string }) => void) | null = null;
      readonly sent: EditorWorkerRequest[] = [];

      postMessage(message: EditorWorkerRequest): void {
        this.sent.push(message);
        if (message.type === 'analyze') {
          queueMicrotask(() => {
            this.onmessage?.({
              data: {
                type: 'analyze',
                id: message.id,
                version: message.version,
                dialect: message.dialect,
                tokens: new Uint32Array(),
                diagnostics: [],
              },
            });
          });
          return;
        }
        setTimeout(() => {
          if (message.type !== 'complete') return;
          if (message.source.includes('Assets:Che')) {
            this.onmessage?.({
              data: {
                type: 'complete',
                id: message.id,
                version: message.version,
                result: {
                  from: 2,
                  to: message.source.length,
                  is_incomplete: false,
                  items: [{ label: 'Assets:Checking', kind: 'account', detail: 'CNY', insert_text: 'Assets:Checking' }],
                },
              },
            });
            return;
          }
          // Non-completable comment returns genuine worker null.
          this.onmessage?.({
            data: { type: 'complete', id: message.id, version: message.version, result: null },
          });
        }, 50);
      }

      terminate(): void {}
    }

    for (const tabDelayMs of [60, 80]) {
      const worker = new DelayedMockWorker();
      const client = new EditorWorkerClient(() => worker);
      // Prime workerReady=true (mirrors initial highlightPlugin analyze on editor mount).
      await client.analyze('', 'zhang', client.nextVersion());
      assert.equal(client.isReady(), true);
      let indentFallbackCalls = 0;

      const host = document.createElement('div');
      document.body.appendChild(host);
      const view = new EditorView({
        parent: host,
        state: EditorState.create({
          doc: '  Assets:Ch',
          selection: { anchor: 11 },
          extensions: [
            zhangCompletionExtension({ client, dialect: 'zhang' }),
            keymap.of([
              {
                key: 'Tab',
                run: (v) => {
                  indentFallbackCalls += 1;
                  const line = v.state.doc.lineAt(v.state.selection.main.head);
                  v.dispatch({
                    changes: { from: line.from, to: line.from, insert: '  ' },
                    selection: { anchor: v.state.selection.main.head + 2 },
                  });
                  return true;
                },
              },
            ]),
          ],
        }),
      });
      view.focus();

      // Type 'e' at t=0ms -> CM6 starts its 100ms activateOnTypingDelay timer.
      view.dispatch({
        changes: { from: 11, to: 11, insert: 'e' },
        selection: { anchor: 12 },
        userEvent: 'input.type',
      });

      // Press Tab at t=60ms or t=80ms while worker takes 50ms -> overlaps CM6's t=100ms auto-complete.
      await new Promise((resolve) => setTimeout(resolve, tabDelayMs));
      view.contentDOM.dispatchEvent(new KeyboardEvent('keydown', { key: 'Tab', bubbles: true, cancelable: true }));

      // Wait for both worker reply (~50ms) and CM6's 100ms timer to settle.
      await new Promise((resolve) => setTimeout(resolve, 140));
      assert.equal(indentFallbackCalls, 0, `delay ${tabDelayMs}ms must not fall through to default indent`);
      assert.equal(view.state.doc.toString(), '  Assets:Checking', `delay ${tabDelayMs}ms must complete instead of indenting`);

      // Genuine worker null on a comment line still falls back to indentation cleanly.
      view.dispatch({
        changes: { from: 0, to: view.state.doc.length, insert: '; comment' },
        selection: { anchor: 9 },
      });
      view.dispatch({
        changes: { from: 9, to: 9, insert: '!' },
        selection: { anchor: 10 },
        userEvent: 'input.type',
      });
      view.contentDOM.dispatchEvent(new KeyboardEvent('keydown', { key: 'Tab', bubbles: true, cancelable: true }));
      await new Promise((resolve) => setTimeout(resolve, 120));
      assert.equal(view.state.doc.toString(), '  ; comment!', `delay ${tabDelayMs}ms comment must indent cleanly on genuine worker null`);

      view.destroy();
      host.remove();
    }

    // Even when a pending Tab query is explicitly superseded (e.g. context refresh mid-flight),
    // it retries instead of misinterpreting superseded as empty and indenting the line.
    let callCount = 0;
    let ver = 1;
    const retryClient = {
      nextVersion: () => ver++,
      complete: async () => null,
      completeWithStatus: async (): Promise<CompleteQueryOutcome> => {
        callCount += 1;
        if (callCount === 1) {
          return { status: 'superseded' };
        }
        return {
          status: 'ok',
          result: {
            from: 2,
            to: 12,
            is_incomplete: false,
            items: [{ label: 'Assets:Checking', kind: 'account', detail: 'CNY', insert_text: 'Assets:Checking' }],
          },
        };
      },
    } as unknown as EditorWorkerClient;

    const host = document.createElement('div');
    document.body.appendChild(host);
    const view = new EditorView({
      parent: host,
      state: EditorState.create({
        doc: '  Assets:Ch',
        selection: { anchor: 11 },
        extensions: [zhangCompletionExtension({ client: retryClient, dialect: 'zhang' })],
      }),
    });
    view.focus();
    view.dispatch({
      changes: { from: 11, to: 11, insert: 'e' },
      selection: { anchor: 12 },
      userEvent: 'input.type',
    });
    view.contentDOM.dispatchEvent(new KeyboardEvent('keydown', { key: 'Tab', bubbles: true, cancelable: true }));
    await new Promise((resolve) => setTimeout(resolve, 30));
    assert.equal(callCount, 2, 'superseded pending Tab query must retry once instead of indenting');
    assert.equal(view.state.doc.toString(), '  Assets:Checking');

    view.destroy();
    host.remove();
  } finally {
    await GlobalRegistrator.unregister();
  }
});

test('pending Tab skips interception before wasm is ready and falls back to indent when complete rejects', async () => {
  const { GlobalRegistrator } = await import('@happy-dom/global-registrator');
  GlobalRegistrator.register();

  try {
    // 1. Before `.wasm` is ready (`isReady() === false`) and with no visible popup, Tab immediately
    // falls through to default indentation without stalling on the loading worker.
    let unreadyCompleteCalls = 0;
    let indentCalls = 0;
    const unreadyClient = {
      isReady: () => false,
      nextVersion: () => 1,
      complete: async () => {
        unreadyCompleteCalls += 1;
        return null;
      },
      completeWithStatus: async () => {
        unreadyCompleteCalls += 1;
        return { status: 'ok', result: null } satisfies CompleteQueryOutcome;
      },
    } as unknown as EditorWorkerClient;

    const host = document.createElement('div');
    document.body.appendChild(host);
    const view1 = new EditorView({
      parent: host,
      state: EditorState.create({
        doc: '  Assets:Ch',
        selection: { anchor: 11 },
        extensions: [
          zhangCompletionExtension({ client: unreadyClient, dialect: 'zhang' }),
          keymap.of([
            {
              key: 'Tab',
              run: (v) => {
                indentCalls += 1;
                const line = v.state.doc.lineAt(v.state.selection.main.head);
                v.dispatch({
                  changes: { from: line.from, to: line.from, insert: '  ' },
                  selection: { anchor: v.state.selection.main.head + 2 },
                });
                return true;
              },
            },
          ]),
        ],
      }),
    });
    view1.focus();
    view1.dispatch({
      changes: { from: 11, to: 11, insert: 'e' },
      selection: { anchor: 12 },
      userEvent: 'input.type',
    });
    view1.contentDOM.dispatchEvent(new KeyboardEvent('keydown', { key: 'Tab', bubbles: true, cancelable: true }));
    assert.equal(indentCalls, 1, 'Tab before wasm is ready must immediately fall through to indent');
    assert.equal(unreadyCompleteCalls, 0, 'Tab before wasm is ready must not queue a pending complete');
    assert.equal(view1.state.doc.toString(), '    Assets:Che');
    view1.destroy();

    // 2. When completeWithStatus rejects (e.g. 404 / worker failure) while doc/selection/focus are
    // unchanged, pending Tab falls back to line indentation instead of swallowing the keystroke.
    let ver = 1;
    const failingClient = {
      isReady: () => true,
      nextVersion: () => ver++,
      complete: async () => {
        throw new Error('404 wasm load failed');
      },
      completeWithStatus: async () => {
        throw new Error('404 wasm load failed');
      },
    } as unknown as EditorWorkerClient;

    const view2 = new EditorView({
      parent: host,
      state: EditorState.create({
        doc: '  Assets:Ch',
        selection: { anchor: 11 },
        extensions: [zhangCompletionExtension({ client: failingClient, dialect: 'zhang' })],
      }),
    });
    view2.focus();
    view2.dispatch({
      changes: { from: 11, to: 11, insert: 'e' },
      selection: { anchor: 12 },
      userEvent: 'input.type',
    });
    view2.contentDOM.dispatchEvent(new KeyboardEvent('keydown', { key: 'Tab', bubbles: true, cancelable: true }));
    await new Promise((resolve) => setTimeout(resolve, 25));
    assert.equal(view2.state.doc.toString(), '    Assets:Che', 'rejected pending Tab must fall back to line indentation');
    assert.equal(view2.state.selection.main.head, 14);

    view2.destroy();
    host.remove();
  } finally {
    await GlobalRegistrator.unregister();
  }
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

test('shouldFollowOutlinePointer ignores stationary pointer events during keyboard scrolling and follows real movement', () => {
  let activeIndex = 0;
  let lastPointer = null;

  // First pointer move onto row 2 updates activeIndex and records coordinates.
  let step = shouldFollowOutlinePointer(lastPointer, { clientX: 420, clientY: 260 });
  lastPointer = step.pointer;
  if (step.shouldUpdate) activeIndex = 2;
  assert.equal(activeIndex, 2);
  assert.deepEqual(lastPointer, { clientX: 420, clientY: 260 });

  // Keyboard navigation moves activeIndex to row 15; scrollIntoView slides row 9 under the stationary pointer.
  activeIndex = 15;
  step = shouldFollowOutlinePointer(lastPointer, { clientX: 420, clientY: 260 });
  lastPointer = step.pointer;
  if (step.shouldUpdate) activeIndex = 9;
  assert.equal(step.shouldUpdate, false);
  assert.equal(activeIndex, 15, 'stationary pointer at unchanged coordinates must not steal keyboard selection');

  // Once the user genuinely moves the pointer to new coordinates, selection follows normally.
  step = shouldFollowOutlinePointer(lastPointer, { clientX: 421, clientY: 260 });
  lastPointer = step.pointer;
  if (step.shouldUpdate) activeIndex = 9;
  assert.equal(step.shouldUpdate, true);
  assert.equal(activeIndex, 9);
  assert.deepEqual(lastPointer, { clientX: 421, clientY: 260 });
});

test('resolveDefinitionFallbackAtPos resolves unsaved open/commodity definitions and rejects comments, strings, and unknown symbols', () => {
  const docText = [
    '2026-04-12 commodity NEWCOIN',
    '2026-04-12 open Assets:新钱包:活期 NEWCOIN,CNY',
    '2026-04-12 open Assets:Bank;Sub CNY',
    '; Assets:新钱包:活期 10 NEWCOIN',
    '2026-04-12 * "Assets:新钱包:活期" "paid 10 NEWCOIN" #NEWCOIN ^NEWCOIN',
    '  NEWCOIN: "meta"',
    '  Assets:新钱包:活期 10 NEWCOIN',
    '  Assets:Bank;Sub -10 CNY ; NEWCOIN',
    '  Assets:NeverOpened 5 UNKNOWN',
  ].join('\n');
  const state = EditorState.create({ doc: docText });
  const symbols: WasmDocumentSymbol[] = [
    { kind: 'commodity', name: 'NEWCOIN', detail: null, date: '2026-04-12', start: 0, end: 30, header_end: 30, start_line: 1, end_line: 1 },
    { kind: 'open', name: 'Assets:新钱包:活期', detail: 'NEWCOIN,CNY', date: '2026-04-12', start: 31, end: 76, header_end: 76, start_line: 2, end_line: 2 },
    { kind: 'open', name: 'Assets:Bank;Sub', detail: 'CNY', date: '2026-04-12', start: 77, end: 112, header_end: 112, start_line: 3, end_line: 3 },
  ];

  // Unsaved CJK account on posting line 7 resolves to live `open` line 2.
  const line7 = state.doc.line(7);
  const accPos = line7.from + line7.text.indexOf('Assets:新钱包:活期') + 8;
  const accResolved = resolveDefinitionFallbackAtPos(state.doc, accPos, 'zhang', 'main.zhang', symbols);
  assert.ok(accResolved);
  assert.equal(accResolved.symbolText, 'Assets:新钱包:活期');
  assert.equal(accResolved.def.file, 'main.zhang');
  assert.equal(accResolved.def.line, 2);

  // Unsaved commodity on posting line 7 resolves to live `commodity` line 1.
  const commPos = line7.from + line7.text.indexOf('NEWCOIN') + 2;
  const commResolved = resolveDefinitionFallbackAtPos(state.doc, commPos, 'zhang', 'main.zhang', symbols);
  assert.ok(commResolved);
  assert.equal(commResolved.symbolText, 'NEWCOIN');
  assert.equal(commResolved.def.file, 'main.zhang');
  assert.equal(commResolved.def.line, 1);

  // Unsaved account with semicolon in Zhang on line 8 resolves to line 3; trailing `; NEWCOIN` comment does NOT resolve.
  const line8 = state.doc.line(8);
  const semiAccPos = line8.from + line8.text.indexOf('Assets:Bank;Sub') + 11;
  const semiResolved = resolveDefinitionFallbackAtPos(state.doc, semiAccPos, 'zhang', 'main.zhang', symbols);
  assert.ok(semiResolved);
  assert.equal(semiResolved.symbolText, 'Assets:Bank;Sub');
  assert.equal(semiResolved.def.line, 3);
  const trailingCommentPos = line8.from + line8.text.lastIndexOf('NEWCOIN') + 2;
  assert.equal(resolveDefinitionFallbackAtPos(state.doc, trailingCommentPos, 'zhang', 'main.zhang', symbols), null);

  // Commodity inside comma-separated `open` currency list on line 2 resolves to line 1.
  const line2 = state.doc.line(2);
  const openCommPos = line2.from + line2.text.indexOf('NEWCOIN') + 1;
  const openCommResolved = resolveDefinitionFallbackAtPos(state.doc, openCommPos, 'zhang', 'main.zhang', symbols);
  assert.ok(openCommResolved);
  assert.equal(openCommResolved.def.line, 1);

  // Full-line comment (line 4), quoted strings / tags / links (line 5), metadata key (line 6) all return null.
  const line4 = state.doc.line(4);
  assert.equal(resolveDefinitionFallbackAtPos(state.doc, line4.from + 10, 'zhang', 'main.zhang', symbols), null);
  const line5 = state.doc.line(5);
  assert.equal(resolveDefinitionFallbackAtPos(state.doc, line5.from + line5.text.indexOf('Assets:新钱包:活期') + 3, 'zhang', 'main.zhang', symbols), null);
  assert.equal(resolveDefinitionFallbackAtPos(state.doc, line5.from + line5.text.indexOf('paid 10 NEWCOIN') + 9, 'zhang', 'main.zhang', symbols), null);
  assert.equal(resolveDefinitionFallbackAtPos(state.doc, line5.from + line5.text.indexOf('#NEWCOIN') + 3, 'zhang', 'main.zhang', symbols), null);
  assert.equal(resolveDefinitionFallbackAtPos(state.doc, line5.from + line5.text.indexOf('^NEWCOIN') + 3, 'zhang', 'main.zhang', symbols), null);
  const line6 = state.doc.line(6);
  assert.equal(resolveDefinitionFallbackAtPos(state.doc, line6.from + line6.text.indexOf('NEWCOIN') + 2, 'zhang', 'main.zhang', symbols), null);

  // Undefined account and undefined commodity on line 9 return null (so F12 shows "not found").
  const line9 = state.doc.line(9);
  assert.equal(resolveDefinitionFallbackAtPos(state.doc, line9.from + 6, 'zhang', 'main.zhang', symbols), null);
  assert.equal(resolveDefinitionFallbackAtPos(state.doc, line9.from + line9.text.indexOf('UNKNOWN') + 2, 'zhang', 'main.zhang', symbols), null);

  // Beancount `*` heading comment line is ignored.
  const beanState = EditorState.create({ doc: '* Assets:NewBank NEWCOIN\n' });
  assert.equal(extractDefinitionSymbolAtPos(beanState.doc, 6, 'beancount'), null);
});

test('zhangDefinitionExtension F12 falls back to live symbols for unsaved open/commodity and notifies when missing', async () => {
  const { GlobalRegistrator } = await import('@happy-dom/global-registrator');
  GlobalRegistrator.register();

  try {
    const docText = [
      '2026-04-12 commodity NEWCOIN',
      '2026-04-12 open Assets:UnsavedWallet NEWCOIN',
      '2026-04-12 * "Test"',
      '  Assets:UnsavedWallet 10 NEWCOIN',
      '  Assets:Missing 10 NOPE',
    ].join('\n');
    const liveSymbols: WasmDocumentSymbol[] = [
      { kind: 'commodity', name: 'NEWCOIN', detail: null, date: '2026-04-12', start: 0, end: 28, header_end: 28, start_line: 1, end_line: 1 },
      { kind: 'open', name: 'Assets:UnsavedWallet', detail: 'NEWCOIN', date: '2026-04-12', start: 29, end: 73, header_end: 73, start_line: 2, end_line: 2 },
    ];
    let ver = 1;
    const mockClient = {
      nextVersion: () => ver++,
      definition: async () => null,
    } as unknown as EditorWorkerClient;

    const jumped: Array<{ def: WasmDefinition; symbolText: string }> = [];
    let notFoundCount = 0;

    const host = document.createElement('div');
    document.body.appendChild(host);
    const view = new EditorView({
      parent: host,
      state: EditorState.create({
        doc: docText,
        extensions: [
          zhangDefinitionExtension({
            client: mockClient,
            dialect: 'zhang',
            filePath: 'main.zhang',
            getLiveSymbols: async () => liveSymbols,
            isMac: false,
            onGoToDefinition: (def, symbolText) => jumped.push({ def, symbolText }),
            onDefinitionNotFound: () => {
              notFoundCount += 1;
            },
          }),
        ],
      }),
    });

    const pressF12At = async (pos: number) => {
      view.dispatch({ selection: { anchor: pos } });
      view.contentDOM.dispatchEvent(new KeyboardEvent('keydown', { key: 'F12', bubbles: true, cancelable: true }));
      await new Promise((resolve) => setTimeout(resolve, 10));
    };

    const line4 = view.state.doc.line(4);
    await pressF12At(line4.from + line4.text.indexOf('Assets:UnsavedWallet') + 8);
    assert.equal(jumped.length, 1);
    assert.equal(jumped[0].symbolText, 'Assets:UnsavedWallet');
    assert.equal(jumped[0].def.file, 'main.zhang');
    assert.equal(jumped[0].def.line, 2);

    await pressF12At(line4.from + line4.text.indexOf('NEWCOIN') + 2);
    assert.equal(jumped.length, 2);
    assert.equal(jumped[1].symbolText, 'NEWCOIN');
    assert.equal(jumped[1].def.file, 'main.zhang');
    assert.equal(jumped[1].def.line, 1);

    const line5 = view.state.doc.line(5);
    await pressF12At(line5.from + line5.text.indexOf('Assets:Missing') + 8);
    assert.equal(jumped.length, 2);
    assert.equal(notFoundCount, 1);

    await pressF12At(line5.from + line5.text.indexOf('NOPE') + 2);
    assert.equal(jumped.length, 2);
    assert.equal(notFoundCount, 2);

    view.destroy();
    host.remove();
  } finally {
    await GlobalRegistrator.unregister();
  }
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
