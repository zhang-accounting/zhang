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

export type WasmCompletionKind = 'keyword' | 'account' | 'commodity' | 'payee' | 'tag' | 'link' | 'meta_key' | 'option' | 'budget';

export interface WasmCompletionItem {
  label: string;
  kind: WasmCompletionKind;
  detail: string | null;
  insert_text: string;
}

export interface WasmCompletionList {
  from: number;
  to: number;
  items: WasmCompletionItem[];
  is_incomplete: boolean;
}

export interface WasmAmountSymbol {
  number: string;
  commodity: string;
}

export interface WasmPriceSymbol {
  date: string;
  number: string;
  commodity: string;
}

export type WasmHoverContent =
  | {
      kind: 'account';
      name: string;
      status: 'Open' | 'Close';
      open_date: string | null;
      close_date: string | null;
      alias: string | null;
      currencies: string[];
      balances: WasmAmountSymbol[];
    }
  | {
      kind: 'commodity';
      name: string;
      precision: number | null;
      latest_price: WasmPriceSymbol | null;
    }
  | {
      kind: 'directive' | 'option';
      name: string;
      syntax: string;
      description: string;
    };

export interface WasmHover {
  start: number;
  end: number;
  content: WasmHoverContent;
}

export interface WasmDefinition {
  start: number;
  end: number;
  file: string;
  line: number;
}

export type WasmFoldingKind = 'transaction' | 'metadata' | 'comment';

export interface WasmFoldingRange {
  start: number;
  end: number;
  start_line: number;
  end_line: number;
  kind: WasmFoldingKind;
}

export interface WasmDocumentSymbol {
  kind: string;
  name: string;
  detail: string | null;
  date: string | null;
  start: number;
  end: number;
  header_end: number;
  start_line: number;
  end_line: number;
}

export type EditorWorkerRequest =
  | {
      type: 'set_context';
      id: number;
      version: number;
      contextJson: string;
    }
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
    }
  | {
      type: 'complete';
      id: number;
      version: number;
      source: string;
      dialect: LedgerDialect;
      offset: number;
    }
  | {
      type: 'hover';
      id: number;
      version: number;
      source: string;
      dialect: LedgerDialect;
      offset: number;
    }
  | {
      type: 'definition';
      id: number;
      version: number;
      source: string;
      dialect: LedgerDialect;
      offset: number;
    }
  | {
      type: 'folding_ranges';
      id: number;
      version: number;
      source: string;
      dialect: LedgerDialect;
    }
  | {
      type: 'document_symbols';
      id: number;
      version: number;
      source: string;
      dialect: LedgerDialect;
    };

export type EditorWorkerResponse =
  | {
      type: 'set_context';
      id: number;
      version: number;
    }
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
      type: 'complete';
      id: number;
      version: number;
      result: WasmCompletionList | null;
    }
  | {
      type: 'hover';
      id: number;
      version: number;
      result: WasmHover | null;
    }
  | {
      type: 'definition';
      id: number;
      version: number;
      result: WasmDefinition | null;
    }
  | {
      type: 'folding_ranges';
      id: number;
      version: number;
      ranges: WasmFoldingRange[];
    }
  | {
      type: 'document_symbols';
      id: number;
      version: number;
      symbols: WasmDocumentSymbol[];
    }
  | {
      type: 'error';
      id: number;
      version: number;
      message: string;
    };
