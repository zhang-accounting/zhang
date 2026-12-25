---
title: LSP and Editors
description: "Use the built-in zhang lsp language server with Visual Studio Code, Neovim, Helix, and Zed for highlighting, lossless formatting, completion, hover, and live diagnostics."
sidebar:
  order: 12
---

Zhang includes a built-in Language Server Protocol (LSP) server via `zhang lsp` (available since `v0.3.4`). It communicates over standard input and output (`stdio`) and supports both Zhang (`.zhang`) and Beancount (`.bean`, `.beancount`, `.bc`) ledgers.

Interactive requests (semantic tokens, lossless formatting, completion, hover, go-to-definition, document outline, and folding) run directly against in-memory buffers on the same `zhang-syntax` and `zhang-lsp` cores used by the [web editor](/guides/web-editor/). Full multi-file ledger analysis runs on a debounced background thread over unsaved buffer overlays, so syntax feedback stays immediate while accounting errors and symbol snapshots update automatically as you edit.

## Capabilities

| Feature | LSP Method | Behavior |
| --- | --- | --- |
| Semantic highlighting | `textDocument/semanticTokens/full` | Emits 16 token kinds (`comment`, `date`, `directive`, `flag`, `payee`, `narration`, `string`, `accountRoot`, `accountSegment`, `number`, `operator`, `commodity`, `tag`, `link`, `metaKey`, `punctuation`). |
| Lossless formatting | `textDocument/formatting`, `textDocument/rangeFormatting` | Aligns posting amounts and commodities (CJK-width aware) while preserving comments, blank lines, numeric separators, expressions, and invalid blocks verbatim. |
| Completion | `textDocument/completion` | Context-aware accounts, commodities, payees, `#tags`, `^links`, metadata keys, directives, options, and budgets (trigger characters `:`, `#`, `^`, `"`). |
| Hover | `textDocument/hover` | Shows account status and balances, commodity precision and latest price, and directive/option syntax help. |
| Go to definition | `textDocument/definition` | Jumps from accounts and commodities to their `open` or `commodity` directives across `include`d files. |
| Document outline & folding | `textDocument/documentSymbol`, `textDocument/foldingRange` | Lists directives and transactions and folds multi-line blocks and comment sections. |
| Live diagnostics | `textDocument/publishDiagnostics` | Merges instant syntax diagnostics (`zhang-syntax`) with full accounting checks (`zhang`). |

## Running `zhang lsp`

Check that your `zhang` binary supports the `lsp` subcommand:

```shell
zhang lsp --help
```

### Command-line options

| Flag | Default | Description |
| --- | --- | --- |
| `--root <DIR>` | Auto-discovered | Explicit ledger root directory. Overrides workspace root discovery. |
| `--entry <FILE>` | Auto-discovered | Main ledger entry file relative to the ledger root (for example, `main.zhang` or `main.bean`). |
| `--amount-column <N>` | `52` | Minimum display column for aligning posting amounts and commodities (clamped to `0`–`200`). Transactions with wider accounts expand automatically. |
| `--plugins <off\|read\|all>` | `read` | Plugin policy during background ledger analysis: `off` disables all plugins; `read` runs local and pre-cached plugins read-only with remote downloads and disk writes disabled; `all` enables write-level plugins and pinned remote downloads while keeping runtime plugin network hosts disabled. |

### Entry file and dialect discovery

`zhang lsp` resolves the ledger entry file in this order:

1. Explicit CLI flags (`--root` / `--entry`).
2. LSP `initializationOptions.entryFile` sent by the editor.
3. Workspace root (`workspaceFolders` or `rootUri`), probing `main.zhang`, `main.bean`, `main.beancount`, and `main.bc` in order.
4. Upward directory search from the first opened ledger file (up to 16 parent directories).
5. Standalone single-file fallback using the opened file's own extension.

All `include`d files share the main entry file's dialect (Zhang or Beancount).

:::note
`zhang lsp` writes JSON-RPC frames to `stdout` and diagnostic logs to `stderr`. Set `ZHANG_LOG=debug` (or `RUST_LOG=debug`) to inspect server logs in your editor's LSP output channel. If `EXTISM_ENABLE_WASI_OUTPUT` is set in your environment, unset it or pass `--plugins off` so plugin output cannot interfere with JSON-RPC framing.
:::

## Visual Studio Code

The repository includes a thin VS Code extension in `editors/vscode/` that launches `zhang lsp` over stdio, enables `editor.semanticHighlighting.enabled` by default for `[zhang]` and `[beancount]` while mapping all 16 semantic token types to standard TextMate scopes, and ships a lightweight TextMate fallback grammar (used before the server starts or when semantic highlighting is turned off) plus `language-configuration.json` for `;` comments, bracket/quote pairing, and transaction indentation.

### Build and install offline (`.vsix`)

