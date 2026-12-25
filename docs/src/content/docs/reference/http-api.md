---
title: HTTP API
description: Overview of Zhang's HTTP API—OpenAPI documentation routes, authentication, response and error envelopes, core route groups, SSE events, and retired 0.2 endpoints.
---

`zhang serve` exposes a JSON HTTP API under `/api/` on the same address and port as the web UI (default `http://localhost:8000`). This page maps the active endpoints, authentication rules, response/error conventions, and 0.2 endpoint replacements.

## Interactive API documentation

Every running `zhang serve` instance generates and serves its live OpenAPI specification automatically:

| Path | Description |
| --- | --- |
| `GET /openapi.json` | Machine-readable OpenAPI 3 specification JSON (also used by `pnpm api` in `frontend/` to generate TypeScript types). |
| `GET /scalar` | Interactive Scalar API reference UI backed by `/openapi.json`. |
| `GET /redoc` | ReDoc API documentation UI backed by `/openapi.json`. |

:::note
These three schema routes live outside `/api/` and do not require authentication; they describe only the static API schema and return no ledger data. Three dynamic or streaming routes—`GET /api/sse`, `GET /api/documents/{file_path}`, and `/api/plugins/{name}/*`—are active endpoints documented below even though they are not included in `/openapi.json`.
:::

## Authentication and sessions

When sign-in is enabled with `--auth` (`ZHANG_AUTH`) or `--passkey` (`ZHANG_PASSKEY`), every `/api/*` route except `/api/auth/*` (and CORS `OPTIONS` preflights) requires authentication. Unauthenticated requests receive HTTP `401` with `{"message": "unauthorized"}` and **no** `WWW-Authenticate` header, so scripts must send credentials up front.

Three credential forms are accepted:

- **Session cookie**: `Cookie: zhang_session=<token>` — set by `POST /api/auth/login` or passkey login; valid for 30 days (`HttpOnly; SameSite=Lax`, plus `Secure` over HTTPS or `X-Forwarded-Proto: https`).
- **Bearer token**: `Authorization: Bearer <token>` — accepts the same signed session token (for example from the mobile app sign-in flow).
- **HTTP Basic**: `Authorization: Basic <base64(user:password)>` — accepted on every request when password sign-in is enabled; recommended for scripts and [MCP clients](/guides/mcp/).

Repeated failed sign-in attempts return HTTP `429` with a `Retry-After` header. See [Authentication](/deployment/authentication/) for full setup, passkeys, reverse proxy headers, and mobile app sign-in.

### Auth endpoints (`/api/auth/*`)

| Method & path | Description |
| --- | --- |
| `GET /api/auth/status` | Report enabled auth methods (`password`, `passkey`), whether the caller is signed in, and the current user. |
| `POST /api/auth/login` | Sign in with username and password (`{"username", "password"}`); sets `zhang_session`. |
| `POST /api/auth/logout` | Clear the `zhang_session` cookie. |
| `POST /api/auth/app/code` | Issue a 60-second one-time handoff code for mobile app sign-in (requires active session). |
| `POST /api/auth/app/exchange` | Exchange a one-time handoff code (plus PKCE verifier) for a Bearer session token. |
| `POST /api/auth/passkey/register/start` | Begin WebAuthn passkey registration (requires an active session or the `ZHANG_PASSKEY` registration secret). |
| `POST /api/auth/passkey/register/finish` | Complete passkey registration and persist the credential to `.zhang/passkeys.json`. |
| `POST /api/auth/passkey/login/start` | Begin WebAuthn passkey sign-in. |
| `POST /api/auth/passkey/login/finish` | Complete passkey sign-in and set `zhang_session`. |
| `GET /api/auth/passkeys` | List registered passkeys (authenticated). |
| `DELETE /api/auth/passkeys/{passkey_id}` | Remove a registered passkey (authenticated). |

## Response envelopes, pagination, and errors

- **Standard JSON envelope**: Most JSON responses return HTTP `200` with `{"data": ...}`.
- **Empty creation responses**: `PUT /api/files/{file_path}` and `POST /api/accounts/{account_name}/documents` return HTTP `201 Created` with an empty body.
- **Request body limit**: Standard API routes accept bodies up to **250 MiB**. Router plugins under `/api/plugins/*` enforce a separate limit (`ZHANG_PLUGIN_MAX_BODY`, default `4MiB`).
- **Pagination**: Paged endpoints accept `page` (1-based, default `1`) and `size` (`1`–`1000`, default `100`). Any value outside this range returns HTTP `400`.
  - `GET /api/journals` returns `{"data": {"total_count", "total_page", "page_size", "current_page", "records"}}`.
  - `GET /api/accounts/{account_name}/journals` returns the rows array in `data` and sets the `X-Total-Count` response header when `page` or `size` is provided (without them, it returns the entire account journal unless it exceeds the query result limit).
