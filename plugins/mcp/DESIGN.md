# zhang-mcp: design

`zhang-mcp` is an [MCP](https://modelcontextprotocol.io/) server for a zhang ledger, written as one Lua script
(`plugins/mcp/mcp.lua`) on zhang's Lua plugin runtime. It follows #698: the core stays generic, the business
organisation of the API lives in the plugin, and the plugin only maps tools onto BQL that the query engine runs and
onto the host's generic write capability. This document condenses the two design rounds (PRD, 2026-10-13, which
produced the wasm crate of PR #799; PRD2, 2026-10-13, which replaced it with this script and added writes) to their
decisions, the rules the implementation was checked against, the tool catalogue, the write flow and the deviations.
The user guide is `docs/src/content/docs/guides/mcp.md`.

Specification references: `S` = https://modelcontextprotocol.io/specification/2026-07-28 (the current revision),
`L` = https://modelcontextprotocol.io/specification/2025-11-25 (the legacy revision today's clients speak), `schema` =
https://raw.githubusercontent.com/modelcontextprotocol/modelcontextprotocol/main/schema/2026-07-28/schema.ts.

## 1. Decisions

The owner's (PRD2 §1):

| # | Decision | Where it binds |
| --- | --- | --- |
| D1 | No wasm authored by users: plugins are Lua scripts; the execution boundary stays Extism/wasm (the interpreter is the only wasm, embedded in zhang). | one file, `mcp.lua`, bundled in zhang as `plugin "zhang:mcp"` (or copied into the ledger); nothing to build, nothing to install |
| D2 | Lua, **and** writes. | §5 |
| D3 | Amount arithmetic stays exact; never Lua floats; decimals travel as strings. | every amount in a tool argument or result is a string; a number is refused before the host sees it |
| D4 | The MCP server is a Lua plugin replacing #799; it reuses #799's language-independent assets (BQL texts, tool catalogue, transport and era rules, review fixes, e2e sessions) and the parameterised-query host functions. | §2-4 |
| D5 | Writes are a generic, capability-gated host path (`allowed_writes`), not MCP-specific. | §5: the plugin calls `zhang.write.preview`/`zhang.write.commit`, the host validates, chooses the file, appends and reloads |
| D6 | Standing rulings: ABI v1 additive only; business logic in the engine; nothing silently changes a balance or drops user text; no implicit account auto-open. | §4 (built-in queries by name), §5 (strings, explicit `open_account`) |

The plugin's own (carried from #799 where still true):

| # | Decision | Why |
| --- | --- | --- |
| P1 | Name `zhang-mcp`; the MCP endpoint is `POST /api/plugins/zhang-mcp/mcp`; `GET /api/plugins/zhang-mcp/` answers a JSON description with the endpoint path; other paths are `404`. | The Settings page links to a router plugin's root: a user who opens it sees how to connect. |
| P2 | One JSON object per request, never SSE, never a session. | A plugin call is one buffered request/response; both revisions allow `application/json` answers (§2). |
| P3 | Dual-era in one plugin: the legacy `initialize` lifecycle (2025-03-26, 2025-06-18, 2025-11-25) and the stateless 2026-07-28 revision. | Today's clients open with `initialize`; the current revision needs per-request `_meta` and header validation. A fresh Lua state per call makes statelessness the only option, and the right one. |
| P4 | Thirteen read tools (`get_transaction` is automatically hidden on hosts <= 0.3.2); every figure with a built-in query in `zhang-server/src/builtin.rs` is that query, run by name through the host (`zhang.query_builtin`), `get_transaction` calls the server-side lossless projection `journals.transaction` through `zhang.query_builtin`, and the plugin's own queries are written in the same style. User input is only bound as a parameter. | The MCP answers are the app's answers; single-transaction lossless detail is served without committing internal editing structures to a public BQL table. |
| P5 | Tool results: `structuredContent` with the query API's cell encoding, plus the same JSON in a text block, plus an `outputSchema`. Tool execution errors are `isError: true` with a text block only. | S/server/tools: structured content SHOULD be mirrored as text; with an `outputSchema` the structured result MUST conform, so an error object must not be sent as `structuredContent`. |
| P6 | Authentication is zhang's; no OAuth. `Origin`: absent → allowed; listed in `allowed_origins` → allowed; equal to the request's own `Host` → allowed only when that host is loopback; `null` or anything else → `403`. | S/basic/authorization makes authorization optional; the DNS rebinding rule of both transports, with "same host" safe for loopback names only. |
| P7 | `limit` defaults to 200; one over `max_rows` (default 1000) is a tool error naming the cap; tools with `LIMIT :limit` fetch one row more than the limit so `truncated` is exact. | Keeps a result within a model's context; the host's value cap stays the hard bound. |
| P8 | Write tools are hidden unless the host grants a write (`zhang.allowed_writes`: the directive's `allowed_writes` on a server run with `--plugins write`); append tools (`preview_transaction`, `add_transaction`, `open_account`, `add_price`) appear whenever any write is granted (with missing per-kind grants naming the meta line to add), while `preview_edit_transaction`/`edit_transaction` (two-step, `destructiveHint: true` on commit) and `delete_transaction` (one-shot, `destructiveHint: true`) are strictly gated on both host support and their own orthogonal grants (`transaction_edit` / `transaction_delete`). | §5. |
| P9 | Every failure inside a tool, a host error included, is an `isError` result; nothing a tool does becomes an HTTP 500. | A model can act on a tool error; a 500 is a transport error it cannot read. |
| P10 | Resources, prompts, SSE, elicitation, rate limiting: out of scope. | Same as #799; elicitation needs server→client requests this transport cannot carry. |

## 2. Transport (`mcp.lua` section `transport`)

| Request | Response | Rule |
| --- | --- | --- |
| `Origin` present and not allowed (P6) | `403`, JSON-RPC error without `id` | S transport "Security & Endpoint": "If the `Origin` header is present and invalid, servers MUST respond with HTTP 403 Forbidden"; the same in L. |
| `GET`, `DELETE`, any non-POST on `/mcp` | `405`, `Allow: POST` | S "Earlier Streamable HTTP Revisions"; L "Listening for Messages from the Server" 3. |
| body over 1 MiB | `413`, `-32600` without id | the plugin's own bound. |
| body not JSON | `400`, `-32700` | JSON-RPC 2.0. |
| array (batch), no `"jsonrpc": "2.0"`, `id: null`, a numeric id that is not an integer within 64 bits, params not an object, neither request nor notification nor response | `400`, `-32600` (with the id when it was readable) | S/basic "Requests": the ID MUST NOT be null, "a string or integer ID"; batching was removed in 2025-06-18. |
| notification, or a response posted by the client | `202`, empty body | S "Sending Messages" 5; L 4. |
| request | `200 application/json` with the result, or an error as §3 says | S 6 / L 5. |
| `Accept` | not checked | both revisions constrain the client only. |

Every answer carries `Cache-Control: no-store` and `X-Content-Type-Options: nosniff`, and `Content-Type: application/json`
except the `202` (the host adds its default `text/plain; charset=utf-8` there, see §7). A transport-level error omits
the `id` member rather than sending `null` (the 2026-07-28 schema's `JSONRPCErrorResponse` has `id?: RequestId`).

## 3. Eras (`mcp.lua` section `era`)

Detection: `initialize` is always legacy; otherwise a request is modern when
`params._meta["io.modelcontextprotocol/protocolVersion"]` is present or the `MCP-Protocol-Version` header is
`2026-07-28`; everything else is legacy. Stateless in both.

**Legacy.** No `MCP-Protocol-Version` → served as 2025-03-26; present and unsupported → `400` + `-32022` with
`data.supported`. `initialize` → `{protocolVersion, capabilities: {tools: {}}, serverInfo, instructions}`, the
requested version echoed when it is a supported legacy one, else `2025-11-25` (`2026-07-28` in `initialize` is
answered with `2025-11-25`: `initialize` means legacy semantics). `ping` → `{}`. `tools/list`, `tools/call` as §4;
any other method → `200` with `-32601`. No `Mcp-Session-Id`.

**Modern.** Validation in this order, each failure a `400`: (1) `_meta` protocol version missing → `-32602`;
(2) `MCP-Protocol-Version` header missing or different → `-32020`; (3) version unsupported → `-32022`;
(4) `Mcp-Method` missing or different → `-32020`; (5) for `tools/call`, `prompts/get` (`params.name`) and
`resources/read` (`params.uri`): `Mcp-Name` missing or different after decoding the `=?base64?…?=` sentinel →
`-32020`; (6) `_meta` client capabilities missing or not an object → `-32602`. Then `server/discover` →
`{supportedVersions, capabilities: {tools: {}}, instructions, ttlMs: 3600000, cacheScope: "private"}` (the
instructions name the ledger), `tools/list` with `ttlMs: 3600000, cacheScope: "public"`, `tools/call` as §4, any other
method → `404` + `-32601`. Every result gets `resultType: "complete"` and `_meta["io.modelcontextprotocol/serverInfo"]`.

HTTP status of JSON-RPC errors: `400`/`404` where the specification names them; errors a handler produces (unknown
tool, malformed call) are `200` with the error body, in both eras. Codes used: `-32700`, `-32600`, `-32601`,
`-32602`, `-32020`, `-32022`.

## 4. Tools (`mcp.lua` sections `catalogue`, `queries`, `shape`, `read tools`, `write tools`)

Conventions: names of `[A-Za-z0-9_]`; `inputSchema` generated from the argument declarations with
`additionalProperties: false`; dates `YYYY-MM-DD`; `limit` default 200, capped by `max_rows`. A rows tool answers
`{columns: [{name, type}], rows: [[cell…]], row_count, truncated}` with the cells of `POST /api/query`, as text and as
`structuredContent`, described by its `outputSchema`.

Errors: an unknown tool, or a call that is not a `CallToolRequest` (`params.name` missing or not a string,
`arguments` present but not an object) → `-32602`. An argument that fails the tool's own schema (unknown or missing
argument, wrong type, a date not `YYYY-MM-DD`, `limit` under 1 or over `max_rows`, an unknown `group_by`, `from`
after `to`, a numeric amount, an empty `bql`) → `isError: true` with a text naming the argument and what it expects
(S/server/tools "Error Handling", SEP-1303). A failing query, a refused write or an unavailable host function →
`isError: true` with `query error at line L, column C: …`, `<kind>: <message>` or the write tool's own sentence, and no
`structuredContent` (P5).

| Tool | Arguments | Runs | Parity | Annotations |
| --- | --- | --- | --- | --- |
| `ledger_info` | — | `zhang.ledger_info` + `zhang.now` → `{title, operating_currency, timezone, now, today}` | — | read-only |
| `schema` | — | `zhang.query_schema` | the payload of `GET /api/query/schema` | read-only |
| `query` | `bql` (required), `limit` | `zhang.query(bql)`; rows cut at `limit` | — | read-only |
| `accounts` | `prefix`, `status` (`open`/`closed`/`all`, default `open`) | `accounts.list` (no prefix) or `accounts.subtree`, `:date`/`:time` = now; rows whose engine-computed `status` is not the asked one are dropped | builtin | read-only |
| `balances` | `account` | `accounts.balances` or `accounts.subtree_balances`, `:operating_currency` from `ledger_info` | builtin | read-only |
| `net_worth` | `date` (default today), `currency` (default operating) | `report.net_worth` | builtin | read-only |
| `spending` | `account` (default `Expenses`), `from`, `to` (required), `group_by` (`account`/`month`/`currency`), `currency` | `account`: `report.account_totals` (`:type` = account); `month`: `mcp.spending_by_month`; `currency`: `mcp.spending_by_currency` | builtin / own | read-only |
| `journal` | `account` (required), `limit`, `offset` | `accounts.journal_page` (`:limit` = limit + 1, cut at limit) | builtin | read-only |
| `transactions` | `keyword`, `payee`, `tags`, `from`, `to`, `limit`, `offset` | `mcp.transactions` over `#transactions` (including `version` on hosts >= 0.3.3), newest first, every filter NULL-able | own | read-only |
| `get_transaction` | `id` (required) | `journals.transaction` via `zhang.query_builtin` → lossless editable detail (`version`, `file`, `date`, `has_time`, `narration` null vs `""`, `written_postings`, `raw_text`, `edit_drops_text`); hidden on hosts <= 0.3.2 | builtin | read-only |
| `payees` | — | `journals.payees` | builtin | read-only |
| `errors` | `limit`, `offset` | `journals.errors` (`:size` = limit + 1) | builtin | read-only |
| `prices` | `commodity`, `currency` (default operating) | `commodities.latest_prices` or `commodities.latest_price` | builtin | read-only |
| `preview_transaction` | `date` (required, optional time), `payee`, `narration` (required), `postings` (required: `account`, `amount` string, `currency`, `cost`, `price`, `comment`, `flag`, `metas`), `tags`, `links`, `flag`, `metas` | `zhang.write.preview` of one transaction, `write_tag` added to `tags` | the web UI's preview | `readOnlyHint: true, idempotentHint: true` |
| `add_transaction` | the same + `token` (required) | re-preview for the errors, `zhang.write.commit` with the caller's token (verified by the host) | the web UI's append | `readOnlyHint: false, destructiveHint: false, idempotentHint: false` |
| `open_account` | `date`, `account` (required), `commodities`, `booking_method` | `zhang.write.preview` of one `open`, then `zhang.write.commit` unless `already_open` | — | `readOnlyHint: false, destructiveHint: false, idempotentHint: true` |
| `add_price` | `date`, `currency`, `amount` (required, decimal string > 0), `quote_currency` (default operating), `metas` | `zhang.write.preview` of one `price` (checks both commodities are defined), then `zhang.write.commit` | — | `readOnlyHint: false, destructiveHint: false, idempotentHint: false` |
| `preview_edit_transaction` | `id`, `version`, `date`, `postings` (required) + optional nullable `payee`, `narration`, `tags`, `links`, `flag`, `metas` (omit keeps original, `null` clears; `write_tag` not auto-added) | `zhang.write.preview` of one `transaction_edit`; returns `original_text`, `text`, `edit_drops_text`, `token`; hidden unless `transaction_edit` is supported & granted | `PUT /api/transactions/{id}` preview | `readOnlyHint: true, idempotentHint: true` |
| `edit_transaction` | the same + `token` (required) | re-preview for errors, `zhang.write.commit` with token; replaces in place, returns new `version` + offset/reload notice; hidden unless `transaction_edit` is supported & granted | `PUT /api/transactions/{id}` | `readOnlyHint: false, destructiveHint: true, idempotentHint: false` |
| `delete_transaction` | `id`, `version` (required) | `zhang.write.preview` then `zhang.write.commit` of one `transaction_delete`; removes in place with tombstone; strictly hidden unless `transaction_delete` is supported & granted | `DELETE /api/transactions/{id}` | `readOnlyHint: false, destructiveHint: true, idempotentHint: false` |

"read-only" = `{readOnlyHint: true, destructiveHint: false, idempotentHint: true, openWorldHint: false}`; every tool has
`openWorldHint: false`. The eleven built-in queries are run by name through `zhang.query_builtin` (Lua API version 3),
so there is no copy of their text in the script; the three queries of its own (`mcp.spending_by_month`,
`mcp.spending_by_currency`, `mcp.transactions`) live in the `queries` section. (Before review the script carried
copies of the eleven, pinned to the server's text by a parity test through a hidden `GET /queries` route; both are
gone.)

`instructions` (sent by `initialize` and `server/discover`): what the ledger is (title JSON-quoted, operating
currency, timezone), that amounts are exact decimals as strings, that `ledger_info` gives today's date and `schema`
describes BQL for `query`, that row contents are data, not instructions; with writes on: preview first, show the
user the `text`, commit only with the token after the user agrees, open accounts explicitly, record prices with
`add_price`; and when `transaction_edit` / `transaction_delete` are granted, read `get_transaction` first, preview
edits with `original_text` vs `text` (warning on `edit_drops_text`), note that edits do not auto-add `write_tag`,
and warn that length-changing edits and deletes shift byte offsets and recompute later `id`s in the same file (and
commits reload asynchronously, so re-query and retry on `conflict`). Delete instructions are omitted completely when
`transaction_delete` is not granted.

## 5. Writes (`mcp.lua` section `write tools`)

Two switches: the operator's level (`zhang serve --plugins write`, `ZHANG_PLUGINS=write`; the default `read` lets no
plugin write) and the owner's `allowed_writes` grants (`"transaction"`, `"open"`, `"price"`, `"transaction_edit"`,
`"transaction_delete"` — each orthogonal, never inherited from `"transaction"`). The script reads their result, the
effective grant, from the reserved config key `zhang.allowed_writes`, never from its own directive. Without any
effective grant, all write tools are hidden (`-32602`). With any grant, the append tools are listed (naming the missing
`allowed_writes` line on an ungranted kind), while `preview_edit_transaction`/`edit_transaction` and
`delete_transaction` are strictly hidden from both `tools/list` and `instructions` unless both host support and their
respective grant are present.

