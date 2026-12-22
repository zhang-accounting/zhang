import { type Diagnostic, lintGutter, lintKeymap, linter, setDiagnosticsEffect } from '@codemirror/lint';
import { EditorState, type Extension, Prec, RangeSetBuilder, StateEffect, StateField } from '@codemirror/state';
import { Decoration, type DecorationSet, EditorView, ViewPlugin, type ViewUpdate, keymap } from '@codemirror/view';
import { mapDiagnosticsThroughChanges, mapWasmDiagnostics, mergeDiagnostics } from './diagnostics';
import {
  type HoverLabels,
  setFoldingRangesEffect,
  zhangCompletionExtension,
  zhangDefinitionExtension,
  zhangFoldingExtension,
  zhangHoverExtension,
} from './lsp';
import type { LedgerDialect, WasmDefinition, WasmDiagnostic, WasmDocumentSymbol, WasmFoldingRange } from './protocol';
import { TOKEN_CLASS_NAMES } from './theme';
import type { EditorWorkerClient } from './worker-client';

const TOKEN_MARKS = TOKEN_CLASS_NAMES.map((className) => Decoration.mark({ class: className }));

const setHighlightDecorations = StateEffect.define<DecorationSet>();
const setSyntaxDiagnosticsEffect = StateEffect.define<readonly Diagnostic[]>();
const setServerDiagnosticsEffect = StateEffect.define<readonly Diagnostic[]>();

interface DiagnosticsState {
  syntax: readonly Diagnostic[];
  server: readonly Diagnostic[];
}

/**
 * CM6 `StateField` owning both diagnostic channels independently (`syntax` from the Wasm Worker
 * and `server` from `journals.errors`).
 *
 * On document edits, both channels are mapped natively through `tr.changes` (`ChangeDesc.mapPos`),
 * so syntax underlines never jump during typing or IME composition, arbitrary-length files stay
 * accurate under simultaneous edits anywhere in the buffer, and server diagnostics whose directive
 * was completely deleted are removed immediately.
 */
const diagnosticsChannelField = StateField.define<DiagnosticsState>({
  create: () => ({ syntax: [], server: [] }),
  update(value, tr) {
    let syntax = value.syntax;
    let server = value.server;

    if (tr.docChanged) {
      syntax = mapDiagnosticsThroughChanges(syntax, tr.changes, false).items;
      server = mapDiagnosticsThroughChanges(server, tr.changes, true).items;
    }

    for (const effect of tr.effects) {
      if (effect.is(setSyntaxDiagnosticsEffect)) {
        syntax = effect.value;
      } else if (effect.is(setServerDiagnosticsEffect)) {
        server = effect.value;
      }
    }

    if (syntax === value.syntax && server === value.server) {
      return value;
    }
    return { syntax, server };
  },
});

/**
 * Synchronizes `diagnosticsChannelField` into `@codemirror/lint` atomically on the same
 * transaction whenever either channel is explicitly updated or a server diagnostic is dropped by
 * deletion. Normal keystrokes that only shift positions leave `@codemirror/lint`'s own native
 * `tr.changes` mapping untouched for zero-flicker typing and IME composition.
 */
const syncDiagnosticsExtender = EditorState.transactionExtender.of((tr) => {
  const prev = tr.startState.field(diagnosticsChannelField);
  let syntax = prev.syntax;
  let server = prev.server;
  let shouldPush = false;

  if (tr.docChanged) {
    syntax = mapDiagnosticsThroughChanges(syntax, tr.changes, false).items;
    const mappedServer = mapDiagnosticsThroughChanges(server, tr.changes, true);
    server = mappedServer.items;
    if (mappedServer.dropped) {
      shouldPush = true;
    }
  }

  for (const effect of tr.effects) {
    if (effect.is(setSyntaxDiagnosticsEffect)) {
      syntax = effect.value;
      shouldPush = true;
    } else if (effect.is(setServerDiagnosticsEffect)) {
      server = effect.value;
      shouldPush = true;
    }
  }

  if (!shouldPush) return null;
  return { effects: setDiagnosticsEffect.of(mergeDiagnostics(syntax, server)) };
});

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

export interface DiagnosticCounts {
  syntax: number;
  server: number;
}

