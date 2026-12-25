---
title: MCP Server
description: Let an AI assistant such as Claude read your ledger, and record entries you approve, through zhang-mcp, the MCP plugin built into Zhang, with tools for balances, spending, journals, BQL and transactions.
sidebar:
  order: 10
---

[MCP](https://modelcontextprotocol.io/) (the Model Context Protocol) is how AI assistants such as Claude Code, Claude.ai and other LLM clients call tools. `zhang-mcp` is Zhang's MCP server, a [Lua plugin](/guides/lua-plugins/) built into Zhang: two lines in your ledger turn it on, with no file to download or copy. Once declared, an assistant can answer questions like "how much did I spend on food last month" or "what is my net worth" by running the same queries the web UI runs, and, if you allow it, record an entry you describe after showing you exactly what it will write.

Reading is the default and needs nothing else. Writing is off until the server allows plugins to write and you grant each kind you want (below): append grants (`"transaction"`, `"open"`, `"price"`) only add new entries, while in-place `"transaction_edit"` and `"transaction_delete"` are granted independently (and stay hidden unless explicitly granted). A well-behaved client asks you before each write.

## Install

Enable plugins and declare the bundled plugin, in any file of your ledger:

```zhang
option "features.plugin" "true"

plugin "zhang:mcp"
  timeout: "20s"
```

Reload. The **Settings** page lists `zhang-mcp` with an **Open** link, and `GET /api/plugins/zhang-mcp/` describes the server and where its endpoint is.

`zhang:mcp` names the copy of the plugin built into your Zhang binary. Nothing is read from your ledger's storage, so it works the same for a ledger in a local directory and for one on S3 or R2, WebDAV or GitHub, where copying a file in is a chore. It is the version bundled when your Zhang was built, and updating Zhang updates it. Being built in grants it nothing: it reads and writes only what its `plugin` directive allows, exactly as a copy of the file would. To upgrade `zhang-mcp` independently of Zhang or change the script, [run your own copy](#run-your-own-copy).

The MCP endpoint is `POST <your zhang url>/api/plugins/zhang-mcp/mcp`, for example `http://localhost:8000/api/plugins/zhang-mcp/mcp`.

The settings of the `plugin` directive:

| Metadata | Meaning | Default |
|---|---|---|
| `timeout` | how long one request may run, see [Using Plugins](/guides/plugins/#grant-capabilities) | 30 seconds, the server's cap (`ZHANG_PLUGIN_MAX_TIMEOUT`, which the operator may raise); `"20s"` is plenty |
| `allowed_origins` | browser origins (`scheme://host[:port]`) allowed to call the endpoint, comma-separated (`"https://ledger.example.com, http://localhost:5173"`) or the key repeated. Without it, only a page served by Zhang itself on `localhost` or `127.0.0.1` may call it; a Zhang behind a domain or a reverse proxy lists that address here | none |
| `max_rows` | the most rows any tool returns | `"1000"` |
| `write_tag` | the tag `add_transaction` puts on every new entry it records, so you can find them later (`edit_transaction` does not auto-add it); `""` disables it | `"mcp"` |
| `allowed_writes` | Zhang's own grant, one line per kind: `"transaction"`, `"open"`, `"price"`, `"transaction_edit"` and `"transaction_delete"`. Each kind is orthogonal; see [Recording entries](#recording-entries) | none |

### Run your own copy

`zhang-mcp` has its own release cycle (`mcp-v<version>` tags on GitHub Releases, tracked in `plugins/mcp/CHANGELOG.md`),
independent of Zhang core (`v*`). Zhang still bundles the latest `mcp.lua` as `plugin "zhang:mcp"` for zero-setup use,
and you can also pin a standalone release directly via an `https://` URL with `sha256` (no file upload required, works
identically on local disk, S3/R2, WebDAV, and GitHub ledgers) or run a file copy inside your ledger directory to
customize the script.

#### Option A: Pin a standalone release over HTTPS

Install and pin a standalone `mcp-v<version>` release directly with `zhang plugin install` (verify against the release's `SHA256SUMS` automatically, warm the local cache, and append or idempotently upgrade the directive while preserving `timeout`, `allowed_origins`, and `allowed_writes`):

```shell
# Local ledger (omit /path/to/ledger to print a ready-to-paste directive snippet instead)
zhang plugin install \
  https://github.com/zhang-accounting/zhang/releases/download/mcp-v0.5.0/zhang-mcp-0.5.0.lua \
  --checksums https://github.com/zhang-accounting/zhang/releases/download/mcp-v0.5.0/SHA256SUMS \
  /path/to/ledger

# Remote storage (S3/R2, WebDAV, or GitHub) using the same ZHANG_DATA_SOURCE / ZHANG_* variables as `zhang serve`
ZHANG_DATA_SOURCE=s3 zhang plugin install \
  https://github.com/zhang-accounting/zhang/releases/download/mcp-v0.5.0/zhang-mcp-0.5.0.lua \
  --checksums https://github.com/zhang-accounting/zhang/releases/download/mcp-v0.5.0/SHA256SUMS \
  .
```

If your ledger previously declared `plugin "zhang:mcp"`, remove that directive after switching to the remote release so both do not conflict on the `zhang-mcp` router name.

Or write the directive by hand (again, do **not** keep `plugin "zhang:mcp"` alongside it):

```zhang
plugin "https://github.com/zhang-accounting/zhang/releases/download/mcp-v0.5.0/zhang-mcp-0.5.0.lua"
  sha256: "<64-hex-sha256-from-SHA256SUMS>"
  timeout: "20s"
```

Zhang verifies the SHA-256 on download and caches the script under `<cache_root>/remote/<sha256>.lua` so restarts and
reloads work offline. Run `zhang plugin install <new-url> --checksums <new-sums> <path>` to upgrade in place, or
`zhang plugin fetch [--offline | --force] [path]` to pre-warm, verify offline, or repair the cache. Control allowed
download hosts or enforce offline cache-only mode with `ZHANG_PLUGIN_REMOTE_HOSTS` (see
[Remote HTTPS plugins](/reference/directives/plugin/#remote-https-plugins)).

#### Option B: Switch from `zhang:mcp` to `plugins/mcp.lua`

1. Download `zhang-mcp-<version>.lua` and `SHA256SUMS` from a `mcp-v<version>` [release](https://github.com/zhang-accounting/zhang/releases) (standalone MCP scripts are distributed exclusively through `mcp-v*` releases; you can also take `plugins/mcp/mcp.lua` from the repository), and verify the checksum:

   ```shell
   sha256sum -c SHA256SUMS          # Linux
   shasum -a 256 -c SHA256SUMS      # macOS
   ```

2. Place the verified script in your ledger directory as `plugins/mcp.lua` (for a ledger on S3/R2, WebDAV or GitHub, upload it to the same path inside your ledger storage).
3. Replace `plugin "zhang:mcp"` with `plugin "plugins/mcp.lua"`, keeping all existing metadata lines intact (do **not** declare both side by side: both are named `zhang-mcp`, so the first declaration serves the route and the second reports a `PluginError`):

   ```zhang
   plugin "plugins/mcp.lua"
     timeout: "20s"
   ```

The MCP endpoint URL stays `POST /api/plugins/zhang-mcp/mcp` — clients do not need any reconfiguration.

#### 2. Upgrade, verify and roll back

- **Local disk (`ZHANG_DATA_SOURCE=fs`)**: back up the old file (`cp plugins/mcp.lua plugins/mcp.lua.bak`), verify the new `SHA256SUMS`, and atomically replace `plugins/mcp.lua` using `mv` within the ledger directory (avoid symlinks pointing outside the ledger root). `zhang serve` watches the file and hot-reloads the script automatically without recompiling WebAssembly.
- **Remote storage (`s3`/R2, WebDAV, GitHub)**: verify `SHA256SUMS` locally, then upload `plugins/mcp.lua` and call `POST /api/reload`, or write it via `PUT /api/files/cGx1Z2lucy9tY3AubHVh` (which reloads synchronously; if the new script fails validation, the server returns `409` and keeps serving the previous ledger).
- **Verify**: call `GET /api/plugins/zhang-mcp` and check `version`, `minHostVersion`, `apiVersion` (and `hostVersion` when reported by the host), and confirm there are no new plugin errors on the Overview page or via `POST /api/query/builtins/journals.errors` with body `{"params":{"size":100,"offset":0}}`.
- **Roll back**: move `plugins/mcp.lua.bak` back over `plugins/mcp.lua` (or upload the previous version and reload), or change the directive back to `plugin "zhang:mcp"`.

#### 3. When can you upgrade `.lua` alone vs. Zhang core?

| Change | `.lua` only | Requires Zhang upgrade |
|---|---|---|
| New or improved read tools, BQL queries, output formatting, validation, tool descriptions & instructions | Yes | No |
| MCP protocol updates or transport fixes | Yes | No |
| New write tools built on existing write kinds (`transaction`, `open`, `price`, `transaction_edit`, `transaction_delete`) | Yes | No |
| New `WriteKind` directive types (e.g. future `balance` or `note` writes) | No | Yes |
| New built-in queries (`zhang.query_builtin`), new BQL functions, or new `zhang.*` Lua host APIs | No | Yes |
| Changes to forwarded HTTP headers or host capability enforcement | No | Yes |

On a Zhang older than the Lua plugin runtime (such as 0.2.x), loading the ledger fails outright with an error naming the script or a missing host function. On a Zhang with the Lua runtime whose Lua API version is below 1 or that lacks `zhang.query_builtin`, requests return HTTP `501` naming the minimum Zhang version required. On newer hosts that report `zhang.supported_writes`, a newer `mcp.lua` automatically hides write tools whose kind the host does not support yet instead of failing on tool calls (while Zhang `0.3.1` and earlier fall back strictly to `transaction`, `open` and `price`, keeping newer edit/delete/detail tools hidden). A Zhang released before `zhang:mcp` was built in answers `plugin "zhang:mcp"` with `"plugin module not found: zhang:mcp"`; run a file copy there.

## Connect a client

With [sign-in enabled](/deployment/authentication/), MCP clients send the credentials as an `Authorization` header with every request. Zhang does not use OAuth, so configure the header when you add the server. The simplest credential is the HTTP Basic form of your username and password:

```shell
printf 'admin:admin888' | base64    # → YWRtaW46YWRtaW44ODg=
```

### Claude Code

```shell
claude mcp add --transport http zhang http://localhost:8000/api/plugins/zhang-mcp/mcp \
  --header "Authorization: Basic YWRtaW46YWRtaW44ODg="
```

Then, in a Claude Code session, ask away: the tools appear as `mcp__zhang__*`. `claude mcp list` shows the connection, and `claude mcp remove zhang` removes it. Without sign-in (a Zhang on localhost with no `--auth`), leave the `--header` out.

Instead of the password, a session token works as `--header "Authorization: Bearer <token>"`: the value of the `zhang_session` cookie of a signed-in browser, or the token the [mobile app sign-in](/deployment/authentication/#mobile-app-sign-in) returns. Sessions expire after 30 days.

### MCP Inspector

The [Inspector](https://github.com/modelcontextprotocol/inspector) is the reference client for trying a server by hand:

```shell
npx @modelcontextprotocol/inspector --cli http://localhost:8000/api/plugins/zhang-mcp/mcp \
  --transport http --header "Authorization: Basic YWRtaW46YWRtaW44ODg=" --method tools/list

npx @modelcontextprotocol/inspector --cli http://localhost:8000/api/plugins/zhang-mcp/mcp \
  --transport http --header "Authorization: Basic YWRtaW46YWRtaW44ODg=" \
  --method tools/call --tool-name spending --tool-arg from=2026-09-01 --tool-arg to=2026-09-30
```

### Claude.ai and other clients

Any client speaking Streamable HTTP takes the same URL and header. A hosted client such as Claude.ai reaches the server from its provider's network, so Zhang must be reachable from the internet, over HTTPS, with sign-in enabled, and the client must let you set a fixed `Authorization` header (check its connector settings; Zhang offers no OAuth flow). Clients that only speak stdio need a stdio-to-HTTP bridge such as `mcp-remote`.

The server speaks both the current MCP revision (2026-07-28) and the earlier ones that today's clients use (2025-03-26 to 2025-11-25). It never streams and keeps no session, so it works through any reverse proxy.

## What to ask

- "What is my net worth?"
- "How much did I spend on food in September, by month?"
- "Show the last ten entries of Assets:Bank:Checking."
- "Find the transactions with Landlord this year."
- "Which entries have errors?"
- "What is the latest price of AAPL?"
- "Run `SELECT account, sum(position) WHERE under(account, 'Expenses') AND date >= 2026-01-01 GROUP BY account`."
- With writes on: "Record 4.50 CNY for a coffee at Blue Bottle today, paid in cash."

The assistant is told what the ledger is, that amounts are exact decimals, to read the schema before writing BQL, and, when writing is on, to show you the preview before recording anything, so it can combine the tools on its own.

## The tools

| Tool | Answers | Runs |
|---|---|---|
| `ledger_info` | the title, operating currency, timezone, and today's date and time by the ledger's clock | the ledger's options and clock |
| `schema` | the tables, columns and functions of BQL | what `GET /api/query/schema` returns |
| `query` | the rows of a BQL query, `limit` of them | the query, as the Query page runs it |
| `accounts` | the accounts with their open and close dates, alias and status; `prefix` for a subtree, `status` for closed ones | `accounts.list` / `accounts.subtree` |
| `balances` | every account's balance per currency, valued in the operating currency at today's prices; `account` for a subtree | `accounts.balances` / `accounts.subtree_balances` |
| `net_worth` | the net worth at the end of a day (default today): units per currency and the value in one currency | `report.net_worth`, the figure of the report page |
| `spending` | what a subtree (default `Expenses`) took from `from` to `to`, grouped by account, by month or by currency | `report.account_totals` and two queries of the plugin's own |
| `journal` | the postings of an account and its sub-accounts with the running balance, paged | `accounts.journal_page` |
| `transactions` | the transactions matching a keyword, a payee, tags and a date range, newest first (including `version`) | a query of the plugin's own over `#transactions` |
| `get_transaction` | full lossless editable fields of one transaction by `id` (`version`, `file`, `date`, `has_time`, `narration`, unsplit `written_postings`, `raw_text`, `edit_drops_text`) | server-side `journals.transaction` projection |
| `payees` | every payee, sorted | `journals.payees` |
| `errors` | the ledger's errors with their source text, paged | `journals.errors` |
| `prices` | the latest price of each commodity (or one) in a currency, as the valuations use it | `commodities.latest_prices` / `commodities.latest_price` |
| `preview_transaction` | the exact text a transaction would be written as, the file, the errors, and a `token` when it is clean; writes nothing | the same validation as the web UI's preview |
| `add_transaction` | appends the transaction previewed with that `token` | the same append as the web UI |
| `open_account` | appends an `open` directive, in one call; nothing when the account is already open with those commodities | the same append |
| `add_price` | appends a `price` directive recording a commodity exchange rate, in one call; both commodities must already be defined | the same append |
| `preview_edit_transaction` | previews an in-place edit by `id` + `version`, showing `original_text`, replacement `text`, `edit_drops_text` and a `token`; hidden unless `transaction_edit` is granted | the same validation as `PUT /api/transactions/{id}` preview |
| `edit_transaction` | replaces the transaction previewed with that `token` in place and returns its new `version`; hidden unless `transaction_edit` is granted | in-place file replacement with optimistic locking |
| `delete_transaction` | deletes one transaction in place by `id` + `version` (with tombstone protection); strictly hidden unless `transaction_delete` is granted | in-place file removal with optimistic locking |

The named queries are the [built-in queries](/reference/builtin-queries/) of the app, run by name, so an answer here is the answer the web UI shows. Every result is returned both as text and as structured JSON with the cell encoding of `POST /api/query`: decimals and dates are strings, amounts are `{number, currency}`. A query that fails comes back as a tool error naming the line and column, which the assistant uses to correct itself. The write tools exist only when the directive grants writes and the server allows them.

## Recording entries

Two switches. The server's: plugins write only on a Zhang started with `zhang serve --plugins write` (or
`ZHANG_PLUGINS=write`); the default, `read`, lets no plugin write, whatever its directive grants. And the ledger's,
Zhang's grant in the `plugin` directive:

```zhang
plugin "zhang:mcp"
  timeout: "20s"
  allowed_writes: "transaction"       ; Zhang lets this plugin append transactions
  allowed_writes: "open"              ; ... and open directives
  allowed_writes: "price"             ; ... and price directives
  allowed_writes: "transaction_edit"  ; optional: edit existing transactions in place
  allowed_writes: "transaction_delete"; optional: delete existing transactions in place
```

`allowed_writes` is the same kind of line as `allowed_paths` or `allowed_hosts`. Each kind is granted independently: `"transaction"` never implies `"transaction_edit"` or `"transaction_delete"`. Without any grant, or on a server that runs plugins read-only, no write tool is listed; a grant the server does not allow is reported on the directive as [`PluginCapabilityReduced`](/reference/error-codes/#plugincapabilityreduced). When any write kind is granted, the append tools are listed (and an ungranted append kind answers with the exact line to add), while `preview_edit_transaction`/`edit_transaction` and `delete_transaction` remain hidden from both `tools/list` and `instructions` unless their respective kind (`"transaction_edit"` or `"transaction_delete"`) is granted. The grant is the same for the built-in plugin and for a copy; grant it to a copy only when you trust the copy's code: see the [capabilities](/reference/directives/plugin/) of the `plugin` directive.

How a transaction gets recorded:

1. The assistant calls `preview_transaction` with the date, payee, narration and postings (amounts as decimal strings such as `"4.50"`; one posting may leave its amount out, as in the web UI; a posting without a currency is in the operating currency). Zhang validates it exactly as the web UI's preview does and answers the text as it will be written, the file it will go to (chosen by [`directive_output_path`](/guides/recording-transactions/#where-new-entries-are-written)), any error, and, only when everything is clean, a `token`.
2. The assistant shows you that text and asks. This is what the instructions tell it to do, and clients such as Claude Code and Claude Desktop also ask you themselves before a tool that is not read-only runs.
3. When you agree, it calls `add_transaction` with the same arguments and the token. Zhang checks that the token is the one it minted for exactly that text on the ledger as it is now, appends the text, and reloads. The token keeps the entry from landing other than previewed, or on a ledger that changed since; it is not your approval, which is the assistant's to ask for and the client's to prompt. The entry carries the tag `#mcp` (`write_tag`), so `transactions` with `tags: ["mcp"]`, or the journal's tag filter, finds everything an assistant recorded.

The token is valid for ten minutes and for one ledger state: anything written in between (by you, by the web UI or by another assistant) makes it stale, and `add_transaction` answers "the ledger changed, run `preview_transaction` again". The assistant then previews again and shows you the new text. A token cannot be reused: once an entry is in, the same token is refused.

Accounts are never created on the fly. When the preview reports `AccountDoesNotExist`, the assistant is told to ask you, then open the account explicitly with `open_account` (which a client also asks you to approve) and preview again. `open_account` writes nothing when the account is already open with the same commodities.

Exchange rates are recorded with `add_price` in one call (taking `date`, `currency`, positive decimal string `amount`, optional `quote_currency` defaulting to the operating currency, and optional `metas`), subject to your client's approval prompt. Both `currency` and `quote_currency` must already be defined in the ledger at that date (`commodity` directive or `operating_currency`), or the write is refused before anything is written.

Editing and deleting existing transactions (when `"transaction_edit"` / `"transaction_delete"` are granted):

- Always call `get_transaction(id)` first to inspect the full lossless fields, `version` (64-char hex SHA-256 of the source text), `raw_text`, and `edit_drops_text`.
- Editing uses two steps (`preview_edit_transaction` → `edit_transaction`, both requiring `id` and `version`): omitting an optional top-level field keeps its original value, passing `null` clears it, and `write_tag` is not auto-added. `postings` replaces the full posting list: every posting must pass `amount` (a decimal string with explicit `currency`, never defaulting to the operating currency) or `amount: null` for the one inferred posting. Only postings matched to an original posting inherit omitted `cost`/`price`/`comment`/`flag`/`metas`—when renaming a posting's `account` (or changing amounts on an account that has multiple postings), pass all of that posting's fields explicitly so nothing is dropped. Preview returns both `original_text` and replacement `text` plus `edit_drops_text` so you can verify no comment is accidentally lost before confirming.
- Deleting uses one step (`delete_transaction(id, version)`, marked `destructiveHint: true`) after inspecting the transaction; tombstones protect identical adjacent transactions from accidental duplicate deletion. Note: if two identical transactions sit next to each other and one is deleted, the twin that shifts into its place is protected by a 24-hour (or until restart) tombstone and cannot be edited or deleted via MCP during that window—edit the twin in the web UI, or delete it directly in the ledger file instead.
- Both edits (when text length changes) and deletes shift byte offsets and recompute the `id`s of later transactions in the same file. Commits trigger an asynchronous reload, so re-query before operating on another transaction and retry after re-querying if a follow-up hits `conflict`.

## Limits

- `limit` defaults to 200 rows; asking for more than `max_rows` (1000) is answered with an error naming the cap. A result cut at the limit says `truncated: true`; the assistant can raise `limit`, narrow the query, or, for `journal`, `transactions` and `errors`, page on with `offset`.
- Each query has the 10 second time limit and the result size limit of the Query page; a request as a whole has the plugin's `timeout`.
- Request bodies over 1 MiB are refused, and so is an `Origin` or `Host` header over 2 KiB. A tool's text arguments have caps its schema states (`maxLength`): 16 KiB of BQL, 1 KiB of account name, 4 KiB of any other text.
- A write is one transaction, one `open`, or one `price`, per call; a preview token lives ten minutes; one entry is committed per reload cycle (the next one waits for the reload, which takes a moment).

## Troubleshooting

| Symptom | Cause | Fix |
|---|---|---|
| `401 {"message": "unauthorized"}` | sign-in is enabled and the client sends no valid `Authorization` header | add the `--header` as above; check the base64 of `user:password` |
| `403` on every request | the client is a browser page whose origin is neither Zhang's own `localhost` address nor listed; a Zhang behind a reverse proxy that rewrites `Host`, or reached by a domain or LAN address, needs the listing too | add the page's origin to `allowed_origins` |
| `405` | the client opened a GET stream (older clients may try it once, then continue with POST) | nothing: the server offers no stream |
| `504 {"message": "plugin zhang-mcp ran longer than its timeout"}` | a query ran longer than the plugin's `timeout` | raise `timeout`, or narrow the query |
| the ledger does not load, naming `mcp.lua` or a host function | the Zhang is older than the plugin | upgrade Zhang, or use the plugin of your Zhang's release |
| the ledger does not load: "plugin module not found: zhang:mcp" | the Zhang was released before the plugin was built in | upgrade Zhang, or [run a copy](#run-your-own-copy) of the plugin of your Zhang's release |
| the client says the server needs OAuth | it got a `401` before any header was configured | configure the header first; Zhang's `401` carries no OAuth metadata |
| the assistant says it has no tool to record a transaction | the directive has no `allowed_writes` line, or the server runs plugins read-only, its default (the ledger then reports `PluginCapabilityReduced` for `allowed_writes`) | add the lines of [Recording entries](#recording-entries) and reload; start Zhang with `--plugins write` (or `ZHANG_PLUGINS=write`) |
| the assistant says Zhang does not let the plugin write transactions, open accounts or record prices | the `allowed_writes` line for that kind is missing | add the line the message names and reload |
| `add_transaction` answers that the ledger changed | something was written since the preview, or the token is older than ten minutes, or it was already used | let the assistant preview again and show you the new text |
| `add_transaction` failed with a `504` (or `500`), yet the entry is in the ledger | the request failed after the entry was written, for example at the plugin's `timeout`; the response says the entry is recorded (the `zhang-plugin-committed` header and a `committed` object), but many clients show the assistant only the failure | before recording it again, ask the assistant to look for it with `transactions` and `tags: ["mcp"]`: a new preview mints a new token, so an assistant that retries from the start records the entry twice. Raise `timeout` if it happens often |

## Security

- Everything a tool returns, payees, narrations and metadata included, is sent to the assistant's model. Only connect a client whose provider you trust with your ledger.
- With sign-in disabled, anyone who can reach the port can read the ledger through this endpoint, as through the rest of the API, and, with writes on, modify the ledger according to the granted `allowed_writes` kinds (including editing or deleting transactions when granted). Enable sign-in, or bind Zhang to localhost.
- Writes are capability-gated per kind (`transaction`, `open`, `price`, `transaction_edit`, `transaction_delete`): append grants can never edit or delete existing entries, and destructive edit/delete tools are hidden unless explicitly granted. Every write is validated like the web UI, protected by optimistic locking (`token`, plus `version`, `get_unchanged`, and tombstones for edits/deletes), and logged by Zhang.
- The plugin cannot reach the network and cannot read files; it holds no credentials (Zhang never passes the `Authorization` header to a plugin).
- A web page cannot call the endpoint with your browser's session: the `Origin` check refuses every page except one served by Zhang itself on `localhost` and those you listed in `allowed_origins`, so a malicious site cannot reach a Zhang on your machine through DNS rebinding.