- **Error body**: Every API error—including extractor rejections, unsupported methods (`405`), and unknown `/api/*` paths (`404`, never the web UI HTML)—returns JSON, with one exception: requests exceeding the outer **250 MiB** `RequestBodyLimitLayer` return HTTP `413` as plain text rather than JSON:

```json
{ "message": "there is no file foo.zhang in the ledger's directory" }
```

BQL query errors (`POST /api/query`, `POST /api/query/csv`, and built-in query routes) return HTTP `400` with optional 1-based source coordinates:

```json
{ "message": "expected an expression, found end of query", "line": 1, "column": 36 }
```

### Common HTTP status codes

| Status | Meaning |
| --- | --- |
| `400` | Invalid input, malformed Base64 path, invalid pagination, BQL query error, or attempting to edit/delete a plugin-generated or `pad`-generated transaction. |
| `401` | Missing or invalid credentials/session. |
| `403` | Storage refused read/write access, or document path resolves outside the ledger directory (including via symlinks). |
| `404` | Unknown resource (transaction, account, commodity, file, document, built-in query, passkey, router plugin) or unknown `/api/*` route. |
| `405` | Path exists for other HTTP methods (for example `GET` on a retired read path whose `POST` still exists). |
| `409` | Conflict: file changed since it was opened (`expected_sha256` mismatch), ledger files on disk cannot be loaded, or reload failed. |
| `412` | `If-Match` version does not match the transaction's current version, or matches a recently deleted/replaced version tombstone. |
| `413` | Request body exceeded the **250 MiB** limit on standard API routes (returned as plain text by the outer `RequestBodyLimitLayer`, not JSON), or exceeded `ZHANG_PLUGIN_MAX_BODY` on a router plugin route (returned as JSON). |
| `415` | Target file is not valid UTF-8 text. |
| `428` | Required `If-Match` header was omitted (on `DELETE /api/transactions/{transaction_id}`). |
| `429` | Sign-in rate limit exceeded (`Retry-After` header included). |
| `500`–`504` | Internal error, or router plugin failure (`501` no `router` export, `502` invalid plugin response, `503` concurrency/queue limit with `Retry-After`, `504` timeout). |

---

## Core route groups

### Server info, options, and reload