export interface ZhangLanguageOptions {
  client: EditorWorkerClient;
  /** Active dialect, or `null` while waiting for the first `/api/info` response (defers analysis). */
  dialect: LedgerDialect | null;
  /** Path of the currently edited file, used for same-file unsaved Go-to-Definition fallback. */
  filePath?: string;
  /** Whether the host platform is macOS (`Cmd+Click` vs `Ctrl+Click` for Go to Definition). */
  isMac?: boolean;
  /** Localized source label shown for real-time Wasm syntax diagnostics. */
  syntaxSourceLabel: string;
  /** Localized labels for hover cards; when provided, enables Wasm hover tooltips. */
  hoverLabels?: HoverLabels;
  /** Called whenever the active syntax or server diagnostic counts change (including on deletion). */
  onDiagnosticCountsChange?: (counts: DiagnosticCounts) => void;
  /** Called whenever the worker produces fresh document outline symbols. */
  onSymbolsChange?: (symbols: readonly WasmDocumentSymbol[]) => void;
  /** Called after an Undo/Redo document change so dropped server diagnostics can be restored if their directive reappeared. */
  onHistoryChange?: (view: EditorView) => void;
  /** Called when the user triggers `Shift-Alt-F` inside the editor. */
  onFormatShortcut?: (view: EditorView) => void;
  /** Called when the user triggers `Mod-Shift-O` inside the editor to open the file outline. */
  onOutlineShortcut?: () => void;
  /** Called when the user triggers Go to Definition (`Cmd/Ctrl+Click` or `F12`) on a symbol with a known definition. */
  onGoToDefinition?: (def: WasmDefinition, symbolText: string, view: EditorView) => void;
  /** Called when the user presses `F12` on a position with no known definition. */
  onDefinitionNotFound?: () => void;
  /** Debounce delay in milliseconds after typing before sending an analysis request (initial load runs immediately). */
  debounceMs?: number;
}

/**
 * CodeMirror 6 extension integrating the `zhang-editor-wasm` Web Worker:
 * - Zero-flicker semantic highlighting (`ViewPlugin` + `DecorationSet.map(tr.changes)`).
 * - Monotonic `docVersion` guard discarding stale async Worker responses.
 * - IME composition guard deferring async decoration/diagnostic/folding updates while composing.
 * - Native CM6 `StateField` diagnostic channels so typing, IME, long-file edits, and deletions keep
 *   syntax and server diagnostics accurately positioned without React re-dispatch flicker.
 * - Worker-powered completion, hover tooltips, folding ranges, document symbols, and go-to-definition.
 * - Automatic re-analysis if the Worker is reset after a request timeout.
 * - `@codemirror/lint` support (`linter(null)` + `lintGutter` + `lintKeymap`) and keyboard shortcuts.
 */