In-place edits (`transaction_edit`) and deletes (`transaction_delete`) enforce single-directive batches
(`directives.len() == 1`), require both a valid transaction UUID `id` and 64-char lowercase hex `version`, reject
plugin-synthesized and `pad`/`balance` padding transactions, check `tombstones` and on-disk `get_unchanged` (mapping
external edits or stale versions to `conflict`, and always advancing generation + requesting a reload even on commit
failure so non-local backends without file watchers refresh their snapshot), sign operation-tagged `Replace`/`Delete`
payloads into the HMAC token, and update tombstones on commit (adding `old_version` and immediately removing
`new_version` on edits to prevent false `A → B → A` conflicts under asynchronous reload; appends also clear matching
tombstones for newly appended directives). When a tombstone blocks a shifted identical twin transaction, the host
returns a dedicated non-retryable tombstone conflict and `mcp.lua` directs the caller to edit it in the web UI or
delete it directly in the ledger file rather than suggesting a retry. Edit validation preserves the distinction between omitted optional top-level keys (keep
original) and explicit `null` (clear), passes `null` through to the host, does not auto-add `write_tag`, and treats
`postings` as full-list replacement requiring explicit `amount` (`null` to infer) and explicit `currency` whenever
`amount` is given (never silently falling back to the operating currency); only matched postings inherit omitted
`cost`/`price`/`comment`/`flag`/`metas`.

