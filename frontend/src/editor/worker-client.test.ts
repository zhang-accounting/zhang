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
