import type {
  AnalyzeOutput,
  EditorWorkerRequest,
  EditorWorkerResponse,
  LedgerDialect,
  WasmCompletionList,
  WasmDefinition,
  WasmDocumentSymbol,
  WasmFoldingRange,
  WasmHover,
} from './protocol.ts';

/** Minimal Web Worker interface so the client can be unit-tested in Node without a DOM Worker. */
export interface WorkerLike {
  onmessage: ((event: { data: EditorWorkerResponse }) => void) | null;
  onerror: ((event: { message?: string }) => void) | null;
  postMessage(message: EditorWorkerRequest): void;
  terminate(): void;
}

interface PendingRequest {
  kind: EditorWorkerRequest['type'];
  version: number;
  timer: ReturnType<typeof setTimeout> | null;
  resolve: (value: unknown) => void;
  reject: (reason: Error) => void;
  cancelValue?: (reason: 'superseded' | 'timeout') => unknown;
}

export type CompleteQueryOutcome = { status: 'ok'; result: WasmCompletionList | null } | { status: 'superseded' } | { status: 'timeout' };

type VersionedKind = 'analyze' | 'complete' | 'hover' | 'folding_ranges' | 'document_symbols';

/**
 * Lazy Web Worker client for `zhang-editor-wasm`.
 *
 * Spawns the underlying module worker on first request, remembers the latest `/api/editor/context`
 * snapshot so freshly spawned or timeout-reset workers automatically re-sync before serving LSP
 * queries, discards stale responses whose `version` has already been superseded, and resets the
 * worker when a timed request hangs.
 */
export class EditorWorkerClient {
  private readonly createWorker: () => WorkerLike;
  private worker: WorkerLike | null = null;
  private workerReady = false;
  private nextId = 1;
  private nextDocVersion = 1;
  private latestContextJson: string | null = null;
  private latestVersion: Record<VersionedKind, number> = {
    analyze: 0,
    complete: 0,
    hover: 0,
    folding_ranges: 0,
    document_symbols: 0,
  };
  private pending = new Map<number, PendingRequest>();
  private resetListeners = new Set<() => void>();
  private inFlightComplete: {
    source: string;
    dialect: LedgerDialect;
    offset: number;
    contextJson: string | null;
    promise: Promise<CompleteQueryOutcome>;
  } | null = null;

  constructor(createWorker?: () => WorkerLike) {
    this.createWorker = createWorker ?? (() => new Worker(new URL('./editor-worker.ts', import.meta.url), { type: 'module' }) as unknown as WorkerLike);
  }

  /** Subscribes to worker resets triggered by a request timeout so active editors can re-analyze immediately. */
  onReset(listener: () => void): () => void {
    this.resetListeners.add(listener);
    return () => {
      this.resetListeners.delete(listener);
    };
  }

  /** Allocates a monotonically increasing document version across files and dialect switches. */
  nextVersion(): number {
    return this.nextDocVersion++;
  }

  /** Whether the underlying worker has been created yet (stays false until first editor request). */
  get isStarted(): boolean {
    return this.worker !== null;
  }

  /** Whether the worker has produced at least one response (i.e. `.wasm` finished bootstrapping). */
  isReady(): boolean {
    return this.workerReady;
  }

  /**
   * Stores the latest `GET /api/editor/context` snapshot and pushes it to the worker if already
   * running. If the worker has not been started yet (or is later recreated after a timeout reset),
   * `ensureWorker()` automatically posts this snapshot first before any queued LSP request.
   */
  setContext(contextJson: string): Promise<void> {
    this.latestContextJson = contextJson;
    this.inFlightComplete = null;
    if (!this.worker) {
      return Promise.resolve();
    }
    return this.send<void>({
      type: 'set_context',
      id: this.nextId++,
      version: 0,
      contextJson,
    });
  }

  private ensureWorker(): WorkerLike {
    if (this.worker) return this.worker;
    const worker = this.createWorker();
    worker.onmessage = (event) => this.handleMessage(event.data);
    worker.onerror = (event) => {
      const err = new Error(event.message || 'Editor Web Worker error');
      this.rejectAll(err);
      // Do not notify reset listeners on worker script/runtime errors (e.g. 404 or offline):
      // auto-reanalyzing from `onerror` would create an unbounded worker respawn loop.
      this.resetWorker(false);
    };
    this.worker = worker;
    if (this.latestContextJson !== null) {
      worker.postMessage({
        type: 'set_context',
        id: this.nextId++,
        version: 0,
        contextJson: this.latestContextJson,
      });
    }
    return worker;
  }

