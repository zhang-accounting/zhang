import assert from 'node:assert/strict';
import { test } from 'node:test';
import { type EditorWorkerRequest, type EditorWorkerResponse, normalizeDialect, resolveStickyDialect } from './protocol.ts';
import { EditorWorkerClient, type WorkerLike } from './worker-client.ts';

class MockWorker implements WorkerLike {
  onmessage: ((event: { data: EditorWorkerResponse }) => void) | null = null;
  onerror: ((event: { message?: string }) => void) | null = null;
  readonly sent: EditorWorkerRequest[] = [];
  terminated = false;

  postMessage(message: EditorWorkerRequest): void {
    this.sent.push(message);
  }

  emit(data: EditorWorkerResponse): void {
    this.onmessage?.({ data });
  }

  fail(message: string): void {
    this.onerror?.({ message });
  }

  terminate(): void {
    this.terminated = true;
  }
}

test('normalizeDialect maps /api/info format to zhang or beancount', () => {
  assert.equal(normalizeDialect('beancount'), 'beancount');
  assert.equal(normalizeDialect('Beancount'), 'beancount');
  assert.equal(normalizeDialect(' beancount '), 'beancount');
  assert.equal(normalizeDialect('zhang'), 'zhang');
  assert.equal(normalizeDialect(undefined), 'zhang');
  assert.equal(normalizeDialect(null), 'zhang');
  assert.equal(normalizeDialect('unknown'), 'zhang');
});

test('worker is created lazily on the first request', async () => {
  let created = 0;
  let mock!: MockWorker;
  const client = new EditorWorkerClient(() => {
    created++;
    mock = new MockWorker();
    return mock;
  });

  assert.equal(client.isStarted, false);
  assert.equal(created, 0);

  const v1 = client.nextVersion();
  const promise = client.analyze('2026-01-01 open Assets:Cash\n', 'zhang', v1);
  assert.equal(client.isStarted, true);
  assert.equal(created, 1);
  assert.equal(mock.sent.length, 1);
  assert.equal(mock.sent[0].type, 'analyze');
  assert.equal(mock.sent[0].dialect, 'zhang');

  mock.emit({
    type: 'analyze',
    id: mock.sent[0].id,
    version: v1,
    dialect: 'zhang',
    tokens: new Uint32Array([0, 10, 1]),
    diagnostics: [],
  });

  const result = await promise;
  assert.ok(result);
  assert.equal(result.version, v1);
  assert.equal(result.dialect, 'zhang');
  assert.deepEqual([...result.tokens], [0, 10, 1]);
});

test('stale analyze requests are superseded and out-of-order responses are discarded', async () => {
  const mock = new MockWorker();
  const client = new EditorWorkerClient(() => mock);

  const v1 = client.nextVersion();
  const v2 = client.nextVersion();
  const p1 = client.analyze('2026-01-01 open Assets:A\n', 'zhang', v1);
  const p2 = client.analyze('2026-01-01 open Assets:AB\n', 'beancount', v2);

  // p1 is immediately superseded when v2 is issued.
  assert.equal(await p1, null);

  // Even if the worker later replies to v1 out of order, it is ignored and does not affect v2.
  mock.emit({
    type: 'analyze',
    id: mock.sent[0].id,
    version: v1,
    dialect: 'zhang',
    tokens: new Uint32Array([0, 10, 1]),
    diagnostics: [],
  });

  mock.emit({
    type: 'analyze',
    id: mock.sent[1].id,
    version: v2,
    dialect: 'beancount',
    tokens: new Uint32Array([0, 10, 1, 11, 15, 2]),
    diagnostics: [{ start: 0, end: 10, line: 1, column: 1, severity: 'error', message: 'bad' }],
  });

  const res2 = await p2;
  assert.ok(res2);
  assert.equal(res2.version, v2);
  assert.equal(res2.dialect, 'beancount');
  assert.equal(res2.diagnostics.length, 1);

  // A request arriving with an older version than the latest is immediately discarded.
  assert.equal(await client.analyze('old', 'zhang', v1), null);
});

