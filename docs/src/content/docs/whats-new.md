---
title: What's New
description: Release highlights for Zhang Accounting and the bundled zhang-mcp plugin, in reverse chronological order.
---

User-facing highlights from recent Zhang Accounting releases and the independently versioned `zhang-mcp` plugin. For the complete commit-by-commit technical changelog, see [`CHANGELOG.md`](https://github.com/zhang-accounting/zhang/blob/main/CHANGELOG.md) and [`plugins/mcp/CHANGELOG.md`](https://github.com/zhang-accounting/zhang/blob/main/plugins/mcp/CHANGELOG.md).

## v0.3.4 — 2026-12-23

- **In-browser WebAssembly editor (`/edit`)**: upgraded the web raw editor with a lazily loaded `zhang-editor-wasm` Web Worker delivering 16-kind semantic highlighting, lossless CJK-aware formatting (<kbd>Shift</kbd>+<kbd>Alt</kbd>+<kbd>F</kbd> and opt-in format-on-save), merged real-time Syntax and server Ledger diagnostics, context-aware completion, light/dark hover cards, code folding, searchable document outline (<kbd>Cmd</kbd>/<kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>O</kbd>), and same-file / cross-file go-to-definition. See [Web Editor](/guides/web-editor/).
- **Built-in LSP server (`zhang lsp`)**: added a native stdio Language Server Protocol server sharing the same `zhang-syntax` and `zhang-lsp` cores for `.zhang` and Beancount ledgers, with background multi-file ledger analysis over unsaved buffers and a zero-disk-write default plugin policy. See [LSP and Editors](/guides/lsp-and-editors/) and [`zhang lsp`](/reference/cli/#zhang-lsp).
- **Thin Visual Studio Code extension**: added `editors/vscode/` backed by `zhang lsp` over stdio, with semantic token mapping, TextMate fallback grammar, workspace-aware binary resolution, and offline `.vsix` packaging.
- **Editor symbol snapshot endpoint**: added read-only `GET /api/editor/context` exposing ledger accounts, balances, commodities, latest prices, payees, tags, links, metadata keys, and budgets for editor tooling.

## `zhang-mcp` v0.5.0 — 2026-12-22

*Released on the independent `mcp-v*` track and bundled into Zhang `v0.3.3` and later.*

- **Transaction inspection**: added the `version` column to `transactions` results (with automatic fallback on hosts `<= 0.3.2`) and a new read-only `get_transaction` tool backed by `journals.transaction`.
- **In-place transaction editing**: added two-step `preview_edit_transaction` and `edit_transaction` tools behind the orthogonal `allowed_writes: "transaction_edit"` grant (requires Zhang `>= 0.3.3`).
- **In-place transaction deletion**: added one-step `delete_transaction` behind `allowed_writes: "transaction_delete"`, hidden unless explicitly granted and protected by optimistic locking and tombstone checks.
- See [MCP Server](/guides/mcp/) for setup and upgrade instructions.

## v0.3.3 — 2026-12-22

- **In-place plugin transaction edit and delete**: router plugins can now declare orthogonal `transaction_edit` and `transaction_delete` write capabilities under `allowed_writes` (never inherited from `transaction`), enforced with `id` + `version` optimistic locking, tombstone conflict protection, HMAC preview tokens, and idempotency checks.
- **`version` column on BQL tables**: `#transactions` and `#entries` now expose each file-backed transaction's `version` digest for concurrency checks.
- **Built-in `journals.transaction` projection**: added a plugin-host-only projection returning lossless single-transaction editable fields (`written_postings`, exact `narration`, `has_time`, `version`, `raw_text`, `edit_drops_text`). See [`journals.transaction`](/reference/builtin-queries/#journalstransaction).
- **Bundled `zhang-mcp` updated to `0.5.0`**.

## v0.3.2 — 2026-12-15 *(and `zhang-mcp` v0.4.0 — 2026-12-14)*

- **SHA-256 pinned remote HTTPS plugins**: `plugin` directives can now load remote `.lua` and `.wasm` modules over `https://` pinned by a `sha256` digest, with SSRF-hardened downloads, a content-addressed persistent cache (`<cache_dir>/remote/`), and operator allowlist control via `ZHANG_PLUGIN_REMOTE_HOSTS`. See [Remote HTTPS plugins](/reference/directives/plugin/#remote-https-plugins).
- **CLI plugin management (`zhang plugin`)**: added `zhang plugin install` and `zhang plugin fetch` to install, upgrade in place across `include`d files, verify checksums (`--sha256` / `--checksums`), and pre-warm or verify caches offline (`--offline` / `--force`) across `fs`, `s3`, `web-dav`, and `github` backends. See [`zhang plugin`](/reference/cli/#zhang-plugin).
- **Decoupled `zhang-mcp` release track (`mcp-v0.4.0`)**: `zhang-mcp` now ships independently via `mcp-v*` releases with `SHA256SUMS` and automatic capability negotiation via `zhang.host_version` and `zhang.supported_writes`.

## v0.3.1 — 2026-12-14

- **Price write capability for plugins**: added `WriteKind::Price` (`allowed_writes: "price"`) so router plugins can validate and append `price` directives.
- **MCP `add_price` tool**: added single-call `add_price` to `zhang:mcp` for recording commodity exchange rates when `price` writes are granted. See [MCP Server](/guides/mcp/).

## v0.3.0 — 2026-11-24

A major milestone gathering over 350 changes across ledger booking, querying, plugins, budgets, and authentication. **If you are upgrading from 0.2.x, read [Upgrading to 0.3](/deployment/upgrading-to-0-3/) first.**

- **Beancount-compatible checks and lot booking**: full `pad` support, FIFO / LIFO / STRICT lot matching, per-commodity balancing, posting flags, posting metadata, and expanded ledger error codes. See [Lots and Cost Basis](/guides/lots-and-cost-basis/) and [Error Codes](/reference/error-codes/).
- **Native BQL query engine (`/explore`)**: replaced the DuckDB SQL page with a native, exact-decimal BQL engine (`SELECT`, `BALANCES`, `JOURNAL`, accounting periods, `PIVOT BY`, `unnest()`, charts, CSV export, saved queries, and built-in queries over HTTP). See [Query Language](/reference/query-language/) and [Built-in Queries](/reference/builtin-queries/).
- **Lua 5.4 & WebAssembly plugins**: added embedded Lua router and analyzer plugins alongside WebAssembly modules, extension tables, host capability ceilings (`--plugins`, `ZHANG_PLUGIN_*`), compiled-code disk caching (`zhang-wasmtime-cache`), and the `zhang-plugin-sdk` Rust crate. See [Using Plugins](/guides/plugins/) and [Lua Plugins](/guides/lua-plugins/).
- **Built-in MCP server (`zhang:mcp`)**: bundled a Model Context Protocol server at `/api/plugins/zhang-mcp/mcp` with 12 read tools and opt-in write tools. See [MCP Server](/guides/mcp/).
- **Budgets as the official `zhang:budget` plugin**: migrated zero-based budgets to the bundled Lua analyzer plugin with exact multi-currency conversion and per-month closed status. See [Budgets](/guides/budgets/).
- **Passkey and mobile app sign-in**: replaced browser Basic-auth popups with a login page, WebAuthn passkeys (`--passkey`), persistent sessions (`ZHANG_SESSION_SECRET`), and PKCE mobile app handoff. See [Authentication](/deployment/authentication/).
- **Timezone fallback**: ledgers without `option "timezone"` now check `TZ`, then the system timezone, and fall back to `UTC` (instead of UTC+8).

## Earlier milestones

- **v0.2.0 (2026-10-02)**: redesigned web UI with `shadcn/ui`, responsive drawers, and PWA support; migrated `.zhang` and Beancount text parsers from `pest` to `nom`; added the S3 data source, wildcard `include` directives, OpenAPI schema generation, and Beancount balance tolerances, cost labels, and `pushmeta`/`popmeta`.
- **v0.1.0 – v0.1.10 (2024)**: initial public releases introducing Zhang's plain-text double-entry engine, Beancount compatibility, web dashboard, budgets, commodities, documents, and WebDAV / GitHub data sources.

---

## Full release history

- [GitHub Releases](https://github.com/zhang-accounting/zhang/releases) — prebuilt binaries, standalone `zhang-mcp` scripts, and checksums.
- [`CHANGELOG.md`](https://github.com/zhang-accounting/zhang/blob/main/CHANGELOG.md) — full Zhang core changelog.
- [`plugins/mcp/CHANGELOG.md`](https://github.com/zhang-accounting/zhang/blob/main/plugins/mcp/CHANGELOG.md) — full `zhang-mcp` changelog.
- [Upgrading](/deployment/upgrading/) — how to upgrade Docker containers and release binaries safely.
