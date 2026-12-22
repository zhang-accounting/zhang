import initWasm, { analyze, format, format_range } from '@editor-wasm/zhang_editor_wasm.js';
import wasmUrl from '@editor-wasm/zhang_editor_wasm_bg.wasm?url';
import type { EditorWorkerRequest, EditorWorkerResponse, WasmDiagnostic } from './protocol';

interface WorkerScope {
  onmessage: ((event: MessageEvent<EditorWorkerRequest>) => void) | null;
  postMessage(message: EditorWorkerResponse, transfer?: Transferable[]): void;
}

const workerScope = self as unknown as WorkerScope;

let initPromise: Promise<unknown> | null = null;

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

workerScope.onmessage = async (event: MessageEvent<EditorWorkerRequest>) => {
  const request = event.data;
  try {
    await ensureInitialized();
    switch (request.type) {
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
};
