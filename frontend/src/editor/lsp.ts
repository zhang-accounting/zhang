import {
  type Completion,
  type CompletionContext,
  type CompletionResult,
  acceptCompletion,
  autocompletion,
  closeCompletion,
  completionKeymap,
  completionStatus,
  currentCompletions,
  insertCompletionText,
  moveCompletionSelection,
  pickedCompletion,
} from '@codemirror/autocomplete';
import { foldGutter, foldKeymap, foldService, indentUnit } from '@codemirror/language';
import { type ChangeDesc, type Extension, Prec, StateEffect, StateField } from '@codemirror/state';
import { Decoration, type DecorationSet, EditorView, ViewPlugin, type ViewUpdate, hoverTooltip, keymap } from '@codemirror/view';
import { normalizeLedgerFilePath } from './diagnostics.ts';
import type { LedgerDialect, WasmCompletionList, WasmDefinition, WasmDocumentSymbol, WasmFoldingRange, WasmHoverContent } from './protocol.ts';
import type { CompleteQueryOutcome, EditorWorkerClient } from './worker-client.ts';

const COMPLETION_TIMEOUT_MS = 2000;
const MAX_PENDING_TAB_RETRIES = 2;
const HOVER_TIMEOUT_MS = 2000;
const DEFINITION_TIMEOUT_MS = 2000;
const DEFINITION_HOVER_THROTTLE_MS = 40;

export interface HoverLabels {
  statusOpen: string;
  statusClosed: string;
  alias: string;
  opened: string;
  closed: string;
  currencies: string;
  balance: string;
  commodity: string;
  precision: string;
  latestPrice: string;
  directive: string;
  option: string;
  goToDefinitionHint: string;
}

export interface LineDocLike {
  lineAt(pos: number): { from: number; text: string };
}

/**
 * Decides whether a completion request should be sent to the worker at `pos`.
 *
 * - Never triggers while an IME composition session is active.
 * - Explicit invocations (`Ctrl+Space`) always trigger, including on blank or indented lines.
 * - Implicit typing triggers only when a non-whitespace character immediately precedes the cursor,
 *   so pressing Enter or spacing on a blank/indented line never hijacks navigation.
 */
export function shouldTriggerCompletion(doc: LineDocLike, pos: number, explicit: boolean, composing: boolean): boolean {
  if (composing) return false;
  if (explicit) return true;
  const line = doc.lineAt(pos);
  if (pos <= line.from) return false;
  const charBefore = line.text[pos - line.from - 1];
  return charBefore !== undefined && !/\s/.test(charBefore);
}

/**
 * Returns true when the text currently between `[list.from, list.to]` already equals any candidate's
 * `insert_text` verbatim, so automatic completion does not pop up once a complete token is typed.
 */
export function isExactCompletionMatch(list: WasmCompletionList, docText: string): boolean {
  const from = Math.max(0, Math.min(list.from, docText.length));
  const to = Math.max(from, Math.min(list.to, docText.length));
  if (to <= from) return false;
  const typed = docText.slice(from, to);
  return list.items.some((item) => item.insert_text === typed);
}

export interface CompletionMappingOptions {
  explicit?: boolean;
  docText?: string;
}

/**
 * Converts a `zhang-editor-wasm` `WasmCompletionList` into a CodeMirror `CompletionResult`.
 *
 * Sets `filter: false` so CodeMirror preserves the worker's ranking (exact match first, operating
 * currency, recently used payees/tags/links, account alias & Chinese/CJK matching) and replaces the
 * exact UTF-16 `[from, to]` range with `insert_text`. On automatic typing (`!explicit`), suppresses
 * the popup when the typed token already matches a candidate's `insert_text` verbatim.
 */
export function toCodeMirrorCompletionResult(list: WasmCompletionList, docLength: number, options?: CompletionMappingOptions): CompletionResult | null {
  if (list.items.length === 0) return null;
  if (!options?.explicit && options?.docText !== undefined && isExactCompletionMatch(list, options.docText)) {
    return null;
  }
  const from = Math.max(0, Math.min(list.from, docLength));
  const to = Math.max(from, Math.min(list.to, docLength));
  const completionOptions: Completion[] = list.items.map((item) => ({
    label: item.label,
    detail: item.detail ?? undefined,
    type: item.kind,
    apply: item.insert_text,
  }));
  return {
    from,
    to,
    options: completionOptions,
    filter: false,
  };
}

/**
 * Maps cached folding ranges through a CodeMirror document change so fold gutter indicators do not
 * flicker or drift while typing or composing before fresh worker ranges arrive.
 */
export function mapFoldingRangesThroughChanges(ranges: readonly WasmFoldingRange[], changes: ChangeDesc): WasmFoldingRange[] {
  if (ranges.length === 0) return [];
  const maxLen = changes.newLength;
  const next: WasmFoldingRange[] = [];
  for (const range of ranges) {
    const start = Math.max(0, Math.min(changes.mapPos(range.start, 1), maxLen));
    const end = Math.max(0, Math.min(changes.mapPos(range.end, -1), maxLen));
    if (end > start) {
      next.push({ ...range, start, end });
    }
  }
  return next;
}

