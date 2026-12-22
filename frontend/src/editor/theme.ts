import { EditorView } from '@codemirror/view';

/**
 * Ordered CSS class names indexed by `TokenKind` (`zhang-syntax/src/tokens.rs` 0..15).
 * Must stay aligned with `TokenKind::NAMES`.
 */
export const TOKEN_CLASS_NAMES = [
  'cm-zhang-tok-comment', // 0: comment
  'cm-zhang-tok-date', // 1: date
  'cm-zhang-tok-directive', // 2: directive
  'cm-zhang-tok-flag', // 3: flag
  'cm-zhang-tok-payee', // 4: payee
  'cm-zhang-tok-narration', // 5: narration
  'cm-zhang-tok-string', // 6: string
  'cm-zhang-tok-account-root', // 7: accountRoot
  'cm-zhang-tok-account-segment', // 8: accountSegment
  'cm-zhang-tok-number', // 9: number
  'cm-zhang-tok-operator', // 10: operator
  'cm-zhang-tok-commodity', // 11: commodity
  'cm-zhang-tok-tag', // 12: tag
  'cm-zhang-tok-link', // 13: link
  'cm-zhang-tok-meta-key', // 14: metaKey
  'cm-zhang-tok-punctuation', // 15: punctuation
] as const;

/**
 * OKLCH syntax palette shared with `QueryEditor.tsx`: pulls `--chart-1..5` toward `--foreground`
 * so every token maintains high contrast (>= 5:1) in both light and dark themes.
 */
const syntaxColor = (chart: number, share = 80) => `color-mix(in oklch, var(--chart-${chart}) ${share}%, var(--foreground))`;

export const ZHANG_EDITOR_THEME = EditorView.theme({
  '&': { height: '100%', fontSize: '13px' },
  '.cm-scroller': { fontFamily: 'var(--font-mono)', lineHeight: '1.6' },
  '.cm-gutters': { backgroundColor: 'transparent', borderRight: '1px solid var(--border)', color: 'var(--muted-foreground)' },
  '&.cm-focused': { outline: 'none' },

  // Semantic highlight tokens (0..15)
  '.cm-zhang-tok-comment': { color: 'var(--muted-foreground)', fontStyle: 'italic' },
  '.cm-zhang-tok-date': { color: syntaxColor(4, 60) },
  '.cm-zhang-tok-directive': { color: syntaxColor(5, 85), fontWeight: '600' },
  '.cm-zhang-tok-flag': { color: syntaxColor(5, 80), fontWeight: '600' },
  '.cm-zhang-tok-payee': { color: syntaxColor(1, 80), fontWeight: '500' },
  '.cm-zhang-tok-narration': { color: syntaxColor(1, 70) },
  '.cm-zhang-tok-string': { color: syntaxColor(1, 80) },
  '.cm-zhang-tok-account-root': { color: syntaxColor(3, 85), fontWeight: '600' },
  '.cm-zhang-tok-account-segment': { color: syntaxColor(3, 75) },
  '.cm-zhang-tok-number': { color: syntaxColor(2, 85) },
  '.cm-zhang-tok-operator': { color: syntaxColor(5, 70) },
  '.cm-zhang-tok-commodity': { color: syntaxColor(4, 60), fontWeight: '500' },
  '.cm-zhang-tok-tag': { color: syntaxColor(5, 80) },
  '.cm-zhang-tok-link': { color: syntaxColor(3, 85), textDecoration: 'underline', textUnderlineOffset: '2px' },
  '.cm-zhang-tok-meta-key': { color: syntaxColor(4, 60), fontWeight: '500' },
  '.cm-zhang-tok-punctuation': { color: 'var(--muted-foreground)' },

  // Distinct wavy underlines for real-time Wasm syntax diagnostics vs server ledger errors
  '.cm-lintRange-error': { backgroundImage: 'none' },
  '.cm-lintRange-warning': { backgroundImage: 'none' },
  '.cm-zhang-diag-syntax': {
    textDecoration: 'underline wavy var(--destructive)',
    textDecorationSkipInk: 'none',
    backgroundColor: 'color-mix(in oklch, var(--destructive) 10%, transparent)',
    borderRadius: '2px',
  },
  '.cm-zhang-diag-ledger': {
    textDecoration: 'underline wavy var(--warning)',
    textDecorationSkipInk: 'none',
    backgroundColor: 'color-mix(in oklch, var(--warning) 12%, transparent)',
    borderRadius: '2px',
  },

  // Lint gutter & hover tooltip styling harmonized with app theme tokens
  '.cm-gutter-lint': { width: '1.1em' },
  '.cm-tooltip.cm-tooltip-hover:has(.cm-tooltip-lint), .cm-tooltip.cm-tooltip-lint': {
    backgroundColor: 'var(--popover)',
    color: 'var(--popover-foreground)',
    border: '1px solid var(--border)',
    borderRadius: 'var(--radius-md)',
    boxShadow: '0 4px 16px rgba(0, 0, 0, 0.14)',
    overflow: 'hidden',
  },
  '.cm-tooltip-lint': {
    backgroundColor: 'var(--popover)',
    color: 'var(--popover-foreground)',
    fontFamily: 'var(--font-sans)',
    fontSize: '12px',
    maxWidth: '28rem',
  },
  '.cm-diagnostic': {
    padding: '6px 10px',
    borderLeftWidth: '3px',
  },
  '.cm-diagnostic-error': {
    borderLeftColor: 'var(--destructive)',
  },
  '.cm-diagnostic-warning': {
    borderLeftColor: 'var(--warning)',
  },
  '.cm-diagnosticSource': {
    fontSize: '11px',
    opacity: '0.75',
    marginTop: '2px',
  },
});
