import initWasm, {
  analyze,
  complete,
  definition,
  document_symbols,
  folding_ranges,
  format,
  format_range,
  hover,
  set_context,
} from '@editor-wasm/zhang_editor_wasm.js';
import wasmUrl from '@editor-wasm/zhang_editor_wasm_bg.wasm?url';
import type {
  EditorWorkerRequest,
  EditorWorkerResponse,
  WasmCompletionList,
  WasmDefinition,
  WasmDiagnostic,
  WasmDocumentSymbol,
  WasmFoldingRange,
  WasmHover,
} from './protocol';

interface WorkerScope {
  onmessage: ((event: MessageEvent<EditorWorkerRequest>) => void) | null;
  postMessage(message: EditorWorkerResponse, transfer?: Transferable[]): void;
}

const workerScope = self as unknown as WorkerScope;

let initPromise: Promise<unknown> | null = null;
// Serialize message execution in strict FIFO order so a `set_context` message always completes
// before any subsequent `complete`, `hover`, or `definition` request observes the snapshot.
let executionQueue: Promise<void> = Promise.resolve();

function ensureInitialized(): Promise<unknown> {
  if (!initPromise) {
    initPromise = initWasm({ module_or_path: wasmUrl }).catch((error) => {
      initPromise = null;
      throw error;
    });
  }
  return initPromise;
}

function parseDiagnostics(json: string): WasmDiagnostic[] {
  const parsed: unknown = JSON.parse(json);
  if (!Array.isArray(parsed)) return [];
  return parsed.filter(
    (item): item is WasmDiagnostic =>
      typeof item === 'object' &&
      item !== null &&
      typeof (item as WasmDiagnostic).start === 'number' &&
      typeof (item as WasmDiagnostic).end === 'number' &&
      typeof (item as WasmDiagnostic).line === 'number' &&
      typeof (item as WasmDiagnostic).column === 'number' &&
      typeof (item as WasmDiagnostic).message === 'string' &&
      ((item as WasmDiagnostic).severity === 'error' || (item as WasmDiagnostic).severity === 'warning'),
  );
}

function parseNullableJson<T>(json: string): T | null {
  if (!json || json === 'null') return null;
  const parsed: unknown = JSON.parse(json);
  return parsed && typeof parsed === 'object' ? (parsed as T) : null;
}

function parseArrayJson<T>(json: string): T[] {
  if (!json) return [];
  const parsed: unknown = JSON.parse(json);
  return Array.isArray(parsed) ? (parsed as T[]) : [];
}

async function handleRequest(request: EditorWorkerRequest): Promise<void> {
  try {
    await ensureInitialized();
    switch (request.type) {
      case 'set_context': {
        set_context(request.contextJson);
        workerScope.postMessage({
          type: 'set_context',
          id: request.id,
          version: request.version,
        });
        return;
      }
      case 'analyze': {
        const result = analyze(request.source, request.dialect);
        let tokens: Uint32Array;
        let diagnosticsJson: string;
        try {
          tokens = result.tokens();
          diagnosticsJson = result.diagnostics_json();
        } finally {
          result.free();
        }
        const diagnostics = parseDiagnostics(diagnosticsJson);
        workerScope.postMessage(
          {
            type: 'analyze',
            id: request.id,
            version: request.version,
            dialect: request.dialect,
            tokens,
            diagnostics,
          },
          [tokens.buffer],
        );
        return;
      }
      case 'format': {
        const text = format(request.source, request.dialect, request.amountColumn ?? undefined);
        workerScope.postMessage({
          type: 'format',
          id: request.id,
          version: request.version,
          text,
        });
        return;
      }
      case 'format_range': {
        const text = format_range(request.source, request.dialect, request.startLine, request.endLine, request.amountColumn ?? undefined);
        workerScope.postMessage({
          type: 'format_range',
          id: request.id,
          version: request.version,
          text,
        });
        return;
      }
      case 'complete': {
        const raw = complete(request.source, request.dialect, request.offset);
        workerScope.postMessage({
          type: 'complete',
          id: request.id,
          version: request.version,
          result: parseNullableJson<WasmCompletionList>(raw),
        });
        return;
      }
      case 'hover': {
        const raw = hover(request.source, request.dialect, request.offset);
        workerScope.postMessage({
          type: 'hover',
          id: request.id,
          version: request.version,
          result: parseNullableJson<WasmHover>(raw),
        });
        return;
      }
      case 'definition': {
        const raw = definition(request.source, request.dialect, request.offset);
        workerScope.postMessage({
          type: 'definition',
          id: request.id,
          version: request.version,
          result: parseNullableJson<WasmDefinition>(raw),
        });
        return;
      }
      case 'folding_ranges': {
        const raw = folding_ranges(request.source, request.dialect);
        workerScope.postMessage({
          type: 'folding_ranges',
          id: request.id,
          version: request.version,
          ranges: parseArrayJson<WasmFoldingRange>(raw),
        });
        return;
      }
      case 'document_symbols': {
        const raw = document_symbols(request.source, request.dialect);
        workerScope.postMessage({
          type: 'document_symbols',
          id: request.id,
          version: request.version,
          symbols: parseArrayJson<WasmDocumentSymbol>(raw),
        });
        return;
      }
    }
  } catch (error) {
    const message = error instanceof Error ? error.message : String(error);
    workerScope.postMessage({
      type: 'error',
      id: request.id,
      version: request.version,
      message,
    });
  }
}

workerScope.onmessage = (event: MessageEvent<EditorWorkerRequest>) => {
  const request = event.data;
  executionQueue = executionQueue.then(() => handleRequest(request));
};
