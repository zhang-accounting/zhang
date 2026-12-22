/** A CodeMirror-compatible text change in UTF-16 document offsets. */
export interface TextChange {
  from: number;
  to: number;
  insert: string;
}

interface LineSlice {
  text: string;
  start: number;
  end: number;
}

const MAX_LCS_CELLS = 250_000;

/** Splits `text` into line slices including each line's trailing newline (`\n` / `\r\n`). */
function splitLinesWithOffsets(text: string): LineSlice[] {
  const lines: LineSlice[] = [];
  let start = 0;
  for (let i = 0; i < text.length; i++) {
    if (text.charCodeAt(i) === 10) {
      lines.push({ text: text.slice(start, i + 1), start, end: i + 1 });
      start = i + 1;
    }
  }
  if (start < text.length || lines.length === 0) {
    lines.push({ text: text.slice(start), start, end: text.length });
  }
  return lines;
}

/** Computes a single minimal intra-line change by trimming common prefix and suffix characters. */
function diffSingleLine(oldLine: LineSlice, newText: string): TextChange | null {
  const oldText = oldLine.text;
  if (oldText === newText) return null;

  let prefix = 0;
  const maxPrefix = Math.min(oldText.length, newText.length);
  while (prefix < maxPrefix && oldText.charCodeAt(prefix) === newText.charCodeAt(prefix)) {
    prefix++;
  }

  let oldEnd = oldText.length;
  let newEnd = newText.length;
  while (oldEnd > prefix && newEnd > prefix && oldText.charCodeAt(oldEnd - 1) === newText.charCodeAt(newEnd - 1)) {
    oldEnd--;
    newEnd--;
  }

  return {
    from: oldLine.start + prefix,
    to: oldLine.start + oldEnd,
    insert: newText.slice(prefix, newEnd),
  };
}

function pushHunkChanges(
  changes: TextChange[],
  oldLines: LineSlice[],
  oldStart: number,
  oldEnd: number,
  newLines: LineSlice[],
  newStart: number,
  newEnd: number,
) {
  const oldCount = oldEnd - oldStart;
  const newCount = newEnd - newStart;
  if (oldCount === 0 && newCount === 0) return;

  // When line counts match (the common case for whitespace/alignment formatting), diff each line
  // individually so the editor cursor stays anchored to the surrounding text.
  if (oldCount === newCount) {
    for (let i = 0; i < oldCount; i++) {
      const change = diffSingleLine(oldLines[oldStart + i], newLines[newStart + i].text);
      if (change) changes.push(change);
    }
    return;
  }

  const from = oldCount > 0 ? oldLines[oldStart].start : oldStart < oldLines.length ? oldLines[oldStart].start : oldLines[oldLines.length - 1].end;
  const to = oldCount > 0 ? oldLines[oldEnd - 1].end : from;
  let insert = '';
  for (let i = newStart; i < newEnd; i++) {
    insert += newLines[i].text;
  }
  changes.push({ from, to, insert });
}

/**
 * Computes minimal line-based CodeMirror changes transforming `before` into `after`.
 *
 * Unchanged lines are untouched and 1-to-1 reformatted lines emit minimal intra-line edits,
 * preserving cursor placement and enabling single-step Undo in CodeMirror.
 */
export function computeLineDiffChanges(before: string, after: string): TextChange[] {
  if (before === after) return [];

  const oldLines = splitLinesWithOffsets(before);
  const newLines = splitLinesWithOffsets(after);

  let prefix = 0;
  const minLen = Math.min(oldLines.length, newLines.length);
  while (prefix < minLen && oldLines[prefix].text === newLines[prefix].text) {
    prefix++;
  }

  let oldTail = oldLines.length;
  let newTail = newLines.length;
  while (oldTail > prefix && newTail > prefix && oldLines[oldTail - 1].text === newLines[newTail - 1].text) {
    oldTail--;
    newTail--;
  }

  const oldMidLen = oldTail - prefix;
  const newMidLen = newTail - prefix;
  const changes: TextChange[] = [];

  if (oldMidLen === 0 || newMidLen === 0 || oldMidLen * newMidLen > MAX_LCS_CELLS) {
    pushHunkChanges(changes, oldLines, prefix, oldTail, newLines, prefix, newTail);
    return changes;
  }

  // Standard LCS dynamic programming on trimmed middle lines.
  const cols = newMidLen + 1;
  const dp = new Int32Array((oldMidLen + 1) * cols);
  for (let i = oldMidLen - 1; i >= 0; i--) {
    const oldText = oldLines[prefix + i].text;
    const row = i * cols;
    const nextRow = (i + 1) * cols;
    for (let j = newMidLen - 1; j >= 0; j--) {
      if (oldText === newLines[prefix + j].text) {
        dp[row + j] = dp[nextRow + j + 1] + 1;
      } else {
        const down = dp[nextRow + j];
        const right = dp[row + j + 1];
        dp[row + j] = down >= right ? down : right;
      }
    }
  }

  // Walk the LCS table to emit hunks between matching lines.
  let i = 0;
  let j = 0;
  let hunkOldStart = prefix;
  let hunkNewStart = prefix;

  while (i < oldMidLen && j < newMidLen) {
    if (oldLines[prefix + i].text === newLines[prefix + j].text) {
      pushHunkChanges(changes, oldLines, hunkOldStart, prefix + i, newLines, hunkNewStart, prefix + j);
      i++;
      j++;
      hunkOldStart = prefix + i;
      hunkNewStart = prefix + j;
    } else if (dp[(i + 1) * cols + j] >= dp[i * cols + j + 1]) {
      i++;
    } else {
      j++;
    }
  }

  pushHunkChanges(changes, oldLines, hunkOldStart, oldTail, newLines, hunkNewStart, newTail);
  return changes;
}

/** Applies ascending non-overlapping `TextChange`s to `source` (used by tests to verify diff fidelity). */
export function applyTextChanges(source: string, changes: readonly TextChange[]): string {
  let result = '';
  let cursor = 0;
  for (const change of changes) {
    if (change.from < cursor || change.to < change.from || change.to > source.length) {
      throw new Error(`Invalid change range [${change.from}, ${change.to}] at cursor ${cursor}`);
    }
    result += source.slice(cursor, change.from) + change.insert;
    cursor = change.to;
  }
  result += source.slice(cursor);
  return result;
}

export interface LineLookupDoc {
  lineAt(pos: number): { number: number; from: number };
}

/**
 * Converts a non-empty CodeMirror selection `[from, to]` into a 1-based inclusive line range.
 *
 * When a selection ends right at column 0 of the following line, that trailing line is excluded.
 * Returns `null` when the selection is empty (`from === to`).
 */
export function selectionLineRange(doc: LineLookupDoc, from: number, to: number): { startLine: number; endLine: number } | null {
  if (from === to) return null;
  const start = Math.min(from, to);
  const end = Math.max(from, to);
  const startLine = doc.lineAt(start).number;
  const endLineInfo = doc.lineAt(end);
  const endLine = end > start && end === endLineInfo.from ? doc.lineAt(end - 1).number : endLineInfo.number;
  return { startLine, endLine: Math.max(startLine, endLine) };
}
