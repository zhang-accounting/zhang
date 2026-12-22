import { type Diagnostic, lintGutter, lintKeymap, linter, setDiagnostics } from '@codemirror/lint';
import { type Extension, Prec, RangeSetBuilder, StateEffect } from '@codemirror/state';
import { Decoration, type DecorationSet, EditorView, ViewPlugin, type ViewUpdate, keymap } from '@codemirror/view';
import type { LedgerDialect, WasmDiagnostic } from './protocol';
import { TOKEN_CLASS_NAMES } from './theme';
import type { EditorWorkerClient } from './worker-client';

const TOKEN_MARKS = TOKEN_CLASS_NAMES.map((className) => Decoration.mark({ class: className }));

const setHighlightDecorations = StateEffect.define<DecorationSet>();

/** Builds a sorted CodeMirror `DecorationSet` from a flat `[start, end, kind, ...]` UTF-16 token array. */
export function buildHighlightDecorations(tokens: Uint32Array, docLength: number): DecorationSet {
  const builder = new RangeSetBuilder<Decoration>();
  let lastFrom = 0;
  let lastTo = 0;
  let ordered = true;

  const ranges: Array<{ from: number; to: number; mark: Decoration }> = [];
  for (let i = 0; i + 2 < tokens.length; i += 3) {
    const start = tokens[i];
    const end = tokens[i + 1];
    const kind = tokens[i + 2];
    const mark = TOKEN_MARKS[kind];
    if (!mark) continue;
    const from = Math.max(0, Math.min(start, docLength));
    const to = Math.max(from, Math.min(end, docLength));
    if (to <= from) continue;
    if (from < lastFrom || (from === lastFrom && to < lastTo)) {
      ordered = false;
    }
    lastFrom = from;
    lastTo = to;
    ranges.push({ from, to, mark });
  }

  if (!ordered) {
    ranges.sort((a, b) => a.from - b.from || a.to - b.to);
  }
  for (const range of ranges) {
    builder.add(range.from, range.to, range.mark);
  }
  return builder.finish();
}

export interface ZhangLanguageOptions {
  client: EditorWorkerClient;
  /** Active dialect, or `null` while waiting for the first `/api/info` response (defers analysis). */
  dialect: LedgerDialect | null;
  /** Called whenever fresh non-stale syntax diagnostics arrive for the current document version. */
  onSyntaxDiagnostics?: (diagnostics: WasmDiagnostic[], version: number) => void;
  /** Called when the user triggers `Shift-Alt-F` inside the editor. */
  onFormatShortcut?: (view: EditorView) => void;
  /** Debounce delay in milliseconds after typing before sending an analysis request (initial load runs immediately). */
  debounceMs?: number;
}

/**
 * CodeMirror 6 extension integrating the `zhang-editor-wasm` Web Worker:
 * - Zero-flicker semantic highlighting (`ViewPlugin` + `DecorationSet.map(tr.changes)`).
 * - Monotonic `docVersion` guard discarding stale async Worker responses.
 * - IME composition guard deferring async decoration/diagnostic updates while composing.
 * - `@codemirror/lint` support (`linter(null)` + `lintGutter` + `lintKeymap`) and `Shift-Alt-F` formatting shortcut.
 */
