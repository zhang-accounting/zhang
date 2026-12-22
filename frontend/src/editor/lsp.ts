import { type Completion, type CompletionContext, type CompletionResult, autocompletion, completionKeymap } from '@codemirror/autocomplete';
import { foldGutter, foldKeymap, foldService } from '@codemirror/language';
import { type ChangeDesc, type Extension, Prec, StateEffect, StateField } from '@codemirror/state';
import { Decoration, type DecorationSet, EditorView, ViewPlugin, type ViewUpdate, hoverTooltip, keymap } from '@codemirror/view';
import { normalizeLedgerFilePath } from './diagnostics.ts';
import type { LedgerDialect, WasmCompletionList, WasmDefinition, WasmDocumentSymbol, WasmFoldingRange, WasmHoverContent } from './protocol.ts';
import type { EditorWorkerClient } from './worker-client.ts';

const COMPLETION_TIMEOUT_MS = 2000;
const HOVER_TIMEOUT_MS = 2000;
const DEFINITION_TIMEOUT_MS = 2000;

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
 * Converts a `zhang-editor-wasm` `WasmCompletionList` into a CodeMirror `CompletionResult`.
 *
 * Sets `filter: false` so CodeMirror preserves the worker's ranking (operating currency first,
 * recently used payees/tags/links first, account alias & Chinese/CJK matching) and replaces the
 * exact UTF-16 `[from, to]` range with `insert_text` without swallowing trailing comments or marks.
 */
export function toCodeMirrorCompletionResult(list: WasmCompletionList, docLength: number): CompletionResult | null {
  if (list.items.length === 0) return null;
  const from = Math.max(0, Math.min(list.from, docLength));
  const to = Math.max(from, Math.min(list.to, docLength));
  const options: Completion[] = list.items.map((item) => ({
    label: item.label,
    detail: item.detail ?? undefined,
    type: item.kind,
    apply: item.insert_text,
  }));
  return {
    from,
    to,
    options,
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

/** CodeMirror 6 async completion extension backed by `zhang-editor-wasm`'s `complete`. */
export function zhangCompletionExtension({ client, dialect }: CompletionExtensionOptions): Extension {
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
      return toCodeMirrorCompletionResult(list, context.state.doc.length);
    } catch {
      return null;
    }
  };

  return [
    autocompletion({
      override: [source],
      activateOnTyping: true,
      icons: true,
      maxRenderedOptions: 80,
    }),
    keymap.of(completionKeymap),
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
export function buildHoverDom(content: WasmHoverContent, labels: HoverLabels): HTMLElement {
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

    const hint = document.createElement('div');
    hint.className = 'cm-zhang-hover-hint';
    hint.textContent = labels.goToDefinitionHint;
    root.appendChild(hint);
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

    const hint = document.createElement('div');
    hint.className = 'cm-zhang-hover-hint';
    hint.textContent = labels.goToDefinitionHint;
    root.appendChild(hint);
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
}

/** CodeMirror 6 hover tooltip extension backed by `zhang-editor-wasm`'s `hover`. */
export function zhangHoverExtension({ client, dialect, labels }: HoverExtensionOptions): Extension {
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
        const docLength = view.state.doc.length;
        const start = Math.max(0, Math.min(result.start, docLength));
        const end = Math.max(start, Math.min(result.end, docLength));
        return {
          pos: start,
          end,
          above: true,
          create: () => ({ dom: buildHoverDom(result.content, labels) }),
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

export interface DefinitionExtensionOptions {
  client: EditorWorkerClient;
  dialect: LedgerDialect | null;
  onGoToDefinition: (def: WasmDefinition, view: EditorView) => void;
  onDefinitionNotFound?: () => void;
}

function isModOnly(event: MouseEvent): boolean {
  return (event.metaKey || event.ctrlKey) && !event.altKey && !event.shiftKey;
}

/**
 * CodeMirror 6 Go-to-Definition extension supporting both `Cmd/Ctrl + Click` (with underline hover
 * preview while holding Cmd/Ctrl) and `F12` at the cursor.
 */
export function zhangDefinitionExtension({ client, dialect, onGoToDefinition, onDefinitionNotFound }: DefinitionExtensionOptions): Extension {
  const defPlugin = ViewPlugin.fromClass(
    class {
      private readonly view: EditorView;
      private destroyed = false;
      private hoverSeq = 0;
      private cachedHover: { doc: string; def: WasmDefinition } | null = null;
      private hasDecoration = false;

      constructor(view: EditorView) {
        this.view = view;
      }

      update(update: ViewUpdate) {
        if (update.docChanged) {
          this.cachedHover = null;
          this.hasDecoration = false;
        }
      }

      clearLink() {
        this.hoverSeq++;
        this.cachedHover = null;
        if (this.hasDecoration && !this.destroyed && this.view.dom.isConnected) {
          this.hasDecoration = false;
          this.view.dispatch({ effects: setDefinitionLinkEffect.of(null) });
        }
      }

      handleMouseMove(event: MouseEvent) {
        if (dialect === null || this.destroyed || this.view.composing) return;
        if (!isModOnly(event)) {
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
        const seq = ++this.hoverSeq;
        void client
          .definition(docText, dialect, pos, client.nextVersion(), DEFINITION_TIMEOUT_MS)
          .then((def) => {
            if (this.destroyed || seq !== this.hoverSeq || !this.view.dom.isConnected) return;
            if (this.view.state.doc.toString() !== docText) return;
            if (!def) {
              this.clearLink();
              return;
            }
            this.cachedHover = { doc: docText, def };
            this.hasDecoration = true;
            this.view.dispatch({ effects: setDefinitionLinkEffect.of({ from: def.start, to: def.end }) });
          })
          .catch(() => {
            this.clearLink();
          });
      }

      handleMouseDown(event: MouseEvent): boolean {
        if (dialect === null || this.destroyed || this.view.composing) return false;
        if (event.button !== 0 || !isModOnly(event)) return false;
        const pos = this.view.posAtCoords({ x: event.clientX, y: event.clientY });
        if (pos === null) return false;

        const docText = this.view.state.doc.toString();
        if (this.cachedHover && this.cachedHover.doc === docText && pos >= this.cachedHover.def.start && pos <= this.cachedHover.def.end) {
          const def = this.cachedHover.def;
          event.preventDefault();
          this.clearLink();
          onGoToDefinition(def, this.view);
          return true;
        }

        // Direct Cmd/Ctrl+Click without prior hover: resolve asynchronously and jump if a definition exists.
        void client
          .definition(docText, dialect, pos, client.nextVersion(), DEFINITION_TIMEOUT_MS)
          .then((def) => {
            if (!def || this.destroyed || !this.view.dom.isConnected) return;
            if (this.view.state.doc.toString() !== docText) return;
            this.clearLink();
            onGoToDefinition(def, this.view);
          })
          .catch(() => {});
        return false;
      }

      destroy() {
        this.destroyed = true;
        this.cachedHover = null;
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
          const docText = view.state.doc.toString();
          const pos = view.state.selection.main.head;
          void client
            .definition(docText, dialect, pos, client.nextVersion(), DEFINITION_TIMEOUT_MS)
            .then((def) => {
              if (!view.dom.isConnected || view.state.doc.toString() !== docText) return;
              if (def) {
                onGoToDefinition(def, view);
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