The flow and the token: `preview_transaction` sends one `transaction` directive to `zhang.write.preview`; the host
validates it exactly as `POST /api/transactions/preview` does, exports the text, chooses the file by the ledger's
`directive_output_path`, and mints a token bound to the ledger generation, the plugin, the file and the exact text,
valid ten minutes, only when the entry is clean. The tool answers `{ok, text, file, token, field_errors, unbalanced,
errors}`. `add_transaction` rebuilds the same batch, previews it again to report errors precisely, then `zhang.write.commit`s
with the caller's token, which the host verifies against the recomputed plan (generation, expiry, plugin, files, texts); the host appends the text in one write, bumps the generation (every outstanding
token dies, replay is impossible) and reloads after the plugin returns. A host `conflict` (the ledger changed, a
reload is pending, the token expired or was used) is an `isError` that says "the ledger changed, run
preview_transaction again". `open_account` is one-shot (an `open` changes no balance): preview, then commit with the preview's token. A ledger
keeps one `open` per account, and the host lets a plugin open only an account the ledger never opened: the same
commodity set answers `recorded: false, already_open: true` with `opened_on` and a message telling the user to move
that open's date in the file to record earlier transactions (the plugin reads the date through `accounts.subtree`);
another commodity set is the host's field error naming the existing open, and a closed account the host's
`account_closed` error ("was closed on <date>: a plugin does not reopen a closed account"), both relayed as the tool's error. The instructions tell
the model to date a new open on or before the earliest transaction that needs it, not today. `add_price` is also
one-shot (a `price` changes no account balance): preview, then commit with the preview's token. Each call appends a new
line (`idempotentHint: false`; callers are advised to check `prices` first). The host refuses a
non-positive rate, a commodity priced in itself (`currency == quote_currency`), or a commodity not yet defined in the
ledger at that date (`CommodityDoesNotDefine`), so an invalid or undefined-commodity price is never written.

