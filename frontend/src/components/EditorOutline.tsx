import { ListTree, Search } from 'lucide-react';
import { useEffect, useId, useMemo, useRef, useState } from 'react';
import { useTranslation } from 'react-i18next';
import { filterDocumentSymbols, type PointerPosition, resolveOutlineKeyAction, shouldFollowOutlinePointer } from '@/editor/lsp';
import type { WasmDocumentSymbol } from '@/editor/protocol';
import { cn } from '@/lib/utils';
import { Button } from './ui/button';
import { Input } from './ui/input';
import { Kbd } from './ui/kbd';
import { Popover, PopoverContent, PopoverTrigger } from './ui/popover';

interface Props {
  symbols: readonly WasmDocumentSymbol[];
  open: boolean;
  onOpenChange: (open: boolean) => void;
  onSelectLine: (line: number) => void;
  disabled?: boolean;
  isMac: boolean;
}

const KIND_BADGE_LABELS: Record<string, string> = {
  transaction: 'txn',
  'budget-add': 'b-add',
  'budget-transfer': 'b-xfer',
  'budget-close': 'b-close',
};

function kindBadgeLabel(kind: string): string {
  return KIND_BADGE_LABELS[kind] ?? kind;
}

function kindBadgeClass(kind: string): string {
  if (kind === 'transaction') return 'bg-chart-1/15 text-foreground';
  if (kind === 'open' || kind === 'close') return 'bg-chart-3/15 text-foreground';
  if (kind === 'commodity' || kind === 'price') return 'bg-chart-4/15 text-foreground';
  if (kind === 'balance' || kind === 'pad') return 'bg-chart-2/15 text-foreground';
  return 'bg-muted text-muted-foreground';
}

/**
 * Lightweight searchable file outline popover backed by `zhang-editor-wasm`'s `document_symbols`.
 * Opens via the editor header trigger button or `Cmd/Ctrl+Shift+O` and jumps straight to the chosen line.
 */
