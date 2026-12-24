---
title: Plugin
description: "Reference for the plugin directive: its syntax, configuration and the capabilities a plugin can be granted."
sidebar:
  order: 11
---

A `plugin` directive loads a plugin, a WebAssembly module or a Lua script, into the ledger. The plugin can transform the ledger while it loads,
report problems in it, or serve pages under `/api/plugins/`. The directive names the module, grants the plugin its
capabilities and passes it its settings.

## Syntax

```text
plugin "<Module>" ["<Argument>" …]
  <key>: "<value>"
  …
```

| Part | Required | Description |
|---|---|---|
| `"<Module>"` | yes | The path of the module, relative to the ledger root: a `.wasm` module, a `.wat` module (WebAssembly text) or a `.lua` script (see [Lua Plugins](/guides/lua-plugins/)), by its extension in any letter case. A path without an extension is a wasm module, as before; any other extension is refused by name. An absolute path is accepted only under the ledger root; a module outside it is refused, and the ledger does not load. `zhang:<name>` names a plugin built into Zhang instead of a file: see [Bundled plugins](#bundled-plugins). An `https://` URL loads a pinned remote `.lua` or `.wasm` module verified by `sha256`: see [Remote HTTPS plugins](#remote-https-plugins). |
| `"<Argument>"` | no | Positional arguments, passed to the plugin as written. |
| `<key>: "<value>"` | no | Metadata lines: the [capabilities](#capabilities) Zhang grants the plugin, and the plugin's own settings. |

A `plugin` directive has no date. It can be written in any file of the ledger.

Plugins are off until the ledger enables them with an option:

```zhang
option "features.plugin" "true"
```

`features.plugins` works too. The value is `true` in any letter case; any other value leaves plugins off. Without the
option, `plugin` directives are ignored and their modules are never read.

## Examples

```zhang
option "features.plugin" "true"

plugin "plugins/fx-rate.wasm" "USD"
  allowed_hosts: "api.frankfurter.dev"
  timeout: "30s"
  base_currency: "USD"

plugin "plugins/receipts.wasm"
  allowed_paths: "documents"
  allowed_paths: "statements/2024.csv"
```

The first plugin may send HTTP requests to `api.frankfurter.dev`, each call into it may run for 30 seconds, and it
receives the setting `base_currency`. The second may read the files under `documents` and the file
`statements/2024.csv`.

## Bundled plugins

A module written `zhang:<name>` is a plugin built into Zhang. It is loaded from the Zhang binary, so there is no file
to copy and nothing is read from the ledger's storage: the same two lines work for a ledger on the local disk and for
one on S3, WebDAV or GitHub. This Zhang bundles:

| Module | Plugin | Guide |
|---|---|---|
| `zhang:mcp` | `zhang-mcp`, an MCP server that lets an AI assistant read the ledger and, if you allow it, record entries. A Lua script, the repository's `plugins/mcp/mcp.lua` | [MCP Server](/guides/mcp/) |

```zhang
plugin "zhang:mcp"
  timeout: "20s"
```

A bundled plugin is declared, granted and configured like any other: the metadata lines of its directive grant its
[capabilities](#capabilities) and pass its settings, and being bundled grants it nothing: its capabilities are bounded
by [what the server allows](#what-the-server-allows) too, and with plugins off (`ZHANG_PLUGINS=off`) it does not load.
It is the version that shipped with the Zhang running it, and updating Zhang updates it; editing your ledger never
changes it. An unknown name, such as `zhang:nope`, stops the load with an error listing the bundled plugins (with
plugins off, it is reported as any other module). To change a bundled plugin, run a copy of its file instead, declared
by its path.

The `zhang:` prefix is reserved: a module starting with it is never read as a file. A file of the ledger whose name
starts with `zhang:` is declared as `./zhang:…`.

## Remote HTTPS plugins

A module written as an `https://` URL downloads a `.lua` script (at most 1 MiB, UTF-8) or `.wasm` module (at most
16 MiB) over HTTPS, verifies its SHA-256 checksum, and caches it locally on disk:

```zhang
plugin "https://github.com/zhang-accounting/zhang/releases/download/mcp-v0.5.0/zhang-mcp-0.5.0.lua"
  sha256: "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"
  timeout: "20s"
```

- **`sha256` is required.** Provide exactly one `sha256` metadata entry holding 64 hex characters (an optional
  case-insensitive `sha256:` prefix and surrounding whitespace are accepted). Missing, duplicate, malformed, or
  mismatched hashes stop the ledger from loading before any code runs.
- **Strict URL rules.** Only `https://` URLs without embedded credentials (`user:pass@`) are accepted (`http://`,
  `file://`, `s3://`, etc. are refused). The URL path (ignoring `?query` and `#fragment`) must end with `.lua` or
  `.wasm` (`.wat` and extensionless URLs are refused).
- **SSRF and redirect defense.** Zhang follows up to 5 HTTPS redirects (compatible with GitHub Releases `302`
  redirects) within a shared 30-second budget, checking every hop for `https://`, `ZHANG_PLUGIN_REMOTE_HOSTS`, and
  public-only DNS results (all resolved IPs must be public; private, loopback, link-local, CGNAT, ULA, NAT64, and
  mixed DNS responses are refused). Query strings and fragments are stripped from logs and error messages.
- **Persistent content-addressed cache.** Verified downloads are written atomically to
  `<cache_root>/remote/<sha256>.<ext>` (a sibling of `zhang-wasmtime-cache/`, using `ZHANG_PLUGIN_CACHE_DIR`,
  `$XDG_CACHE_HOME/zhang`, or `~/.cache/zhang`, up to 128 MiB / 64 files evicted oldest-first by modification time).
  Cache hits re-verify `sha256` and load completely offline with zero network requests. A corrupted or tampered cache
  file refuses loading and names the path without deleting it. When the cache directory is read-only or disabled
  (`ZHANG_PLUGIN_CACHE_DIR=`), Zhang logs a warning and continues with the verified in-memory bytes.
- **Reloading.** Updating the URL and `sha256` in your ledger triggers a reload and updates the ledger fingerprint.
  `plugin_seed` keeps the directive's URL as written, while download errors, logs, and Lua script names strip
  `?query` and `#fragment`.
- **CLI helpers (`zhang plugin`).** Use `zhang plugin install <URL> [PATH]` (with optional `--sha256`, `--checksums`,
  `-e/--endpoint`, and `--source` / `ZHANG_DATA_SOURCE`) to verify, cache, and print or idempotently update a remote
  plugin directive across local (`fs`) and remote (`s3`, `web-dav`, `github`) ledgers. Use
  `zhang plugin fetch [--offline | --force] [PATH]` to scan the ledger and all `include`d files to pre-warm, verify
  offline, or force-repair corrupted cache entries (see [`zhang plugin`](/getting-started/installation/#zhang-plugin)).

## Capabilities

A plugin can do nothing outside its own memory unless its directive grants it, and never more than the server
allows ([below](#what-the-server-allows)). These metadata keys are capabilities:

| Key | Grants | Default |
|---|---|---|
| `allowed_hosts` | HTTP requests to these hosts, within the hosts the server allows. Repeat the key for several hosts. | no network access |
| `allowed_paths` | Read-only access to these files and directories of the ledger. Repeat the key for several. | no file access |
| `allowed_writes` | Writing directives of these kinds to the ledger, through a router plugin's preview and commit: `"transaction"`, `"open"`, `"price"`, `"transaction_edit"` or `"transaction_delete"`. Each kind is orthogonal; repeat the key for several. Only when the server allows writes (`ZHANG_PLUGINS=write`). | no writes |
| `timeout` | How long one call into the plugin may run, at most what the server allows. | 60 seconds, at most the server's limit (30 seconds unless set) |
| `seed` | Nothing. Any text, mixed into the seed the plugin derives its random values from. | none |
| `stage` | Where the plugin runs while the ledger loads: `"booked"`, after Zhang has booked the transactions, or `"raw"`, before. | `"booked"` |

**`allowed_hosts`.** Each value is a host name, such as `api.example.com`, matched against the host of each request
the plugin sends. A `*` in it matches any characters, so `*.example.com` grants every sub-domain of `example.com`.
The port and the path are not part of the match. Whatever the hosts, a request only goes to a public address: a name
that resolves to a loopback, private, link-local (such as the cloud metadata service `169.254.169.254`) or otherwise
non-public address, or to Azure's host address `168.63.129.16`, is refused, and the request connects to the address
the name was checked at. Redirects are not followed: the plugin receives the `3xx` response, and a request to its
`location` is checked like any other. Any port of an allowed host can be reached, and the server's own public address
counts as public: grant only the hosts a plugin needs, and `*` only to a plugin you trust.

**`allowed_paths`.** Each value is a file or a directory, relative to the ledger root and written with `/`:

- `"."` grants the whole ledger root. A directory grants everything under it, compared part by part: `documents`
  does not grant `documents-private`.
- Below a granted directory, a hidden name, one starting with `.`, is readable only when a value names it. So `"."`
  does not expose `.git` or `.env`, while `".config"` grants `.config` and everything under it.
- Access is read-only, and nothing outside the ledger root can be read. A file can be at most 16 MiB, and a directory
  listing at most 10,000 entries.
- An empty or absolute value, or one with a `..` part, a backslash or a NUL character, grants nothing and is reported
  as [`ParseInvalidMeta`](/reference/error-codes/#parseinvalidmeta).
- Files are read through the ledger's data source, so this also works for ledgers on S3, WebDAV or GitHub. When a
  plugin reads a file of a local ledger, `zhang serve` reloads the ledger when that file changes.

:::danger[Files and network together]
A plugin granted both `allowed_paths` and `allowed_hosts` can send what it reads off your machine. A plugin already
receives the whole ledger, so grant files and hosts together only to a plugin you would trust with both.
:::

**`allowed_writes`.** Each value is a kind of ledger write the plugin may perform: `"transaction"`, `"open"`,
`"price"`, `"transaction_edit"` or `"transaction_delete"`. Each kind is granted independently (`"transaction"` never
implies `"transaction_edit"` or `"transaction_delete"`). It only takes effect for a plugin that declares it writes that
kind (its `capabilities` export; a Lua script's `writes` table), and only while the plugin handles a request as a
router. Append directives are validated as `POST /api/transactions/preview` and appended to the file chosen by
`directive_output_path`; `"transaction_edit"` and `"transaction_delete"` must be single-directive batches targeting an
existing file-backed transaction by `id` and `version`, protected by optimistic locking and tombstones. Any other value
is reported as [`ParseInvalidMeta`](/reference/error-codes/#parseinvalidmeta) and grants nothing. See
[writes](/developers/writing-plugins/#writes) for the host functions, and `GET /api/plugins` for what each plugin
requested (`writes_requested`) and was granted (`writes_granted`).

:::danger[Writes]
A plugin granted `allowed_writes` can modify your ledger according to the kinds granted (append-only for
`"transaction"`, `"open"`, `"price"`, or in-place editing/deletion for `"transaction_edit"` / `"transaction_delete"`).
A well-behaved plugin shows you every change before committing it, but Zhang cannot check that it did: the preview
token only stops a commit on a ledger that changed since the preview, and a plugin can preview and commit in one
request. Grant only the minimum kinds needed, and only to a plugin you trust.
:::

**`timeout`.** Whole seconds (`"90"`), or a whole number with a unit `ms`, `s`, `m` or `h` (`"500ms"`, `"30s"`,
`"2m"`). It must be above zero and at most one day. An invalid value is reported as
[`ParseInvalidMeta`](/reference/error-codes/#parseinvalidmeta), and the plugin gets the default. If a key is
repeated, its last value counts.

**`stage`.** `"booked"` runs the plugin's processor and mapper after Zhang has booked the transactions: a posting
written without an amount has the amount Zhang inferred, a cost names the per-unit cost and acquisition date of the
lot it matched, and a sale across several lots is one posting per lot, as a Beancount plugin sees them. `"raw"` runs
them before booking, on the transactions as written. Any other value is reported as
[`ParseInvalidMeta`](/reference/error-codes/#parseinvalidmeta), and the plugin runs `"booked"`. If the key is
repeated, its last value counts. See [the stage order contract](/developers/writing-plugins/#the-stage-order-contract).

**`seed`.** A plugin's seed depends only on its directive: the module as written, the number of `plugin` directives
before it that declare the same module, and the `seed` value. Changing `seed` changes the random values, such as
generated ids, that the plugin derives from it, without moving the directive.

## Behavior

### Settings the plugin receives

The plugin receives a set of string settings:

1. every ledger option, by its key;
2. every metadata key of its directive, with the last value of a repeated key, except `allowed_hosts`. These win over
   an option with the same key;
3. the keys Zhang sets itself: `zhang.abi`, the plugin interface version; `zhang.plugin`, the whole directive as JSON,
   with the positional arguments and every value of every metadata key; `zhang.seed`, the plugin's seed. Keys starting
   with `zhang.` are reserved for Zhang: for these three keys, Zhang's value wins over a metadata key or option of the
   same name.

A plugin can also read settings that change over time from [`custom`](/reference/directives/custom/) directives.

### Loading and order

- Zhang reads the module through the ledger's data source, from the ledger root, every time the ledger loads. When a
  local module changes, `zhang serve` reloads the ledger. A module is a file of the ledger, named by a path within
  the ledger root, as an `include` is: a path outside the ledger root is refused, on the local disk as on remote
  storage, with an error naming the path.
- Plugins run in the order of their `plugin` directives, every time the ledger loads, after Zhang has booked the
  transactions (plugins declared `stage: "raw"` run before that) and before Zhang's own steps: the check of accounts
  that are not open, then [padding](/reference/directives/balance/#padding-with-with-pad), then balance checks. A
  plugin therefore sees the transactions booked, before the padding transactions exist. It never sees a `pad`
  directive: a `balance` a `pad` serves is shown to it as a `balance … with pad` (see
  [the stage order contract](/developers/writing-plugins/#the-stage-order-contract)).
- Declaring the same module twice gives two separate plugins, each with its own settings and seed.
- A module that is missing or cannot be loaded, or a plugin call that fails or runs past its `timeout`, stops the
  ledger from loading. If `zhang serve` is already running, it keeps serving the ledger as it was before the reload.
- The settings page of the web UI lists the loaded plugins. A router plugin serves `/api/plugins/<name>`; see
  [Router plugins](/guides/router-plugins/).

## What the server allows

A ledger is text that others than the person running `zhang serve` may be able to change: through the web UI's file
editor, a Git repository or a bucket. So the server sets a ceiling over what `plugin` directives can grant, with
options of `zhang serve`:

| Setting | Allows | Default |
|---|---|---|
| `--plugins <off\|read\|write>`, `ZHANG_PLUGINS` | `off`: no plugin is loaded. `read`: plugins run and change nothing. `write`: plugins may also write to the ledger where their directive grants it. | `read` |
| `ZHANG_PLUGIN_ALLOWED_HOSTS` | The hosts any plugin may reach at most: patterns like those of `allowed_hosts`, separated by commas; `*` allows every host. | none: no plugin has network access |
| `ZHANG_PLUGIN_REMOTE_HOSTS` | Which public HTTPS hosts Zhang may download pinned (`sha256`) remote plugins from on cache miss: `*` allows any public HTTPS host, `none` (or empty) enforces offline cache-only mode, or a comma-separated list of host patterns checked on the initial URL and every redirect hop. Independent of `ZHANG_PLUGIN_ALLOWED_HOSTS`. | `*` |
| `ZHANG_PLUGIN_MAX_TIMEOUT` | The longest one call into a plugin may run, written like `timeout`. | `30s` |
| `ZHANG_PLUGIN_MAX_MEMORY` | The most memory one plugin instance may use, such as `512MiB`. | `256MiB` |

A plugin gets what its directive grants *and* the server allows: with `allowed_hosts: "*"` and
`ZHANG_PLUGIN_ALLOWED_HOSTS=api.example.com`, the plugin reaches `api.example.com` only. When a directive asks for more
than the server allows, the plugin still loads, with less, and the directive gets a
[`PluginCapabilityReduced`](/reference/error-codes/#plugincapabilityreduced) error naming the setting to change. With
`--plugins off`, every `plugin` directive gets a [`PluginsDisabled`](/reference/error-codes/#pluginsdisabled) error
instead, and no plugin runs. `zhang serve` logs these settings when it starts.

## Errors

| Error | When |
|---|---|
| [`ParseInvalidMeta`](/reference/error-codes/#parseinvalidmeta) | A `timeout`, `allowed_paths`, `allowed_writes` or `stage` value is invalid. The error points at the `plugin` directive. |
| [`PluginCapabilityReduced`](/reference/error-codes/#plugincapabilityreduced) | The directive grants more hosts, a longer timeout, or writes beyond what the server allows. The plugin runs with what the server allows. |
| [`PluginsDisabled`](/reference/error-codes/#pluginsdisabled) | The server runs with plugins off. The plugin is not loaded. |
| [`PluginError`](/reference/error-codes/#pluginerror) | The plugin reports a problem in the ledger. |

## Beancount compatibility

- Beancount's plugins are Python modules, such as `plugin "beancount.plugins.auto_accounts"`. They do not run in Zhang.
  With plugins off, their directives are ignored and the ledger loads. With `features.plugin` on, Zhang looks for a
  module file with that name, and the ledger does not load.
- Beancount does not accept metadata under a `plugin` directive. A ledger that grants capabilities does not pass
  `bean-check`.

## Related

- [Plugins](/guides/plugins/): enabling and trusting plugins.
- [Writing Plugins](/developers/writing-plugins/): building a plugin with the Rust SDK, and the plugin interface.
- [Router plugins](/guides/router-plugins/): plugins that serve pages.
- [Lua Plugins](/guides/lua-plugins/): writing a router plugin as a Lua script.
