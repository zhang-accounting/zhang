import { useAtomValue } from 'jotai';
import { FileText, FolderTree, TriangleAlert } from 'lucide-react';
import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { useTranslation } from 'react-i18next';
import { useSearchParams } from 'react-router';
import { toast } from 'sonner';
import { retrieveEditorContextJson, retrieveFiles } from '@/api/requests';
import { buildFileTree } from '@/components/basic/file-tree';
import { FileTree, TableOfContentsFloating } from '@/components/basic/TableOfContentsFloating';
import { EditorOutline } from '@/components/EditorOutline';
import { EmptyState, PageHeader, PageShell } from '@/components/layout';
import SingleFileEdit from '@/components/SingleFileEdit';
import { Skeleton } from '@/components/ui/skeleton';
import { normalizeLedgerFilePath } from '@/editor/diagnostics';
import { resolveDefinitionTarget, resolveLiveSymbolLine } from '@/editor/lsp';
import type { WasmDefinition, WasmDocumentSymbol } from '@/editor/protocol';
import { getSharedEditorWorkerClient } from '@/editor/worker-client';
import { useDocumentTitle } from '@/hooks/use-document-title';
import { lineFromSearch } from '@/lib/raw-edit-link';
import { cn } from '@/lib/utils';
import { titleAtom } from '@/states/basic';
import { ledgerRevisionAtom, useLedgerQuery, useLedgerValue } from '@/states/ledger';

/**
 * The page fills the viewport below the top bar: 100svh - top bar (3.5rem) - shell paddings
 * (mobile: 1rem top + 5rem bottom incl. the 4rem tab bar; desktop: 1.5rem + 1.5rem), so the save bar sits just above the tab bar.
 */
const VIEWPORT_HEIGHT = 'h-[calc(100svh-3.5rem-6rem-env(safe-area-inset-bottom))] md:h-[calc(100svh-3.5rem-3rem)] min-h-[26rem]';