export function EditorOutline({ symbols, open, onOpenChange, onSelectLine, disabled, isMac }: Props) {
  const { t } = useTranslation();
  const [query, setQuery] = useState('');
  const [activeIndex, setActiveIndex] = useState(0);
  const inputRef = useRef<HTMLInputElement | null>(null);
  const optionRefs = useRef<Array<HTMLLIElement | null>>([]);
  const lastPointerRef = useRef<PointerPosition | null>(null);
  const listboxId = useId();

  const filtered = useMemo(() => filterDocumentSymbols(symbols, query), [symbols, query]);

  useEffect(() => {
    if (open) {
      setQuery('');
      setActiveIndex(0);
      lastPointerRef.current = null;
      queueMicrotask(() => inputRef.current?.focus());
    }
  }, [open]);

  useEffect(() => {
    setActiveIndex(0);
  }, [query]);

  useEffect(() => {
    if (!open) return;
    const activeOption = optionRefs.current[activeIndex];
    if (activeOption && typeof activeOption.scrollIntoView === 'function') {
      activeOption.scrollIntoView({ block: 'nearest' });
    }
  }, [activeIndex, open, filtered.length]);

  const selectSymbol = (symbol: WasmDocumentSymbol) => {
    onOpenChange(false);
    onSelectLine(symbol.start_line);
  };

  const activeOptionId = filtered[activeIndex] ? `${listboxId}-option-${activeIndex}` : undefined;

  return (
    <Popover open={open} onOpenChange={onOpenChange}>
      <PopoverTrigger
        render={
          <Button
            variant="outline"
            size="sm"
            className="h-10 shrink-0 gap-1.5 px-2.5 md:h-7 md:px-2"
            disabled={disabled}
            aria-label={t('raw_edit.outline')}
            title={t('raw_edit.outline_tooltip')}
          />
        }
      >
        <ListTree className="size-3.5 shrink-0 text-muted-foreground" />
        <span className="hidden text-xs lg:inline">{t('raw_edit.outline')}</span>
        {symbols.length > 0 && <span className="hidden text-[11px] text-muted-foreground tabular-nums md:inline">{symbols.length}</span>}
        <Kbd className="hidden xl:inline-flex">{isMac ? '⇧⌘O' : 'Ctrl+Shift+O'}</Kbd>
      </PopoverTrigger>
      <PopoverContent align="end" side="bottom" sideOffset={6} className="w-80 max-w-[calc(100vw-2rem)] gap-0 overflow-hidden p-0">
        <div className="flex items-center gap-2 border-b px-2.5 py-2">
          <Search className="size-3.5 shrink-0 text-muted-foreground" aria-hidden />
          <Input
            ref={inputRef}
            role="combobox"
            aria-expanded={open}
            aria-controls={listboxId}
            aria-activedescendant={activeOptionId}
            value={query}
            onChange={(event) => setQuery(event.target.value)}
            onKeyDown={(event) => {
              const action = resolveOutlineKeyAction(
                { key: event.key, isComposing: event.nativeEvent.isComposing, keyCode: event.keyCode },
                activeIndex,
                filtered.length,
              );
              if (action.type === 'ignore') return;
              event.preventDefault();
              if (action.type === 'move') {
                setActiveIndex(action.index);
              } else if (action.type === 'select' && filtered[action.index]) {
                selectSymbol(filtered[action.index]);
              } else if (action.type === 'close') {
                onOpenChange(false);
              }
            }}
            placeholder={t('raw_edit.outline_search')}
            aria-label={t('raw_edit.outline_search')}
            className="h-7 border-0 bg-transparent px-0 text-xs shadow-none focus-visible:ring-0"
          />
        </div>
        {symbols.length === 0 ? (
          <p className="px-3 py-5 text-center text-xs text-muted-foreground">{t('raw_edit.outline_empty')}</p>
        ) : filtered.length === 0 ? (
          <p className="px-3 py-5 text-center text-xs text-muted-foreground">{t('raw_edit.outline_no_match')}</p>
        ) : (
          <ul id={listboxId} role="listbox" aria-label={t('raw_edit.outline')} className="max-h-72 overflow-y-auto p-1">
            {filtered.map((symbol, index) => {
              const selected = index === activeIndex;
              return (
                <li
                  key={`${symbol.kind}-${symbol.start_line}-${symbol.start}`}
                  id={`${listboxId}-option-${index}`}
                  ref={(el) => {
                    optionRefs.current[index] = el;
                  }}
                  role="option"
                  aria-selected={selected}
                >
                  <button
                    type="button"
                    onClick={() => selectSymbol(symbol)}
                    onMouseMove={(event) => {
                      const next = shouldFollowOutlinePointer(lastPointerRef.current, {
                        clientX: event.clientX,
                        clientY: event.clientY,
                      });
                      lastPointerRef.current = next.pointer;
                      if (next.shouldUpdate && index !== activeIndex) {
                        setActiveIndex(index);
                      }
                    }}
                    className={cn(
                      'flex w-full items-center gap-2 rounded-md px-2 py-1.5 text-left text-xs transition-colors outline-none',
                      selected ? 'bg-sidebar-accent text-sidebar-accent-foreground' : 'hover:bg-muted',
                    )}
                  >
                    <span className={cn('shrink-0 rounded px-1.5 py-0.5 font-mono text-[10px] font-medium', kindBadgeClass(symbol.kind))}>
                      {kindBadgeLabel(symbol.kind)}
                    </span>
                    <span className="min-w-0 flex-1">
                      <span className="block truncate font-medium">{symbol.name}</span>
                      {symbol.detail && <span className="block truncate text-[11px] text-muted-foreground">{symbol.detail}</span>}
                    </span>
                    <span className="flex shrink-0 flex-col items-end font-mono text-[10px] text-muted-foreground tabular-nums">
                      <span>L{symbol.start_line}</span>
                      {symbol.date && <span>{symbol.date.slice(0, 10)}</span>}
                    </span>
                  </button>
                </li>
              );
            })}
          </ul>
        )}
      </PopoverContent>
    </Popover>
  );
}
