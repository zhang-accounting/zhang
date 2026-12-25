---
title: CLI Reference
description: Complete reference for every zhang subcommand (serve, update, plugin, lsp), command-line flag, precedence rule, and environment variable.
---

Zhang ships as a single binary, `zhang`. This page documents every subcommand, flag, default value, precedence rule, and environment variable. For installation steps and Docker setup, see [Installation](/getting-started/installation/).

## Usage and global flags

```shell
zhang [OPTIONS] <COMMAND>
```

| Flag | Description |
| --- | --- |
| `-h`, `--help` | Print help information (available globally and on every subcommand). |
| `-V`, `--version` | Print the Zhang release version. |

### Subcommands

| Subcommand | Purpose |
| --- | --- |
| [`zhang serve`](#zhang-serve) | Load a ledger and serve the web UI and HTTP API. |
| [`zhang update`](#zhang-update) | Self-update the binary to the latest GitHub release. |
| [`zhang plugin`](#zhang-plugin) | Install, upgrade, and pre-fetch SHA-256 pinned remote HTTPS plugins. |
| [`zhang lsp`](#zhang-lsp) | Run the Language Server Protocol server over stdio for local editors. |

## Precedence and validation rules

- **CLI flags beat environment variables**: `--auth` overrides `ZHANG_AUTH`, `--passkey` overrides `ZHANG_PASSKEY`, `--plugins` overrides `ZHANG_PLUGINS`, and `--source` overrides `ZHANG_DATA_SOURCE`.
- **Logging**: `ZHANG_LOG` takes precedence over `RUST_LOG`; if neither is set (or both are empty/whitespace), the default filter is `info` with noisy dependency targets (`wasmtime_wasi`, `gotcha`, `tracing::span`) capped at `warn` unless explicitly named.
- **Timezone**: `option "timezone"` in the ledger wins over `TZ`, which wins over the system timezone, falling back to `UTC`.
- **Plugin cache directory**: `ZHANG_PLUGIN_CACHE_DIR` wins over `$XDG_CACHE_HOME/zhang`, which wins over `$HOME/.cache/zhang`. Setting `ZHANG_PLUGIN_CACHE_DIR=""` disables disk caching explicitly.
- **Validation behavior**:
  - Invalid `ZHANG_PLUGINS` or `ZHANG_PLUGIN_*` values stop `zhang serve` immediately with exit code `1` naming the variable so security and resource limits are never silently dropped.
  - An `--auth` / `ZHANG_AUTH` value without a `:` separator is ignored; an empty `ZHANG_PASSKEY` is ignored; an unrecognized `ZHANG_DATA_SOURCE` falls back to `fs`.
  - An invalid `TZ` or `ZHANG_QUERY_MAX_RESULT_VALUES` logs a warning and falls back to the default; an unusable or refused `ZHANG_PLUGIN_CACHE_DIR` logs a warning and runs `zhang serve` without disk caching, whereas `zhang plugin install` and a `zhang plugin fetch` that needs to download exit with an error when the cache is disabled or unwritable.

---

## `zhang serve`

Load a ledger and serve the web UI and HTTP API on one port.

```shell
zhang serve [OPTIONS] <PATH>
```

| Option | Environment variable | Default | Description |
| --- | --- | --- | --- |
| `<PATH>` | | required | Ledger directory. Ignored by `s3`, `web-dav`, and `github` sources, which read their own root settings. |
| `-e`, `--endpoint <FILE>` | | `main.zhang` | Main ledger file relative to `<PATH>`. The extension selects the dialect: `.zhang`, or `.bean` / `.beancount` / `.bc` for Beancount. Any other extension exits with an error. |
| `--addr <ADDRESS>` | | `0.0.0.0` | Listen address. Use `127.0.0.1` to accept local connections only. |
| `-p`, `--port <PORT>` | | `8000` | Listen port. |
| `--auth <USER:PASSWORD>` | `ZHANG_AUTH` | none | Enable password sign-in (see [Authentication](/deployment/authentication/)). |
| `--passkey <SECRET>` | `ZHANG_PASSKEY` | none | Enable passkey sign-in; value is the secret required to register a passkey without an active session (see [Passkeys](/deployment/authentication/#passkeys)). |
| `--source <SOURCE>` | `ZHANG_DATA_SOURCE` | `fs` | Storage backend: `fs`, `s3`, `web-dav`, or `github`. |
| `--plugins <off\|read\|write>` | `ZHANG_PLUGINS` | `read` | Server ceiling for plugins: `off` disables all plugins including `zhang:budget` (turning [budgets](/guides/budgets/) off); `read` runs plugins read-only; `write` allows plugin writes where a directive grants `allowed_writes`. |
| `--no-report` | | off | Disable the hourly anonymous report sending Zhang's version and build date to `https://zhang-cloud.kilerd.me/client_report`. |

### Lifecycle and exit codes

- **Startup failures** (unparsable main file, port already in use, missing required storage env vars, or invalid plugin policy) print an error message to `stderr` and exit with code `1`. Accounting errors inside a valid ledger (such as unbalanced transactions) do not stop the server; they appear in the error list of the web UI.
- **Graceful shutdown**: on Unix, `SIGINT` (Ctrl+C) and `SIGTERM` (sent by Docker, Kubernetes, and systemd) stop accepting new connections and let in-flight requests finish. Sending a second signal exits immediately (`130` for `SIGINT`, `143` for `SIGTERM`).

---

## `zhang update`

Replace the current `zhang` binary in place with the newest release published on GitHub for your target platform.

```shell
zhang update [OPTIONS]
```

| Option | Default | Description |
| --- | --- | --- |
| `-v`, `--verbose` | off | Show download progress and detailed updater output. |

See [Upgrading](/deployment/upgrading/#release-binaries) for backup advice before updating.

---

## `zhang plugin`

Install, upgrade, and pre-fetch SHA-256 pinned remote HTTPS plugins (`.lua` or `.wasm`) across local (`fs`) and remote (`s3`, `web-dav`, `github`) ledgers. Both subcommands honor `ZHANG_DATA_SOURCE`, backend credentials, `ZHANG_PLUGIN_REMOTE_HOSTS`, and `ZHANG_PLUGIN_CACHE_DIR`.

### `zhang plugin install`

Download a remote HTTPS plugin, verify its SHA-256 digest, warm the local disk cache (`<cache_dir>/remote/`), and either print a directive snippet or update your ledger directly.

```shell
zhang plugin install [OPTIONS] <URL> [PATH]
```

| Option | Environment variable | Default | Description |
| --- | --- | --- | --- |
| `<URL>` | | required | HTTPS URL of a `.lua` or `.wasm` plugin module. |
| `[PATH]` | | optional | Ledger directory (pass `.` for remote storage backends). Omit to print a ready-to-paste `plugin` directive snippet to `stdout` without editing any ledger. |
| `-e`, `--endpoint <FILE>` | | `main.zhang` | Main ledger file relative to `<PATH>`. |
| `--source <SOURCE>` | `ZHANG_DATA_SOURCE` | `fs` | Storage backend: `fs`, `s3`, `web-dav`, or `github`. |
| `--sha256 <HEX>` | | none | Expected 64-character hex SHA-256 digest (optional `sha256:` prefix). Mismatch aborts before caching or editing. |
| `--checksums <HTTPS-URL>` | | none | HTTPS URL of a `SHA256SUMS` file fetched through the same SSRF and `ZHANG_PLUGIN_REMOTE_HOSTS` checks and matched by filename. Fails if it disagrees with `--sha256`. |

When `[PATH]` is given, Zhang scans the entire ledger (including `include`d files) before downloading: if one existing remote `plugin` directive matches the plugin, it updates that directive in place while preserving metadata lines; if none matches, it appends to the entry file; if multiple directives match ambiguously, it exits with an error without modifying anything.

### `zhang plugin fetch`

Scan all remote HTTPS `plugin` directives declared in a ledger (including `include`d files) to pre-warm, verify offline, or repair the local plugin cache.

```shell
zhang plugin fetch [OPTIONS] [PATH]
```

| Option | Environment variable | Default | Description |
| --- | --- | --- | --- |
| `[PATH]` | | `.` | Ledger directory (ignored by remote backends that configure their own root). |
| `-e`, `--endpoint <FILE>` | | `main.zhang` | Main ledger file relative to `<PATH>`. |
| `--source <SOURCE>` | `ZHANG_DATA_SOURCE` | `fs` | Storage backend: `fs`, `s3`, `web-dav`, or `github`. |
| `--offline` | | off | Mutually exclusive with `--force`. Do not download remote plugins over HTTPS (remote storage backends still read ledger files); exit non-zero if any declared remote plugin is missing or fails SHA-256 verification in cache. |
| `--force` | | off | Mutually exclusive with `--offline`. Re-download every declared remote plugin over HTTPS, verify against its pinned `sha256`, and atomically overwrite the local cache. |

---

## `zhang lsp`

Start the Language Server Protocol (LSP 3.17) server over `stdio` for `.zhang` and Beancount ledgers. See [LSP and Editors](/guides/lsp-and-editors/) for Visual Studio Code, Neovim, Helix, and Zed setup.

```shell
zhang lsp [OPTIONS]
```

| Option | Default | Description |
| --- | --- | --- |
| `--root <DIR>` | Auto-discovered | Explicit ledger root directory, overriding workspace root discovery. |
| `--entry <FILE>` | Auto-discovered | Main entry file relative to the ledger root (for example, `main.zhang` or `main.bean`). |
| `--amount-column <N>` | `52` | Minimum display column for aligning posting amounts and commodities (clamped to `0`–`200`). |
| `--plugins <off\|read\|all>` | `read` | Plugin policy for background ledger analysis: `off` disables all plugins; `read` runs local and pre-cached plugins read-only with remote downloads and compiled-code disk cache writes disabled; `all` enables write-level plugins and pinned remote downloads while keeping runtime plugin network hosts disabled. |

### Stdio safety and exit codes

- `zhang lsp` writes LSP JSON-RPC messages to `stdout` and logs to `stderr`. If `EXTISM_ENABLE_WASI_OUTPUT` is set while `--plugins` is not `off`, `zhang lsp` refuses to start because WASI stdout inheritance can corrupt JSON-RPC frames.
- Exit code `0` on a clean `shutdown` + `exit` sequence or EOF before `shutdown`; exit code `1` on `exit` without `shutdown` or EOF after `shutdown`.

---

## Environment variables

### Data sources

| Variable | Default | Used by | Description |
| --- | --- | --- | --- |
| `ZHANG_DATA_SOURCE` | `fs` | `serve`, `plugin` | Storage backend: `fs`, `s3`, `web-dav`, or `github`. Overridden by `--source`. |
| `ZHANG_S3_BUCKET` | required for `s3` | `serve`, `plugin` | S3 bucket name. |
| `ZHANG_S3_ROOT` | `/` | `serve`, `plugin` | Root prefix inside the bucket. |
| `ZHANG_S3_ENDPOINT` | `AWS_ENDPOINT_URL` / `AWS_ENDPOINT` / `AWS_S3_ENDPOINT`, else `https://s3.amazonaws.com` | `serve`, `plugin` | Custom S3-compatible endpoint URL (e.g. Cloudflare R2, MinIO). |
| `ZHANG_S3_REGION` | `AWS_REGION` / `AWS_DEFAULT_REGION` (required if all unset) | `serve`, `plugin` | S3 region (e.g. `us-east-1` or `auto` for R2). Startup fails if none of the three is set. |
| `ZHANG_S3_ACCESS_KEY_ID` | AWS credential chain | `serve`, `plugin` | S3 access key ID. Falls back to `AWS_ACCESS_KEY_ID` / `~/.aws` / instance metadata when unset. |
| `ZHANG_S3_SECRET_ACCESS_KEY` | AWS credential chain | `serve`, `plugin` | S3 secret access key. Falls back to `AWS_SECRET_ACCESS_KEY` / `~/.aws` / instance metadata when unset. |
| `ZHANG_S3_SESSION_TOKEN` | AWS credential chain | `serve`, `plugin` | Temporary STS session token, if required. Falls back to the AWS credential chain when unset. |
| `ZHANG_S3_VIRTUAL_HOST_STYLE` | off | `serve`, `plugin` | Set to `true` or `1` to enable virtual-host-style S3 URLs. |
| `ZHANG_WEBDAV_ENDPOINT` | required for `web-dav` | `serve`, `plugin` | WebDAV server base URL. |
| `ZHANG_WEBDAV_ROOT` | required for `web-dav` | `serve`, `plugin` | Ledger root path on the WebDAV server. |
| `ZHANG_WEBDAV_USERNAME` | empty | `serve`, `plugin` | WebDAV username. |
| `ZHANG_WEBDAV_PASSWORD` | empty | `serve`, `plugin` | WebDAV password. |
| `ZHANG_GITHUB_TOKEN` | required for `github` | `serve`, `plugin` | GitHub personal access token with repository read/write access. |
| `ZHANG_GITHUB_USER` | required for `github` | `serve`, `plugin` | GitHub repository owner (user or organization). |
| `ZHANG_GITHUB_REPO` | required for `github` | `serve`, `plugin` | GitHub repository name. |

See [Local](/deployment/data-sources/local/), [S3](/deployment/data-sources/s3/), [WebDAV](/deployment/data-sources/webdav/), and [GitHub](/deployment/data-sources/github/) for backend setup details.

### Authentication and mobile app sign-in

| Variable | Default | Description |
| --- | --- | --- |
| `ZHANG_AUTH` | none | `user:password` credential enabling password login. Overridden by `--auth`. Values without `:` are ignored. |
| `ZHANG_PASSKEY` | none | Registration secret enabling WebAuthn passkeys (stored in `.zhang/passkeys.json`). Overridden by `--passkey`. |
| `ZHANG_PASSKEY_RP_ID` | derived from request | Relying Party ID (domain name or `localhost`) for passkey ceremonies. |
| `ZHANG_PASSKEY_ORIGIN` | derived from request | Full origin URL (e.g. `https://ledger.example.com`) for passkey ceremonies behind a reverse proxy. |
| `ZHANG_SESSION_SECRET` | random per start | HMAC key signing 30-day session tokens. Set a stable secret so sessions survive server restarts. |
| `ZHANG_APP_RETURN_SCHEMES` | `zhang-app` | Comma-separated extra custom URL schemes allowed for mobile app sign-in callbacks (web/browser schemes like `http`/`https` are ignored with a warning). |

See [Authentication](/deployment/authentication/).

### Plugins and router limits

| Variable | Default | Used by | Description |
| --- | --- | --- | --- |
| `ZHANG_PLUGINS` | `read` | `serve` | Plugin execution level: `off`, `read`, or `write`. Overridden by `--plugins`. |
| `ZHANG_PLUGIN_ALLOWED_HOSTS` | none | `serve` | Comma-separated host patterns plugins may contact at runtime (e.g. `api.frankfurter.dev, *.example.com`; `*` allows any public host). Non-public/private/loopback addresses are always blocked. |
| `ZHANG_PLUGIN_REMOTE_HOSTS` | `*` | `serve`, `plugin` | Public HTTPS hosts allowed when downloading SHA-256 pinned remote plugins on cache miss. `*` allows any public HTTPS host; `none` or empty (`""`) enforces offline cache-only loading; comma-separated patterns restrict the initial URL and every redirect hop. |
| `ZHANG_PLUGIN_MAX_TIMEOUT` | `30s` | `serve` | Maximum duration for a single plugin call (and combined analyzer budget per load). Accepts whole seconds (`90`) or `ms`/`s`/`m`/`h` up to `24h`. |
| `ZHANG_PLUGIN_MAX_MEMORY` | `256MiB` | `serve` | Maximum linear memory per plugin instance (rounded down to 64 KiB Wasm pages; Lua heap gets this minus 32 MiB, or minus 25% below 128 MiB). Accepts bytes or `KiB`/`MiB`/`GiB` (`K`/`M`/`G`/`KB`/`MB`/`GB`). |
| `ZHANG_PLUGIN_CACHE_DIR` | `$XDG_CACHE_HOME/zhang` or `~/.cache/zhang` | `serve`, `plugin`, `lsp` (`read` reads pre-cached remote plugins; `all` reads and writes) | Directory for compiled Wasmtime code (`zhang-wasmtime-cache`, ~128 MiB soft limit) and cached remote plugins (`remote/`, up to 128 MiB / 64 files). Set to `""` to disable disk caching. Refused if overlapping the served ledger directory. |
| `ZHANG_PLUGIN_MAX_BODY` | `4MiB` | `serve` | Maximum HTTP request body size accepted by router plugins (`413` above this limit). |
| `ZHANG_PLUGIN_MAX_CONCURRENCY` | `4` | `serve` | Concurrent requests handled per router plugin (positive integer; up to 16 additional requests wait up to 5 seconds before returning `503` with `Retry-After`). |

### Query engine

| Variable | Default | Description |
| --- | --- | --- |
| `ZHANG_QUERY_MAX_RESULT_VALUES` | `1000000` | Maximum number of cell values a BQL query over `/api/query` or `/api/query/csv` may produce before stopping with HTTP `400`. Read once at startup; lower on memory-constrained hosts. |

### Timezone, logging, and system variables

| Variable | Default | Description |
| --- | --- | --- |
| `TZ` | system timezone, else `UTC` | IANA timezone name (e.g. `Europe/Berlin`, `Asia/Shanghai`, `UTC`; optional leading `:`) for ledgers without `option "timezone"`. Read once at startup; non-IANA values (like `UTC0`) are ignored with a warning. |
| `ZHANG_LOG` | falls back to `RUST_LOG`, else `info` | Log filter in [`env_logger` syntax](https://docs.rs/env_logger/latest/env_logger/#enabling-logging) (e.g. `debug`, `zhang_core=trace`). Output goes to `stderr`. |
| `RUST_LOG` | `info` | Fallback log filter used when `ZHANG_LOG` is unset or empty. The official Docker image sets `RUST_LOG=info`. |
| `RUST_LOG_STYLE` | `auto` | Control colored log output on `stderr`: `auto`, `always`, or `never`. |
| `NO_COLOR` | unset | Standard convention respected by `env_logger` to disable ANSI color codes when set. |
| `XDG_CACHE_HOME` / `HOME` | system environment | Used to compute the default plugin cache directory (`$XDG_CACHE_HOME/zhang`, else `$HOME/.cache/zhang`) when `ZHANG_PLUGIN_CACHE_DIR` is unset. Relative values are ignored. |
| `EXTISM_ENABLE_WASI_OUTPUT` | unset | If set, `zhang lsp` refuses to start unless `--plugins off` so WASI stdout output cannot corrupt LSP JSON-RPC frames. |

---

## Common examples

Serve a local Zhang ledger on localhost only:

```shell
zhang serve ~/ledger --addr 127.0.0.1 --port 8000
```

Serve a Beancount ledger with password and passkey sign-in plus persistent sessions:

```shell
ZHANG_AUTH="admin:change-me" \
ZHANG_PASSKEY="registration-secret" \
ZHANG_SESSION_SECRET="long-random-secret" \
zhang serve ~/beancount --endpoint main.bean
```

Enable plugin writes (for example, [`zhang-mcp`](/guides/mcp/)) with explicit resource limits:

```shell
ZHANG_PLUGIN_MAX_TIMEOUT=60s \
ZHANG_PLUGIN_MAX_MEMORY=256MiB \
zhang serve ~/ledger --plugins write
```

Serve a ledger stored in Cloudflare R2 (S3-compatible):

```shell
ZHANG_DATA_SOURCE=s3 \
ZHANG_S3_BUCKET=my-ledger \
ZHANG_S3_ENDPOINT=https://<account-id>.r2.cloudflarestorage.com \
ZHANG_S3_REGION=auto \
ZHANG_S3_ACCESS_KEY_ID=... \
ZHANG_S3_SECRET_ACCESS_KEY=... \
zhang serve .
```

Install a verified remote plugin and pre-fetch for an offline container deployment:

```shell
zhang plugin install \
  https://github.com/zhang-accounting/zhang/releases/download/mcp-v0.5.0/zhang-mcp-0.5.0.lua \
  ~/ledger \
  --checksums https://github.com/zhang-accounting/zhang/releases/download/mcp-v0.5.0/SHA256SUMS

# Verify everything is cached offline before starting the server
zhang plugin fetch ~/ledger --offline
ZHANG_PLUGIN_REMOTE_HOSTS=none zhang serve ~/ledger --plugins write
```

Run `zhang lsp` for a non-default entry file with debug logging to `stderr`:

```shell
ZHANG_LOG=debug zhang lsp --root ~/ledger --entry books/main.zhang --amount-column 60
```
