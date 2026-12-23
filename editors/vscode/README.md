# Zhang Accounting for Visual Studio Code

Thin Visual Studio Code extension for [Zhang Accounting](https://github.com/zhang-accounting/zhang) and Beancount ledgers (`.zhang`, `.bean`, `.beancount`, `.bc`).

The extension provides:

- **Semantic syntax highlighting** powered by `zhang lsp` (with a lightweight TextMate fallback grammar before the server starts or when `zhang` is not installed).
- **Lossless document and range formatting** aligned to a configurable posting amount column (`zhang.format.amountColumn`, default `52`).
- **Context-aware completion, hover, go-to-definition, document outline, folding, and real-time + accounting diagnostics** over unsaved buffers and multi-file `include` trees.
- **Language configuration** for `;` comments, bracket/quote pairing, and transaction posting indentation.

## Prerequisites

Install the `zhang` CLI binary (with the `zhang lsp` subcommand) and ensure it is available on `PATH`, or point `zhang.lsp.path` to the executable.

## Building and Installing Offline (`.vsix`)

From the repository root:

```shell
cd editors/vscode
pnpm install --frozen-lockfile
pnpm run build
pnpm exec vsce package --no-dependencies --out /tmp/zhang-vscode.vsix
```

Install the packaged `.vsix` into VS Code:

```shell
code --install-extension /tmp/zhang-vscode.vsix
```

Or open the Command Palette (`Ctrl+Shift+P` / `Cmd+Shift+P`), run **Extensions: Install from VSIX...**, and select `/tmp/zhang-vscode.vsix`.

## Configuration

| Setting | Type | Default | Description |
| --- | --- | --- | --- |
| `zhang.lsp.path` | `string` | `"zhang"` | Path to the `zhang` CLI binary. |
| `zhang.lsp.entryFile` | `string` | `""` | Main ledger entry file relative to the workspace root (for example, `main.zhang` or `main.bean`). Leave empty for automatic discovery. |
| `zhang.lsp.args` | `string[]` | `[]` | Additional CLI arguments appended to `zhang lsp` (for example, `["--root", "/path/to/ledger"]`). |
| `zhang.format.amountColumn` | `integer` | `52` | Minimum display column for aligning posting amounts and commodities (`0`–`200`). |
| `zhang.lsp.plugins` | `"off" \| "read" \| "all"` | `"read"` | Plugin execution policy passed to `zhang lsp --plugins`. |

Changing any of these settings automatically restarts the language server.

## Commands

- **Zhang: Restart Language Server** (`zhang.lsp.restart`): Stops and restarts the running `zhang lsp` process.

## Development

```shell
cd editors/vscode
pnpm install --frozen-lockfile
pnpm run typecheck
pnpm run build
pnpm test
```