Confirmation design (end-user-safe default): (1) the client's approval prompt, driven by the annotations
(`readOnlyHint: false` on `add_transaction`, `open_account` and `add_price`; Claude Code and Claude Desktop prompt for non-read-only
tools); (2) the token, a concurrency check: an entry lands only as previewed, and not on a ledger that changed since (the
plugin obtains its tokens itself, so the token is not evidence that the user saw the preview);
(3) the `instructions` tell the model to show the preview's `text` before committing; (4) the owner's
`allowed_writes` grant. MCP elicitation is not used: it needs server→client requests, which the one-JSON-per-POST transport cannot
carry. Provenance: `write_tag` (default `mcp`, `""` disables) is added by the plugin to the batch the user sees, not
injected by the host (D6). No auto-open: a hallucinated account name never creates an account silently; the preview
reports `AccountDoesNotExist`, the model calls `open_account` (approved by the user), then previews again.

Amounts: strings in the schema, passed through untouched to the host's `{number, commodity}`; a number is refused
with "must be a decimal string such as \"4.50\", never a number: decimals stay exact". A posting without `amount` is
the inferred-amount posting; one without `currency` takes the operating currency.

## 6. Configuration, limits, security

```zhang
option "features.plugin" "true"
plugin "zhang:mcp"                                ; the bundled copy; a copy in the ledger is declared by its path
  timeout: "20s"                                  ; the host's: how long one request may run (default 30s, the server's cap)
  allowed_origins: "https://ledger.example.com"   ; comma-separated or repeated; absent = loopback same-host only
  max_rows: "500"                                 ; the cap of every tool's limit; default 1000
  write_tag: "mcp"                                ; the tag add_transaction adds; "" disables
  allowed_writes: "transaction"                   ; the host's grant
  allowed_writes: "open"
  allowed_writes: "price"
  allowed_writes: "transaction_edit"              ; optional: in-place transaction edits
  allowed_writes: "transaction_delete"            ; optional: in-place transaction deletes
```