  private resetWorker(notifyListeners: boolean): void {
    const hadWorker = this.worker !== null;
    this.workerReady = false;
    this.inFlightComplete = null;
    if (this.worker) {
      this.worker.onmessage = null;
      this.worker.onerror = null;
      this.worker.terminate();
      this.worker = null;
    }
    if (hadWorker && notifyListeners) {
      for (const listener of [...this.resetListeners]) {
        listener();
      }
    }
  }

  private clearPending(id: number): PendingRequest | undefined {
    const entry = this.pending.get(id);
    if (!entry) return undefined;
    if (entry.timer !== null) {
      clearTimeout(entry.timer);
    }
    this.pending.delete(id);
    return entry;
  }

  private rejectAll(error: Error): void {
    const entries = [...this.pending.values()];
    this.pending.clear();
    for (const entry of entries) {
      if (entry.timer !== null) {
        clearTimeout(entry.timer);
      }
      entry.reject(error);
    }
  }

  private supersedeOlder(kind: VersionedKind, version: number): boolean {
    if (version < this.latestVersion[kind]) {
      return false;
    }
    this.latestVersion[kind] = version;
    for (const [id, entry] of this.pending) {
      if (entry.kind === kind && entry.version < version) {
        this.clearPending(id);
        entry.resolve(entry.cancelValue ? entry.cancelValue('superseded') : null);
      }
    }
    return true;
  }

  private handleMessage(message: EditorWorkerResponse): void {
    this.workerReady = true;
    const pending = this.clearPending(message.id);
    if (!pending) return;

    if (message.type === 'error') {
      pending.reject(new Error(message.message));
      return;
    }

    switch (message.type) {
      case 'set_context':
        pending.resolve(undefined);
        return;
      case 'analyze': {
        if (message.version < this.latestVersion.analyze) {
          pending.resolve(null);
          return;
        }
        const output: AnalyzeOutput = {
          version: message.version,
          dialect: message.dialect,
          tokens: message.tokens,
          diagnostics: message.diagnostics,
        };
        pending.resolve(output);
        return;
      }
      case 'format':
      case 'format_range':
        pending.resolve(message.text);
        return;
      case 'complete':
        pending.resolve(message.version < this.latestVersion.complete ? { status: 'superseded' } : { status: 'ok', result: message.result });
        return;
      case 'hover':
        pending.resolve(message.version < this.latestVersion.hover ? null : message.result);
        return;
      case 'definition':
        pending.resolve(message.result);
        return;
      case 'folding_ranges':
        pending.resolve(message.version < this.latestVersion.folding_ranges ? null : message.ranges);
        return;
      case 'document_symbols':
        pending.resolve(message.version < this.latestVersion.document_symbols ? null : message.symbols);
        return;
    }
  }

  /**
   * Analyzes `source` in `dialect` at monotonic `version`.
   *
   * Resolves to `null` when a newer `analyze` request supersedes this `version` before the response
   * is applied, preventing stale out-of-order responses from overwriting newer editor state.
   */
  analyze(source: string, dialect: LedgerDialect, version: number): Promise<AnalyzeOutput | null> {
    if (!this.supersedeOlder('analyze', version)) {
      return Promise.resolve(null);
    }
    return this.send<AnalyzeOutput | null>({
      type: 'analyze',
      id: this.nextId++,
      version,
      source,
      dialect,
    });
  }

  format(source: string, dialect: LedgerDialect, version: number, amountColumn?: number, timeoutMs?: number): Promise<string> {
    return this.send<string>(
      {
        type: 'format',
        id: this.nextId++,
        version,
        source,
        dialect,
        amountColumn,
      },
      timeoutMs,
    );
  }

  formatRange(
    source: string,
    dialect: LedgerDialect,
    version: number,
    startLine: number,
    endLine: number,
    amountColumn?: number,
    timeoutMs?: number,
  ): Promise<string> {
    return this.send<string>(
      {
        type: 'format_range',
        id: this.nextId++,
        version,
        source,
        dialect,
        startLine,
        endLine,
        amountColumn,
      },
      timeoutMs,
    );
  }

