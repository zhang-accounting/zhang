import type { Diagnostic } from '@codemirror/lint';
import type { LedgerError } from '../utils/ledger-errors.ts';
import { type TextChange, computeLineDiffChanges } from './line-diff.ts';
import type { WasmDiagnostic } from './protocol.ts';

export interface DiagnosticDoc {
  readonly length: number;
  readonly lines: number;
  line(number: number): { from: number; to: number; length: number };
}

/** Builds a lightweight `DiagnosticDoc` index over plain UTF-16 text (used for saved-file line lookups). */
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

/**
 * Maps a UTF-16 offset through ascending non-overlapping `TextChange`s.
 *
 * `assoc > 0` pushes a position at an insertion point to the right of inserted text (start of a
 * span); `assoc < 0` keeps it on the left (end of a span).
 */
export function mapOffsetThroughChanges(pos: number, changes: readonly TextChange[], assoc: -1 | 1): number {
  let delta = 0;
  for (const change of changes) {
    if (change.to < pos) {
      delta += change.insert.length - (change.to - change.from);
      continue;
    }
    if (change.from > pos) {
      break;
    }
    // Pure insertion right at `pos`: respect `assoc`.
    if (change.from === change.to) {
      if (assoc > 0) {
        delta += change.insert.length;
      }
      break;
    }
    // Deletion or replacement covering or touching `pos`.
    if (pos === change.from) {
      return change.from + delta;
    }
    if (pos === change.to) {
      return change.from + delta + change.insert.length;
    }
    return assoc < 0 ? change.from + delta : change.from + delta + change.insert.length;
  }
  return pos + delta;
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
 * Maps server ledger errors (`journals.errors`) onto their directive line/column in `doc`.
 *
 * Uses 1-based line/column positions rather than byte offsets because server spans are UTF-8
 * byte offsets while CodeMirror uses UTF-16 code unit offsets.
 */
export function mapServerErrorsToDiagnostics(
  errors: readonly LedgerError[],
  doc: DiagnosticDoc,
  formatTitle: (error: LedgerError) => string,
  sourceLabel: string,
): Diagnostic[] {
  if (doc.lines === 0) return [];
  return errors.map((error) => {
    const rawLine = error.span?.line ?? 1;
    const clampedLine = Math.min(Math.max(rawLine, 1), doc.lines);
    const lineInfo = doc.line(clampedLine);
    const rawColumn = error.span?.column ?? 1;
    const colOffset = rawColumn > 1 ? Math.min(rawColumn - 1, lineInfo.length) : 0;
    const from = lineInfo.from + colOffset;
    const to = lineInfo.to > from ? lineInfo.to : lineInfo.from;
    return {
      from,
      to,
      severity: 'warning',
      source: sourceLabel,
      message: formatTitle(error),
      markClass: 'cm-zhang-diag-ledger',
    };
  });
}

/**
 * Maps server ledger errors (which refer to the last `savedText` on disk) onto `currentText`
 * by projecting each saved range through the line diff from `savedText` to `currentText`.
 *
 * This keeps server diagnostics pinned to the original directive even after lines are inserted
 * or removed above it prior to saving.
 */
export function mapServerErrorsAcrossEdits(
  errors: readonly LedgerError[],
  savedText: string | null,
  currentText: string,
  formatTitle: (error: LedgerError) => string,
  sourceLabel: string,
): Diagnostic[] {
  if (errors.length === 0) return [];
  const baseText = savedText ?? currentText;
  const baseDiagnostics = mapServerErrorsToDiagnostics(errors, docFromText(baseText), formatTitle, sourceLabel);
  if (baseText === currentText) {
    return baseDiagnostics;
  }

  const changes = computeLineDiffChanges(baseText, currentText);
  if (changes.length === 0) {
    return baseDiagnostics;
  }

  const maxLen = currentText.length;
  return baseDiagnostics.map((diag) => {
    const mappedFrom = Math.max(0, Math.min(mapOffsetThroughChanges(diag.from, changes, 1), maxLen));
    const mappedTo = Math.max(mappedFrom, Math.min(mapOffsetThroughChanges(diag.to, changes, -1), maxLen));
    return {
      ...diag,
      from: mappedFrom,
      to: mappedTo,
    };
  });
}

/** Merges real-time Wasm syntax diagnostics with server ledger errors in ascending document order. */
export function mergeDiagnostics(syntax: readonly Diagnostic[], server: readonly Diagnostic[]): Diagnostic[] {
  if (syntax.length === 0 && server.length === 0) return [];
  return [...syntax, ...server].sort((a, b) => a.from - b.from || a.to - b.to);
}
