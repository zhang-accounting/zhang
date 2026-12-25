---
title: Router Plugins
description: How a WASM plugin serves its own HTTP endpoints under /api/plugins/{name}, the request and response JSON it exchanges with Zhang, and the host functions it reads the ledger with, zhang_query and zhang_query_params.
sidebar:
  order: 8
---

A plugin that declares the `Router` type answers HTTP requests itself, so it can serve a custom report page, a chart's data or a small API next to Zhang's own. Like every plugin it is a WebAssembly module built with [Extism](https://extism.org/), or a Lua script that Zhang runs in its built-in interpreter ([Lua Plugins](/guides/lua-plugins/) has the Lua side of everything on this page). By default router plugins are read-only; when `zhang serve` runs with `--plugins write` (`ZHANG_PLUGINS=write`) and the directive grants specific `allowed_writes` kinds, a router plugin can also preview and commit ledger [writes](/developers/writing-plugins/#writes).

## Use a router plugin

Enable plugins and declare the router plugin like any other, as [Using Plugins](/guides/plugins/) describes:

```zhang
option "features.plugin" "true"

plugin "plugins/report.wasm"
```

The **Settings** page lists it with an **Open** link to its pages. Zhang's own [MCP Server](/guides/mcp/) is a router plugin written in Lua: its guide shows how to install and connect one. The rest of this page is for plugin authors: how requests reach the plugin and what it answers.

:::note[Writing plugins]
[Writing Plugins](/developers/writing-plugins/) covers every plugin type, the `plugin` directive and its capabilities, and the Rust SDK, whose `router` module wraps everything on this page.
:::

## Route

A router plugin serves `/api/plugins/{name}` and every path below it, for any HTTP method. `{name}` is the name the plugin's `name` export returns, the one the Settings page and `GET /api/plugins` list. The Settings page links to the route of each router plugin.

- `/api/plugins/report` and `/api/plugins/report/` reach the plugin with the path `/`.
- `/api/plugins/report/by-month?year=2024` reaches it with the path `/by-month` and the query `{"year": ["2024"]}`.

The routes sit behind the same [authentication](/deployment/authentication/) as the rest of the API: with sign-in enabled, a request needs a session (or the Basic header a script sends), whatever its method. When two router plugins have the same name, a bundled plugin included, the first one declared serves the route and the later one serves nothing: Zhang reports it as a [`PluginError`](/reference/error-codes/#pluginerror) on its directive, naming both, so a route never answers with other code than you meant without you seeing it. A module that is also a processor or mapper may be declared twice to run twice; its first declaration serves the route, and that is not reported.

## The `router` export

The plugin exports a function named `router`. Its input is the request as JSON:

```json
{
  "method": "GET",
  "path": "/by-month",
  "query": {"year": ["2024"]},
  "headers": {"accept": "text/html"},
  "body": "",
  "body_encoding": "utf8"
}
```

- `path` is the part below the plugin's route, with its percent-encoding as sent.
- `query` maps each key to all its values, in order.
- Header names are lower case, and the values of a repeated header are joined with `, `. Only these headers reach the plugin: `accept`, `accept-language`, `content-type`, `host`, `if-modified-since`, `if-none-match`, `origin` and `user-agent`, and for an [MCP](https://modelcontextprotocol.io/) endpoint `last-event-id`, `mcp-method`, `mcp-name`, `mcp-protocol-version` and `mcp-session-id`. Every other header is dropped: the credentials of your session (`authorization`, `cookie`), and the identity headers a proxy in front of Zhang adds, such as `cf-access-jwt-assertion`, `x-auth-request-*`, `tailscale-user-*` and `x-forwarded-*`, so a plugin cannot send them elsewhere.
- `body_encoding` is `utf8` when the body is valid UTF-8, and `base64` otherwise. The body is at most 4 MiB (see [Limits](#limits)).

Its output is the response as JSON. Every field is optional:

```json
{
  "status": 200,
  "headers": {"content-type": "text/html; charset=utf-8"},
  "body": "<h1>Monthly report</h1>",
  "body_encoding": "utf8"
}
```

- `status` defaults to `200`.
- Without a `content-type` header the response is `text/plain; charset=utf-8`. Any content type works, so a plugin can return JSON, an HTML page or, with `"body_encoding": "base64"`, an image.
- Zhang sends only these headers of the plugin: `content-type`, `cache-control` (always made `private`, see below), `etag`, `last-modified`, `content-disposition`, `content-language`, `vary`, `allow` (for a `405`), and `location` when it stays on Zhang: a relative URL such as `/api/plugins/report/by-month`, `by-month` or `?year=2024`. It drops every other header, such as `set-cookie`, `content-security-policy`, `access-control-*`, `clear-site-data` or `refresh`, and a `location` with a scheme or a host (`https://…`, `//…`). The response is still sent, without them.
- Zhang adds the headers of the [sandbox](#pages-are-sandboxed) to every response.

## Pages are sandboxed

A router plugin's pages are served from Zhang's own address, so Zhang sandboxes every response the plugin sends, whatever it is:

```http
Content-Security-Policy: sandbox allow-scripts allow-forms allow-popups allow-downloads
X-Content-Type-Options: nosniff
```

The browser shows such a page with an opaque origin instead of Zhang's. Its scripts run, but not as Zhang: they cannot read Zhang's cookies or storage, and the browser treats their requests to Zhang as coming from another site, so with sign-in enabled they carry no session and cannot use Zhang's API. A plugin's page cannot sign in as you, rewrite your ledger files or create an app login for itself.

For a plugin author this means:

- Put the page's scripts, styles and images into the page itself (inline, or as `data:` URLs). With sign-in enabled, the page cannot load more from Zhang, its own routes included, and its scripts cannot fetch the plugin's JSON.
- Links, and forms with `method="get"`, navigate the whole page to another page of the plugin and keep working. Links can open new tabs, which are sandboxed too, and download what they point at, such as a CSV export with `content-disposition: attachment`.
- `X-Content-Type-Options: nosniff` keeps a browser from reading text or JSON as HTML or script: send an HTML page as `text/html`.
- `Cache-Control` always says `private`: Zhang adds it, and drops `public` and `s-maxage`, so a CDN or proxy in front of Zhang never keeps a page made for a signed-in user. The browser still caches it as the rest of the header says.

The sandbox does not stop a page from navigating its tab elsewhere, with a link, a `<meta http-equiv="refresh">` or `location.href`. A plugin can send you from Zhang's address to a page that looks like Zhang's sign-in and asks for your password: check the address bar before you type a password, and only install plugins you trust.

## Limits

The server bounds every router plugin, whatever its `plugin` directive asks for. The operator sets the limits with environment variables when starting `zhang serve`:

| Limit | Default | Set with | When it is reached |
|---|---|---|---|
| Size of a request body | 4 MiB | `ZHANG_PLUGIN_MAX_BODY` | 413, before the plugin runs |
| Requests one plugin handles at once | 4 | `ZHANG_PLUGIN_MAX_CONCURRENCY` | up to 16 more wait up to 5 seconds for their turn; beyond that, 503 with `Retry-After: 1` |
| Time one request runs | the plugin's `timeout`, at most 30 seconds | the `timeout` meta, within `ZHANG_PLUGIN_MAX_TIMEOUT` | 504 |
| Memory of one plugin instance | 256 MiB | `ZHANG_PLUGIN_MAX_MEMORY` | 500 |
| Memory of a [Lua script](/guides/lua-plugins/#limits) | 224 MiB: the instance's memory less 32 MiB (a quarter of a limit under 128 MiB) for the request, the response and the host's answers | `ZHANG_PLUGIN_MAX_MEMORY` | Lua's memory error, which the script may catch; else 500 |

Sizes are written as `4MiB`, `512KiB` or a number of bytes. A request holds the ledger's read lock for as long as the plugin runs: a reload loads the new ledger meanwhile, but replaces the one served only once the plugin returns, and while it waits to, no other request is served. A plugin that may write (it is granted writes and the server runs with `ZHANG_PLUGINS=write`) also holds off every write and reload of the ledger until it returns. Think twice before raising `ZHANG_PLUGIN_MAX_TIMEOUT` above its 30 seconds. A router plugin reaches the network like any plugin, within what [the server allows](/guides/plugins/#what-the-server-allows).

## Reading the ledger: `zhang_query` and `zhang_query_params`

A router plugin reads the ledger through host functions in the `extism:host/user` namespace. Each one returns JSON, either `{"Ok": value}` or `{"Err": {"kind": "...", "message": "..."}}`, and reports problems as values instead of failing the plugin.

- `zhang_query(bql)` runs a read-only [query](/reference/query-language/) and returns what `POST /api/query` returns in `data`: `{"columns": [{"name", "type"}], "rows": [[...]]}`. It has the same time and result size limits. A query that fails gives the kind `query`, with `message`, `line` and `column`.
- `zhang_query_params(input)` runs a query with named parameters bound, and returns the same. Bind what a user typed instead of writing it into the query text. The input is JSON:

  ```json
  {"bql": "SELECT date, narration WHERE date >= :from AND account ~ :re",
   "params": {"from": {"type": "date", "value": "2024-01-01"}, "re": {"type": "str", "value": null}}}
  ```

  `from` binds `:from` (positional `$1` parameters cannot be bound), and the query is compiled against the parameters' types. `type` is `bool`, `int`, `decimal`, `str`, `date` or `set`, and `value` is what the [built-in queries](/reference/builtin-queries/) take: a boolean, an integer, a number or a string such as `"12.50"`, a string, a string `YYYY-MM-DD`, or a list of strings; `null` is NULL for any type. A parameter of another type or shape is a `query` error without a position, e.g. `parameter :from must be a date string YYYY-MM-DD or null`; a parameter the query uses but the input does not bind is a `query` error at its position.
- `zhang_query_schema()` returns the tables, columns and functions a query can use, exactly what `GET /api/query/schema` returns in `data`, for a plugin that composes queries or describes them.
- `zhang_query_builtin(call)` runs one of the [built-in queries](/reference/builtin-queries/) by name, the BQL behind the figures the web UI shows, with its parameters as plain JSON: `{"name": "accounts.list", "params": {"date": "2026-10-13", "time": "09:30:00"}}`. It returns what `zhang_query` returns, so a plugin answers what the web UI answers without a copy of the query text.
- `zhang_ledger_info()` returns `{"title": "...", "operating_currency": "CNY", "timezone": "Asia/Shanghai"}`, with a `title` of `null` when the ledger sets no `title` option.

In Rust with the plain Extism PDK (the [Rust SDK](/developers/writing-plugins/#router-plugins) wraps these as `router::query`, `router::query_with_params` and `router::schema`):

```rust
use extism_pdk::*;

#[host_fn]
extern "ExtismHost" {
    fn zhang_query(bql: String) -> String;
}

#[plugin_fn]
pub fn router(request: String) -> FnResult<String> {
    let rows = unsafe { zhang_query("SELECT account, sum(position) GROUP BY account".to_owned())? };
    Ok(serde_json::json!({
        "headers": {"content-type": "application/json"},
        "body": rows,
    })
    .to_string())
}
```

These functions answer only while `router` runs. A plugin that is also a `Processor` or `Mapper` still loads, and there they return the kind `unavailable`.

`zhang_emit_error` works in a router too, but a request has no error list to add to: Zhang only logs what the plugin reports there. To tell the caller about a problem, return it in the response.

## Isolation and errors

Every request runs in a fresh instance of the plugin, so nothing is kept between requests. The plugin gets the same config and `allowed_hosts` as its processor: a request running longer than the `timeout` meta of its `plugin` directive, and at most `ZHANG_PLUGIN_MAX_TIMEOUT` (30 seconds unless set), is stopped. It cannot read files, whatever its `allowed_paths`: `zhang_read_file` and `zhang_list_dir` answer `denied` in a router. While it runs, the ledger it reads is not replaced by a reload.

When the plugin cannot answer, Zhang responds with JSON `{"message": "..."}` and logs the details:

| Status | Meaning |
|---|---|
| 404 | No router plugin has that name. |
| 413 | The request body is larger than the limit. |
| 501 | The plugin declares `Router` but does not export `router`. |
| 502 | The plugin returned something that is not a valid response. |
| 503 | The plugin already handles as many requests as it may. Try again after the `Retry-After` seconds. |
| 504 | The plugin ran longer than its timeout. |
| 500 | The plugin trapped, returned an error, ran out of memory or could not be loaded. |

**A failure after a write.** A plugin that [writes](/developers/writing-plugins/#writes) may fail after its commit landed, for example by running past its timeout while it builds its answer. Its own answer is lost, so the status is still the failure's, but the entries are recorded: the response has the header `zhang-plugin-committed` (the ledger generation the commit moved to) and, next to `message`, a `committed` object with the `file` of the first entry, every file written (`files`), `bytes`, `entries` and `generation`. A client seeing it tells the user the entries are recorded and does not send them again. The risk that remains is a client that does not show the body: an MCP client, for one, may hand the model only the failure, and a model that then previews and commits the same entries again records them twice. The same token is refused, but a new preview mints a new one.

:::danger[Only install plugins you trust]
The sandbox keeps a plugin's pages away from your session, but a router plugin still reads your whole ledger and decides what its pages show. A page can also send what it shows to another site, for example as the address of an image: your browser makes that request, not the plugin, so `allowed_hosts` does not limit it.
:::