export function zhangEditorExtension({
  client,
  dialect,
  filePath,
  isMac = false,
  syntaxSourceLabel,
  hoverLabels,
  onDiagnosticCountsChange,
  onSymbolsChange,
  onHistoryChange,
  onFormatShortcut,
  onOutlineShortcut,
  onGoToDefinition,
  onDefinitionNotFound,
  debounceMs = 40,
}: ZhangLanguageOptions): Extension {
  let latestSymbols: { doc: string; symbols: readonly WasmDocumentSymbol[] } | null = null;

  const getLiveSymbols = async (docText: string): Promise<readonly WasmDocumentSymbol[]> => {
    if (dialect === null) return [];
    if (latestSymbols && latestSymbols.doc === docText) {
      return latestSymbols.symbols;
    }
    try {
      const symbols = await client.documentSymbols(docText, dialect, client.nextVersion());
      if (symbols) {
        latestSymbols = { doc: docText, symbols };
        onSymbolsChange?.(symbols);
        return symbols;
      }
    } catch {
      // Keep editor responsive if worker fails.
    }
    return [];
  };

  const highlightPlugin = ViewPlugin.fromClass(
    class {
      decorations: DecorationSet = Decoration.none;
      private version = 0;
      private composing = false;
      private destroyed = false;
      private timer: ReturnType<typeof setTimeout> | null = null;
      private pendingResult: { version: number; tokens: Uint32Array; diagnostics: WasmDiagnostic[] } | null = null;
      private pendingFolding: { version: number; ranges: WasmFoldingRange[] } | null = null;
      private lastReportedCounts: DiagnosticCounts = { syntax: -1, server: -1 };
      private readonly unsubscribeReset: () => void;

      constructor(private readonly view: EditorView) {
        this.composing = view.composing;
        this.unsubscribeReset = client.onReset(() => {
          if (!this.destroyed && !this.composing && !this.view.composing) {
            this.scheduleAnalyze(0);
          }
        });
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

        const channels = update.state.field(diagnosticsChannelField);
        if (channels.syntax.length !== this.lastReportedCounts.syntax || channels.server.length !== this.lastReportedCounts.server) {
          const nextCounts = { syntax: channels.syntax.length, server: channels.server.length };
          this.lastReportedCounts = nextCounts;
          if (onDiagnosticCountsChange) {
            queueMicrotask(() => {
              if (!this.destroyed) {
                onDiagnosticCountsChange(nextCounts);
              }
            });
          }
        }

        const wasComposing = this.composing;
        this.composing = update.view.composing;

        if (update.docChanged) {
          this.pendingResult = null;
          this.pendingFolding = null;
          this.version = client.nextVersion();
          if (onHistoryChange && update.transactions.some((tr) => tr.isUserEvent('undo') || tr.isUserEvent('redo'))) {
            queueMicrotask(() => {
              if (!this.destroyed && this.view.dom.isConnected) {
                onHistoryChange(this.view);
              }
            });
          }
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
        const pendingFolding = this.pendingFolding;
        this.pendingResult = null;
        this.pendingFolding = null;
        if (pending && pending.version === this.version) {
          this.applyResult(pending.version, pending.tokens, pending.diagnostics);
          if (pendingFolding && pendingFolding.version === this.version) {
            this.applyFolding(pendingFolding.version, pendingFolding.ranges);
          }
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

          void client
            .foldingRanges(source, activeDialect, targetVersion)
            .then((ranges) => {
              if (!ranges || this.destroyed || targetVersion !== this.version) return;
              if (this.composing || this.view.composing) {
                this.pendingFolding = { version: targetVersion, ranges };
                return;
              }
              this.applyFolding(targetVersion, ranges);
            })
            .catch(() => {});

          if (onSymbolsChange || onGoToDefinition) {
            void client
              .documentSymbols(source, activeDialect, targetVersion)
              .then((symbols) => {
                if (!symbols || this.destroyed || targetVersion !== this.version) return;
                latestSymbols = { doc: source, symbols };
                onSymbolsChange?.(symbols);
              })
              .catch(() => {});
          }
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
        const mappedSyntax = mapWasmDiagnostics(diagnostics, this.view.state.doc, syntaxSourceLabel);
        this.view.dispatch({
          effects: [setHighlightDecorations.of(nextDecorations), setSyntaxDiagnosticsEffect.of(mappedSyntax)],
        });
      }

      private applyFolding(version: number, ranges: WasmFoldingRange[]) {
        if (this.destroyed || version !== this.version || !this.view.dom.isConnected) return;
        this.view.dispatch({
          effects: setFoldingRangesEffect.of(ranges),
        });
      }

      destroy() {
        this.destroyed = true;
        this.unsubscribeReset();
        this.clearTimer();
        this.pendingResult = null;
        this.pendingFolding = null;
        latestSymbols = null;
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

  const extensions: Extension[] = [
    diagnosticsChannelField,
    syncDiagnosticsExtender,
    highlightPlugin,
    linter(null),
    lintGutter(),
    keymap.of(lintKeymap),
    zhangFoldingExtension(),
    zhangCompletionExtension({ client, dialect }),
  ];

  if (hoverLabels) {
    extensions.push(zhangHoverExtension({ client, dialect, labels: hoverLabels, getLiveSymbols }));
  }

  if (onGoToDefinition) {
    extensions.push(
      zhangDefinitionExtension({
        client,
        dialect,
        filePath,
        getLiveSymbols,
        isMac,
        onGoToDefinition,
        onDefinitionNotFound,
      }),
    );
  }

  const shortcuts = [];
  if (onFormatShortcut) {
    shortcuts.push({
      key: 'Shift-Alt-f',
      run: (view: EditorView) => {
        onFormatShortcut(view);
        return true;
      },
    });
  }
  if (onOutlineShortcut) {
    shortcuts.push({
      key: 'Mod-Shift-o',
      run: () => {
        onOutlineShortcut();
        return true;
      },
    });
  }
  if (shortcuts.length > 0) {
    extensions.push(Prec.highest(keymap.of(shortcuts)));
  }

  return extensions;
}

/** Reads the currently active server-side ledger diagnostics from the CM6 `StateField`. */
export function getServerDiagnostics(state: EditorState): readonly Diagnostic[] {
  return state.field(diagnosticsChannelField, false)?.server ?? [];
}

/** Dispatches fresh server-side ledger diagnostics into the CM6 `StateField` without disturbing syntax diagnostics. */
export function applyServerDiagnostics(view: EditorView, diagnostics: readonly Diagnostic[]): void {
  if (!view.dom.isConnected) return;
  view.dispatch({ effects: setServerDiagnosticsEffect.of(diagnostics) });
}