export function zhangEditorExtension({ client, dialect, onSyntaxDiagnostics, onFormatShortcut, debounceMs = 40 }: ZhangLanguageOptions): Extension {
  const highlightPlugin = ViewPlugin.fromClass(
    class {
      decorations: DecorationSet = Decoration.none;
      private version = 0;
      private composing = false;
      private destroyed = false;
      private timer: ReturnType<typeof setTimeout> | null = null;
      private pendingResult: { version: number; tokens: Uint32Array; diagnostics: WasmDiagnostic[] } | null = null;

      constructor(private readonly view: EditorView) {
        this.composing = view.composing;
        this.scheduleAnalyze(0);
      }

      update(update: ViewUpdate) {
        if (update.docChanged) {
          this.decorations = this.decorations.map(update.changes);
        }

        for (const tr of update.transactions) {
          for (const effect of tr.effects) {
            if (effect.is(setHighlightDecorations)) {
              this.decorations = effect.value;
            }
          }
        }

        const wasComposing = this.composing;
        this.composing = update.view.composing;

        if (update.docChanged) {
          this.pendingResult = null;
          this.version = client.nextVersion();
          if (!this.composing) {
            this.scheduleAnalyze(debounceMs);
          } else {
            this.clearTimer();
          }
        } else if (wasComposing && !this.composing) {
          this.flushAfterComposition();
        }
      }

      handleCompositionStart() {
        this.composing = true;
        this.clearTimer();
      }

      handleCompositionEnd() {
        this.composing = false;
        this.flushAfterComposition();
      }

      private flushAfterComposition() {
        if (this.destroyed) return;
        const pending = this.pendingResult;
        this.pendingResult = null;
        if (pending && pending.version === this.version) {
          this.applyResult(pending.version, pending.tokens, pending.diagnostics);
        } else {
          this.scheduleAnalyze(0);
        }
      }

      private clearTimer() {
        if (this.timer !== null) {
          clearTimeout(this.timer);
          this.timer = null;
        }
      }

      private scheduleAnalyze(delay: number) {
        this.clearTimer();
        if (this.destroyed || dialect === null) return;
        const activeDialect = dialect;
        const targetVersion = client.nextVersion();
        this.version = targetVersion;
        const run = () => {
          this.timer = null;
          if (this.destroyed || targetVersion !== this.version) return;
          if (this.composing || this.view.composing) {
            this.composing = true;
            return;
          }
          const source = this.view.state.doc.toString();
          void client
            .analyze(source, activeDialect, targetVersion)
            .then((result) => {
              if (!result || this.destroyed || result.version !== this.version) return;
              if (this.composing || this.view.composing) {
                this.pendingResult = {
                  version: result.version,
                  tokens: result.tokens,
                  diagnostics: result.diagnostics,
                };
                return;
              }
              this.applyResult(result.version, result.tokens, result.diagnostics);
            })
            .catch(() => {
              // Keep existing decorations intact if the worker fails to initialize or respond.
            });
        };

        if (delay <= 0) {
          run();
        } else {
          this.timer = setTimeout(run, delay);
        }
      }

      private applyResult(version: number, tokens: Uint32Array, diagnostics: WasmDiagnostic[]) {
        if (this.destroyed || version !== this.version || !this.view.dom.isConnected) return;
        const nextDecorations = buildHighlightDecorations(tokens, this.view.state.doc.length);
        this.view.dispatch({ effects: setHighlightDecorations.of(nextDecorations) });
        onSyntaxDiagnostics?.(diagnostics, version);
      }

      destroy() {
        this.destroyed = true;
        this.clearTimer();
        this.pendingResult = null;
      }
    },
    {
      decorations: (plugin) => plugin.decorations,
      eventHandlers: {
        compositionstart() {
          this.handleCompositionStart();
        },
        compositionend() {
          this.handleCompositionEnd();
        },
      },
    },
  );

  const extensions: Extension[] = [highlightPlugin, linter(null), lintGutter(), keymap.of(lintKeymap)];

  if (onFormatShortcut) {
    extensions.push(
      Prec.highest(
        keymap.of([
          {
            key: 'Shift-Alt-f',
            run: (view) => {
              onFormatShortcut(view);
              return true;
            },
          },
        ]),
      ),
    );
  }

  return extensions;
}

/** Dispatches a merged set of diagnostics into a mounted CodeMirror `EditorView`. */
export function applyEditorDiagnostics(view: EditorView, diagnostics: readonly Diagnostic[]): void {
  if (!view.dom.isConnected) return;
  view.dispatch(setDiagnostics(view.state, diagnostics));
}
