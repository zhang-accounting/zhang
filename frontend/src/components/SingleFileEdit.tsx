import { nextDiagnostic } from '@codemirror/lint';
import CodeMirror, { EditorView } from '@uiw/react-codemirror';
import { useAtomValue, useSetAtom } from 'jotai';
import { AlignLeft, Check, CircleAlert, RefreshCw, RotateCcw, Save, TriangleAlert } from 'lucide-react';
import { useTheme } from 'next-themes';
import { useCallback, useEffect, useId, useMemo, useReducer, useRef, useState } from 'react';
import { useTranslation } from 'react-i18next';
// eslint-disable-next-line no-restricted-imports -- the file content must not follow ledger reloads: one would overwrite unsaved text
import { useAsync } from 'react-use';
import { toast } from 'sonner';
import { base64Path, retrieveFile, runBuiltinWithTotal, updateFile } from '@/api/requests';
import { EmptyState } from '@/components/layout';
import { editorReducer, initialEditorState, isConflict, isDirty } from '@/components/single-file-edit-state';
import {
  filterServerErrorsForFile,
  mapServerErrorsToDiagnostics,
  normalizeLf,
  restoreMissingServerDiagnostics,
  shouldRestoreServerDiagnosticsOnClean,
} from '@/editor/diagnostics';
import { readFormatOnSave, writeFormatOnSave } from '@/editor/format-on-save';
import { computeLineDiffChanges, selectionLineRange } from '@/editor/line-diff';
import type { HoverLabels } from '@/editor/lsp';
import { type LedgerDialect, type WasmDefinition, type WasmDocumentSymbol, normalizeDialect, resolveStickyDialect } from '@/editor/protocol';
import { createZhangEditorTheme } from '@/editor/theme';
import { getSharedEditorWorkerClient } from '@/editor/worker-client';
import { type DiagnosticCounts, applyServerDiagnostics, getServerDiagnostics, zhangEditorExtension } from '@/editor/zhang-extension';
import { useUnsavedChangesGuard } from '@/hooks/use-unsaved-changes-guard';
import { apiErrorMessage } from '@/lib/api-error';
import { cn } from '@/lib/utils';
import { basicInfoAtom, reloadFailureAtom } from '@/states/basic';
import { ledgerChangedAtom, ledgerRevisionAtom, useLedgerValue } from '@/states/ledger';
import { type LedgerError, ledgerErrorOf } from '@/utils/ledger-errors';
import { Button } from './ui/button';
import { Kbd } from './ui/kbd';
import { Skeleton } from './ui/skeleton';
import { Spinner } from './ui/spinner';
import { Switch } from './ui/switch';

interface Props {
  path: string;
  /** The line (1-based) to put the cursor on, scrolled into view, once the file is loaded; past the end of the file, its last line. */
  line?: number | null;
  /** Monotonic sequence counter bumped on explicit jump requests so jumping to the same line twice still re-centers it. */
  lineSeq?: number;
  /** Called whenever the buffer starts / stops differing from the saved file. */
  onDirtyChange?: (dirty: boolean) => void;
  /** Called whenever the Wasm worker updates the outline symbols for this file. */
  onSymbolsChange?: (symbols: readonly WasmDocumentSymbol[]) => void;
  /** Called when the user triggers the file outline shortcut (`Cmd/Ctrl+Shift+O`). */
  onOutlineShortcut?: () => void;
  /** Called when the user invokes Go to Definition (`Cmd/Ctrl+Click` or `F12`) on a symbol with a known definition. */
  onGoToDefinition?: (def: WasmDefinition, symbolText: string) => void;
  className?: string;
}

const SERVER_ERRORS_PAGE_SIZE = 500;
const SERVER_ERRORS_MAX_FETCH = 2000;
const FORMAT_ON_SAVE_TIMEOUT_MS = 2000;
const MANUAL_FORMAT_TIMEOUT_MS = 5000;

/** Puts the cursor at the start of `line` (or of the last line, when the file is shorter) and scrolls it to the middle of the editor. */
function revealLine(view: EditorView, line: number) {
  const { from } = view.state.doc.line(Math.min(Math.max(line, 1), view.state.doc.lines));
  view.dispatch({ selection: { anchor: from }, effects: EditorView.scrollIntoView(from, { y: 'center' }) });
  view.focus();
}