  /**
   * Queries completions while preserving the distinction between a genuine worker response (which
   * may have `result: null` on non-completable positions such as comments or numbers), a superseded
   * request, and a timeout. Deduplicates identical in-flight queries for the same source, dialect,
   * cursor offset, and context snapshot so concurrent callers do not cancel one another.
   */
  completeWithStatus(source: string, dialect: LedgerDialect, offset: number, version: number, timeoutMs?: number): Promise<CompleteQueryOutcome> {
    if (
      this.inFlightComplete &&
      version >= this.latestVersion.complete &&
      this.inFlightComplete.source === source &&
      this.inFlightComplete.dialect === dialect &&
      this.inFlightComplete.offset === offset &&
      this.inFlightComplete.contextJson === this.latestContextJson
    ) {
      return this.inFlightComplete.promise;
    }
    this.inFlightComplete = null;
    if (!this.supersedeOlder('complete', version)) {
      return Promise.resolve({ status: 'superseded' });
    }
    const contextJson = this.latestContextJson;
    const promise = this.send<CompleteQueryOutcome>(
      {
        type: 'complete',
        id: this.nextId++,
        version,
        source,
        dialect,
        offset,
      },
      timeoutMs,
      false,
      (reason) => ({ status: reason }),
    );
    const tracked = { source, dialect, offset, contextJson, promise };
    this.inFlightComplete = tracked;
    void promise
      .finally(() => {
        if (this.inFlightComplete === tracked) {
          this.inFlightComplete = null;
        }
      })
      .catch(() => {});
    return promise;
  }

  complete(source: string, dialect: LedgerDialect, offset: number, version: number, timeoutMs?: number): Promise<WasmCompletionList | null> {
    return this.completeWithStatus(source, dialect, offset, version, timeoutMs).then((outcome) => (outcome.status === 'ok' ? outcome.result : null));
  }

  hover(source: string, dialect: LedgerDialect, offset: number, version: number, timeoutMs?: number): Promise<WasmHover | null> {
    if (!this.supersedeOlder('hover', version)) {
      return Promise.resolve(null);
    }
    return this.send<WasmHover | null>(
      {
        type: 'hover',
        id: this.nextId++,
        version,
        source,
        dialect,
        offset,
      },
      timeoutMs,
      false,
    );
  }

  definition(source: string, dialect: LedgerDialect, offset: number, version: number, timeoutMs?: number): Promise<WasmDefinition | null> {
    return this.send<WasmDefinition | null>(
      {
        type: 'definition',
        id: this.nextId++,
        version,
        source,
        dialect,
        offset,
      },
      timeoutMs,
      false,
    );
  }

  foldingRanges(source: string, dialect: LedgerDialect, version: number): Promise<WasmFoldingRange[] | null> {
    if (!this.supersedeOlder('folding_ranges', version)) {
      return Promise.resolve(null);
    }
    return this.send<WasmFoldingRange[] | null>({
      type: 'folding_ranges',
      id: this.nextId++,
      version,
      source,
      dialect,
    });
  }

  documentSymbols(source: string, dialect: LedgerDialect, version: number): Promise<WasmDocumentSymbol[] | null> {
    if (!this.supersedeOlder('document_symbols', version)) {
      return Promise.resolve(null);
    }
    return this.send<WasmDocumentSymbol[] | null>({
      type: 'document_symbols',
      id: this.nextId++,
      version,
      source,
      dialect,
    });
  }

  private send<T>(
    request: EditorWorkerRequest,
    timeoutMs?: number,
    resetOnTimeout = true,
    cancelValue?: (reason: 'superseded' | 'timeout') => unknown,
  ): Promise<T> {
    const worker = this.ensureWorker();
    if (this.worker !== worker) {
      return Promise.reject(new Error('Editor Web Worker error'));
    }
    return new Promise<T>((resolve, reject) => {
      let timer: ReturnType<typeof setTimeout> | null = null;
      // Never arm a timeout while the worker is still bootstrapping / downloading .wasm on a slow
      // connection (unless the caller is a blocking write-path operation like format-on-save).
      // Non-blocking LSP reads (`resetOnTimeout = false`) resolve to `null` (or `cancelValue`) on
      // timeout without terminating or respawning the worker.
      const shouldArmTimer = timeoutMs !== undefined && timeoutMs > 0 && (resetOnTimeout || this.workerReady);
      if (shouldArmTimer) {
        timer = setTimeout(() => {
          if (!resetOnTimeout) {
            const entry = this.clearPending(request.id);
            entry?.resolve(entry.cancelValue ? entry.cancelValue('timeout') : null);
            return;
          }
          const error = new Error(`Editor worker ${request.type} timed out after ${timeoutMs}ms`);
          this.rejectAll(error);
          this.resetWorker(true);
        }, timeoutMs);
      }

      this.pending.set(request.id, {
        kind: request.type,
        version: request.version,
        timer,
        resolve: resolve as (value: unknown) => void,
        reject,
        cancelValue,
      });
      worker.postMessage(request);
    });
  }
}

let sharedClient: EditorWorkerClient | null = null;

/** Shared lazy worker client for `/edit`; the worker itself is not spawned until first request. */
export function getSharedEditorWorkerClient(): EditorWorkerClient {
  if (!sharedClient) {
    sharedClient = new EditorWorkerClient();
  }
  return sharedClient;
}
