import type { Extension } from '@codemirror/state';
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

/**
 * High-contrast sRGB tint for compact completion kind badges on `--muted`, keeping every kind
 * comfortably above 5:1 contrast in both light and dark themes.
 */
const completionIconColor = (chart: number) => `color-mix(in srgb, var(--chart-${chart}) 50%, var(--foreground))`;

/**
 * Creates the CodeMirror 6 theme extension driven solely by the app's `global.css` semantic tokens
 * (`--card`, `--popover`, `--foreground`, `--muted-foreground`, `--sidebar-accent`, `--positive`,
 * `--destructive`), passing `{ dark: isDark }` so CodeMirror switches dark base rules cleanly
 * without loading One Dark overrides.
 */
export function createZhangEditorTheme(isDark: boolean): Extension {
  const openBadgeBg = isDark ? 'color-mix(in srgb, var(--positive) 18%, var(--popover))' : 'color-mix(in srgb, var(--positive) 12%, var(--popover))';
  const openBadgeColor = isDark ? 'var(--positive)' : 'color-mix(in srgb, var(--positive) 72%, var(--foreground))';
  const closedBadgeBg = isDark ? 'color-mix(in srgb, var(--destructive) 18%, var(--popover))' : 'color-mix(in srgb, var(--destructive) 10%, var(--popover))';
  const closedBadgeColor = isDark ? 'var(--destructive)' : 'color-mix(in srgb, var(--destructive) 80%, var(--foreground))';

  return EditorView.theme(
    {
      '&': {
        height: '100%',
        fontSize: '13px',
        backgroundColor: 'var(--card)',
        color: 'var(--foreground)',
      },
      '.cm-scroller': { fontFamily: 'var(--font-mono)', lineHeight: '1.6' },
      '.cm-content': { caretColor: 'var(--foreground)' },
      '.cm-cursor, .cm-dropCursor': { borderLeftColor: 'var(--foreground)' },
      '&.cm-focused > .cm-scroller > .cm-selectionLayer .cm-selectionBackground, .cm-selectionBackground, .cm-content ::selection': {
        backgroundColor: 'color-mix(in oklch, var(--link) 22%, transparent)',
      },
      '.cm-activeLine': { backgroundColor: 'color-mix(in oklch, var(--muted) 45%, transparent)' },
      '.cm-activeLineGutter': { backgroundColor: 'var(--muted)', color: 'var(--foreground)' },
      '.cm-gutters': {
        backgroundColor: 'var(--card)',
        borderRight: '1px solid var(--border)',
        color: 'var(--muted-foreground)',
      },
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

      // Go-to-definition Cmd/Ctrl+Hover link highlight
      '.cm-zhang-def-link': {
        textDecoration: 'underline',
        textUnderlineOffset: '2px',
        cursor: 'pointer',
      },

      // Fold gutter & collapsed placeholder harmonized with app theme tokens
      '.cm-foldGutter .cm-gutterElement': {
        padding: '0 2px',
        cursor: 'pointer',
        color: 'var(--muted-foreground)',
        transition: 'color 120ms ease',
      },
      '.cm-foldGutter .cm-gutterElement:hover': {
        color: 'var(--foreground)',
      },
      '.cm-foldPlaceholder': {
        backgroundColor: 'var(--muted)',
        border: '1px solid var(--border)',
        color: 'var(--foreground-2)',
        borderRadius: '4px',
        padding: '0 5px',
        margin: '0 3px',
        fontSize: '11px',
        lineHeight: '1.2',
      },

      // Lint gutter & hover tooltip styling harmonized with app theme tokens
      '.cm-gutter-lint': { width: '1.1em' },
      '.cm-tooltip': {
        backgroundColor: 'var(--popover)',
        color: 'var(--popover-foreground)',
        border: '1px solid var(--border)',
        borderRadius: 'var(--radius-md)',
        boxShadow: isDark ? '0 8px 24px rgba(0, 0, 0, 0.45)' : '0 6px 20px rgba(0, 0, 0, 0.14)',
      },
      '.cm-tooltip.cm-tooltip-hover:has(.cm-tooltip-lint), .cm-tooltip.cm-tooltip-lint': {
        backgroundColor: 'var(--popover)',
        color: 'var(--popover-foreground)',
        border: '1px solid var(--border)',
        borderRadius: 'var(--radius-md)',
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
        color: 'var(--muted-foreground)',
        marginTop: '2px',
      },

      // Autocomplete menu styling (high contrast in both light & dark themes)
      '.cm-tooltip.cm-tooltip-autocomplete': {
        overflow: 'hidden',
        padding: '4px',
        minWidth: '16rem',
        maxWidth: '28rem',
        backgroundColor: 'var(--popover)',
        color: 'var(--popover-foreground)',
      },
      '.cm-tooltip-autocomplete > ul': {
        fontFamily: 'var(--font-mono)',
        fontSize: '12px',
        maxHeight: '16rem',
      },
      '.cm-tooltip-autocomplete > ul > li': {
        display: 'flex',
        alignItems: 'center',
        gap: '6px',
        padding: '4px 8px',
        borderRadius: '4px',
        lineHeight: '1.35',
        color: 'var(--popover-foreground)',
      },
      '.cm-tooltip-autocomplete > ul > li[aria-selected]': {
        backgroundColor: 'var(--sidebar-accent)',
        color: 'var(--sidebar-accent-foreground)',
      },
      '.cm-tooltip-autocomplete > ul > li[aria-selected] .cm-completionDetail': {
        color: 'var(--sidebar-accent-foreground)',
      },
      '.cm-completionLabel': {
        flex: '0 1 auto',
        overflow: 'hidden',
        textOverflow: 'ellipsis',
        whiteSpace: 'nowrap',
      },
      '.cm-completionDetail': {
        marginLeft: 'auto',
        paddingLeft: '8px',
        fontFamily: 'var(--font-sans)',
        fontSize: '11px',
        fontStyle: 'normal',
        color: 'var(--muted-foreground)',
        opacity: '1',
        overflow: 'hidden',
        textOverflow: 'ellipsis',
        whiteSpace: 'nowrap',
        maxWidth: '12rem',
      },
      '.cm-completionIcon': {
        display: 'inline-flex',
        alignItems: 'center',
        justifyContent: 'center',
        width: '1.15rem',
        height: '1.15rem',
        padding: '0',
        marginRight: '2px',
        borderRadius: '3px',
        fontSize: '10px',
        fontWeight: '600',
        fontFamily: 'var(--font-mono)',
        flexShrink: '0',
        opacity: '1',
        backgroundColor: 'var(--muted)',
        color: 'var(--foreground-2)',
      },
      '.cm-completionIcon-account::after': { content: '"A"', color: completionIconColor(3) },
      '.cm-completionIcon-commodity::after': { content: '"$"', color: completionIconColor(4) },
      '.cm-completionIcon-keyword::after': { content: '"K"', color: completionIconColor(5) },
      '.cm-completionIcon-payee::after': { content: '"@"', color: completionIconColor(1) },
      '.cm-completionIcon-tag::after': { content: '"#"', color: completionIconColor(5) },
      '.cm-completionIcon-link::after': { content: '"^"', color: completionIconColor(3) },
      '.cm-completionIcon-meta_key::after': { content: '"M"', color: completionIconColor(4) },
      '.cm-completionIcon-option::after': { content: '"O"', color: completionIconColor(2) },
      '.cm-completionIcon-budget::after': { content: '"B"', color: completionIconColor(2) },

      // Hover card styling (account / commodity / directive / option) — all labels/badges >= 4.5:1
      '.cm-zhang-hover': {
        fontFamily: 'var(--font-sans)',
        fontSize: '12px',
        lineHeight: '1.45',
        padding: '8px 10px',
        minWidth: '13rem',
        maxWidth: '24rem',
        color: 'var(--popover-foreground)',
      },
      '.cm-zhang-hover-header': {
        display: 'flex',
        alignItems: 'center',
        justifyContent: 'space-between',
        gap: '8px',
      },
      '.cm-zhang-hover-title': {
        fontFamily: 'var(--font-mono)',
        fontSize: '12px',
        fontWeight: '600',
        wordBreak: 'break-all',
      },
      '.cm-zhang-hover-badge': {
        flexShrink: '0',
        fontSize: '10px',
        fontWeight: '600',
        padding: '1px 6px',
        borderRadius: '999px',
        backgroundColor: 'var(--muted)',
        color: 'var(--foreground-2)',
      },
      '.cm-zhang-hover-badge-open': {
        backgroundColor: openBadgeBg,
        color: openBadgeColor,
      },
      '.cm-zhang-hover-badge-closed': {
        backgroundColor: closedBadgeBg,
        color: closedBadgeColor,
      },
      '.cm-zhang-hover-grid': {
        display: 'grid',
        gridTemplateColumns: 'auto minmax(0, 1fr)',
        gap: '3px 10px',
        marginTop: '6px',
        paddingTop: '6px',
        borderTop: '1px solid var(--border)',
      },
      '.cm-zhang-hover-key': {
        color: 'var(--muted-foreground)',
        fontSize: '11px',
        whiteSpace: 'nowrap',
      },
      '.cm-zhang-hover-val': {
        fontSize: '11.5px',
        color: 'var(--popover-foreground)',
        wordBreak: 'break-word',
      },
      '.cm-zhang-hover-balances': {
        display: 'flex',
        flexDirection: 'column',
        gap: '1px',
      },
      '.cm-zhang-hover-amount': {
        fontFamily: 'var(--font-mono)',
        fontVariantNumeric: 'tabular-nums',
      },
      '.cm-zhang-hover-syntax': {
        margin: '6px 0 0',
        padding: '4px 6px',
        borderRadius: '4px',
        backgroundColor: 'var(--muted)',
        color: 'var(--foreground)',
        fontFamily: 'var(--font-mono)',
        fontSize: '11px',
        whiteSpace: 'pre-wrap',
        wordBreak: 'break-word',
      },
      '.cm-zhang-hover-desc': {
        margin: '6px 0 0',
        fontSize: '12px',
        color: 'var(--muted-foreground)',
      },
      '.cm-zhang-hover-hint': {
        marginTop: '6px',
        paddingTop: '5px',
        borderTop: '1px solid var(--border)',
        fontSize: '10.5px',
        color: 'var(--muted-foreground)',
      },
    },
    { dark: isDark },
  );
}
