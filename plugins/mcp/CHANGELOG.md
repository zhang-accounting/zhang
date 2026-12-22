# Changelog

All notable changes to `zhang-mcp` (`plugins/mcp/mcp.lua`) will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and `zhang-mcp` adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html),
released independently from Zhang core via `mcp-v<VERSION>` tags.

## [Unreleased]

## [0.5.0] - 2026-12-22

### Added

- `version` column in `transactions` results (with automatic fallback on hosts `<= 0.3.2`) and a new read-only `get_transaction(id)` tool backed by the server-side `journals.transaction` projection returning full lossless editable fields (`version`, `file`, `date`, `has_time`, `flag`, `payee`, `narration` distinguishing `null` vs `""`, `tags`, `links`, `metas`, unsplit `written_postings`, `raw_text`, and `edit_drops_text`)
- Two-step in-place transaction edit tools `preview_edit_transaction` and `edit_transaction` under orthogonal `allowed_writes: "transaction_edit"` (distinguishing omitted top-level optional fields vs explicit `null`, requiring explicit `amount`/`currency` on postings without defaulting to operating currency, and never auto-adding `write_tag`)
- One-step in-place transaction delete tool `delete_transaction(id, version)` under orthogonal `allowed_writes: "transaction_delete"`, strictly hidden from `tools/list` and `instructions` unless granted, with non-retryable conflict guidance when tombstone protection blocks a shifted identical twin

### Changed

- Declared `transaction_edit` and `transaction_delete` in `M.writes` (each orthogonal, never inherited from `transaction`) with minimum host version `0.3.3`
- Tightened the legacy host fallback when `zhang.supported_writes` is absent (`<= 0.3.1`) to `{ "transaction", "open", "price" }` so newer write kinds are never exposed on older hosts

## [0.4.0] - 2026-12-14

### Added

- Standalone release workflow (`.github/workflows/release-mcp.yml`) triggered by `mcp-v*` tags, publishing `zhang-mcp-<version>.lua` and `SHA256SUMS` without affecting Zhang core's `latest` release
- Explicit compatibility metadata (`MIN_API_VERSION`, `MIN_HOST_VERSION`, per-write-kind minimum host versions) and `minHostVersion` / `apiVersion` (plus `hostVersion` when reported by the host) on `GET /api/plugins/zhang-mcp`
- Graceful write-tool hiding when the host reports `zhang.supported_writes` omitting a write kind, with automatic fallback on hosts released before `zhang.supported_writes` existed
- Minimum required Zhang host version in missing `allowed_writes` grant error messages

## [0.3.1] - 2026-12-14

Baseline version before decoupling `zhang-mcp` releases from Zhang core releases.

### Added

- Twelve read tools (`ledger_info`, `schema`, `query`, `accounts`, `balances`, `net_worth`, `spending`, `journal`, `transactions`, `payees`, `errors`, `prices`) backed by Zhang's built-in queries and BQL
- Four write tools (`preview_transaction`, `add_transaction`, `open_account`, `add_price`) gated by `ZHANG_PLUGINS=write` and per-kind `allowed_writes` grants
- Dual-era Streamable HTTP MCP transport supporting both the legacy `initialize` lifecycle (`2025-03-26` to `2025-11-25`) and the stateless `2026-07-28` revision

[Unreleased]: https://github.com/zhang-accounting/zhang/compare/mcp-v0.5.0...HEAD
[0.5.0]: https://github.com/zhang-accounting/zhang/compare/mcp-v0.4.0...mcp-v0.5.0
[0.4.0]: https://github.com/zhang-accounting/zhang/compare/v0.3.1...mcp-v0.4.0
[0.3.1]: https://github.com/zhang-accounting/zhang/releases/tag/v0.3.1