/** Finds the fold range whose first line ends within `[lineStart, lineEnd]`. */
export function findFoldRangeForLine(
  ranges: readonly WasmFoldingRange[],
  lineStart: number,
  lineEnd: number,
  docLength: number,
): { from: number; to: number } | null {
  for (const range of ranges) {
    if (range.start >= lineStart && range.start <= lineEnd) {
      const from = Math.max(lineStart, Math.min(range.start, docLength));
      const to = Math.max(from, Math.min(range.end, docLength));
      if (to > from) {
        return { from, to };
      }
    }
  }
  return null;
}

/** Filters document outline symbols by name, detail, kind, date, or 1-based line number. */
export function filterDocumentSymbols(symbols: readonly WasmDocumentSymbol[], query: string): WasmDocumentSymbol[] {
  const needle = query.trim().toLowerCase();
  if (!needle) return [...symbols];
  return symbols.filter((symbol) => {
    if (symbol.name.toLowerCase().includes(needle)) return true;
    if (symbol.detail && symbol.detail.toLowerCase().includes(needle)) return true;
    if (symbol.kind.toLowerCase().includes(needle)) return true;
    if (symbol.date && symbol.date.toLowerCase().includes(needle)) return true;
    const lineText = `l${symbol.start_line}`;
    return lineText.includes(needle) || String(symbol.start_line) === needle;
  });
}

export type OutlineKeyAction = { type: 'ignore' } | { type: 'move'; index: number } | { type: 'select'; index: number } | { type: 'close' };

export interface PointerPosition {
  clientX: number;
  clientY: number;
}

/**
 * Decides whether a `mousemove` over an outline row reflects genuine pointer motion rather than a
 * synthetic mouse event fired as `scrollIntoView` shifts rows underneath a stationary cursor.
 */
export function shouldFollowOutlinePointer(lastPointer: PointerPosition | null, next: PointerPosition): { shouldUpdate: boolean; pointer: PointerPosition } {
  if (lastPointer !== null && lastPointer.clientX === next.clientX && lastPointer.clientY === next.clientY) {
    return { shouldUpdate: false, pointer: lastPointer };
  }
  return { shouldUpdate: true, pointer: { clientX: next.clientX, clientY: next.clientY } };
}

/**
 * Computes the keyboard action for the outline filter input while ignoring IME composition events
 * (`isComposing` or `keyCode === 229`) so confirming CJK candidates with Enter never triggers a jump.
 */
export function resolveOutlineKeyAction(
  event: { key: string; isComposing?: boolean; keyCode?: number },
  activeIndex: number,
  itemCount: number,
): OutlineKeyAction {
  if (event.isComposing || event.keyCode === 229) {
    return { type: 'ignore' };
  }
  if (event.key === 'ArrowDown') {
    return { type: 'move', index: itemCount > 0 ? (activeIndex + 1) % itemCount : 0 };
  }
  if (event.key === 'ArrowUp') {
    return { type: 'move', index: itemCount > 0 ? (activeIndex - 1 + itemCount) % itemCount : 0 };
  }
  if (event.key === 'Enter' && itemCount > 0 && activeIndex >= 0 && activeIndex < itemCount) {
    return { type: 'select', index: activeIndex };
  }
  if (event.key === 'Escape') {
    return { type: 'close' };
  }
  return { type: 'ignore' };
}