/**
 * CodeMirror editor for one ledger file, filling its container, with syntax highlighting, lossless formatting,
 * real-time syntax diagnostics merged with server ledger errors, and a save bar (Ctrl/Cmd+S) at the bottom.
 *
 * A save carries the fingerprint of the file as loaded, so the server refuses to overwrite a file that changed since (a
 * transaction recorded in the app, an uploaded document, an edit outside). The editor then offers to reload the file,
 * discarding the buffer, or to keep editing; it never overwrites the change silently.
 *
 * `line` opens the file at a line (the error list opens the file of an error at its directive, #493).
 */
export default function SingleFileEdit({ path, line, lineSeq, onDirtyChange, onSymbolsChange, onOutlineShortcut, onGoToDefinition, className }: Props) {
  const { t } = useTranslation();
  const { resolvedTheme } = useTheme();
  const encodedPath = useMemo(() => base64Path(path), [path]);
  const [state, dispatch] = useReducer(editorReducer, initialEditorState);
  const { content, saved, sha256, saving, conflict } = state;
  // bumped to load the file again on the user's request, after a refused save
  const [reloads, setReloads] = useState(0);
  const [formatting, setFormatting] = useState(false);
  const [formatOnSave, setFormatOnSave] = useState(() => readFormatOnSave());
  const formatOnSaveId = useId();
  const isMac = useMemo(() => typeof navigator !== 'undefined' && navigator.platform.includes('Mac'), []);

  const basicInfo = useAtomValue(basicInfoAtom);
  const reloadFailure = useAtomValue(reloadFailureAtom);
  const [lastKnownDialect, setLastKnownDialect] = useState<LedgerDialect | null>(() => resolveStickyDialect(basicInfo, null));
  const dialect = resolveStickyDialect(basicInfo, lastKnownDialect);
  const dialectRef = useRef<LedgerDialect>(dialect ?? 'zhang');
  if (dialect !== null) {
    dialectRef.current = dialect;
  }
  useEffect(() => {
    if (basicInfo.state === 'hasData') {
      setLastKnownDialect(normalizeDialect(basicInfo.data.format));
    }
  }, [basicInfo]);

  const ledgerRevision = useAtomValue(ledgerRevisionAtom);
  const ledgerRevisionRef = useRef(ledgerRevision);
  ledgerRevisionRef.current = ledgerRevision;
  const ledgerChanged = useSetAtom(ledgerChangedAtom);
  // Target ledger revision set right after this file is saved so the post-save `journals.errors`
  // fetch always forces a clean diagnostic re-sync even when the serialized error list is unchanged.
  const [pendingSaveSyncRevision, setPendingSaveSyncRevision] = useState<number | null>(null);
  const workerClient = useMemo(() => getSharedEditorWorkerClient(), []);

  useEffect(() => {
    setPendingSaveSyncRevision(null);
  }, [path]);

  const { error, loading } = useAsync(async () => {
    const response = await retrieveFile({ file_path: encodedPath });
    dispatch({ type: 'loaded', content: response.data.data.content, sha256: response.data.data.sha256 });
    return response.data.data;
  }, [encodedPath, reloads]);

  // Pull server-side ledger errors (`journals.errors`) for the currently edited file and refresh after reloads/saves.
  const { value: serverErrorsFetch } = useLedgerValue(async () => {
    const collected: LedgerError[] = [];
    let offset = 0;
    while (offset < SERVER_ERRORS_MAX_FETCH) {
      const { rows, total } = await runBuiltinWithTotal('journals.errors', { size: SERVER_ERRORS_PAGE_SIZE, offset });
      collected.push(...rows.map(ledgerErrorOf));
      offset += rows.length;
      if (rows.length < SERVER_ERRORS_PAGE_SIZE || offset >= total) break;
    }
    return { errors: filterServerErrorsForFile(collected, path), revision: ledgerRevision };
  }, [path]);

  // Keep `fileServerErrors` referentially stable when an external ledger reload returns the exact
  // same errors for this file, so live CM6-mapped diagnostics (edited postings or deleted directives)
  // are never clobbered by unrelated file reloads.
  const serverErrorsSignature = useMemo(() => JSON.stringify(serverErrorsFetch?.errors ?? []), [serverErrorsFetch]);
  const fileServerErrors = useMemo<LedgerError[]>(() => JSON.parse(serverErrorsSignature) as LedgerError[], [serverErrorsSignature]);
  const [diagnosticCounts, setDiagnosticCounts] = useState<DiagnosticCounts>({ syntax: 0, server: 0 });

  const dirty = isDirty(state);
  useEffect(() => onDirtyChange?.(dirty), [dirty, onDirtyChange]);
  useEffect(() => () => onDirtyChange?.(false), [onDirtyChange]);

  useUnsavedChangesGuard(dirty, t('raw_edit.leave_confirm'));

  // the editor is created once the file is loaded, and again after a reload: the line is revealed in each (an editor
  // whose DOM is gone was destroyed by the reload; the next one reveals the line itself)
  const [view, setView] = useState<EditorView | null>(null);
  const viewRef = useRef<EditorView | null>(null);
  const containerRef = useRef<HTMLDivElement | null>(null);
  const mountedRef = useRef(true);
  // Queue a save requested via Ctrl/Cmd+S while formatting is still in flight so it is never silently dropped.
  const pendingSaveAfterFormatRef = useRef(false);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);

  const handleCreateEditor = useCallback((editorView: EditorView) => {
    viewRef.current = editorView;
    setView(editorView);
  }, []);

  useEffect(() => {
    if (view !== null && line != null && view.dom.isConnected) revealLine(view, line);
  }, [view, line, lineSeq]);

  const runFormat = useCallback(
    async (targetView?: EditorView | null, forceFullDocument = false, timeoutMs = MANUAL_FORMAT_TIMEOUT_MS): Promise<string | null> => {
      const activeView = targetView ?? viewRef.current;
      if (!activeView || !activeView.dom.isConnected) return null;
      const before = activeView.state.doc.toString();
      const selection = activeView.state.selection.main;
      const range = forceFullDocument ? null : selectionLineRange(activeView.state.doc, selection.from, selection.to);
      const version = workerClient.nextVersion();

      const formatted = range
        ? await workerClient.formatRange(before, dialectRef.current, version, range.startLine, range.endLine, undefined, timeoutMs)
        : await workerClient.format(before, dialectRef.current, version, undefined, timeoutMs);

      // Discard stale format output if the user edited the buffer while the worker was running.
      if (!activeView.dom.isConnected || activeView.state.doc.toString() !== before) {
        return null;
      }
      if (formatted === before) {
        return before;
      }
      const changes = computeLineDiffChanges(before, formatted);
      if (changes.length > 0) {
        activeView.dispatch({ changes, userEvent: 'input.format' });
      }
      return formatted;
    },
    [workerClient],
  );

  const onFormat = useCallback(
    async (targetView?: EditorView | null) => {
      if (formatting || saving || saved === null) return;
      const activeView = targetView ?? viewRef.current;
      setFormatting(true);
      try {
        await runFormat(activeView, false, MANUAL_FORMAT_TIMEOUT_MS);
      } catch (e) {
        const message = e instanceof Error ? e.message : String(e);
        toast.error(t('raw_edit.format_failed'), { description: message });
      } finally {
        setFormatting(false);
        const activeEl = typeof document !== 'undefined' ? document.activeElement : null;
        const focusLostOrInside = activeEl === null || activeEl === document.body || Boolean(containerRef.current?.contains(activeEl));
        if (mountedRef.current && activeView?.dom.isConnected && focusLostOrInside) {
          activeView.focus();
        }
      }
    },
    [formatting, runFormat, saved, saving, t],
  );

  const onFormatRef = useRef(onFormat);
  onFormatRef.current = onFormat;

  const onFormatShortcut = useCallback((editorView: EditorView) => {
    void onFormatRef.current(editorView);
  }, []);

  const onToggleFormatOnSave = useCallback((checked: boolean) => {
    setFormatOnSave(checked);
    writeFormatOnSave(checked);
  }, []);

  const onUpdate = useCallback(async () => {
    if (saving || sha256 === null) return;
    if (formatting) {
      pendingSaveAfterFormatRef.current = true;
      return;
    }
    if (!dirty) return;
    dispatch({ type: 'save_started' });
    let contentToSave = viewRef.current?.dom.isConnected ? viewRef.current.state.doc.toString() : content;
    if (formatOnSave) {
      try {
        const formatted = await runFormat(viewRef.current, true, FORMAT_ON_SAVE_TIMEOUT_MS);
        if (formatted !== null) {
          contentToSave = formatted;
        }
      } catch {
        // Formatting failure or timeout must never block saving the user's edits.
        toast.warning(t('raw_edit.format_on_save_skipped'));
      }
    }
    try {
      await updateFile({ file_path: encodedPath, content: contentToSave, expected_sha256: sha256 });
      // the save answers with no body: the file is read back for the fingerprint the next save needs
      const written = await retrieveFile({ file_path: encodedPath })
        .then((response) => response.data.data)
        .catch(() => null);
      dispatch({ type: 'saved', saved: written?.content ?? contentToSave, sha256: written?.sha256 ?? null });
      setPendingSaveSyncRevision(ledgerRevisionRef.current + 1);
      ledgerChanged();
      toast.success(t('raw_edit.saved_toast'), { description: t('raw_edit.saved_toast_description') });
    } catch (e) {
      if (isConflict(e)) {
        dispatch({ type: 'save_refused' });
      } else {
        dispatch({ type: 'save_failed' });
        toast.error(t('raw_edit.save_failed'), { description: await apiErrorMessage(e) });
      }
    }
  }, [content, dirty, encodedPath, formatOnSave, formatting, ledgerChanged, runFormat, saving, sha256, t]);

  useEffect(() => {
    if (!formatting && pendingSaveAfterFormatRef.current) {
      pendingSaveAfterFormatRef.current = false;
      void onUpdate();
    }
  }, [formatting, onUpdate]);

  const reloadFile = useCallback(() => {
    if (!window.confirm(t('raw_edit.conflict_reload_confirm'))) return;
    setReloads((count) => count + 1);
  }, [t]);

  const syntaxSourceLabel = t('raw_edit.diagnostic_source_syntax');

  const activeDialect = dialect ?? dialectRef.current;

  const reconcileServerDiagnosticsAfterHistory = useCallback(
    (editorView: EditorView) => {
      if (!editorView.dom.isConnected || fileServerErrors.length === 0) return;
      const currentServer = getServerDiagnostics(editorView.state);
      const ledgerLabel = t('raw_edit.diagnostic_source_ledger');
      const docText = editorView.state.doc.toString();
      const reconciled = restoreMissingServerDiagnostics(
        currentServer,
        fileServerErrors,
        docText,
        (err) => t(`ERROR.${err.error_type}`, { defaultValue: err.error_type, meta: err.metas }),
        ledgerLabel,
        activeDialect,
      );
      if (reconciled !== null) {
        applyServerDiagnostics(editorView, reconciled);
      }
    },
    [activeDialect, fileServerErrors, t],
  );

  const onHistoryChangeRef = useRef(reconcileServerDiagnosticsAfterHistory);
  onHistoryChangeRef.current = reconcileServerDiagnosticsAfterHistory;

  const onHistoryChange = useCallback((editorView: EditorView) => {
    onHistoryChangeRef.current(editorView);
  }, []);

  const onSymbolsChangeRef = useRef(onSymbolsChange);
  onSymbolsChangeRef.current = onSymbolsChange;
  const handleSymbolsChange = useCallback((symbols: readonly WasmDocumentSymbol[]) => {
    onSymbolsChangeRef.current?.(symbols);
  }, []);

  const onOutlineShortcutRef = useRef(onOutlineShortcut);
  onOutlineShortcutRef.current = onOutlineShortcut;
  const handleOutlineShortcut = useCallback(() => {
    onOutlineShortcutRef.current?.();
  }, []);

  const onGoToDefinitionRef = useRef(onGoToDefinition);
  onGoToDefinitionRef.current = onGoToDefinition;
  const handleGoToDefinition = useCallback((def: WasmDefinition, symbolText: string) => {
    onGoToDefinitionRef.current?.(def, symbolText);
  }, []);

  const handleDefinitionNotFound = useCallback(() => {
    toast.info(t('raw_edit.definition_not_found'));
  }, [t]);

  const hoverLabels = useMemo<HoverLabels>(
    () => ({
      statusOpen: t('raw_edit.hover_status_open'),
      statusClosed: t('raw_edit.hover_status_closed'),
      alias: t('raw_edit.hover_alias'),
      opened: t('raw_edit.hover_opened'),
      closed: t('raw_edit.hover_closed'),
      currencies: t('raw_edit.hover_currencies'),
      balance: t('raw_edit.hover_balance'),
      commodity: t('raw_edit.hover_commodity'),
      precision: t('raw_edit.hover_precision'),
      latestPrice: t('raw_edit.hover_latest_price'),
      directive: t('raw_edit.hover_directive'),
      option: t('raw_edit.hover_option'),
      goToDefinitionHint: isMac ? t('raw_edit.hover_definition_hint_mac') : t('raw_edit.hover_definition_hint'),
    }),
    [isMac, t],
  );

  const editorTheme = useMemo(() => createZhangEditorTheme(resolvedTheme === 'dark'), [resolvedTheme]);

  const extensions = useMemo(
    () => [
      EditorView.lineWrapping,
      zhangEditorExtension({
        client: workerClient,
        dialect,
        filePath: path,
        isMac,
        syntaxSourceLabel,
        hoverLabels,
        onDiagnosticCountsChange: setDiagnosticCounts,
        onSymbolsChange: handleSymbolsChange,
        onHistoryChange,
        onFormatShortcut,
        onOutlineShortcut: handleOutlineShortcut,
        onGoToDefinition: handleGoToDefinition,
        onDefinitionNotFound: handleDefinitionNotFound,
      }),
    ],
    [
      dialect,
      handleDefinitionNotFound,
      handleGoToDefinition,
      handleOutlineShortcut,
      handleSymbolsChange,
      hoverLabels,
      isMac,
      onFormatShortcut,
      onHistoryChange,
      path,
      syntaxSourceLabel,
      workerClient,
    ],
  );

  const syncServerDiagnostics = useCallback(() => {
    if (!view || !view.dom.isConnected) return;
    const ledgerLabel = t('raw_edit.diagnostic_source_ledger');
    const docText = view.state.doc.toString();
    const mappedServer = mapServerErrorsToDiagnostics(
      fileServerErrors,
      docText,
      (err) => t(`ERROR.${err.error_type}`, { defaultValue: err.error_type, meta: err.metas }),
      ledgerLabel,
      reloadFailure === undefined,
      activeDialect,
    );
    applyServerDiagnostics(view, mappedServer);
  }, [activeDialect, fileServerErrors, reloadFailure, t, view]);

  // Push server-side ledger errors into the CM6 `StateField` only when server errors, reload status,
  // language, or editor view change — never on keystrokes, so CM6 natively maps both syntax and
  // server diagnostics across typing, IME composition, long-file edits, and directive deletions.
  useEffect(() => {
    syncServerDiagnostics();
  }, [syncServerDiagnostics]);

  // When the buffer returns to the same saved snapshot (via Undo or Discard), recompute server
  // diagnostics so any ledger warnings dropped when their directive was deleted reappear at once.
  const prevCleanRef = useRef({ dirty, saved });
  useEffect(() => {
    const prev = prevCleanRef.current;
    prevCleanRef.current = { dirty, saved };
    if (shouldRestoreServerDiagnosticsOnClean(prev.dirty, dirty, prev.saved, saved)) {
      syncServerDiagnostics();
    }
  }, [dirty, saved, syncServerDiagnostics]);

  // After this file is saved and the subsequent `journals.errors` fetch finishes, force a clean
  // diagnostic sync even if the returned error list matches the pre-save snapshot (e.g. an errored
  // transaction was deleted and manually re-entered before saving).
  useEffect(() => {
    if (pendingSaveSyncRevision === null || !serverErrorsFetch) return;
    if (serverErrorsFetch.revision < pendingSaveSyncRevision) return;
    setPendingSaveSyncRevision(null);
    syncServerDiagnostics();
  }, [pendingSaveSyncRevision, serverErrorsFetch, syncServerDiagnostics]);

  const editorValue = useMemo(() => normalizeLf(content), [content]);
  const lineCount = useMemo(() => editorValue.split('\n').length, [editorValue]);
  const syntaxCount = diagnosticCounts.syntax;
  const serverCount = diagnosticCounts.server;
  const hasDiagnostics = syntaxCount > 0 || serverCount > 0;
  const diagnosticsAriaLabel = useMemo(() => {
    const parts: string[] = [];
    if (syntaxCount > 0) parts.push(`${syntaxCount} ${t('raw_edit.diagnostic_source_syntax')}`);
    if (serverCount > 0) parts.push(`${serverCount} ${t('raw_edit.diagnostic_source_ledger')}`);
    return parts.length > 0 ? t('raw_edit.diagnostics_jump_summary', { details: parts.join(', ') }) : t('raw_edit.diagnostics_jump');
  }, [serverCount, syntaxCount, t]);

  const jumpToNextDiagnostic = useCallback(() => {
    if (!view || !view.dom.isConnected) return;
    nextDiagnostic(view);
    view.focus();
  }, [view]);

  if (error) {
    return <EmptyState icon={TriangleAlert} title={t('raw_edit.load_failed')} description={error.message} className="m-4 flex-1" />;
  }

  return (
    <div
      ref={containerRef}
      className={cn('flex min-h-0 flex-col', className)}
      onKeyDown={(event) => {
        if ((event.metaKey || event.ctrlKey) && !event.shiftKey && !event.altKey && event.key.toLowerCase() === 's') {
          event.preventDefault();
          void onUpdate();
        } else if (!event.defaultPrevented && (event.metaKey || event.ctrlKey) && event.shiftKey && event.key.toLowerCase() === 'o') {
          event.preventDefault();
          onOutlineShortcutRef.current?.();
        } else if (!event.defaultPrevented && event.altKey && event.shiftKey && (event.code === 'KeyF' || event.key.toLowerCase() === 'f')) {
          event.preventDefault();
          void onFormat();
        }
      }}
    >
      <div className="min-h-0 flex-1 overflow-hidden">
        {loading || saved === null ? (
          <div className="flex flex-col gap-2 p-4">
            {Array.from({ length: 8 }, (_, index) => (
              <Skeleton key={index} className="h-4" style={{ width: `${40 + ((index * 37) % 50)}%` }} />
            ))}
          </div>
        ) : (
          <CodeMirror
            value={editorValue}
            height="100%"
            width="100%"
            className="h-full"
            theme={editorTheme}
            basicSetup={{ foldGutter: false, autocompletion: false }}
            extensions={extensions}
            onChange={(value) => dispatch({ type: 'edited', content: saved !== null && value === normalizeLf(saved) ? saved : value })}
            onCreateEditor={handleCreateEditor}
            aria-label={path}
          />
        )}
      </div>
      {conflict && (
        <div role="alert" className="flex shrink-0 flex-col gap-2 border-t border-warning/40 bg-warning/10 px-3 py-2 text-xs sm:flex-row sm:items-center">
          <TriangleAlert className="hidden size-4 shrink-0 text-warning sm:block" aria-hidden />
          <div className="min-w-0 flex-1">
            <p className="font-medium text-foreground">{t('raw_edit.conflict_title')}</p>
            <p className="text-muted-foreground">{t('raw_edit.conflict_description')}</p>
          </div>
          <div className="flex shrink-0 gap-2">
            <Button variant="outline" size="sm" onClick={() => dispatch({ type: 'keep_editing' })}>
              {t('raw_edit.conflict_keep_editing')}
            </Button>
            <Button size="sm" onClick={reloadFile}>
              <RefreshCw />
              {t('raw_edit.conflict_reload')}
            </Button>
          </div>
        </div>
      )}
      <div className="@container shrink-0 border-t bg-muted/40">
        <div className="flex flex-col gap-2 px-3 py-2 @[36rem]:flex-row @[36rem]:items-center @[36rem]:justify-between">
          <div className="flex min-w-0 items-center gap-2 text-xs text-muted-foreground" aria-live="polite">
            {dirty ? (
              <>
                <span className="size-2 shrink-0 rounded-full bg-warning" aria-hidden />
                <span className="truncate font-medium text-foreground">{t('raw_edit.unsaved')}</span>
              </>
            ) : (
              <>
                <Check className="size-3.5 shrink-0" />
                <span className="truncate">{t('raw_edit.all_saved')}</span>
              </>
            )}
            <span className="hidden tabular-nums @[50rem]:inline">· {t('raw_edit.line_count', { count: lineCount })}</span>
            {hasDiagnostics && (
              <button
                type="button"
                onClick={jumpToNextDiagnostic}
                className={cn(
                  'inline-flex shrink-0 items-center gap-1.5 rounded-sm border border-border bg-card',
                  'px-1.5 py-0.5 text-xs tabular-nums transition-colors hover:bg-muted',
                )}
                title={diagnosticsAriaLabel}
                aria-label={diagnosticsAriaLabel}
              >
                {syntaxCount > 0 && (
                  <span className="inline-flex items-center gap-1 text-destructive">
                    <CircleAlert className="size-3 shrink-0" aria-hidden />
                    <span>{syntaxCount}</span>
                  </span>
                )}
                {serverCount > 0 && (
                  <span className="inline-flex items-center gap-1 text-warning">
                    <TriangleAlert className="size-3 shrink-0" aria-hidden />
                    <span>{serverCount}</span>
                  </span>
                )}
              </button>
            )}
          </div>
          <div className="flex min-w-0 flex-wrap items-center justify-between gap-1.5 @[36rem]:flex-none @[36rem]:flex-nowrap @[36rem]:justify-end">
            <label htmlFor={formatOnSaveId} className="flex cursor-pointer items-center gap-1.5 text-xs whitespace-nowrap text-muted-foreground select-none">
              <Switch id={formatOnSaveId} checked={formatOnSave} onCheckedChange={onToggleFormatOnSave} aria-label={t('raw_edit.format_on_save')} />
              <span>{t('raw_edit.format_on_save')}</span>
            </label>
            <div className="flex shrink-0 items-center gap-1.5">
              <Button
                variant="outline"
                className="h-10 md:h-8"
                aria-label={t('raw_edit.format')}
                title={t('raw_edit.format_tooltip')}
                disabled={loading || saved === null || formatting || saving}
                onClick={() => void onFormat()}
              >
                {formatting ? <Spinner /> : <AlignLeft />}
                <span className="hidden @[26rem]:inline">{t('raw_edit.format')}</span>
                <Kbd className="hidden @[50rem]:inline-flex">{isMac ? '⇧⌥F' : 'Shift Alt F'}</Kbd>
              </Button>
              <Button
                variant="ghost"
                className="h-10 md:h-8"
                aria-label={t('raw_edit.discard')}
                disabled={!dirty || saving || formatting}
                onClick={() => {
                  if (saved === null) return;
                  const savedLf = normalizeLf(saved);
                  if (view && view.dom.isConnected && view.state.doc.toString() !== savedLf) {
                    view.dispatch({
                      changes: { from: 0, to: view.state.doc.length, insert: savedLf },
                      userEvent: 'input.discard',
                    });
                  }
                  dispatch({ type: 'edited', content: saved });
                }}
              >
                <RotateCcw />
                <span className="hidden @[50rem]:inline">{t('raw_edit.discard')}</span>
              </Button>
              <Button className="h-10 md:h-8" disabled={!dirty || saving || formatting} onClick={() => void onUpdate()}>
                {saving ? <Spinner /> : <Save />}
                {t('SAVE')}
                <Kbd className="hidden bg-primary-foreground/15 text-primary-foreground @[38rem]:inline-flex">{isMac ? '⌘S' : 'Ctrl S'}</Kbd>
              </Button>
            </div>
          </div>
        </div>
      </div>
    </div>
  );
}
