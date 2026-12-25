---
title: Web Editor
description: Edit .zhang and beancount ledger files directly in the browser with WebAssembly syntax highlighting, lossless formatting, live diagnostics, completion, hover cards, folding, outline, and go-to-definition.
sidebar:
  order: 11
---

Zhang's web UI includes a built-in source editor at **Raw Editing** (`/edit`). It runs a lightweight WebAssembly syntax and language engine (`zhang-editor-wasm`, sharing the `zhang-syntax` and `zhang-lsp` cores with `zhang lsp`) inside a lazily loaded Web Worker, giving you IDE-grade editing for both `.zhang` and Beancount (`.bean`, `.beancount`, `.bc`) ledgers with zero local setup.

![Zhang Web Editor in light theme showing semantic highlighting, document outline, and format toolbar](../../../assets/screenshots/web-editor-light.png)

## Opening and navigating files

- Open **Raw Editing** from the sidebar (or navigate to `/edit`). On desktop, the left panel lists every file in your ledger as a folder tree; on mobile, a file switcher appears at the top of the editor.
- You can deep-link directly to any file and line with `/edit?file=<path>&line=<n>`. Clicking **Open in Raw Editing** on an entry in the error list uses this link to open the file and center the cursor on the directive's line.
- The editor detects the ledger's dialect (`zhang` or `beancount`) automatically from the server and keeps a symbol snapshot from `GET /api/editor/context` in sync whenever you save or the ledger reloads over SSE.
- Unsaved edits show an indicator dot beside the file name and in the status bar. Switching files or leaving the page while a buffer is dirty asks for confirmation before discarding changes.

:::note
The Web Worker and `.wasm` bundle load lazily only when you visit `/edit`. Browsing other pages such as Overview or Journals never downloads or starts the editor engine.
:::

## Semantic syntax highlighting

The editor highlights all 16 semantic token kinds (`comment`, `date`, `directive`, `flag`, `payee`, `narration`, `string`, `accountRoot`, `accountSegment`, `number`, `operator`, `commodity`, `tag`, `link`, `metaKey`, `punctuation`) using a high-contrast palette that automatically follows the web UI's light and dark themes. Analysis is debounced (40 ms), pauses while an IME composition session is active, and discards stale Worker responses so typing stays responsive even in large files.

![Zhang Web Editor in dark theme with semantic highlighting and outline popover](../../../assets/screenshots/web-editor-dark.png)

## Lossless formatting and format on save

Press <kbd>Shift</kbd>+<kbd>Alt</kbd>+<kbd>F</kbd> or click **Format** in the bottom bar to format your file:

- **Whole document or selection**: with no text selected, Zhang formats the entire file; with a selection, it formats only the directive blocks intersecting the selected lines.
- **Lossless and CJK-aware**: posting amounts and commodities align using display-width calculation (so CJK account names line up cleanly, targeting a default minimum column of `52`), while comments, blank lines, numeric formatting, arithmetic expressions, and syntactically invalid blocks are preserved untouched.
- **Minimal diffs**: the editor computes line-level edits rather than replacing the entire document, keeping your cursor anchored and allowing a single <kbd>Ctrl</kbd>+<kbd>Z</kbd> / <kbd>Cmd</kbd>+<kbd>Z</kbd> to undo formatting.

### Format on save

The **Format on save** toggle in the bottom bar is **off by default** so saving never unexpectedly rewrites unrelated lines in Git diffs. Your choice is saved in browser `localStorage` (`zhang.rawEdit.formatOnSave`).

When enabled, saving runs whole-document formatting with a 2-second timeout before sending the file to the server. If formatting fails or times out, Zhang saves your unformatted buffer anyway and displays a warning notification so your edits are never blocked or lost.

## Saving and conflict protection

Press <kbd>Cmd</kbd>+<kbd>S</kbd> (macOS) / <kbd>Ctrl</kbd>+<kbd>S</kbd> (Windows/Linux) or click **Save** to write the file and trigger a ledger reload. Click **Discard** to revert the buffer to the last saved version.

