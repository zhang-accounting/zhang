import type { Diagnostic } from '@codemirror/lint';
import { type ChangeDesc, MapMode } from '@codemirror/state';
import type { LedgerError } from '../utils/ledger-errors.ts';
import type { LedgerDialect, WasmDiagnostic } from './protocol.ts';

export interface DiagnosticDoc {
  readonly length: number;
  readonly lines: number;
  line(number: number): { from: number; to: number; length: number };
}

/** CodeMirror diagnostic augmented with a stable key identifying the originating server `LedgerError`. */
export interface ServerDiagnostic extends Diagnostic {
  readonly serverErrorKey?: string;
}

function serverErrorKeyOf(error: LedgerError, index: number): string {
  return `${index}:${error.id}:${error.error_type}`;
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

/** Normalizes line endings to LF for cross-platform directive matching and CodeMirror sync. */
export function normalizeLf(text: string): string {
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

function lineTextAt(docText: string, doc: DiagnosticDoc, lineNumber: number): string {
  const info = doc.line(lineNumber);
  const raw = docText.slice(info.from, info.to);
  return raw.endsWith('\r') ? raw.slice(0, -1) : raw;
}

/**
 * Matches an indented posting that starts with a `#` or `*` flag followed by horizontal whitespace
 * and a valid ledger account name (mirroring `indented_posting_after_flag` in `zhang-syntax`).
 */
const INDENTED_FLAGGED_POSTING_RE = /^[#*][ \t]+(?:Assets|Liabilities|Equity|Income|Expenses)(?::[^":(), \t\n\r]+)+/;

const DATED_DIRECTIVE_KEYWORDS = new Set([
  'open',
  'close',
  'note',
  'balance',
  'pad',
  'document',
  'price',
  'event',
  'query',
  'commodity',
  'custom',
  'budget',
  'budget-add',
  'budget-transfer',
  'budget-close',
]);

const DATE_PREFIX_RE = /^\d{4}-\d{1,2}-\d{1,2}(?:[ \t]+\d{1,2}:\d{2}(?::\d{2})?)?[ \t]+/;

/** Whether `firstLine` begins a transaction header (the only top-level entry that can take postings). */
function isTransactionHeader(firstLine: string): boolean {
  const match = DATE_PREFIX_RE.exec(firstLine);
  if (!match) return false;
  const rest = firstLine.slice(match[0].length);
  const wordEnd = rest.search(/[ \t]/);
  const word = wordEnd === -1 ? rest : rest.slice(0, wordEnd);
  return word.length > 0 && !DATED_DIRECTIVE_KEYWORDS.has(word);
}

function matchesLineEndOrComment(actualLine: string, expectedLine: string, dialect: LedgerDialect): boolean {
  if (actualLine === expectedLine) return true;
  if (!actualLine.startsWith(expectedLine)) return false;
  const trailing = actualLine.slice(expectedLine.length).trimStart();
  if (trailing === '' || trailing.startsWith(';') || trailing.startsWith('//') || trailing.startsWith('#')) {
    return true;
  }
  if (dialect === 'beancount' && trailing.startsWith('*')) {
    const beforeStar = expectedLine.trimEnd();
    const prevChar = beforeStar[beforeStar.length - 1] ?? '';
    if (prevChar !== ')' && !(prevChar >= '0' && prevChar <= '9')) {
      return true;
    }
  }
  return false;
}

/**
 * Whether an indented non-blank line (`trimmed`) is a whole-line comment in `dialect`, matching
 * `Dialect::comment_prefix` + `indented_posting_after_flag` in `zhang-syntax`:
 * - `;` and `//` are always comments.
 * - `#` is always a comment in `zhang`, and a comment in `beancount` unless inside a transaction
 *   and followed by whitespace and an account name (a `#`-flagged posting).
 * - `*` is a comment only in `beancount` unless inside a transaction and followed by whitespace
 *   and an account name (a `*`-flagged posting).
 */
function isIndentedCommentLine(trimmed: string, dialect: LedgerDialect, isTransaction: boolean): boolean {
  if (trimmed.startsWith(';') || trimmed.startsWith('//')) {
    return true;
  }
  if (trimmed.startsWith('#')) {
    return dialect === 'zhang' || !isTransaction || !INDENTED_FLAGGED_POSTING_RE.test(trimmed);
  }
  if (dialect === 'beancount' && trimmed.startsWith('*')) {
    return !isTransaction || !INDENTED_FLAGGED_POSTING_RE.test(trimmed);
  }
  return false;
}

/**
 * Returns true if indented non-blank, non-comment body lines (additional postings or metadata)
 * continue immediately after `startLine`, meaning the directive in `docText` extends past the
 * matched `source` block.
 */
function hasDirectiveContinuationBody(docText: string, doc: DiagnosticDoc, startLine: number, dialect: LedgerDialect, isTransaction: boolean): boolean {
  for (let lineNum = startLine; lineNum <= doc.lines; lineNum++) {
    const line = lineTextAt(docText, doc, lineNum);
    if (line.length === 0 || (line[0] !== ' ' && line[0] !== '\t')) {
      return false;
    }
    const trimmed = line.trim();
    if (trimmed === '') {
      return false;
    }
    if (isIndentedCommentLine(trimmed, dialect, isTransaction)) {
      if (!isTransaction) {
        return false;
      }
      continue;
    }
    return true;
  }
  return false;
}

function matchesSourceAtLine(
  docText: string,
  doc: DiagnosticDoc,
  lineNumber: number,
  column: number,
  sourceLines: readonly string[],
  dialect: LedgerDialect,
): boolean {
  if (sourceLines.length === 0 || lineNumber < 1 || lineNumber + sourceLines.length - 1 > doc.lines) {
    return false;
  }
  const firstLine = lineTextAt(docText, doc, lineNumber);
  const colOffset = column > 1 ? Math.min(column - 1, firstLine.length) : 0;
  const isTransaction = isTransactionHeader(sourceLines[0]);

  if (sourceLines.length === 1) {
    if (!matchesLineEndOrComment(firstLine.slice(colOffset), sourceLines[0], dialect)) {
      return false;
    }
    return column > 1 || !hasDirectiveContinuationBody(docText, doc, lineNumber + 1, dialect, isTransaction);
  }

  if (firstLine.slice(colOffset) !== sourceLines[0]) {
    return false;
  }
  for (let i = 1; i < sourceLines.length - 1; i++) {
    if (lineTextAt(docText, doc, lineNumber + i) !== sourceLines[i]) {
      return false;
    }
  }
  const lastLine = lineTextAt(docText, doc, lineNumber + sourceLines.length - 1);
  if (!matchesLineEndOrComment(lastLine, sourceLines[sourceLines.length - 1], dialect)) {
    return false;
  }
  return column > 1 || !hasDirectiveContinuationBody(docText, doc, lineNumber + sourceLines.length, dialect, isTransaction);
}

/**
 * Resolves the `[from, to]` range of a server ledger error in `docText`.
 *
 * When the error carries its directive `source` text, verifies the full directive block (not only
 * its header line) so deleting an errored transaction never misattributes its warning onto a
 * sibling transaction with an identical header line. If the full directive shifted cleanly to a
 * unique location in `docText`, relocates onto its first line; otherwise returns `null` to omit
 * the stale marker.
 */
function resolveServerErrorRange(
  error: LedgerError,
  docText: string,
  doc: DiagnosticDoc,
  allowUnverifiedLine: boolean,
  dialect: LedgerDialect,
): { from: number; to: number } | null {
  if (doc.lines === 0) return null;

  const rawLine = error.span?.line;
  const rawColumn = error.span?.column ?? 1;
  const source = error.span?.content ? normalizeLf(error.span.content).replace(/\n+$/, '') : '';
  const sourceLines = source === '' ? [] : source.split('\n');

  const rangeOnLine = (lineNumber: number, column: number) => {
    const clampedLine = Math.min(Math.max(lineNumber, 1), doc.lines);
    const lineInfo = doc.line(clampedLine);
    const lineEnd = lineInfo.to > lineInfo.from && docText[lineInfo.to - 1] === '\r' ? lineInfo.to - 1 : lineInfo.to;
    const lineLength = lineEnd - lineInfo.from;
    const colOffset = column > 1 ? Math.min(column - 1, lineLength) : 0;
    const from = lineInfo.from + colOffset;
    const to = lineEnd > from ? lineEnd : lineInfo.from;
    return { from, to };
  };

  if (rawLine != null && rawLine >= 1 && rawLine <= doc.lines) {
    if (source === '') {
      return allowUnverifiedLine ? rangeOnLine(rawLine, rawColumn) : null;
    }
    if (matchesSourceAtLine(docText, doc, rawLine, rawColumn, sourceLines, dialect)) {
      return rangeOnLine(rawLine, rawColumn);
    }
  } else if (source === '') {
    if (!allowUnverifiedLine) return null;
    return rangeOnLine(rawLine ?? 1, rawColumn);
  }

  // Reported line no longer matches the full directive `source` (e.g. shifted lines or failed reload).
  // Relocate only if the full directive block occurs uniquely once in `docText`.
  if (sourceLines.length > 0) {
    let matchedLine: number | null = null;
    const maxStartLine = doc.lines - sourceLines.length + 1;
    for (let lineNum = 1; lineNum <= maxStartLine; lineNum++) {
      if (matchesSourceAtLine(docText, doc, lineNum, rawColumn, sourceLines, dialect)) {
        if (matchedLine !== null) {
          return null;
        }
        matchedLine = lineNum;
      }
    }
    if (matchedLine !== null) {
      return rangeOnLine(matchedLine, rawColumn);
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
  dialect: LedgerDialect = 'zhang',
): ServerDiagnostic[] {
  const doc = docFromText(docText);
  if (doc.lines === 0) return [];
  const mapped: ServerDiagnostic[] = [];
  for (let i = 0; i < errors.length; i++) {
    const error = errors[i];
    const range = resolveServerErrorRange(error, docText, doc, allowUnverifiedLine, dialect);
    if (!range) continue;
    mapped.push({
      from: range.from,
      to: range.to,
      severity: 'warning',
      source: sourceLabel,
      message: formatTitle(error),
      markClass: 'cm-zhang-diag-ledger',
      serverErrorKey: serverErrorKeyOf(error, i),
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

/**
 * After an Undo/Redo transaction while the buffer may still contain other unsaved edits, reconciles
 * active server diagnostics against verified directive matches in `docText`:
 * - Replaces any existing diagnostic sharing the same `serverErrorKey` with its verified range so
 *   edits + Undo on a header line never duplicate the same error.
 * - Restores any verified server diagnostic that had been dropped when its directive was deleted.
 *
 * Returns `null` when nothing changed so the editor avoids unnecessary dispatches.
 */
export function restoreMissingServerDiagnostics(
  currentServer: readonly ServerDiagnostic[],
  errors: readonly LedgerError[],
  docText: string,
  formatTitle: (error: LedgerError) => string,
  sourceLabel: string,
  dialect: LedgerDialect = 'zhang',
): ServerDiagnostic[] | null {
  if (errors.length === 0) return null;
  const verified = mapServerErrorsToDiagnostics(errors, docText, formatTitle, sourceLabel, false, dialect);
  if (verified.length === 0) return null;

  const verifiedByKey = new Map<string, ServerDiagnostic>();
  for (const diag of verified) {
    if (diag.serverErrorKey) {
      verifiedByKey.set(diag.serverErrorKey, diag);
    }
  }

  const next: ServerDiagnostic[] = [];
  const seenKeys = new Set<string>();
  let changed = false;

  for (const existing of currentServer) {
    const key = existing.serverErrorKey;
    if (key && seenKeys.has(key)) {
      changed = true;
      continue;
    }
    if (key) {
      seenKeys.add(key);
      const updated = verifiedByKey.get(key);
      if (updated) {
        if (updated.from !== existing.from || updated.to !== existing.to || updated.message !== existing.message) {
          changed = true;
        }
        next.push(updated);
        continue;
      }
    }
    next.push(existing);
  }

  for (const candidate of verified) {
    const key = candidate.serverErrorKey;
    if (key && seenKeys.has(key)) continue;
    if (!key && next.some((existing) => existing.from === candidate.from && existing.to === candidate.to && existing.message === candidate.message)) {
      continue;
    }
    if (key) seenKeys.add(key);
    next.push(candidate);
    changed = true;
  }

  if (!changed) return null;
  return next.sort((a, b) => a.from - b.from || a.to - b.to);
}
