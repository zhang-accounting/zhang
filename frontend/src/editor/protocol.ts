/** Supported ledger syntax dialects matching `GET /api/info`'s `format` field. */
export type LedgerDialect = 'zhang' | 'beancount';

/** Normalizes the `format` string from `/api/info` into a dialect accepted by `zhang-editor-wasm`. */
export function normalizeDialect(format: string | null | undefined): LedgerDialect {
  if (typeof format === 'string' && format.trim().toLowerCase() === 'beancount') {
    return 'beancount';
  }
  return 'zhang';
}

export type LoadableLike<T> = { state: 'hasData'; data: T } | { state: 'loading' } | { state: 'hasError'; error: unknown };

/**
 * Resolves the active syntax dialect from a loadable `/api/info` snapshot without flickering back
 * to a default dialect during reloads or transient fetch failures.
 *
 * Returns `null` before the first `/api/info` response arrives so initial analysis waits for the
 * real ledger format instead of flashing wrong-dialect syntax errors.
 */
export function resolveStickyDialect(info: LoadableLike<{ format?: string | null }>, previous: LedgerDialect | null): LedgerDialect | null {
  if (info.state === 'hasData') {
    return normalizeDialect(info.data.format);
  }
  if (previous !== null) {
    return previous;
  }
  return info.state === 'hasError' ? 'zhang' : null;
}

export type WasmDiagnosticSeverity = 'error' | 'warning';

/** Syntax diagnostic emitted by `zhang-editor-wasm` with UTF-16 code unit offsets. */
export interface WasmDiagnostic {
  start: number;
  end: number;
  line: number;
  column: number;
  severity: WasmDiagnosticSeverity;
  message: string;
}

export interface AnalyzeOutput {
  version: number;
  dialect: LedgerDialect;
  /** Flat `[start, end, kind, ...]` semantic token array in UTF-16 code units. */
  tokens: Uint32Array;
  diagnostics: WasmDiagnostic[];
}

export type EditorWorkerRequest =
  | {
      type: 'analyze';
      id: number;
      version: number;
      source: string;
      dialect: LedgerDialect;
    }
  | {
      type: 'format';
      id: number;
      version: number;
      source: string;
      dialect: LedgerDialect;
      amountColumn?: number;
    }
  | {
      type: 'format_range';
      id: number;
      version: number;
      source: string;
      dialect: LedgerDialect;
      startLine: number;
      endLine: number;
      amountColumn?: number;
    };

export type EditorWorkerResponse =
  | {
      type: 'analyze';
      id: number;
      version: number;
      dialect: LedgerDialect;
      tokens: Uint32Array;
      diagnostics: WasmDiagnostic[];
    }
  | {
      type: 'format';
      id: number;
      version: number;
      text: string;
    }
  | {
      type: 'format_range';
      id: number;
      version: number;
      text: string;
    }
  | {
      type: 'error';
      id: number;
      version: number;
      message: string;
    };