| Method & path | Description |
| --- | --- |
| `GET /api/info` | Health check and ledger metadata: `title`, `version`, `build_date`, `format` (`zhang` or `beancount`), `reload_failure` (set if the last reload failed while the previous valid ledger remains served), and `watch_failure` (set if file watching fell back to polling). |
| `GET /api/options` | Return all ledger options. |
| `POST /api/reload` | Reload the ledger from storage synchronously. Returns `409` with failure details if parsing or loading fails, keeping the previously loaded ledger active. |
| `GET /api/sse` | Subscribe to real-time [Server-Sent Events](#real-time-events-get-apisse). |

```shell
curl -s http://localhost:8000/api/info
```

### Transactions and journals

All transaction write endpoints reload the ledger synchronously before responding so subsequent reads immediately reflect the change.

| Method & path | Description |
| --- | --- |
| `GET /api/journals` | Paginated journal of transactions and balance assertions, newest first. Query params: `page`, `size`, `keyword`, `tags`, `links`. Each transaction carries its `id` and `version` (SHA-256 hex of its source text, or `null` if plugin-generated). |
| `POST /api/transactions` | Append a new transaction to the file chosen by `directive_output_path` and return `{"data": {"id", "version"}}`. Both fields may be `null` if the write succeeded on disk but the reload failed or the load rejected the transaction (for example, an uninferable missing amount); check `reload_failure` in `GET /api/info` before retrying. Supports optional `Idempotency-Key` header (see below). |
| `POST /api/transactions/preview` | Validate and preview a new transaction without writing: returns rendered `text`, `field_errors`, `unbalanced` amounts, and ledger `errors`. |
| `PUT /api/transactions/{transaction_id}` | Replace an existing transaction in place and return `{"data": {"id", "version"}}` (both may be `null` if the file write succeeded but the reload failed or the load rejected the transaction). Supports optional `If-Match` optimistic locking (see below). |
| `DELETE /api/transactions/{transaction_id}` | Delete a transaction from its source file (linked attachment files remain on disk). **Requires** `If-Match` with the transaction's `version` (`428` if missing). |
| `POST /api/transactions/{transaction_id}/preview` | Preview an edit in place without writing (checks `If-Match` if supplied). |
| `POST /api/transactions/{transaction_id}/documents` | Upload `multipart/form-data` attachment files and append `document` metadata lines to the transaction. |

#### Optimistic locking (`If-Match`) and idempotency (`Idempotency-Key`)

- **Optimistic locking**: Transaction IDs are derived from file positions, so edits or deletions can shift later IDs. Pass the transaction's `version` from `GET /api/journals` in `If-Match` on `PUT` (recommended) and `DELETE` (required). Zhang rejects stale versions—and recently deleted or replaced version tombstones—with HTTP `412`.
- **Idempotent creates**: Send `Idempotency-Key: <key>` (`1`–`128` characters from `A-Z`, `a-z`, `0-9`, `.`, `_`, `~`, `-`, such as a UUID) on `POST /api/transactions`. Zhang stores the key as `idempotency-key` metadata on the transaction; retrying with the same key writes nothing and returns the existing transaction with response header `Idempotency-Replayed: true`. Do not also include `idempotency-key` inside request `metas` when using the header.

See [Recording Transactions](/guides/recording-transactions/) for client-side workflows.

### Files and editor context

File paths in `/api/files/{file_path}` and `/api/documents/{file_path}` are **standard Base64-encoded** UTF-8 paths relative to the ledger root. Because standard Base64 can contain `/`, clients may send `/` literally or percent-encoded as `%2F`.

| Method & path | Description |
| --- | --- |
| `GET /api/files` | List all ledger files visited during load, using `/`-separated relative paths. |
| `GET /api/files/{file_path}` | Read a UTF-8 ledger file: returns `{"data": {"path", "content", "sha256"}}` (`content` has any leading BOM stripped; `sha256` hashes the post-BOM bytes). |
| `PUT /api/files/{file_path}` | Save UTF-8 `content` and reload synchronously (`201 Created`). Pass `expected_sha256` from `GET` to prevent overwriting concurrent changes (`409` on mismatch). Preserves an existing leading BOM. |
| `GET /api/editor/context` | Return the ledger-wide symbol snapshot used by the [web editor](/guides/web-editor/): `format`, `operating_currency`, `accounts` (with status, dates, allowed currencies, balances, definition locations), `commodities`, `payees`, `tags`, `links`, `meta_keys`, and `budgets`. Refetch after a `Reload` SSE event. |

### Accounts, commodities, documents, and statistics

| Method & path | Description |
| --- | --- |
| `GET /api/accounts` | List all accounts with `status`, `alias`, own balance (`amount`), and subtree balances (`balance_with_sub_accounts`, `amount_with_sub_accounts`). |
| `GET /api/accounts/{account_name}` | Return balance and metadata details for a single account (`404` if unknown, `400` if invalid account name). |
| `GET /api/accounts/{account_name}/journals` | Return postings and balance assertions for an account and its sub-accounts, newest first. Optional `page` / `size` sets `X-Total-Count`. |
| `POST /api/accounts/{account_name}/balances` | Append a `balance` assertion (`{"type": "Check", "amount": ...}`) or padded balance (`{"type": "Pad", "amount": ..., "pad": ...}`). |
| `POST /api/accounts/batch-balances` | Append multiple balance checks/pads in one batch (sorted deepest sub-account first). |
| `POST /api/accounts/{account_name}/documents` | Upload `multipart/form-data` attachments and append `document` directives (`201 Created`). |
| `GET /api/commodities` | List all commodities with total holdings across `Assets` and `Liabilities` and latest price in `operating_currency`. |
| `GET /api/commodities/{commodity_name}` | Return holdings, lots, latest price, and price history for one commodity. |
| `GET /api/documents/{file_path}` | Download a document file (`{file_path}` is standard Base64-encoded). Returns raw file bytes with `Content-Disposition: inline; filename="..."`; refuses paths or symlinks outside the ledger root with `403`. |
| `GET /api/statistic/graph` | Return net worth trend and per-account-type changes over ledger dates `from` and `to` (`YYYY-MM-DD`, inclusive) grouped by `interval` (`Day`, `Week`, or `Month`). |

### BQL and built-in queries

All queries run off async worker threads under the ledger read lock, bounded by a 10-second timeout and `ZHANG_QUERY_MAX_RESULT_VALUES` (default `1000000`). See [Query Language](/reference/query-language/) and [Built-in Queries](/reference/builtin-queries/) for full BQL syntax and parameter types.

| Method & path | Description |
| --- | --- |
| `POST /api/query` | Run a BQL query: body `{"query": "...", "count_total": false}`. |
| `POST /api/query/csv` | Run a BQL query and download the result as `query.csv` (numberified per currency; exposes `Content-Disposition`). |
| `GET /api/query/schema` | Return available tables, columns, aggregate/scalar functions, and keywords (including analyzer plugin tables). |
| `GET /api/query/saved` | Return `query` directives saved in the ledger together with their compilation status (`valid`, `error`). |
| `GET /api/query/builtins` | List all HTTP-callable built-in queries with their parameter definitions and result columns. |
| `POST /api/query/builtins` | Execute a batch of built-in queries (`[{"name", "params", "count_total"}, ...]`) atomically under one ledger read lock. |
| `POST /api/query/builtins/{name}` | Execute a single named built-in query with typed `params` and optional `count_total`. |
| `POST /api/query/builtins/{name}/text` | Render a built-in query with its bound `params` substituted as BQL literals (suitable for opening on `/explore`). |

```shell
curl -s -X POST http://localhost:8000/api/query/builtins/journals.errors \
  -H "Content-Type: application/json" \
  -d '{"params":{"size":100,"offset":0}}'
```

### Plugins and router plugins

| Method & path | Description |
| --- | --- |
| `GET /api/plugins` | List loaded plugins in declaration order with `name`, `version`, `plugin_type`, `capabilities`, `route`, `writes_requested`, and `writes_granted`. |
| `ANY /api/plugins/{name}` & `ANY /api/plugins/{name}/{*path}` | Dispatch any HTTP method to the named router plugin (for example `GET /api/plugins/zhang-mcp` and `POST /api/plugins/zhang-mcp/mcp`). |

Router plugin routes sit behind the same authentication as the rest of `/api/` and are bounded by `ZHANG_PLUGIN_MAX_BODY` (`4MiB`) and `ZHANG_PLUGIN_MAX_CONCURRENCY` (`4` active requests per plugin, plus up to 16 queued for 5 seconds before returning `503` with `Retry-After`). If a plugin commits writes and subsequently fails (for example times out while building its response), the error response includes the `zhang-plugin-committed` header and a `committed` object alongside `message` so clients do not retry blindly. See [Router Plugins](/guides/router-plugins/).

## Real-time events (`GET /api/sse`)

`GET /api/sse` opens a Server-Sent Events stream emitting JSON payloads tagged by `type`:

| `type` | Payload fields | Meaning |
| --- | --- | --- |
| `Connected` | — | Sent immediately when a client connects. |
| `Reload` | — | The ledger reloaded successfully; refetch displayed data and `/api/editor/context`. |
| `ReloadFailed` | `file` (nullable string), `message` (string) | A reload failed; the previously loaded ledger remains served. |
| `NewVersionFound` | `version` (string) | A newer Zhang release was detected on GitHub. |

The server sends `: ping` comment heartbeats every 10 seconds. Each client has a 10-event buffer; if a slow client's buffer fills up and would miss a `Reload` or `ReloadFailed` event, the server closes the stream so the client reconnects and fetches fresh state.

## Retired 0.2 endpoints

The typed read endpoints used by the 0.2 web UI were removed in 0.3 in favor of BQL and named built-in queries. Calling a retired path returns HTTP `404` (`no route <METHOD> <PATH>`), or `405` if another method remains active on the same path.

| Retired 0.2 endpoint | Replacement in 0.3+ |
| --- | --- |
| `GET /api/store` | Built-in queries or `POST /api/query` |
| `GET /api/budgets`, `/api/budgets/{name}`, `/api/budgets/{name}/interval/{year}/{month}` | `budgets.month`, `budgets.budget`, `budgets.budget_month`, `budgets.events`, `budgets.postings` |
| `GET /api/documents` | `journals.documents` (file downloads remain at `GET /api/documents/{file_path}`) |
| `GET /api/accounts/{account}/documents` | `accounts.documents` (`POST` upload remains active) |
| `GET /api/accounts/{account}/balances` | `accounts.balance_history` (`POST` balance write remains active) |
| `GET /api/errors` | `journals.errors` |
| `GET /api/statistic/summary`, `GET /api/statistic/{type}` | `report.net_worth`, `report.liabilities`, `report.flows`, `report.transaction_count`, `report.account_totals`, `report.top_postings` |
| `GET /api/for-new-transaction`, `GET /api/for-new-document` | `ledger.now`, `journals.payees`, `journals.accounts`, `accounts.opened` |
| `POST /api/sql` | `POST /api/query` using [BQL](/reference/query-language/) |

See [Built-in Queries — Retired endpoints](/reference/builtin-queries/#retired-endpoints) for exact parameter mappings and [Upgrading from 0.2 to 0.3](/deployment/upgrading-to-0-3/) for all API behavior changes.
