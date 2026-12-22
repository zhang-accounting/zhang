import type { Diagnostic } from '@codemirror/lint';
import { type ChangeDesc, MapMode } from '@codemirror/state';
import type { LedgerError } from '../utils/ledger-errors.ts';
import type { WasmDiagnostic } from './protocol.ts';

export interface DiagnosticDoc {
  readonly length: number;
  readonly lines: number;
  line(number: number): { from: number; to: number; length: number };
}

/** Builds a lightweight `DiagnosticDoc` index over plain UTF-16 text. */
export function docFromText(text: string): DiagnosticDoc {
  const rawLines = text.split('\n');
  const lines: Array<{ from: number; to: number; length: number }> = [];
  let offset = 0;
  for (const line of rawLines) {
    lines.push({ from: offset, to: offset + line.length, length: line.length });
    offset += line.length + 1;
  }
  return {
    length: text.length,
    lines: lines.length,
    line(number: number) {
      return lines[number - 1];
    },
  };
}

/** Normalizes line endings to LF for cross-platform directive source matching. */
function normalizeLf(text: string): string {
  return text.includes('\r') ? text.replace(/\r\n?/g, '\n') : text;
}

/** Normalizes a ledger-relative path so `GET /api/files` entries and `journals.errors` filenames match reliably. */
export function normalizeLedgerFilePath(filePath: string): string {
  return filePath.replace(/\\/g, '/').replace(/^\.\//, '');
}

/** Filters server-reported ledger errors down to those originating in `filePath`. */
export function filterServerErrorsForFile(errors: readonly LedgerError[], filePath: string): LedgerError[] {
  const target = normalizeLedgerFilePath(filePath);
  if (!target) return [];
  return errors.filter((err) => {
    const filename = err.span?.filename;
    if (!filename) return false;
    return normalizeLedgerFilePath(filename) === target;
  });
}

/** Converts Wasm UTF-16 syntax diagnostics into CodeMirror lint diagnostics. */
export function mapWasmDiagnostics(items: readonly WasmDiagnostic[], doc: DiagnosticDoc, sourceLabel: string): Diagnostic[] {
  const docLength = doc.length;
  return items.map((item) => {
    const clampedFrom = Math.max(0, Math.min(item.start, docLength));
    let clampedTo = Math.max(clampedFrom, Math.min(item.end, docLength));
    if (clampedTo === clampedFrom && docLength > 0) {
      clampedTo = Math.min(clampedFrom + 1, docLength);
    }
    return {
      from: clampedFrom,
      to: clampedTo,
      severity: item.severity,
      source: sourceLabel,
      message: item.message,
      markClass: 'cm-zhang-diag-syntax',
    };
  });
}

/**
 * Resolves the `[from, to]` range of a server ledger error in `docText`.
 *
 * When the error carries its directive `source` text, verifies that the target line still matches
 * that directive so stale errors from a failed server reload are never misattributed to a
 * different transaction. If the directive shifted cleanly to a unique location in `docText`,
 * relocates onto its first line; otherwise returns `null` to omit the stale marker.
 */
function resolveServerErrorRange(error: LedgerError, docText: string, doc: DiagnosticDoc, allowUnverifiedLine: boolean): { from: number; to: number } | null {
  if (doc.lines === 0) return null;

  const rawLine = error.span?.line;
  const rawColumn = error.span?.column ?? 1;
  const source = error.span?.content ? normalizeLf(error.span.content) : '';
  const firstSourceLine = source.split('\n')[0]?.trim() ?? '';

  const rangeOnLine = (lineNumber: number, column: number) => {
    const clampedLine = Math.min(Math.max(lineNumber, 1), doc.lines);
    const lineInfo = doc.line(clampedLine);
    const colOffset = column > 1 ? Math.min(column - 1, lineInfo.length) : 0;
    const from = lineInfo.from + colOffset;
    const to = lineInfo.to > from ? lineInfo.to : lineInfo.from;
    return { from, to, lineInfo };
  };

  if (rawLine != null && rawLine >= 1 && rawLine <= doc.lines) {
    const candidate = rangeOnLine(rawLine, rawColumn);
    if (source === '') {
      return allowUnverifiedLine ? { from: candidate.from, to: candidate.to } : null;
    }
    // Check full directive match at the reported line first, then trimmed first-line match.
    const docSlice = normalizeLf(docText.slice(candidate.lineInfo.from, candidate.lineInfo.from + source.length));
    const lineText = docText.slice(candidate.lineInfo.from, candidate.lineInfo.to).trim();
    if (docSlice === source || (firstSourceLine !== '' && lineText === firstSourceLine)) {
      return { from: candidate.from, to: candidate.to };
    }
  } else if (source === '') {
    if (!allowUnverifiedLine) return null;
    const fallback = rangeOnLine(rawLine ?? 1, rawColumn);
    return { from: fallback.from, to: fallback.to };
  }

  // Reported line no longer matches `source` (for example after a save whose server reload failed).
  // Relocate only if the full directive source occurs uniquely once in the document.
  if (source !== '') {
    const normalizedDoc = normalizeLf(docText);
    const firstMatch = normalizedDoc.indexOf(source);
    if (firstMatch !== -1 && normalizedDoc.indexOf(source, firstMatch + 1) === -1) {
      const firstLineEnd = normalizedDoc.indexOf('\n', firstMatch);
      const lineEnd = firstLineEnd === -1 ? normalizedDoc.length : firstLineEnd;
      const from = Math.min(firstMatch, docText.length);
      const to = Math.min(Math.max(from, lineEnd), docText.length);
      return { from, to };
    }
  }

  return null;
}

/**
 * Maps server ledger errors (`journals.errors`) onto their verified directive line/column in
 * `docText`.
 *
 * Uses 1-based line/column positions rather than byte offsets because server spans are UTF-8
 * byte offsets while CodeMirror uses UTF-16 code unit offsets. Pass `allowUnverifiedLine = false`
 * when a server reload failed so errors without matching `source` are never placed on the wrong
 * directive.
 */
export function mapServerErrorsToDiagnostics(
  errors: readonly LedgerError[],
  docText: string,
  formatTitle: (error: LedgerError) => string,
  sourceLabel: string,
  allowUnverifiedLine = true,
): Diagnostic[] {
  const doc = docFromText(docText);
  if (doc.lines === 0) return [];
  const mapped: Diagnostic[] = [];
  for (const error of errors) {
    const range = resolveServerErrorRange(error, docText, doc, allowUnverifiedLine);
    if (!range) continue;
    mapped.push({
      from: range.from,
      to: range.to,
      severity: 'warning',
      source: sourceLabel,
      message: formatTitle(error),
      markClass: 'cm-zhang-diag-ledger',
    });
  }
  return mapped;
}

/**
 * Maps active diagnostics through a CodeMirror `ChangeDesc`.
 *
 * When `dropDeleted` is true, any diagnostic whose original non-empty range was completely deleted
 * or replaced (`mappedTo <= mappedFrom`) is dropped instead of collapsing onto an adjacent line.
 */
export function mapDiagnosticsThroughChanges(
  diagnostics: readonly Diagnostic[],
  changes: ChangeDesc,
  dropDeleted: boolean,
): { items: Diagnostic[]; dropped: boolean } {
  if (diagnostics.length === 0) {
    return { items: [], dropped: false };
  }
  const next: Diagnostic[] = [];
  let dropped = false;
  const maxLen = changes.newLength;

  for (const diag of diagnostics) {
    const hadSpan = diag.to > diag.from;
    if (dropDeleted && hadSpan) {
      const startTracked = changes.mapPos(diag.from, 1, MapMode.TrackDel);
      const endTracked = changes.mapPos(diag.to, -1, MapMode.TrackDel);
      if (startTracked === null && endTracked === null) {
        dropped = true;
        continue;
      }
    }

    const mappedFrom = Math.max(0, Math.min(changes.mapPos(diag.from, 1), maxLen));
    const mappedTo = Math.max(0, Math.min(changes.mapPos(diag.to, -1), maxLen));

    if (dropDeleted && hadSpan && mappedTo <= mappedFrom) {
      dropped = true;
      continue;
    }

    next.push({
      ...diag,
      from: mappedFrom,
      to: Math.max(mappedFrom, mappedTo),
    });
  }

  return { items: next, dropped };
}

/** Merges real-time Wasm syntax diagnostics with server ledger errors in ascending document order. */
export function mergeDiagnostics(syntax: readonly Diagnostic[], server: readonly Diagnostic[]): Diagnostic[] {
  if (syntax.length === 0 && server.length === 0) return [];
  return [...syntax, ...server].sort((a, b) => a.from - b.from || a.to - b.to);
}

/**
 * Returns true when the editor buffer transitions from dirty back to the exact same `saved`
 * snapshot (for example after Undo or Discard), so server diagnostics dropped when their
 * directive was deleted can be immediately restored without firing on saves or normal typing.
 */
export function shouldRestoreServerDiagnosticsOnClean(prevDirty: boolean, nextDirty: boolean, prevSaved: string | null, nextSaved: string | null): boolean {
  return prevDirty && !nextDirty && nextSaved !== null && prevSaved === nextSaved;
}