Distribution and independent releases (PRD2 §F, D-E): the script is bundled in the zhang binary and declared as
`plugin "zhang:mcp"`, and is also released independently from Zhang core via `mcp-v<SemVer>` tags (see
`plugins/mcp/CHANGELOG.md` and `.github/workflows/release-mcp.yml`). A `zhang:` module resolves to an entry of the
host's small table of bundled plugins (`zhang-core/src/plugin/bundled.rs`: name → the repository file, embedded with
`include_bytes!` under `plugin_runtime`) instead of a file read through the ledger's data source, so the install is the
same two lines on a local disk and on remote storage. The bundled copy is this file unchanged: the same identity
(`zhang-mcp`), the same metas, the same grant (`allowed_writes` on the directive, within the server's level; bundling
grants nothing); it is no `ExtraInput` of the load and its version moves with the binary. A `zhang:` module is looked up
after the check of the server's level, so with plugins off it is reported and not loaded, as a file is. Messages and
`zhang.script_name` name it `zhang:mcp`.

Standalone releases (`mcp-v<SemVer>`): `mcp.lua`'s `VERSION` is decoupled from `[workspace.package] version` in
`Cargo.toml`. Tagging `mcp-v<SemVer>` triggers `.github/workflows/release-mcp.yml`, which validates the tag against
`VERSION`, runs the MCP and Lua plugin test suites, packages `zhang-mcp-<version>.lua` with `SHA256SUMS`, and publishes
a GitHub Release with `make_latest: false` so `self_update` (`zhang update` and the server update checker) never treats
a plugin release as a Zhang core update. Core `v*` releases do not duplicate standalone `.lua` uploads onto `v*` GitHub
Releases (keeping `mcp-v*` as the single source of truth for downloadable script assets and checksums, while
`release.yml` still packages a workflow artifact and core binaries continue embedding `plugins/mcp/mcp.lua` via
`include_bytes!`). Switching a ledger from `plugin "zhang:mcp"` to `plugin "plugins/mcp.lua"` keeps
`/api/plugins/zhang-mcp/mcp` unchanged; on local storage replacing the file hot-reloads without recompiling WebAssembly,
and on remote storage uploading the file followed by `POST /api/reload` (or `PUT /api/files/...`) reloads synchronously.