test('format and formatRange forward dialect and line bounds to the worker', async () => {
  const mock = new MockWorker();
  const client = new EditorWorkerClient(() => mock);

  const fullPromise = client.format('2026-01-01   open Assets:Cash\n', 'beancount', client.nextVersion());
  assert.equal(mock.sent[0].type, 'format');
  assert.equal(mock.sent[0].dialect, 'beancount');
  mock.emit({ type: 'format', id: mock.sent[0].id, version: mock.sent[0].version, text: '2026-01-01 open Assets:Cash\n' });
  assert.equal(await fullPromise, '2026-01-01 open Assets:Cash\n');

  const rangePromise = client.formatRange('line1\nline2\nline3\n', 'zhang', client.nextVersion(), 2, 3, 52);
  const req = mock.sent[1];
  assert.equal(req.type, 'format_range');
  if (req.type === 'format_range') {
    assert.equal(req.dialect, 'zhang');
    assert.equal(req.startLine, 2);
    assert.equal(req.endLine, 3);
    assert.equal(req.amountColumn, 52);
  }
  mock.emit({ type: 'format_range', id: req.id, version: req.version, text: 'line1\nline2!\nline3!\n' });
  assert.equal(await rangePromise, 'line1\nline2!\nline3!\n');
});

test('worker crash rejects pending calls and respawns cleanly on next call', async () => {
  const workers: MockWorker[] = [];
  const client = new EditorWorkerClient(() => {
    const w = new MockWorker();
    workers.push(w);
    return w;
  });

  const failed = client.format('a', 'zhang', client.nextVersion());
  workers[0].fail('wasm panic');
  await assert.rejects(failed, /wasm panic/);
  assert.equal(workers[0].terminated, true);
  assert.equal(client.isStarted, false);

  const recovered = client.format('b', 'zhang', client.nextVersion());
  assert.equal(workers.length, 2);
  workers[1].emit({ type: 'format', id: workers[1].sent[0].id, version: workers[1].sent[0].version, text: 'b\n' });
  assert.equal(await recovered, 'b\n');
});

test('resolveStickyDialect preserves last known beancount dialect across reloads and failures', () => {
  // Before the first /api/info response resolves, defer analysis instead of defaulting to zhang.
  assert.equal(resolveStickyDialect({ state: 'loading' }, null), null);

  // Once /api/info resolves to beancount, keep beancount while reloading or on transient errors.
  const loaded = resolveStickyDialect({ state: 'hasData', data: { format: 'beancount' } }, null);
  assert.equal(loaded, 'beancount');
  assert.equal(resolveStickyDialect({ state: 'loading' }, loaded), 'beancount');
  assert.equal(resolveStickyDialect({ state: 'hasError', error: new Error('network') }, loaded), 'beancount');

  // Only fall back to zhang if the very first fetch failed before any format was known.
  assert.equal(resolveStickyDialect({ state: 'hasError', error: new Error('offline') }, null), 'zhang');
});

test('format times out when worker hangs, resets the worker, notifies reset listeners, and recovers on next request', async () => {
  const workers: MockWorker[] = [];
  const client = new EditorWorkerClient(() => {
    const w = new MockWorker();
    workers.push(w);
    return w;
  });

  let resets = 0;
  const unsubscribe = client.onReset(() => {
    resets++;
  });

  // Never reply from workers[0] to simulate a hung .wasm fetch or stalled worker.
  const hung = client.format('2026-04-01 * "Coffee"\n', 'zhang', client.nextVersion(), undefined, 30);
  await assert.rejects(hung, /timed out/i);
  assert.equal(workers[0].terminated, true);
  assert.equal(client.isStarted, false);
  assert.equal(resets, 1, 'onReset listener must fire so active editors immediately re-analyze');

  unsubscribe();

  // Subsequent request respawns a clean worker and resolves normally.
  const next = client.format('2026-04-01 * "Tea"\n', 'zhang', client.nextVersion(), undefined, 500);
  assert.equal(workers.length, 2);
  workers[1].emit({ type: 'format', id: workers[1].sent[0].id, version: workers[1].sent[0].version, text: '2026-04-01 * "Tea"\n' });
  assert.equal(await next, '2026-04-01 * "Tea"\n');
});

