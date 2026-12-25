---
title: Installation
description: Run Zhang with Docker, a release binary or a build from source, and the options of the zhang serve command.
sidebar:
  order: 2
---

Zhang is a single program, `zhang`. Its `serve` command loads a ledger and serves the web UI and the HTTP API on one port. Run it with Docker, download a release binary, or build it from source.

## Docker

The image is [`kilerd/zhang`](https://hub.docker.com/r/kilerd/zhang/tags) on Docker Hub, for `linux/amd64` and `linux/arm64`:

- `kilerd/zhang:latest`: the latest release.
- `kilerd/zhang:<version>`, such as `kilerd/zhang:0.3.4`: a specific release.

The image runs `zhang serve /data --port 8000`. Mount the folder that holds your ledger at `/data` and publish port 8000:

```shell
docker run --name zhang -v "/path/to/ledger:/data" -p "8000:8000" kilerd/zhang:latest
```

Open `http://localhost:8000`. Zhang reads `main.zhang` in the mounted folder. If the file does not exist yet, Zhang starts with an empty ledger and creates files when you record something in the web UI.

Arguments after the image name are added to the `zhang serve` command, and environment variables are passed with `-e`. For example, to read a beancount main file and enable the password login:

```shell
docker run --name zhang -v "/path/to/ledger:/data" -p "8000:8000" \
  -e "ZHANG_AUTH=admin:change-me" \
  kilerd/zhang:latest --endpoint main.bean
```

The image has no system timezone. A ledger without the [`timezone` option](/reference/directives/options/#timezone) is
in UTC there, unless `TZ` gives its timezone, an IANA name such as `Europe/Berlin`: "today", "this month" and the time
of a new transaction are then those of that timezone. Add `-e "TZ=Europe/Berlin"` to the `docker run` command, or set
`TZ` in the `environment` of the Compose file below. The option in the ledger wins over `TZ`.

With Docker Compose:

```yaml
services:
  zhang:
    image: kilerd/zhang:latest
    ports:
      - "8000:8000"
    volumes:
      - ./ledger:/data
      # the compiled code of plugins, kept across re-created containers: a volume of its own, never the
      # ledger's, as whatever can write to it can run code in the container (see below)
      - zhang-cache:/root/.cache/zhang
    environment:
      ZHANG_AUTH: "admin:change-me"
      TZ: "Europe/Berlin"
    restart: unless-stopped

volumes:
  zhang-cache:
```

The image sets `RUST_LOG=info`, so `docker logs zhang` shows what Zhang does, including the reason when the ledger cannot be loaded. It runs Zhang as `root`: files it creates in `/data` belong to `root` on the host (see [file permissions](/deployment/data-sources/local/#file-permissions)).

[Plugins](/guides/plugins/#compiled-code) keep their compiled code in `/root/.cache/zhang/zhang-wasmtime-cache` inside the container. A re-created container starts without it and compiles its plugins again, which takes a moment per plugin: every ledger has one at least, `zhang:budget`, which computes the [budgets](/guides/budgets/#how-zhang-computes-budgets). To keep the code across re-created containers, mount a volume at `/root/.cache/zhang`, such as `-v zhang-cache:/root/.cache/zhang` (the Compose file above mounts the named volume `zhang-cache` there); with a read-only root file system (`--read-only`), plugins run without the cache unless such a volume is mounted. The volume holds native code the server runs, so whatever can write to it can run code in Zhang's container: use a volume of its own, owned by `root` and writable by it only (a new named volume is), not the one holding the ledger, which Zhang refuses.

## Release binaries

Each [release](https://github.com/zhang-accounting/zhang/releases) has binaries named `zhang-<version>-<target>`, with the web UI built in:

| Platform | Target |
| --- | --- |
| Linux, x86-64 | `x86_64-unknown-linux-gnu` |
| Linux, ARM64 | `aarch64-unknown-linux-gnu` |
| macOS, Intel | `x86_64-apple-darwin` |
| macOS, Apple silicon | `aarch64-apple-darwin` |
| Windows, x86-64 (untested) | `x86_64-pc-windows-msvc`, a `.exe` |
| FreeBSD, x86-64 (untested) | `x86_64-unknown-freebsd` |

Download the file for your platform, rename it to `zhang`, make it executable and put it in a folder on your `PATH`:

```shell
mv zhang-*-x86_64-unknown-linux-gnu zhang
chmod +x zhang
sudo mv zhang /usr/local/bin/
zhang serve /path/to/ledger
```

If macOS refuses to open a binary downloaded with a browser, remove the quarantine flag with `xattr -d com.apple.quarantine zhang`.

### Windows and FreeBSD

The Windows (x86-64) and FreeBSD (x86-64) binaries are built by the same release workflow as the others, but they are **untested on real machines** and community-supported. On Windows, the binary is a `.exe` (`zhang-<version>-x86_64-pc-windows-msvc.exe`), and [Docker](#docker) remains an option. [Reports](https://github.com/zhang-accounting/zhang/issues) of what works and what does not are welcome.

## Building from source

You need a stable Rust toolchain with the `wasm32-unknown-unknown` target, [wasm-pack](https://drager.github.io/wasm-pack/) (for the browser editor's WebAssembly bundle), Node.js with [pnpm](https://pnpm.io/) 9 for the web UI, and a C compiler, `make` and `perl` (OpenSSL is compiled from source).

```shell
git clone https://github.com/zhang-accounting/zhang.git
cd zhang
rustup target add wasm32-unknown-unknown
./scripts/build-editor-wasm.sh
cd frontend
pnpm install
pnpm build
cd ..
cargo build --release --bin zhang --features frontend
```

The binary is `target/release/zhang`. The `frontend` feature embeds the web UI built in `frontend/dist`. Without it, the server answers with a short notice instead of the web UI, and only the HTTP API works.

## `zhang serve`

```shell
zhang serve [OPTIONS] <PATH>
```

| Option | Environment variable | Default | Description |
| --- | --- | --- | --- |
| `<PATH>` | | required | The folder of the ledger. The S3, WebDAV and GitHub data sources ignore it and use their own settings. |
| `-e`, `--endpoint <FILE>` | | `main.zhang` | The main file, relative to `<PATH>`. Its extension selects the format: `.zhang`, or `.bean`, `.beancount` and `.bc` for beancount. Zhang stops with an error on any other extension. |
| `--addr <ADDRESS>` | | `0.0.0.0` | The address to listen on. Use `127.0.0.1` to accept connections from this computer only. |
| `-p`, `--port <PORT>` | | `8000` | The port to listen on. |
| `--auth <USER:PASSWORD>` | `ZHANG_AUTH` | none | Enables the password login. See [Authentication](/deployment/authentication/). |
| `--passkey <SECRET>` | `ZHANG_PASSKEY` | none | Enables the passkey login. The value is the secret needed to register a passkey. See [Authentication](/deployment/authentication/#passkeys). |
| `--plugins <off\|read\|write>` | `ZHANG_PLUGINS` | `read` | What [plugins](/guides/plugins/#what-the-server-allows) may do: `off` loads none, the official `zhang:budget` included, so [budgets](/guides/budgets/) are off; `read` runs them without changing anything, `write` also lets them write to the ledger where their directive grants it. |
| `--source <SOURCE>` | `ZHANG_DATA_SOURCE` | `fs` | Where the ledger is stored: `fs` ([local file system](/deployment/data-sources/local/)), `s3` ([S3](/deployment/data-sources/s3/)), `web-dav` ([WebDAV](/deployment/data-sources/webdav/)) or `github` ([GitHub](/deployment/data-sources/github/)). |
| `--no-report` | | off | Stops the anonymous usage report: once an hour, Zhang sends its version and build date to `https://zhang-cloud.kilerd.me/client_report`. |

A command-line option takes precedence over its environment variable. An `--auth` or `ZHANG_AUTH` value without a colon is ignored, and an unknown `ZHANG_DATA_SOURCE` value falls back to `fs`. A `ZHANG_PLUGINS` or `ZHANG_PLUGIN_*` value that cannot be read stops `zhang serve` with an error naming it, so a limit is never silently left out; a `ZHANG_PLUGIN_CACHE_DIR` that cannot be used, or that Zhang refuses, only turns the cache off, with a warning. `zhang serve` logs what plugins may do when it starts.

Other environment variables:

| Variable | Description |
| --- | --- |
| `ZHANG_SESSION_SECRET`, `ZHANG_PASSKEY_ORIGIN`, `ZHANG_PASSKEY_RP_ID`, `ZHANG_APP_RETURN_SCHEMES` | Sessions, passkeys and the mobile app sign-in, see [Authentication](/deployment/authentication/). |
| `ZHANG_S3_*`, `ZHANG_WEBDAV_*`, `ZHANG_GITHUB_*` | The settings of the [S3](/deployment/data-sources/s3/), [WebDAV](/deployment/data-sources/webdav/) and [GitHub](/deployment/data-sources/github/) data sources. |
| `ZHANG_QUERY_MAX_RESULT_VALUES` | How many values a [query](/reference/query-language/) result may hold before the query is stopped. Default `1000000`. Lower it on a machine with little memory. |
| `ZHANG_PLUGIN_ALLOWED_HOSTS` | The hosts [plugins](/guides/plugins/#what-the-server-allows) may reach at most, separated by commas, such as `api.frankfurter.dev`; `*` allows any host. Default: none, plugins have no network. |
| `ZHANG_PLUGIN_REMOTE_HOSTS` | The public HTTPS hosts Zhang may download pinned (`sha256`) [remote plugins](/reference/directives/plugin/#remote-https-plugins) from on cache miss: `*` (default) allows any public HTTPS host, `none` (or empty) enforces offline cache-only mode, or a comma-separated list of host patterns checked on every redirect hop. |
| `ZHANG_PLUGIN_MAX_TIMEOUT` | The longest one call into a plugin may run, such as `90s` or `2m`. Default `30s`. |
| `ZHANG_PLUGIN_MAX_MEMORY` | The most memory one instance of a [plugin](/guides/plugins/) may use, such as `512MiB`. Default `256MiB`. |
| `ZHANG_PLUGIN_CACHE_DIR` | The directory where [plugins](/guides/plugins/#compiled-code) keep their compiled code (`zhang-wasmtime-cache`, about 128 MiB at most) and cached pinned remote plugins (`remote`, up to 128 MiB / 64 files). Default: `$XDG_CACHE_HOME/zhang`, else `~/.cache/zhang`. Set it to nothing to turn disk caching off. |
| `ZHANG_PLUGIN_MAX_BODY`, `ZHANG_PLUGIN_MAX_CONCURRENCY` | The largest request body a [router plugin](/guides/router-plugins/#limits) receives (default `4MiB`), and how many requests one router plugin handles at once (default `4`). |
| `TZ` | The timezone of a ledger without the [`timezone` option](/reference/directives/options/#timezone), an IANA name such as `Europe/Berlin` or `UTC`. Default: the system's timezone, else `UTC` (in the Docker image, which has no system timezone, `UTC`). A value that is not an IANA name, such as the POSIX rule `UTC0`, is ignored with a warning. Zhang reads `TZ` once, when it starts: a reload of the ledger keeps the timezone it read, so restart Zhang after changing `TZ`. |
| `ZHANG_LOG` | The log filter, such as `info`, `debug` or `zhang_core=trace` ([env_logger syntax](https://docs.rs/env_logger/latest/env_logger/#enabling-logging)). When it is not set, `RUST_LOG` is used; without either, the level is `info`. The Docker image sets `RUST_LOG=info`. The internals of some dependencies (`wasmtime_wasi`, `gotcha`, `tracing::span`) show warnings and errors only, unless the filter names them, as `info,wasmtime_wasi=trace` does. Lines are coloured only when the output is a terminal; `RUST_LOG_STYLE=always` or `never` overrides that. |

When the ledger cannot be loaded at startup, for example because of a syntax error, or the port is already in use, `zhang serve` prints the reason on stderr and exits with code 1, so systemd, Docker and hosting platforms see a failed start. Problems in the books themselves, such as an unbalanced transaction, do not stop the server: they are listed in the web UI.

## `zhang plugin`

Manage SHA-256 pinned remote HTTPS plugins and their local disk cache across local (`fs`) and remote (`s3`, `web-dav`, `github`) ledgers:

```shell
# Download, verify, warm the local cache, and print a ready-to-paste directive snippet
zhang plugin install <HTTPS-URL> [--sha256 <HEX>] [--checksums <HTTPS-URL>]

# Download, verify, warm the cache, and upgrade a unique matching directive in place (across `include`d files) or append to the entry file
zhang plugin install <HTTPS-URL> <PATH> [-e <FILE>] [--source <SOURCE>] [--sha256 <HEX>] [--checksums <HTTPS-URL>]

# Pre-warm, verify offline, or force-repair cached remote plugins declared across a ledger (including `include`d files)
zhang plugin fetch [PATH] [-e <FILE>] [--source <SOURCE>] [--offline | --force]
```

| Option | Environment variable | Default | Description |
| --- | --- | --- | --- |
| `<PATH>` | | optional | Ledger directory (ignored by `s3`, `web-dav` and `github`, which use their own root settings; pass `.` to edit a remote ledger with `install`). Omitting `<PATH>` on `install` prints the directive snippet to stdout without editing any ledger. |
| `-e`, `--endpoint <FILE>` | | `main.zhang` | Entry ledger file relative to `<PATH>`. |
| `--source <SOURCE>` | `ZHANG_DATA_SOURCE` | `fs` | Data source backend: `fs`, `s3`, `web-dav`, or `github`. Uses the same `ZHANG_S3_*`, `ZHANG_WEBDAV_*`, and `ZHANG_GITHUB_*` variables as `zhang serve`. |
| `--sha256 <HEX>` | | none | Expected 64-character hex SHA-256 digest with an optional `sha256:` prefix (`install` only); fails without writing cache or editing the ledger on mismatch. |
| `--checksums <HTTPS-URL>` | | none | HTTPS URL of a `SHA256SUMS` file (`install` only), fetched through the same SSRF and `ZHANG_PLUGIN_REMOTE_HOSTS` checks and matched by plugin filename. |
| `--offline` | | off | (`fetch` only) Do not download remote plugins (remote storage backends still read ledger files), and exit non-zero if any declared remote plugin is missing or corrupted in cache. |
| `--force` | | off | (`fetch` only) Re-download all declared remote plugins, verify each against its pinned `sha256`, and atomically overwrite the local cache (use to repair a corrupted entry). |

Both subcommands honor `ZHANG_PLUGIN_CACHE_DIR` and `ZHANG_PLUGIN_REMOTE_HOSTS`.

## Other commands

- `zhang lsp` runs the built-in Language Server Protocol server over stdio for Visual Studio Code, Neovim, Helix, and Zed, see [LSP and Editors](/guides/lsp-and-editors/) and [`zhang lsp` in the CLI Reference](/reference/cli/#zhang-lsp).
- `zhang update` replaces the binary with the latest release for your platform, see [Upgrading](/deployment/upgrading/#release-binaries).
- For every subcommand, flag, precedence rule, and environment variable in one place, see the [CLI Reference](/reference/cli/).
- There is no separate command to check a ledger: start `zhang serve` and look at the error list in the web UI (or open the ledger in an editor connected to `zhang lsp`).

## Next steps

- [Your First Ledger](/getting-started/first-ledger/) writes a small ledger and tours the web UI.
- [Coming from Beancount](/getting-started/from-beancount/) explains how to serve an existing beancount ledger.
- [Authentication](/deployment/authentication/) protects an instance that others can reach.
- [Production Deployment](/deployment/production/) covers Docker Compose, systemd, HTTPS reverse proxies (Nginx, Caddy, Traefik), health checks, and backups.