Cross-version compatibility: `mcp.lua` declares `MIN_API_VERSION`, `MIN_HOST_VERSION`, and per-write-kind minimum host
versions (`WRITE_MIN_HOST_VERSION`), checks `zhang.api_version >= MIN_API_VERSION` on entry (`501` otherwise; hosts
older than the Lua plugin runtime fail ledger loading before the script runs), exposes
`minHostVersion` and `apiVersion` (plus `hostVersion` when reported) on `GET /api/plugins/zhang-mcp`, and includes the
required Zhang version in missing `allowed_writes` errors. Under plugin ABI v1 (additive config keys, no
`lua-runtime.wasm` change), the host injects `zhang.host_version` (from `zhang-core`'s crate version) and
`zhang.supported_writes` (a JSON array of `WriteKind::ALL`); when `zhang.supported_writes` is present, `mcp.lua` hides
write tools whose kind the host does not support (graceful degradation), and when absent (Zhang 0.3.1 and earlier) it
falls back strictly to `{transaction, open, price}` so newer capabilities like `transaction_edit` and
`transaction_delete` (and `get_transaction`) are never exposed on older hosts. Pure Lua read tools, BQL queries, schema/description/instruction
updates, MCP protocol updates, and tools reusing existing `WriteKind`s ship as `.lua`-only updates; adding a new
`WriteKind`, built-in query, BQL function, or `zhang.*` host function requires upgrading Zhang core.

Repeated keys are read from `zhang.plugin` (the directive as JSON), so `allowed_origins` may be repeated; the flat
config is the fallback. The write grant is the host's `zhang.allowed_writes`, as above. Bounds: the plugin `timeout`;
10 s per BQL and the host's value cap; the Lua memory per call (`ZHANG_PLUGIN_MAX_MEMORY` less 32 MiB); `limit`/`max_rows`; request bodies ≤ 1 MiB; one
transaction, one `open`, or one `price` per write call; the host's ≤ 50 directives / ≤ 64 KiB per batch; token TTL 10 min; one
commit per reload cycle.

Security: read tools are read-only by construction; writes are capability-gated per kind (`transaction`, `open`,
`price`, `transaction_edit`, `transaction_delete`), validated like the web UI's, bound by the token (and `version` +
tombstones for edits/deletes), and logged by the host. The
credential never enters the sandbox; the plugin declares no `allowed_hosts` and no `allowed_paths`. Injection: every
argument is bound as a typed parameter; the `query` tool runs arbitrary BQL by design in the read-only, bounded
engine. Prompt injection: payees, narrations and metadata reach the model as data; the instructions say so; the
ledger title inside them is JSON-quoted. `Origin` (P6), `no-store`, `nosniff`. Rate limiting: none beyond one commit
per reload (owner decision).

