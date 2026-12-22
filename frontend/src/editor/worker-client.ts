import type { AnalyzeOutput, EditorWorkerRequest, EditorWorkerResponse, LedgerDialect } from './protocol.ts';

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
}

/**
 * Lazy Web Worker client for `zhang-editor-wasm`.
 *
 * Spawns the underlying module worker on first request, discards stale `analyze` responses whose
 * `version` has already been superseded, and resets the worker when a timed request hangs.
 */
export class EditorWorkerClient {
  private readonly createWorker: () => WorkerLike;
  private worker: WorkerLike | null = null;
  private nextId = 1;
  private nextDocVersion = 1;
  private latestAnalyzeVersion = 0;
  private pending = new Map<number, PendingRequest>();
  private resetListeners = new Set<() => void>();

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
    return worker;
  }

  private resetWorker(notifyListeners: boolean): void {
    const hadWorker = this.worker !== null;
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

  private handleMessage(message: EditorWorkerResponse): void {
    const pending = this.clearPending(message.id);
    if (!pending) return;

    if (message.type === 'error') {
      pending.reject(new Error(message.message));
      return;
    }

    if (message.type === 'analyze') {
      if (message.version < this.latestAnalyzeVersion) {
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

    pending.resolve(message.text);
  }

  /**
   * Analyzes `source` in `dialect` at monotonic `version`.
   *
   * Resolves to `null` when a newer `analyze` request supersedes this `version` before the response
   * is applied, preventing stale out-of-order responses from overwriting newer editor state.
   */
  analyze(source: string, dialect: LedgerDialect, version: number): Promise<AnalyzeOutput | null> {
    if (version < this.latestAnalyzeVersion) {
      return Promise.resolve(null);
    }
    this.latestAnalyzeVersion = version;

    // Resolve any older in-flight analyze requests immediately as superseded.
    for (const [id, entry] of this.pending) {
      if (entry.kind === 'analyze' && entry.version < version) {
        this.clearPending(id);
        entry.resolve(null);
      }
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

  private send<T>(request: EditorWorkerRequest, timeoutMs?: number): Promise<T> {
    const worker = this.ensureWorker();
    return new Promise<T>((resolve, reject) => {
      let timer: ReturnType<typeof setTimeout> | null = null;
      if (timeoutMs !== undefined && timeoutMs > 0) {
        timer = setTimeout(() => {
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