function RawEdit() {
  const { t } = useTranslation();
  const [searchParams, setSearchParams] = useSearchParams();
  const [dirty, setDirty] = useState(false);
  const [symbols, setSymbols] = useState<readonly WasmDocumentSymbol[]>([]);
  const [outlineOpen, setOutlineOpen] = useState(false);
  const [jumpTarget, setJumpTarget] = useState<{ line: number; seq: number } | null>(null);
  const jumpSeqRef = useRef(0);
  const isMac = useMemo(() => typeof navigator !== 'undefined' && navigator.platform.includes('Mac'), []);

  const ledgerRevision = useAtomValue(ledgerRevisionAtom);
  const workerClient = useMemo(() => getSharedEditorWorkerClient(), []);
  const { loading, error, value } = useLedgerQuery(() => retrieveFiles({}), []);
  const files = useMemo(() => value?.filter((it): it is string => it !== null), [value]);

  // Fetch the ledger symbol snapshot when entering `/edit` and whenever SSE `Reload` or a save
  // bumps `ledgerRevisionAtom`. Failures degrade gracefully and keep any previous snapshot intact.
  const { value: contextSnapshot } = useLedgerValue(async () => {
    try {
      const json = await retrieveEditorContextJson();
      return { json, revision: ledgerRevision };
    } catch {
      return null;
    }
  }, []);

  useEffect(() => {
    if (!contextSnapshot) return;
    void workerClient.setContext(contextSnapshot.json).catch(() => {});
  }, [contextSnapshot, workerClient]);

  const tree = useMemo(() => buildFileTree(files ?? []), [files]);
  const requested = searchParams.get('file');
  const matchedRequested = useMemo(
    () => (requested ? (files?.find((file) => normalizeLedgerFilePath(file) === normalizeLedgerFilePath(requested)) ?? null) : null),
    [files, requested],
  );
  const selectedFile = matchedRequested ?? files?.[0] ?? null;
  // `?line=` goes with the file that was asked for (an error's directive, #493, or a cross-file definition jump),
  // not with the fallback when that file is unknown.
  const requestedLine = matchedRequested !== null ? lineFromSearch(searchParams) : null;

  useEffect(() => {
    setSymbols([]);
    setOutlineOpen(false);
    setJumpTarget(null);
  }, [selectedFile]);

  const ledgerTitle = useAtomValue(titleAtom);
  useDocumentTitle(selectedFile ? `${selectedFile} | ${t('NAV_RAW_EDITING')} - ${ledgerTitle}` : `${t('NAV_RAW_EDITING')} - ${ledgerTitle}`);

  const selectFile = useCallback(
    (file: string) => {
      if (file === selectedFile) return;
      if (dirty && !window.confirm(t('raw_edit.discard_confirm'))) return;
      setDirty(false);
      setJumpTarget(null);
      // Replace, not push: Back cannot be guarded (BrowserRouter), so it should leave the editor rather than silently swap files.
      setSearchParams({ file }, { replace: true });
    },
    [dirty, selectedFile, setSearchParams, t],
  );

  const handleOutlineSelectLine = useCallback((line: number) => {
    jumpSeqRef.current += 1;
    setJumpTarget({ line, seq: jumpSeqRef.current });
  }, []);

  const handleOutlineShortcut = useCallback(() => {
    setOutlineOpen((prev) => !prev);
  }, []);

  const handleGoToDefinition = useCallback(
    (def: WasmDefinition, symbolText: string) => {
      if (!selectedFile) return;
      const target = resolveDefinitionTarget(def, selectedFile, files ?? []);
      if (target.kind === 'same-file') {
        const liveLine = resolveLiveSymbolLine(symbolText, symbols) ?? target.line;
        jumpSeqRef.current += 1;
        setJumpTarget({ line: liveLine, seq: jumpSeqRef.current });
        setSearchParams({ file: selectedFile, line: String(liveLine) }, { replace: true });
        return;
      }
      if (target.kind === 'missing-file') {
        toast.error(t('raw_edit.definition_file_not_found', { file: target.file }));
        return;
      }
      if (dirty && !window.confirm(t('raw_edit.discard_confirm'))) return;
      setDirty(false);
      setSymbols([]);
      setOutlineOpen(false);
      setJumpTarget(null);
      setSearchParams({ file: target.file, line: String(target.line) }, { replace: true });
    },
    [dirty, files, selectedFile, setSearchParams, symbols, t],
  );

  const activeLine = jumpTarget?.line ?? requestedLine;
  const activeLineSeq = jumpTarget?.seq ?? 0;
  const dirtyPath = dirty ? selectedFile : null;

  return (
    <PageShell className={cn(VIEWPORT_HEIGHT, 'gap-3 md:gap-4')}>
      <PageHeader title={t('NAV_RAW_EDITING')} description={t('raw_edit.description')} />

      {error ? (
        <EmptyState icon={TriangleAlert} title={t('page_state.load_failed')} description={error.message} />
      ) : !loading && (files ?? []).length === 0 ? (
        <EmptyState icon={FolderTree} title={t('raw_edit.no_files_title')} description={t('raw_edit.no_files_description')} />
      ) : (
        <div className="flex min-h-0 flex-1 gap-4">
          <aside className="hidden w-60 shrink-0 flex-col overflow-hidden rounded-xl border bg-card md:flex lg:w-64">
            <div className="flex items-center justify-between border-b px-3 py-2 text-xs font-medium text-muted-foreground">
              <span>{t('raw_edit.files')}</span>
              <span className="tabular-nums">{files?.length ?? ''}</span>
            </div>
            {loading ? (
              <div className="flex flex-col gap-2 p-3">
                <Skeleton className="h-5 w-3/4" />
                <Skeleton className="h-5 w-1/2" />
              </div>
            ) : (
              <FileTree files={tree} selected={selectedFile} dirtyPath={dirtyPath} onChange={selectFile} className="min-h-0 flex-1 overflow-y-auto p-1.5" />
            )}
          </aside>

          <section className="flex min-w-0 flex-1 flex-col overflow-hidden rounded-xl border bg-card">
            <div className="flex shrink-0 items-center gap-2 border-b p-2 md:px-3">
              <TableOfContentsFloating files={tree} selected={selectedFile} dirtyPath={dirtyPath} onChange={selectFile} className="min-w-0 flex-1 md:hidden" />
              <div className="hidden min-w-0 flex-1 items-center gap-2 text-sm md:flex">
                <FileText className="size-4 shrink-0 text-muted-foreground" />
                <span className="truncate font-mono text-xs">{selectedFile ?? t('raw_edit.choose_file')}</span>
                {dirty && <span className="size-2 shrink-0 rounded-full bg-warning" aria-label={t('raw_edit.unsaved')} />}
              </div>
              {selectedFile && (
                <EditorOutline
                  symbols={symbols}
                  open={outlineOpen}
                  onOpenChange={setOutlineOpen}
                  onSelectLine={handleOutlineSelectLine}
                  disabled={loading}
                  isMac={isMac}
                />
              )}
            </div>
            {selectedFile ? (
              <SingleFileEdit
                key={selectedFile}
                path={selectedFile}
                line={activeLine}
                lineSeq={activeLineSeq}
                onDirtyChange={setDirty}
                onSymbolsChange={setSymbols}
                onOutlineShortcut={handleOutlineShortcut}
                onGoToDefinition={handleGoToDefinition}
                className="flex-1"
              />
            ) : (
              <div className="flex flex-col gap-2 p-4">
                <Skeleton className="h-4 w-1/2" />
                <Skeleton className="h-4 w-2/3" />
              </div>
            )}
          </section>
        </div>
      )}
    </PageShell>
  );
}

export default RawEdit;