Every save carries the `expected_sha256` fingerprint of the file as loaded. If something else modified the file while you were editing—such as a transaction recorded from the web UI form, an uploaded document, or an external edit on disk—the server refuses the save with HTTP `409` and the editor shows a conflict banner offering **Reload file** or **Keep editing**. It never silently overwrites changes.

## Real-time diagnostics

The editor merges two diagnostic channels in the gutter, inline underlines, and bottom status bar:

| Channel | Appearance | Source |
| --- | --- | --- |
| **Syntax** | Red wavy underline and alert counter | Instant line-level syntax errors computed in the browser by `zhang-editor-wasm` as you type. |
| **Ledger** | Warning underline and warning counter | Full accounting errors from the server (`journals.errors`, up to 2,000 errors fetched per load), refreshed after saves and reloads. |

- Both channels track edits and IME composition smoothly as you type. Deleting a directive removes its Ledger diagnostic right away, and undoing the deletion restores it.
- Click the diagnostic count badge in the bottom status bar to jump to the next diagnostic (you can also use <kbd>F8</kbd> to jump to the next diagnostic or <kbd>Cmd</kbd>/<kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>M</kbd> to open the diagnostics panel).

## Smart completion

The editor offers context-aware completions across the entire ledger:

- **Accounts** (matching names, aliases, and CJK segments), **commodities** (prioritizing `operating_currency`), **payees**, **`#tags`**, and **`^links`** (recently used first), plus **metadata keys**, **directive keywords**, **options**, and **budgets**.
- **Automatic and explicit triggers**: suggestions appear automatically after non-whitespace characters (pausing during IME composition and staying hidden if what you typed already matches a candidate verbatim). Press <kbd>Ctrl</kbd>+<kbd>Space</kbd> to invoke completion explicitly anywhere, including on blank or indented lines.
- **Safe `Enter` behavior**: the popup opens without pre-selecting an item (`selectOnOpen: false`), so pressing <kbd>Enter</kbd> while typing a new tag or account name inserts a normal newline instead of rewriting your line. Press <kbd>Tab</kbd> to accept the top suggestion (if no candidate applies, <kbd>Tab</kbd> falls back to normal line indentation), or use <kbd>↑</kbd>/<kbd>↓</kbd> followed by <kbd>Enter</kbd> to pick a specific item. Press <kbd>Esc</kbd> to close the menu.

## Hover information cards

Rest your pointer over a symbol to view a theme-aware information card:

- **Account**: `Open` or `Closed` status badge, alias, open/close dates, allowed currencies, current per-commodity balances, and a go-to-definition hint.
- **Commodity**: configured precision, latest price in the operating currency (with quote date), and a go-to-definition hint.
- **Directive or option**: syntax template and short description.

## Code folding

Use the fold arrows in the editor gutter to collapse or expand:

- Multi-line **transaction** blocks
- Indented directive **metadata** blocks
- Consecutive **comment** blocks

Cached fold ranges remap smoothly across edits so gutter controls do not flicker while typing.

## Searchable document outline

Click **Outline** in the editor header (which also displays the number of symbols in the current file) or press <kbd>Cmd</kbd>+<kbd>Shift</kbd>+<kbd>O</kbd> (macOS) / <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>O</kbd> (Windows/Linux) to open the file outline popover:

- Filter symbols by name, detail, directive kind (`transaction`, `open`, `close`, `commodity`, `price`, `balance`, `pad`, `budget`, `budget-add`, `budget-transfer`, `budget-close`, etc.—UI badges abbreviate four of these to `txn`, `b-add`, `b-xfer`, and `b-close`, while filtering matches the full kind name), date, or 1-based line number (for example, `L42` or `42`).
- Navigate results with <kbd>↑</kbd>/<kbd>↓</kbd> and press <kbd>Enter</kbd> (IME-safe) or click an entry to jump straight to that line. Press <kbd>Esc</kbd> to close.