test('worker script load error (onerror) does not trigger onReset listeners or respawn loop', async () => {
  let created = 0;
  const client = new EditorWorkerClient(() => {
    created++;
    const worker = new MockWorker();
    // Simulate a 404 or offline script load failure firing `onerror` immediately after creation.
    queueMicrotask(() => {
      worker.fail('Failed to load editor worker script');
    });
    return worker;
  });

  let resets = 0;
  const unsubscribe = client.onReset(() => {
    resets++;
    // Mirrors highlightPlugin's onReset handler: would cause an infinite loop if called on `onerror`.
    void client.analyze('2026-04-01 open Assets:Cash\n', 'zhang', client.nextVersion()).catch(() => {});
  });

  await assert.rejects(client.analyze('2026-04-01 open Assets:Cash\n', 'zhang', client.nextVersion()), /Failed to load editor worker script/);
  await new Promise((resolve) => setTimeout(resolve, 25));

  unsubscribe();
  assert.equal(resets, 0, 'onerror must not notify onReset listeners');
  assert.equal(created, 1, 'failed worker load must not spawn additional workers while idle');
  assert.equal(client.isStarted, false);
});

test('synchronous onerror inside postMessage does not trigger onReset respawn loop', async () => {
  let created = 0;
  const client = new EditorWorkerClient(() => {
    created++;
    const worker = new MockWorker();
    const originalPost = worker.postMessage.bind(worker);
    worker.postMessage = (message) => {
      originalPost(message);
      worker.fail('Worker crashed synchronously');
    };
    return worker;
  });

  let resets = 0;
  client.onReset(() => {
    resets++;
    void client.analyze('2026-04-01 open Assets:Cash\n', 'zhang', client.nextVersion()).catch(() => {});
  });

  await assert.rejects(client.analyze('2026-04-01 open Assets:Cash\n', 'zhang', client.nextVersion()), /Worker crashed synchronously/);
  assert.equal(resets, 0);
  assert.equal(created, 1);
  assert.equal(client.isStarted, false);
});

test('setContext stays lazy before first request and automatically re-syncs after worker spawn and timeout reset', async () => {
  const workers: MockWorker[] = [];
  const client = new EditorWorkerClient(() => {
    const w = new MockWorker();
    workers.push(w);
    return w;
  });

  const snapshotA = '{"operating_currency":"CNY","accounts":[{"name":"Assets:Bank"}]}';
  await client.setContext(snapshotA);
  assert.equal(client.isStarted, false, 'setContext must not eagerly spawn the worker');
  assert.equal(workers.length, 0);

  // First LSP request spawns the worker and posts set_context before the query.
  const v1 = client.nextVersion();
  const completePromise = client.complete('2026-04-01 open Assets:', 'zhang', 23, v1);
  assert.equal(workers.length, 1);
  assert.equal(workers[0].sent.length, 2);
  assert.equal(workers[0].sent[0].type, 'set_context');
  if (workers[0].sent[0].type === 'set_context') {
    assert.equal(workers[0].sent[0].contextJson, snapshotA);
  }
  assert.equal(workers[0].sent[1].type, 'complete');

  workers[0].emit({
    type: 'complete',
    id: workers[0].sent[1].id,
    version: v1,
    result: {
      from: 16,
      to: 23,
      is_incomplete: false,
      items: [{ label: 'Assets:Bank', kind: 'account', detail: null, insert_text: 'Assets:Bank' }],
    },
  });
  const completion = await completePromise;
  assert.ok(completion);
  assert.equal(completion.items[0].label, 'Assets:Bank');

  // Updating context while running immediately pushes the new snapshot to the active worker.
  const snapshotB = '{"operating_currency":"USD","accounts":[{"name":"Assets:Wallet"}]}';
  const syncPromise = client.setContext(snapshotB);
  assert.equal(workers[0].sent.length, 3);
  assert.equal(workers[0].sent[2].type, 'set_context');
  workers[0].emit({ type: 'set_context', id: workers[0].sent[2].id, version: 0 });
  await syncPromise;

  // Simulate a hung format triggering timeout reset; the recreated worker must re-sync snapshotB first.
  const hung = client.format('2026-04-01 * "Coffee"\n', 'zhang', client.nextVersion(), undefined, 25);
  await assert.rejects(hung, /timed out/i);
  assert.equal(client.isStarted, false);

  const v2 = client.nextVersion();
  const hoverPromise = client.hover('2026-04-01 open Assets:Wallet', 'zhang', 20, v2);
  assert.equal(workers.length, 2);
  assert.equal(workers[1].sent.length, 2);
  assert.equal(workers[1].sent[0].type, 'set_context');
  if (workers[1].sent[0].type === 'set_context') {
    assert.equal(workers[1].sent[0].contextJson, snapshotB);
  }
  assert.equal(workers[1].sent[1].type, 'hover');
  workers[1].emit({
    type: 'hover',
    id: workers[1].sent[1].id,
    version: v2,
    result: {
      start: 16,
      end: 29,
      content: {
        kind: 'account',
        name: 'Assets:Wallet',
        status: 'Open',
        open_date: '2026-01-01',
        close_date: null,
        alias: null,
        currencies: [],
        balances: [],
      },
    },
  });
  const hoverResult = await hoverPromise;
  assert.ok(hoverResult);
  assert.equal(hoverResult.content.name, 'Assets:Wallet');
});