The VS Code extension is not currently published on the Visual Studio Marketplace or Open VSX, and GitHub Releases do not include a prebuilt `.vsix` package. Make sure `zhang` (`v0.3.4` or newer) is installed and available on `PATH` (see [Installation](/getting-started/installation/)). Then clone the repository and package/install the extension locally with Node.js and pnpm 9:

```shell
cd editors/vscode
pnpm install --frozen-lockfile
pnpm run build
pnpm exec vsce package --no-dependencies --out /tmp/zhang-vscode.vsix
code --install-extension /tmp/zhang-vscode.vsix
```

You can also install `/tmp/zhang-vscode.vsix` from the VS Code Command Palette via **Extensions: Install from VSIX...**.

### Extension settings

| Setting | Type | Default | Description |
| --- | --- | --- | --- |
| `zhang.lsp.path` | `string` | `"zhang"` | Path to the `zhang` CLI binary. Supports `PATH` lookup, leading `~` expansion, and paths relative to the first workspace folder. |
| `zhang.lsp.entryFile` | `string` | `""` | Main ledger entry file relative to the workspace root (in multi-root workspaces, resolved against the first workspace folder; for example, `main.zhang` or `main.bean`). Leave empty for automatic discovery. |
| `zhang.lsp.args` | `string[]` | `[]` | Extra CLI arguments appended to `zhang lsp` (for example, `["--root", "/path/to/ledger"]`). Do not repeat `--amount-column`, `--plugins`, or `--entry` (when `zhang.lsp.entryFile` is set), as `zhang lsp` rejects duplicate flags. |
| `zhang.format.amountColumn` | `integer` | `52` | Minimum display column for aligning posting amounts and commodities (`0`–`200`). |
| `zhang.lsp.plugins` | `"off" \| "read" \| "all"` | `"read"` | Plugin policy passed to `zhang lsp --plugins`. |

The extension runs one window-scoped language server, so `zhang.lsp.entryFile` and `zhang.format.amountColumn` are window-scoped settings; in multi-root workspaces, relative paths resolve against the first workspace folder. Changing any of these settings restarts the language server automatically. You can also restart it manually from the Command Palette with **Zhang: Restart Language Server** (`zhang.lsp.restart`).

## Other Editors

Because `zhang lsp` speaks standard LSP 3.17 over stdio, any editor with LSP support can connect directly.

### Neovim

With Neovim 0.11+ built-in LSP configuration (`init.lua`):

```lua
vim.filetype.add({
  extension = {
    zhang = 'zhang',
    bean = 'beancount',
    beancount = 'beancount',
    bc = 'beancount',
  },
})

vim.lsp.config('zhang_lsp', {
  cmd = { 'zhang', 'lsp', '--amount-column', '52', '--plugins', 'read' },
  filetypes = { 'zhang', 'beancount' },
  root_markers = { 'main.zhang', 'main.bean', 'main.beancount', 'main.bc', '.git' },
  -- Optional: pin a non-standard entry file relative to the root
  -- init_options = { entryFile = 'ledgers/main.zhang' },
})

vim.lsp.enable('zhang_lsp')
```

### Helix

Add a language server and language entries in `~/.config/helix/languages.toml`:

```toml
[language-server.zhang-lsp]
command = "zhang"
args = ["lsp", "--amount-column", "52", "--plugins", "read"]
# Optional:
# config = { entryFile = "ledgers/main.zhang" }

[[language]]
name = "zhang"
scope = "source.zhang"
file-types = ["zhang"]
comment-token = ";"
roots = ["main.zhang", ".git"]
language-servers = ["zhang-lsp"]
auto-format = true

[[language]]
name = "beancount"
file-types = ["bean", "beancount", "bc"]
comment-token = ";"
roots = ["main.bean", "main.beancount", "main.bc", ".git"]
language-servers = ["zhang-lsp"]
```

### Zed (requires a Zed extension)

Zed's `settings.json` `lsp` block only configures language servers that are already registered by a Zed extension—Zed does not add new languages or language servers from `settings.json` alone, and this repository does not currently ship a Zed extension. Once you have a Zed extension installed that registers the `zhang` / `beancount` language and a `zhang-lsp` server, you can override its binary path, CLI arguments, and `initialization_options` in Zed `settings.json`:

```json
{
  "lsp": {
    "zhang-lsp": {
      "binary": {
        "path": "zhang",
        "arguments": ["lsp", "--amount-column", "52", "--plugins", "read"]
      },
      "initialization_options": {
        "entryFile": "main.zhang"
      }
    }
  }
}
```

:::tip
If your ledger uses a non-default main file name (such as `ledger.zhang` instead of `main.zhang`), configure `entryFile` in `initialization_options` or pass `--entry ledger.zhang` so cross-file completion, hover, go-to-definition, and accounting diagnostics load the complete `include` tree.
:::