## Go to definition

Jump from any account or commodity reference straight to its `open` or `commodity` directive:

- Hold <kbd>Cmd</kbd> (macOS) or <kbd>Ctrl</kbd> (Windows/Linux) and hover over a symbol to preview a clickable link, then click—or place the cursor on the symbol and press <kbd>F12</kbd>.
- **Same-file definitions** scroll directly to the directive and use live buffer symbols, so jumps remain accurate even after unsaved line shifts or for a newly added `open` / `commodity` directive you have not saved yet.
- **Cross-file definitions** navigate to `/edit?file=<target>&line=<n>`. If the current file has unsaved changes, the editor asks for confirmation before switching files.

## Keyboard shortcuts

| Action | macOS | Windows / Linux |
| --- | --- | --- |
| Save file and reload ledger | <kbd>Cmd</kbd>+<kbd>S</kbd> | <kbd>Ctrl</kbd>+<kbd>S</kbd> |
| Format document or selection | <kbd>Shift</kbd>+<kbd>Alt</kbd>+<kbd>F</kbd> | <kbd>Shift</kbd>+<kbd>Alt</kbd>+<kbd>F</kbd> |
| Open file outline | <kbd>Cmd</kbd>+<kbd>Shift</kbd>+<kbd>O</kbd> | <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>O</kbd> |
| Go to definition | <kbd>Cmd</kbd>+Click or <kbd>F12</kbd> | <kbd>Ctrl</kbd>+Click or <kbd>F12</kbd> |
| Trigger completion explicitly | <kbd>Ctrl</kbd>+<kbd>Space</kbd> | <kbd>Ctrl</kbd>+<kbd>Space</kbd> |
| Accept top completion | <kbd>Tab</kbd> (or <kbd>↑</kbd>/<kbd>↓</kbd> + <kbd>Enter</kbd>) | <kbd>Tab</kbd> (or <kbd>↑</kbd>/<kbd>↓</kbd> + <kbd>Enter</kbd>) |
| Jump to next diagnostic | Status bar badge or <kbd>F8</kbd> | Status bar badge or <kbd>F8</kbd> |
| Open diagnostics panel | <kbd>Cmd</kbd>+<kbd>Shift</kbd>+<kbd>M</kbd> | <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>M</kbd> |

## Web editor vs. `zhang lsp` and VS Code

Both the web editor and [`zhang lsp`](/guides/lsp-and-editors/) share the same `zhang-syntax` and `zhang-lsp` engines, so highlighting, lossless formatting, completion, hover, folding, outline, and go-to-definition behave consistently across both. Choose the one that fits your workflow:

| Aspect | Web Editor (`/edit`) | `zhang lsp` + VS Code / Neovim / Helix |
| --- | --- | --- |
| Setup | Zero setup—built into `zhang serve` | Requires local `zhang` binary and editor config or VS Code `.vsix` |
| Remote storage (`s3`, `web-dav`, `github`) | Works out of the box through the server | Local filesystem workspaces only |
| Mobile / quick browser edits | Yes | Desktop editors |
| Ledger diagnostics timing | Syntax live; Ledger checks update on save/reload | Syntax instant; full multi-file Ledger checks update in background on unsaved buffers |
| Custom formatting column (`--amount-column`) | Fixed default (`52`) | Configurable (`0`–`200`) |
| Multi-file refactoring, Git tools, editor keybindings | Single file view at a time | Full local editor and Git ecosystem |

## Related pages

- [Web UI Tour](/guides/web-ui/): full illustrated walkthrough of every page in the web interface.
- [LSP and Editors](/guides/lsp-and-editors/): set up `zhang lsp` in Visual Studio Code, Neovim, Helix, or Zed.
- [Your First Ledger](/getting-started/first-ledger/#a-tour-of-the-web-ui): quick start and first transaction in the web UI.
- [Error Codes](/reference/error-codes/): explanations and fixes for Ledger diagnostics.