test('LSP queries supersede stale versions independently from analyze and support definition/folding/symbols', async () => {
  const mock = new MockWorker();
  const client = new EditorWorkerClient(() => mock);

  const v1 = client.nextVersion();
  const v2 = client.nextVersion();
  const f1 = client.foldingRanges('a\n  b\n', 'zhang', v1);
  const f2 = client.foldingRanges('a\n  b\n  c\n', 'zhang', v2);
  assert.equal(await f1, null, 'older folding_ranges request must be superseded');

  mock.emit({
    type: 'folding_ranges',
    id: mock.sent[1].id,
    version: v2,
    ranges: [{ start: 1, end: 9, start_line: 1, end_line: 3, kind: 'transaction' }],
  });
  const folds = await f2;
  assert.ok(folds);
  assert.equal(folds.length, 1);

  const v3 = client.nextVersion();
  const symPromise = client.documentSymbols('2026-01-01 open Assets:Cash\n', 'zhang', v3);
  mock.emit({
    type: 'document_symbols',
    id: mock.sent[2].id,
    version: v3,
    symbols: [{ kind: 'open', name: 'Assets:Cash', detail: null, date: '2026-01-01', start: 0, end: 27, header_end: 27, start_line: 1, end_line: 1 }],
  });
  const syms = await symPromise;
  assert.ok(syms);
  assert.equal(syms[0].name, 'Assets:Cash');

  const v4 = client.nextVersion();
  const defPromise = client.definition('2026-04-01 * "T"\n  Assets:Cash 10 CNY\n', 'zhang', 22, v4);
  mock.emit({
    type: 'definition',
    id: mock.sent[3].id,
    version: v4,
    result: { start: 19, end: 30, file: 'accounts.zhang', line: 3 },
  });
  const def = await defPromise;
  assert.deepEqual(def, { start: 19, end: 30, file: 'accounts.zhang', line: 3 });
});