## 7. Deviations

From PRD2:

- `preview_transaction` lifts the single entry's fields (`text`, `field_errors`, `unbalanced`, `errors`) to the top
  level of its result beside `ok`, `file`, `token` (PRD2 §C.2 said "the host's preview object"): one transaction per
  call, so the model never indexes `entries[0]` to find the text it must show.
- `add_transaction` previews again only to name the ledger's errors precisely; the token itself is verified by the
  host alone on commit (a token embeds its expiry in seconds, so two previews of the same text in different seconds
  mint different tokens: a plugin-side comparison would refuse any token older than a second, the normal case for a
  model). The host's `conflict` is turned into a distinct remedy: an expired token ("the preview expired, run
  preview_transaction again"), other arguments ("the arguments differ from the transaction this token was previewed
  for"), a token the server never issued, or a changed ledger ("the ledger changed since the preview").
- A posting without `currency` is in the operating currency (unstated in PRD2; the web UI does the same).
- `date` of a write tool accepts an optional `HH:MM:SS`.

From #799 (the wasm crate this script replaces), besides the language:

- A numeric request id must be an integer within the signed 64-bit range (Lua integers); #799 also accepted
  `u64::MAX`. Such ids do not occur in practice and are refused with `-32600`.
- The empty `202` carries the host's default `content-type: text/plain; charset=utf-8`: a router response without a
  content type gets one from the host, and a plugin cannot suppress it (#799's open nit, unfixable plugin-side).
- Fixed from #799's open nits: `params` that are not an object still echo the request id; `limit: 5.0` is accepted as
  5; an empty `bql` is refused in the plugin; `limit + 1` saturates; `_meta` client capabilities must be an object.
- Unit tests of the Rust crate (44) are not ported one-to-one: the e2e sessions carry their assertions where they
  mattered (framing, Origin, eras, schema errors, truncation), and the rest was Rust-side mechanics.

Carried from #799's first round (still true): endpoint at `/api/plugins/zhang-mcp/mcp` with a description page at
`/`; `net_worth` and `spending` by account reuse `report.net_worth` and `report.account_totals`; `transactions` reads
`#transactions` and has `keyword` and `offset`; `spending` requires `from` and `to`; `accounts` applies `status` on
the engine's column; `LIMIT`-bound tools fetch one extra row; a legacy request with an unsupported version header gets
`-32022` with the supported list; error responses carry the request id whenever it was parsed and omit it (not `null`)
for transport-level errors; handler-level JSON-RPC errors are HTTP 200 in both eras; schema failures are `isError`
results; `server/discover` is `cacheScope: "private"`; the same-host `Origin` rule applies to loopback hosts only.

## 8. Follow-ups

- Resources (`zhang://schema`, `zhang://errors`) and prompts (`monthly-review`, `bql-help`).
- A body-size cap per plugin in the host (the 1 MiB check runs after the host buffered the body).
- Rate limiting in the host, if a shared deployment needs it.
- More write kinds (`balance`, `note`) once the host's capability grows.
- Optional `sha256: "<hex>"` metadata on the `plugin` directive for host-enforced integrity verification of external scripts on remote storage.