const ACCOUNT_ROOT_RE = /^(?:Assets|Liabilities|Equity|Income|Expenses):/;
const ACCOUNT_NAME_RE = /^(?:Assets|Liabilities|Equity|Income|Expenses)(?::[^":(), \t\n\r]+)+$/;
const COMMODITY_NAME_RE = /^[A-Za-z][A-Za-z0-9._'-]*$/;
const DATED_PREFIX_RE = /^\s*\d{4}-\d{2}-\d{2}(?:\s+\d{2}:\d{2}(?::\d{2})?)?\s+$/;
const COMMODITY_DIRECTIVE_PREFIX_RE = /^\s*\d{4}-\d{2}-\d{2}(?:\s+\d{2}:\d{2}(?::\d{2})?)?\s+commodity\s+$/;

export interface ExtractedSymbol {
  kind: 'account' | 'commodity';
  name: string;
  start: number;
  end: number;
}

function isAccountSpanChar(ch: string): boolean {
  return !/["(), \t\n\r]/.test(ch);
}

function isCommoditySpanChar(ch: string): boolean {
  return /[A-Za-z0-9._'-]/.test(ch);
}

/**
 * Extracts a syntactically valid account or commodity token under `pos` while ignoring comments,
 * non-commodity quoted strings, tags, links, metadata keys, and directive keywords. Used as a
 * same-file fallback when the saved `LedgerContext` does not yet contain a newly added unsaved
 * `open` or `commodity` directive in the current buffer.
 */
export function extractDefinitionSymbolAtPos(doc: LineDocLike, pos: number, dialect: LedgerDialect): ExtractedSymbol | null {
  const line = doc.lineAt(pos);
  const lineText = line.text;
  const offset = pos - line.from;
  if (offset < 0 || offset > lineText.length) return null;

  const trimmed = lineText.trimStart();
  if (trimmed === '' || trimmed.startsWith(';') || trimmed.startsWith('//') || trimmed.startsWith('#')) {
    return null;
  }
  if (dialect === 'beancount' && trimmed.startsWith('*')) {
    return null;
  }

  let codeEnd = lineText.length;
  let inQuotes = false;
  let quoteStart = -1;
  let cursorQuote: { start: number; end: number } | null = null;
  for (let i = 0; i < lineText.length; i++) {
    const ch = lineText[i];
    if (inQuotes) {
      if (ch === '\\' && i + 1 < lineText.length) {
        i++;
        continue;
      }
      if (ch === '"') {
        const quoteEnd = i + 1;
        if (offset >= quoteStart && offset <= quoteEnd) {
          cursorQuote = { start: quoteStart, end: quoteEnd };
        }
        inQuotes = false;
        quoteStart = -1;
      }
      continue;
    }
    if (ch === '"') {
      inQuotes = true;
      quoteStart = i;
      continue;
    }
    if ((i === 0 || /\s/.test(lineText[i - 1])) && (ch === ';' || (ch === '/' && lineText[i + 1] === '/'))) {
      codeEnd = i;
      break;
    }
  }
  if (inQuotes && offset >= quoteStart) {
    return null;
  }
  if (offset > codeEnd) {
    return null;
  }

  const codeText = lineText.slice(0, codeEnd);

  if (cursorQuote) {
    const beforeQuote = codeText.slice(0, cursorQuote.start);
    if (!COMMODITY_DIRECTIVE_PREFIX_RE.test(beforeQuote)) {
      return null;
    }
    const inner = codeText.slice(cursorQuote.start + 1, cursorQuote.end - 1);
    if (!COMMODITY_NAME_RE.test(inner)) return null;
    return {
      kind: 'commodity',
      name: inner,
      start: line.from + cursorQuote.start,
      end: line.from + cursorQuote.end,
    };
  }

  // Account tokens take precedence so segments such as `Assets:USD` are never matched as commodities.
  let accStart = offset;
  let accEnd = offset;
  if (offset < codeText.length && isAccountSpanChar(codeText[offset])) {
    while (accStart > 0 && isAccountSpanChar(codeText[accStart - 1])) accStart--;
    while (accEnd < codeText.length && isAccountSpanChar(codeText[accEnd])) accEnd++;
  } else if (offset > 0 && isAccountSpanChar(codeText[offset - 1])) {
    while (accStart > 0 && isAccountSpanChar(codeText[accStart - 1])) accStart--;
  }
  if (accEnd > accStart) {
    const accText = codeText.slice(accStart, accEnd);
    if (ACCOUNT_NAME_RE.test(accText)) {
      return {
        kind: 'account',
        name: accText,
        start: line.from + accStart,
        end: line.from + accEnd,
      };
    }
  }

  let commStart = offset;
  let commEnd = offset;
  if (offset < codeText.length && isCommoditySpanChar(codeText[offset])) {
    while (commStart > 0 && isCommoditySpanChar(codeText[commStart - 1])) commStart--;
    while (commEnd < codeText.length && isCommoditySpanChar(codeText[commEnd])) commEnd++;
  } else if (offset > 0 && isCommoditySpanChar(codeText[offset - 1])) {
    while (commStart > 0 && isCommoditySpanChar(codeText[commStart - 1])) commStart--;
  }
  if (commEnd <= commStart) return null;

  const commText = codeText.slice(commStart, commEnd);
  if (!COMMODITY_NAME_RE.test(commText)) return null;

  const before = codeText.slice(0, commStart);
  if (before.trim() === '' || DATED_PREFIX_RE.test(before)) return null;

  const prevChar = commStart > 0 ? codeText[commStart - 1] : undefined;
  const nextChar = commEnd < codeText.length ? codeText[commEnd] : undefined;
  if (prevChar !== undefined && !/[\s,({[]/.test(prevChar)) return null;
  if (nextChar !== undefined && !/[\s,)}\];]/.test(nextChar)) return null;

  return {
    kind: 'commodity',
    name: commText,
    start: line.from + commStart,
    end: line.from + commEnd,
  };
}

/**
 * Resolves the live 1-based definition line of an account (`open`) or commodity (`commodity`) from
 * the current buffer's `document_symbols`, so same-file Go to Definition stays accurate even when
 * unsaved edits shifted lines above the directive.
 */
export function resolveLiveSymbolLine(symbolText: string, symbols: readonly WasmDocumentSymbol[]): number | null {
  const normalized = symbolText.trim().replace(/^"|"$/g, '');
  if (!normalized) return null;
  const targetKind = ACCOUNT_ROOT_RE.test(normalized) ? 'open' : 'commodity';
  for (let i = symbols.length - 1; i >= 0; i--) {
    const symbol = symbols[i];
    if (symbol.kind === targetKind && symbol.name === normalized) {
      return symbol.start_line;
    }
  }
  return null;
}

/** Resolves a same-file `WasmDefinition` from an extracted symbol and the live buffer symbols. */
export function resolveLiveDefinitionFromSymbols(
  candidate: ExtractedSymbol,
  currentFile: string,
  symbols: readonly WasmDocumentSymbol[],
): { def: WasmDefinition; symbolText: string } | null {
  const targetKind = candidate.kind === 'account' ? 'open' : 'commodity';
  for (let i = symbols.length - 1; i >= 0; i--) {
    const symbol = symbols[i];
    if (symbol.kind === targetKind && symbol.name === candidate.name) {
      return {
        def: {
          start: candidate.start,
          end: candidate.end,
          file: currentFile,
          line: symbol.start_line,
        },
        symbolText: candidate.name,
      };
    }
  }
  return null;
}

/**
 * Same-file Go-to-Definition fallback for unsaved `open` / `commodity` directives that are present
 * in the current buffer's live `document_symbols` but not yet in the saved `LedgerContext`.
 */
export function resolveDefinitionFallbackAtPos(
  doc: LineDocLike,
  pos: number,
  dialect: LedgerDialect,
  currentFile: string,
  symbols: readonly WasmDocumentSymbol[],
): { def: WasmDefinition; symbolText: string } | null {
  if (symbols.length === 0) return null;
  const candidate = extractDefinitionSymbolAtPos(doc, pos, dialect);
  if (!candidate) return null;
  return resolveLiveDefinitionFromSymbols(candidate, currentFile, symbols);
}

export type DefinitionTarget =
  { kind: 'same-file'; line: number } | { kind: 'other-file'; file: string; line: number } | { kind: 'missing-file'; file: string; line: number };

/** Resolves a worker `WasmDefinition` against the currently open file and known ledger file list. */
export function resolveDefinitionTarget(def: WasmDefinition, currentFile: string, knownFiles: readonly string[]): DefinitionTarget {
  const normalizedDef = normalizeLedgerFilePath(def.file);
  if (normalizedDef === normalizeLedgerFilePath(currentFile)) {
    return { kind: 'same-file', line: def.line };
  }
  const matched = knownFiles.find((file) => normalizeLedgerFilePath(file) === normalizedDef);
  if (matched) {
    return { kind: 'other-file', file: matched, line: def.line };
  }
  return { kind: 'missing-file', file: def.file, line: def.line };
}

/**
 * Returns whether the mouse event holds the platform's Go-to-Definition modifier exclusively:
 * `Cmd` (`metaKey`) on macOS (leaving `Ctrl+Click` free for the native context menu), and `Ctrl`
 * (`ctrlKey`) on non-macOS platforms.
 */
export function isDefinitionModifier(event: Pick<MouseEvent, 'metaKey' | 'ctrlKey' | 'altKey' | 'shiftKey'>, isMac: boolean): boolean {
  if (event.altKey || event.shiftKey) return false;
  return isMac ? event.metaKey && !event.ctrlKey : event.ctrlKey && !event.metaKey;
}

export const setFoldingRangesEffect = StateEffect.define<readonly WasmFoldingRange[]>();

export const foldingRangesField = StateField.define<readonly WasmFoldingRange[]>({
  create: () => [],
  update(value, tr) {
    let next = tr.docChanged ? mapFoldingRangesThroughChanges(value, tr.changes) : value;
    for (const effect of tr.effects) {
      if (effect.is(setFoldingRangesEffect)) {
        next = effect.value;
      }
    }
    return next;
  },
});

/** CodeMirror 6 folding extension backed by `zhang-editor-wasm` folding ranges. */
export function zhangFoldingExtension(): Extension {
  return [
    foldingRangesField,
    foldService.of((state, lineStart, lineEnd) => findFoldRangeForLine(state.field(foldingRangesField), lineStart, lineEnd, state.doc.length)),
    foldGutter({
      foldingChanged: (update) => update.transactions.some((tr) => tr.effects.some((effect) => effect.is(setFoldingRangesEffect))),
    }),
    keymap.of(foldKeymap),
  ];
}

export interface CompletionExtensionOptions {
  client: EditorWorkerClient;
  dialect: LedgerDialect | null;
}

/**
 * Decides whether `Tab` should be intercepted by the completion handler rather than falling
 * through to line indentation. Intercepts active popups and in-flight (`pending`) re-queries when
 * a popup is visible or the worker is ready at a completable token, while leaving empty-line,
 * range indentation, and pre-bootstrap `.wasm` loads untouched.
 */
export function shouldInterceptCompletionTab(
  status: 'active' | 'pending' | null,
  selectionEmpty: boolean,
  hasVisiblePopup: boolean,
  triggerable: boolean,
  workerReady = true,
): boolean {
  if (!selectionEmpty) return false;
  if (status === 'active') return true;
  if (status === 'pending') return hasVisiblePopup || (workerReady && triggerable);
  return false;
}

/**
 * Indents the cursor's line by one `indentUnit` (matching `@codemirror/commands`'s `indentMore`
 * for an empty cursor), used when a `pending` completion `Tab` resolves with no applicable item.
 */
function indentSelectionLine(view: EditorView): void {
  const { state } = view;
  if (state.readOnly) return;
  const unit = state.facet(indentUnit);
  const pos = state.selection.main.head;
  const line = state.doc.lineAt(pos);
  view.dispatch(
    state.update({
      changes: { from: line.from, insert: unit },
      selection: { anchor: pos + unit.length },
      userEvent: 'input.indent',
    }),
  );
}

/**
 * CodeMirror 6 async completion extension backed by `zhang-editor-wasm`'s `complete`.
 *
 * Uses `selectOnOpen: false` so pressing `Enter` while typing a new tag, account, or completed
 * commodity inserts a normal newline instead of silently rewriting the ledger; users press `Tab` to
 * accept the top match (including during fast keystroke re-queries when the popup is `pending`,
 * falling back to line indentation if no candidate applies) or `ArrowDown`/`ArrowUp` + `Enter` to
 * pick a specific item.
 */
export function zhangCompletionExtension({ client, dialect }: CompletionExtensionOptions): Extension {
  let pendingTabSeq = 0;

  const source = async (context: CompletionContext): Promise<CompletionResult | null> => {
    if (dialect === null) return null;
    if (!shouldTriggerCompletion(context.state.doc, context.pos, context.explicit, Boolean(context.view?.composing))) {
      return null;
    }
    const docText = context.state.doc.toString();
    const version = client.nextVersion();
    try {
      const list = await client.complete(docText, dialect, context.pos, version, COMPLETION_TIMEOUT_MS);
      if (!list || context.aborted) return null;
      return toCodeMirrorCompletionResult(list, context.state.doc.length, { explicit: context.explicit, docText });
    } catch {
      return null;
    }
  };

  const acceptOrPendingCompletion = (view: EditorView): boolean => {
    if (dialect === null || view.composing || !view.dom.isConnected) return false;
    const selection = view.state.selection.main;
    const status = completionStatus(view.state);
    const hasVisiblePopup = currentCompletions(view.state).length > 0 || Boolean(view.dom.querySelector('.cm-tooltip-autocomplete'));
    const triggerable = shouldTriggerCompletion(view.state.doc, selection.head, false, false);
    const workerReady = typeof client.isReady === 'function' ? client.isReady() : true;
    if (!shouldInterceptCompletionTab(status, selection.empty, hasVisiblePopup, triggerable, workerReady)) {
      return false;
    }

    if (status === 'active') {
      if (acceptCompletion(view)) return true;
      if (moveCompletionSelection(true)(view) && acceptCompletion(view)) return true;
    }

    // Completion is still re-querying (`pending`) or temporarily disabled after a fast keystroke:
    // consume `Tab` immediately so it never indents prematurely, apply the top fresh candidate if
    // one exists, retry if the request was superseded by a concurrent query, and fall back to line
    // indentation only after a confirmed worker response with no applicable candidate.
    const docText = view.state.doc.toString();
    const pos = selection.head;
    const seq = ++pendingTabSeq;

    const isUnchangedAndFocused = () => {
      if (seq !== pendingTabSeq || !view.dom.isConnected || view.composing || !view.hasFocus) return false;
      if (view.state.doc.toString() !== docText) return false;
      const curSel = view.state.selection.main;
      return curSel.empty && curSel.head === pos;
    };

    const queryComplete = (version: number): Promise<CompleteQueryOutcome> => {
      if (typeof client.completeWithStatus === 'function') {
        return client.completeWithStatus(docText, dialect, pos, version, COMPLETION_TIMEOUT_MS);
      }
      return client.complete(docText, dialect, pos, version, COMPLETION_TIMEOUT_MS).then((result) => ({ status: 'ok', result }));
    };

    const runPendingTabComplete = (attempt: number) => {
      const version = client.nextVersion();
      void queryComplete(version)
        .then((outcome) => {
          if (seq !== pendingTabSeq || !view.dom.isConnected || view.composing) return;
          const curSel = view.state.selection.main;
          if (view.state.doc.toString() !== docText || !curSel.empty || curSel.head !== pos) return;

          if (outcome.status === 'superseded') {
            if (attempt < MAX_PENDING_TAB_RETRIES && isUnchangedAndFocused()) {
              runPendingTabComplete(attempt + 1);
            }
            return;
          }

          if (outcome.status === 'timeout') {
            closeCompletion(view);
            return;
          }

          const list = outcome.result;
          if (list && list.items.length > 0 && !isExactCompletionMatch(list, docText)) {
            const item = list.items[0];
            const from = Math.max(0, Math.min(list.from, docText.length));
            const to = Math.max(from, Math.min(list.to, docText.length));
            if (docText.slice(from, to) !== item.insert_text) {
              const completion: Completion = {
                label: item.label,
                detail: item.detail ?? undefined,
                type: item.kind,
                apply: item.insert_text,
              };
              view.dispatch({
                ...insertCompletionText(view.state, item.insert_text, from, to),
                annotations: pickedCompletion.of(completion),
              });
              closeCompletion(view);
              return;
            }
          }

          closeCompletion(view);
          if (isUnchangedAndFocused()) {
            indentSelectionLine(view);
          }
        })
        .catch(() => {
          if (seq !== pendingTabSeq || !view.dom.isConnected) return;
          closeCompletion(view);
          if (isUnchangedAndFocused()) {
            indentSelectionLine(view);
          }
        });
    };

    runPendingTabComplete(0);
    return true;
  };

  return [
    autocompletion({
      override: [source],
      activateOnTyping: true,
      selectOnOpen: false,
      interactionDelay: 0,
      icons: true,
      maxRenderedOptions: 80,
    }),
    keymap.of(completionKeymap),
    Prec.highest(
      keymap.of([
        {
          key: 'Tab',
          run: acceptOrPendingCompletion,
        },
      ]),
    ),
  ];
}

function appendMetaRow(grid: HTMLElement, label: string, value: string | HTMLElement): void {
  const keyEl = document.createElement('span');
  keyEl.className = 'cm-zhang-hover-key';
  keyEl.textContent = label;
  const valEl = document.createElement('span');
  valEl.className = 'cm-zhang-hover-val';
  if (typeof value === 'string') {
    valEl.textContent = value;
  } else {
    valEl.appendChild(value);
  }
  grid.appendChild(keyEl);
  grid.appendChild(valEl);
}

/** Builds a DOM-safe, theme-aware hover tooltip element for a `WasmHoverContent` payload. */
export function buildHoverDom(content: WasmHoverContent, labels: HoverLabels, hasDefinition = true): HTMLElement {
  const root = document.createElement('div');
  root.className = 'cm-zhang-hover';

  const header = document.createElement('div');
  header.className = 'cm-zhang-hover-header';
  const title = document.createElement('code');
  title.className = 'cm-zhang-hover-title';
  title.textContent = content.name;
  header.appendChild(title);

  const badge = document.createElement('span');
  badge.className = 'cm-zhang-hover-badge';

  if (content.kind === 'account') {
    const isOpen = content.status === 'Open';
    badge.classList.add(isOpen ? 'cm-zhang-hover-badge-open' : 'cm-zhang-hover-badge-closed');
    badge.textContent = isOpen ? labels.statusOpen : labels.statusClosed;
    header.appendChild(badge);
    root.appendChild(header);

    const grid = document.createElement('div');
    grid.className = 'cm-zhang-hover-grid';
    let rows = 0;
    if (content.alias) {
      appendMetaRow(grid, labels.alias, content.alias);
      rows++;
    }
    if (content.open_date) {
      appendMetaRow(grid, labels.opened, content.open_date);
      rows++;
    }
    if (content.close_date) {
      appendMetaRow(grid, labels.closed, content.close_date);
      rows++;
    }
    if (content.currencies.length > 0) {
      appendMetaRow(grid, labels.currencies, content.currencies.join(', '));
      rows++;
    }
    if (content.balances.length > 0) {
      const list = document.createElement('div');
      list.className = 'cm-zhang-hover-balances';
      for (const bal of content.balances) {
        const line = document.createElement('span');
        line.className = 'cm-zhang-hover-amount';
        line.textContent = `${bal.number} ${bal.commodity}`;
        list.appendChild(line);
      }
      appendMetaRow(grid, labels.balance, list);
      rows++;
    }
    if (rows > 0) {
      root.appendChild(grid);
    }

    if (hasDefinition) {
      const hint = document.createElement('div');
      hint.className = 'cm-zhang-hover-hint';
      hint.textContent = labels.goToDefinitionHint;
      root.appendChild(hint);
    }
    return root;
  }

  if (content.kind === 'commodity') {
    badge.textContent = labels.commodity;
    header.appendChild(badge);
    root.appendChild(header);

    const grid = document.createElement('div');
    grid.className = 'cm-zhang-hover-grid';
    let rows = 0;
    if (content.precision !== null) {
      appendMetaRow(grid, labels.precision, String(content.precision));
      rows++;
    }
    if (content.latest_price) {
      appendMetaRow(grid, labels.latestPrice, `${content.latest_price.number} ${content.latest_price.commodity} (${content.latest_price.date})`);
      rows++;
    }
    if (rows > 0) {
      root.appendChild(grid);
    }

    if (hasDefinition) {
      const hint = document.createElement('div');
      hint.className = 'cm-zhang-hover-hint';
      hint.textContent = labels.goToDefinitionHint;
      root.appendChild(hint);
    }
    return root;
  }

  badge.textContent = content.kind === 'option' ? labels.option : labels.directive;
  header.appendChild(badge);
  root.appendChild(header);

  if (content.syntax) {
    const syntax = document.createElement('pre');
    syntax.className = 'cm-zhang-hover-syntax';
    syntax.textContent = content.syntax;
    root.appendChild(syntax);
  }
  if (content.description) {
    const desc = document.createElement('p');
    desc.className = 'cm-zhang-hover-desc';
    desc.textContent = content.description;
    root.appendChild(desc);
  }
  return root;
}

export interface HoverExtensionOptions {
  client: EditorWorkerClient;
  dialect: LedgerDialect | null;
  labels: HoverLabels;
  getLiveSymbols?: (docText: string) => Promise<readonly WasmDocumentSymbol[]>;
}

/** CodeMirror 6 hover tooltip extension backed by `zhang-editor-wasm`'s `hover`. */
export function zhangHoverExtension({ client, dialect, labels, getLiveSymbols }: HoverExtensionOptions): Extension {
  return hoverTooltip(
    async (view, pos) => {
      if (dialect === null || view.composing || !view.dom.isConnected) return null;
      const docText = view.state.doc.toString();
      const version = client.nextVersion();
      try {
        const result = await client.hover(docText, dialect, pos, version, HOVER_TIMEOUT_MS);
        if (!result || !view.dom.isConnected || view.composing || view.state.doc.toString() !== docText) {
          return null;
        }
        let hasDefinition = false;
        if (result.content.kind === 'account' || result.content.kind === 'commodity') {
          const def = await client.definition(docText, dialect, pos, client.nextVersion(), HOVER_TIMEOUT_MS).catch(() => null);
          if (!view.dom.isConnected || view.composing || view.state.doc.toString() !== docText) {
            return null;
          }
          if (def !== null) {
            hasDefinition = true;
          } else if (getLiveSymbols) {
            const liveSymbols = await getLiveSymbols(docText).catch(() => []);
            if (!view.dom.isConnected || view.composing || view.state.doc.toString() !== docText) {
              return null;
            }
            hasDefinition = resolveLiveSymbolLine(result.content.name, liveSymbols) !== null;
          }
        }
        const docLength = view.state.doc.length;
        const start = Math.max(0, Math.min(result.start, docLength));
        const end = Math.max(start, Math.min(result.end, docLength));
        return {
          pos: start,
          end,
          above: true,
          create: () => ({ dom: buildHoverDom(result.content, labels, hasDefinition) }),
        };
      } catch {
        return null;
      }
    },
    { hoverTime: 300 },
  );
}

const DEF_LINK_MARK = Decoration.mark({ class: 'cm-zhang-def-link' });
const setDefinitionLinkEffect = StateEffect.define<{ from: number; to: number } | null>();

const definitionLinkField = StateField.define<DecorationSet>({
  create: () => Decoration.none,
  update(value, tr) {
    if (tr.docChanged) return Decoration.none;
    for (const effect of tr.effects) {
      if (effect.is(setDefinitionLinkEffect)) {
        const range = effect.value;
        if (!range || range.to <= range.from) return Decoration.none;
        const docLength = tr.state.doc.length;
        const from = Math.max(0, Math.min(range.from, docLength));
        const to = Math.max(from, Math.min(range.to, docLength));
        return to > from ? Decoration.set([DEF_LINK_MARK.range(from, to)]) : Decoration.none;
      }
    }
    return value;
  },
  provide: (field) => EditorView.decorations.from(field),
});

function computeMissRange(view: EditorView, pos: number): { from: number; to: number } {
  const line = view.state.doc.lineAt(pos);
  const trimmed = line.text.trimStart();
  if (trimmed === '' || trimmed.startsWith(';') || trimmed.startsWith('//') || trimmed.startsWith('#')) {
    return { from: line.from, to: line.to };
  }
  const offsetInLine = pos - line.from;
  let start = offsetInLine;
  let end = offsetInLine;
  const isSpace = offsetInLine < line.text.length && /\s/.test(line.text[offsetInLine]);
  if (isSpace) {
    while (start > 0 && /\s/.test(line.text[start - 1])) start--;
    while (end < line.text.length && /\s/.test(line.text[end])) end++;
  } else {
    while (start > 0 && !/\s/.test(line.text[start - 1])) start--;
    while (end < line.text.length && !/\s/.test(line.text[end])) end++;
  }
  return { from: line.from + start, to: line.from + end };
}

export interface DefinitionExtensionOptions {
  client: EditorWorkerClient;
  dialect: LedgerDialect | null;
  filePath?: string;
  getLiveSymbols?: (docText: string) => Promise<readonly WasmDocumentSymbol[]>;
  isMac: boolean;
  onGoToDefinition: (def: WasmDefinition, symbolText: string, view: EditorView) => void;
  onDefinitionNotFound?: () => void;
}

/**
 * CodeMirror 6 Go-to-Definition extension supporting both `Cmd+Click` (macOS) / `Ctrl+Click`
 * (other platforms) with throttled modifier-hover link preview and `F12` at the cursor.
 * Falls back to the current buffer's live `document_symbols` for unsaved `open`/`commodity`
 * directives when the saved `LedgerContext` returns `null`.
 */
export function zhangDefinitionExtension({
  client,
  dialect,
  filePath,
  getLiveSymbols,
  isMac,
  onGoToDefinition,
  onDefinitionNotFound,
}: DefinitionExtensionOptions): Extension {
  const resolveDefinitionAt = async (docText: string, doc: LineDocLike, pos: number): Promise<{ def: WasmDefinition; symbolText: string } | null> => {
    if (dialect === null) return null;
    const def = await client.definition(docText, dialect, pos, client.nextVersion(), DEFINITION_TIMEOUT_MS);
    if (def) {
      const start = Math.max(0, Math.min(def.start, docText.length));
      const end = Math.max(start, Math.min(def.end, docText.length));
      return { def, symbolText: docText.slice(start, end) };
    }
    if (!filePath || !getLiveSymbols) return null;
    const candidate = extractDefinitionSymbolAtPos(doc, pos, dialect);
    if (!candidate) return null;
    const symbols = await getLiveSymbols(docText);
    return resolveLiveDefinitionFromSymbols(candidate, filePath, symbols);
  };

  const defPlugin = ViewPlugin.fromClass(
    class {
      private readonly view: EditorView;
      private destroyed = false;
      private hoverSeq = 0;
      private throttleTimer: ReturnType<typeof setTimeout> | null = null;
      private pendingPos: number | null = null;
      private lastChecked: { doc: string; pos: number } | null = null;
      private cachedHover: { doc: string; def: WasmDefinition; symbolText: string } | null = null;
      private cachedMiss: { doc: string; from: number; to: number } | null = null;
      private hasDecoration = false;

      constructor(view: EditorView) {
        this.view = view;
      }

      update(update: ViewUpdate) {
        if (update.docChanged) {
          this.clearThrottle();
          this.lastChecked = null;
          this.cachedHover = null;
          this.cachedMiss = null;
          this.hasDecoration = false;
        }
      }

      private clearThrottle() {
        if (this.throttleTimer !== null) {
          clearTimeout(this.throttleTimer);
          this.throttleTimer = null;
        }
        this.pendingPos = null;
      }

      clearLink() {
        this.clearThrottle();
        this.hoverSeq++;
        this.lastChecked = null;
        this.cachedHover = null;
        this.cachedMiss = null;
        if (this.hasDecoration && !this.destroyed && this.view.dom.isConnected) {
          this.hasDecoration = false;
          this.view.dispatch({ effects: setDefinitionLinkEffect.of(null) });
        }
      }

      private queryHoverDefinition(pos: number) {
        if (dialect === null || this.destroyed || this.view.composing || !this.view.dom.isConnected) return;
        const doc = this.view.state.doc;
        const docText = doc.toString();
        if (this.cachedHover && this.cachedHover.doc === docText && pos >= this.cachedHover.def.start && pos <= this.cachedHover.def.end) {
          return;
        }
        if (this.cachedMiss && this.cachedMiss.doc === docText && pos >= this.cachedMiss.from && pos <= this.cachedMiss.to) {
          if (this.hasDecoration) {
            this.hasDecoration = false;
            this.view.dispatch({ effects: setDefinitionLinkEffect.of(null) });
          }
          return;
        }
        if (this.lastChecked && this.lastChecked.doc === docText && this.lastChecked.pos === pos) {
          return;
        }
        this.lastChecked = { doc: docText, pos };
        const seq = ++this.hoverSeq;
        void resolveDefinitionAt(docText, doc, pos)
          .then((resolved) => {
            if (this.destroyed || seq !== this.hoverSeq || !this.view.dom.isConnected) return;
            if (this.view.state.doc.toString() !== docText) return;
            if (!resolved) {
              this.cachedHover = null;
              const miss = computeMissRange(this.view, pos);
              this.cachedMiss = { doc: docText, from: miss.from, to: miss.to };
              if (this.hasDecoration) {
                this.hasDecoration = false;
                this.view.dispatch({ effects: setDefinitionLinkEffect.of(null) });
              }
              return;
            }
            this.cachedMiss = null;
            this.cachedHover = { doc: docText, def: resolved.def, symbolText: resolved.symbolText };
            this.hasDecoration = true;
            this.view.dispatch({ effects: setDefinitionLinkEffect.of({ from: resolved.def.start, to: resolved.def.end }) });
          })
          .catch(() => {
            this.clearLink();
          });
      }

      handleMouseMove(event: MouseEvent) {
        if (dialect === null || this.destroyed || this.view.composing) return;
        if (!isDefinitionModifier(event, isMac)) {
          this.clearLink();
          return;
        }
        const pos = this.view.posAtCoords({ x: event.clientX, y: event.clientY });
        if (pos === null) {
          this.clearLink();
          return;
        }
        const docText = this.view.state.doc.toString();
        if (this.cachedHover && this.cachedHover.doc === docText && pos >= this.cachedHover.def.start && pos <= this.cachedHover.def.end) {
          return;
        }
        if (this.cachedMiss && this.cachedMiss.doc === docText && pos >= this.cachedMiss.from && pos <= this.cachedMiss.to) {
          return;
        }
        this.pendingPos = pos;
        if (this.throttleTimer === null) {
          this.throttleTimer = setTimeout(() => {
            this.throttleTimer = null;
            const targetPos = this.pendingPos;
            this.pendingPos = null;
            if (targetPos !== null) {
              this.queryHoverDefinition(targetPos);
            }
          }, DEFINITION_HOVER_THROTTLE_MS);
        }
      }

      handleMouseDown(event: MouseEvent): boolean {
        if (dialect === null || this.destroyed || this.view.composing) return false;
        if (event.button !== 0 || !isDefinitionModifier(event, isMac)) return false;
        const pos = this.view.posAtCoords({ x: event.clientX, y: event.clientY });
        if (pos === null) return false;

        const doc = this.view.state.doc;
        const docText = doc.toString();
        if (this.cachedHover && this.cachedHover.doc === docText && pos >= this.cachedHover.def.start && pos <= this.cachedHover.def.end) {
          const { def, symbolText } = this.cachedHover;
          event.preventDefault();
          this.clearLink();
          onGoToDefinition(def, symbolText, this.view);
          return true;
        }

        // Direct Cmd/Ctrl+Click without prior hover: resolve asynchronously and jump if a definition exists.
        void resolveDefinitionAt(docText, doc, pos)
          .then((resolved) => {
            if (!resolved || this.destroyed || !this.view.dom.isConnected) return;
            if (this.view.state.doc.toString() !== docText) return;
            this.clearLink();
            onGoToDefinition(resolved.def, resolved.symbolText, this.view);
          })
          .catch(() => {});
        return false;
      }

      destroy() {
        this.destroyed = true;
        this.clearThrottle();
        this.cachedHover = null;
        this.cachedMiss = null;
      }
    },
    {
      eventHandlers: {
        mousemove(event) {
          this.handleMouseMove(event);
        },
        mousedown(event) {
          return this.handleMouseDown(event);
        },
        keyup() {
          this.clearLink();
        },
        mouseleave() {
          this.clearLink();
        },
        blur() {
          this.clearLink();
        },
      },
    },
  );

  const f12Keymap = Prec.highest(
    keymap.of([
      {
        key: 'F12',
        run: (view) => {
          if (dialect === null || view.composing || !view.dom.isConnected) return false;
          const doc = view.state.doc;
          const docText = doc.toString();
          const pos = view.state.selection.main.head;
          void resolveDefinitionAt(docText, doc, pos)
            .then((resolved) => {
              if (!view.dom.isConnected || view.state.doc.toString() !== docText) return;
              if (resolved) {
                onGoToDefinition(resolved.def, resolved.symbolText, view);
              } else {
                onDefinitionNotFound?.();
              }
            })
            .catch(() => {});
          return true;
        },
      },
    ]),
  );

  return [definitionLinkField, defPlugin, f12Keymap];
}