test('non-blocking LSP reads never kill a slow-loading worker before first response, and resolve null without reset on later timeout', async () => {
  const workers: MockWorker[] = [];
  const client = new EditorWorkerClient(() => {
    const w = new MockWorker();
    workers.push(w);
    return w;
  });

  let resets = 0;
  client.onReset(() => {
    resets++;
  });

  // Worker is still downloading/instantiating .wasm (no response yet).
  const vAnalyze = client.nextVersion();
  const analyzePromise = client.analyze('2026-04-01 open Assets:Cash\n', 'zhang', vAnalyze);
  const hoverPromise = client.hover('2026-04-01 open Assets:Cash\n', 'zhang', 18, client.nextVersion(), 25);
  const completePromise = client.complete('2026-04-01 open Assets:', 'zhang', 23, client.nextVersion(), 25);

  // Wait past the 25ms timeout while worker has not responded yet: worker must stay alive!
  await new Promise((resolve) => setTimeout(resolve, 60));
  assert.equal(workers.length, 1, 'slow initial wasm load must not spawn additional workers');
  assert.equal(workers[0].terminated, false, 'slow initial wasm load must not terminate the worker');
  assert.equal(resets, 0, 'slow initial wasm load must not fire onReset');

  // Once worker finishes loading and responds, all pending requests resolve cleanly.
  workers[0].emit({
    type: 'analyze',
    id: workers[0].sent[0].id,
    version: vAnalyze,
    dialect: 'zhang',
    tokens: new Uint32Array([0, 10, 1]),
    diagnostics: [],
  });
  workers[0].emit({
    type: 'hover',
    id: workers[0].sent[1].id,
    version: workers[0].sent[1].version,
    result: null,
  });
  workers[0].emit({
    type: 'complete',
    id: workers[0].sent[2].id,
    version: workers[0].sent[2].version,
    result: null,
  });
  const analyzed = await analyzePromise;
  assert.ok(analyzed);
  assert.equal(await hoverPromise, null);
  assert.equal(await completePromise, null);

  // Now that the worker is ready, a slow non-blocking read times out to null WITHOUT killing the worker.
  const v2 = client.nextVersion();
  const keepAliveAnalyze = client.analyze('2026-04-01 open Assets:Cash\n', 'zhang', v2);
  const timedOutHover = client.hover('2026-04-01 open Assets:Cash\n', 'zhang', 18, client.nextVersion(), 25);
  assert.equal(await timedOutHover, null);
  assert.equal(workers[0].terminated, false, 'hover timeout must not terminate the worker');
  assert.equal(resets, 0, 'hover timeout must not reset the worker');

  // Concurrent analyze on the same worker still finishes normally.
  const analyzeReq = workers[0].sent.find((req) => req.type === 'analyze' && req.version === v2);
  assert.ok(analyzeReq);
  workers[0].emit({
    type: 'analyze',
    id: analyzeReq.id,
    version: v2,
    dialect: 'zhang',
    tokens: new Uint32Array([0, 10, 1]),
    diagnostics: [],
  });
  assert.ok(await keepAliveAnalyze);
});

test('completeWithStatus deduplicates identical in-flight requests and distinguishes superseded, timeout, and empty worker null', async () => {
  const mock = new MockWorker();
  const client = new EditorWorkerClient(() => mock);

  // Two concurrent identical complete queries reuse one worker message and both receive the result.
  assert.equal(client.isReady(), false, 'worker is not ready before its first response');
  const v1 = client.nextVersion();
  const v2 = client.nextVersion();
  const p1 = client.completeWithStatus('  Assets:Che', 'zhang', 12, v1);
  const p2 = client.complete('  Assets:Che', 'zhang', 12, v2);
  assert.equal(mock.sent.length, 1, 'identical in-flight complete requests must share one worker message');

  const expectedList = {
    from: 2,
    to: 12,
    is_incomplete: false,
    items: [{ label: 'Assets:Checking', kind: 'account' as const, detail: 'CNY', insert_text: 'Assets:Checking' }],
  };
  mock.emit({ type: 'complete', id: mock.sent[0].id, version: v1, result: expectedList });
  assert.deepEqual(await p1, { status: 'ok', result: expectedList });
  assert.deepEqual(await p2, expectedList);
  assert.equal(client.isReady(), true, 'worker is ready after its first response');

  // A different source/offset supersedes the older in-flight query with status: 'superseded'.
  const v3 = client.nextVersion();
  const v4 = client.nextVersion();
  const p3 = client.completeWithStatus('  Assets:Che', 'zhang', 12, v3);
  const p4 = client.completeWithStatus('  Assets:Check', 'zhang', 14, v4);
  assert.deepEqual(await p3, { status: 'superseded' });
  mock.emit({ type: 'complete', id: mock.sent[2].id, version: v4, result: null });
  // Genuine worker `null` (e.g. comment/number/narration) resolves with status: 'ok', result: null.
  assert.deepEqual(await p4, { status: 'ok', result: null });

  // Timeout on a ready worker resolves with status: 'timeout' rather than status: 'ok'.
  const v5 = client.nextVersion();
  const p5 = client.completeWithStatus('  Assets:Slow', 'zhang', 13, v5, 20);
  assert.deepEqual(await p5, { status: 'timeout' });
});
