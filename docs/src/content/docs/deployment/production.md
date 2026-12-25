---
title: Production Deployment
description: Run Zhang Accounting in production with Docker Compose or Linux systemd behind Nginx, Caddy, or Traefik, including SSE streaming, health checks, backups, and security hardening.
---

This guide covers running Zhang Accounting on a server for daily use: pinning releases, keeping credentials out of command lines, placing Zhang behind a TLS reverse proxy without breaking live reloads over Server-Sent Events (SSE), probing health accurately when authentication is enabled, and backing up your ledger.

For initial installation options and every `zhang serve` flag, see [Installation](/getting-started/installation/) and the [CLI Reference](/reference/cli/).

## Docker Compose

The official image [`kilerd/zhang`](https://hub.docker.com/r/kilerd/zhang/tags) publishes multi-architecture manifests for `linux/amd64` and `linux/arm64`. In production, pin a version tag such as `kilerd/zhang:0.3.4` rather than `latest` so upgrades happen only when you choose.

Create a `.env` file beside `compose.yaml` with restricted permissions (`chmod 600 .env`) to keep secrets out of version control and shell history. Wrap values containing `$` (or a space followed by `#`) in single quotes—Docker Compose performs variable interpolation on unquoted and double-quoted `.env` values, which can silently alter a password or expand a `$`-prefixed password to an empty string:

```dotenv
# .env (chmod 600 .env)
ZHANG_AUTH='admin:replace-with-a-strong-password'
# Optional: enable WebAuthn passkeys alongside or instead of a password
# ZHANG_PASSKEY='replace-with-a-long-random-registration-secret'
# Generate once with: openssl rand -hex 32
ZHANG_SESSION_SECRET=replace-with-64-hex-chars
TZ=UTC
ZHANG_LOG=info
```

Then define `compose.yaml`:

```yaml
services:
  zhang:
    image: kilerd/zhang:0.3.4
    container_name: zhang
    restart: unless-stopped
    # Bind loopback only so all external traffic enters through your reverse proxy
    ports:
      - "127.0.0.1:8000:8000"
    # Image ENTRYPOINT is already ["./zhang", "serve", "/data", "--port", "8000"]
    # Append extra flags here (add "--endpoint", "main.bean" for Beancount ledgers)
    command: ["--no-report"]
    env_file:
      - .env
    volumes:
      - ./ledger:/data
      # Dedicated volume for compiled plugin code and cached remote plugins.
      # Never place this inside /data; Zhang refuses overlapping paths.
      - zhang-cache:/root/.cache/zhang
    # Zhang drains in-flight requests for up to 5s + 2s blocking-task exit grace (7s total)
    stop_grace_period: 15s

volumes:
  zhang-cache:
```

Start the service:

```shell
docker compose up -d
```

Key container details to know:

- **No container-internal `curl` or `wget` health check**: `kilerd/zhang` is built on `gcr.io/distroless/cc-debian12`, which contains no shell, `curl`, or `wget`. Do **not** configure a Compose `healthcheck` running `curl` or `wget` inside the container—it will always fail. Probe Zhang from the host, reverse proxy, or an external monitor instead (see [Health checks](#health-checks)).
- **Graceful shutdown**: `zhang serve` handles `SIGTERM` and `SIGINT` directly as PID 1—it stops accepting new connections, closes active SSE streams immediately, waits up to 5 seconds for in-flight HTTP requests to finish, and waits up to 2 seconds for background work (reloads, queries, or plugin calls) to exit. Sending a second signal exits immediately (`143` for `SIGTERM`).
- **Plugin cache volume**: the container runs as `root` with `HOME=/root`, so Wasmtime compiled plugin code (`zhang-wasmtime-cache`) and downloaded remote plugins (`remote/`) live under `/root/.cache/zhang`. Mounting a dedicated named volume (`zhang-cache`) keeps startups fast across container recreations while satisfying Zhang's cache security check (the directory must be owned by the running user and not writable by group or others—no `0o022` write bits; `0700` is the default mode Zhang uses when creating it).
- **File ownership on the host**: because the image runs as `root`, files and folders created inside `/data` (such as `data/YYYY/MM.zhang`, `attachments/`, and `.zhang/passkeys.json`) belong to `root` on the host. See [Local File System — File permissions](/deployment/data-sources/local/#file-permissions).

## Linux systemd service

When running the Linux [release binary](/getting-started/installation/#release-binaries) directly on a host, run `zhang` under a dedicated unprivileged system user and keep secrets in an `EnvironmentFile` so credentials never appear in `ps` output or unit definitions.

1. Create the system user and directories:

```shell
sudo useradd --system --home-dir /var/lib/zhang --shell /usr/sbin/nologin zhang
sudo install -d -o zhang -g zhang -m 0750 /var/lib/zhang /var/lib/zhang/ledger
sudo install -d -o zhang -g zhang -m 0700 /var/cache/zhang
sudo install -d -o root -g zhang -m 0750 /etc/zhang
```

2. Create `/etc/zhang/zhang.env` readable only by `root` and the `zhang` group:

```shell
sudo install -o root -g zhang -m 0640 /dev/null /etc/zhang/zhang.env
```

```dotenv
# /etc/zhang/zhang.env
ZHANG_AUTH=admin:replace-with-a-strong-password
# ZHANG_PASSKEY=replace-with-a-long-random-registration-secret
ZHANG_SESSION_SECRET=replace-with-64-hex-chars
ZHANG_PLUGIN_CACHE_DIR=/var/cache/zhang
TZ=UTC
ZHANG_LOG=info
```

3. Create `/etc/systemd/system/zhang.service`:

```ini
[Unit]
Description=Zhang Accounting Server
After=network-online.target
Wants=network-online.target

[Service]
Type=simple
User=zhang
Group=zhang
# Working directory sits outside the ledger folder so any remote-source
# .cache/documents/ folder stays separate from your ledger files
WorkingDirectory=/var/lib/zhang
EnvironmentFile=/etc/zhang/zhang.env
ExecStart=/usr/local/bin/zhang serve /var/lib/zhang/ledger --addr 127.0.0.1 --port 8000 --no-report
Restart=on-failure
RestartSec=5s
KillSignal=SIGTERM
TimeoutStopSec=15s

NoNewPrivileges=true
PrivateTmp=true
ProtectSystem=strict
ProtectHome=true
ReadWritePaths=/var/lib/zhang /var/cache/zhang

[Install]
WantedBy=multi-user.target
```

4. Reload systemd, enable the service, and check logs:

```shell
sudo systemctl daemon-reload
sudo systemctl enable --now zhang
sudo systemctl status zhang
journalctl -u zhang -f
```

:::note
`zhang serve` writes all logs to `stderr`, which `systemd` captures in journald automatically. If the ledger cannot be loaded at startup (for example a syntax error or invalid `ZHANG_PLUGIN_*` setting), `zhang` prints the reason to `stderr` and exits with status `1`, which triggers `Restart=on-failure` and records the error in `journalctl -u zhang`.
:::

## Reverse proxy and HTTPS

Put Zhang behind a TLS-terminating reverse proxy rather than exposing port `8000` directly to the internet. HTTPS is required for `Secure` session cookies and for browser WebAuthn [passkeys](/deployment/authentication/#domain-name-and-reverse-proxies).

### Headers Zhang reads

`zhang-server` reads three forwarded headers—always taking the **rightmost** entry appended by the proxy directly in front of it:

| Header | Fallback | Used for |
| --- | --- | --- |
| `X-Forwarded-Proto` | `http` | Sets the `Secure` attribute on the `zhang_session` cookie when `https`, and determines the scheme of the WebAuthn passkey origin. |
| `X-Forwarded-Host` | `Host` | Determines the host (and port, if any) of the WebAuthn passkey origin and default Relying Party ID. |
| `X-Forwarded-For` | TCP peer IP | Identifies clients for the sign-in failure rate limiter (5 failures per 15 minutes per IPv4 or IPv6 `/64`, 50 globally). |

Behind multiple proxy hops (for example a CDN in front of Nginx), set `ZHANG_PASSKEY_ORIGIN` and `ZHANG_PASSKEY_RP_ID` explicitly. See [Authentication — Reverse proxies](/deployment/authentication/#reverse-proxies).

### SSE streaming, body limits, and OpenAPI routes

Three reverse-proxy details matter specifically for Zhang:

1. **SSE live reloads (`GET /api/sse`)**: the web UI keeps a Server-Sent Events stream open at `/api/sse` to receive `Reload`, `ReloadFailed`, and `NewVersionFound` events (the server sends `: ping` heartbeats every 10 seconds). Response buffering or gzip compression delays or stalls events, and short read timeouts drop the stream. Configure `/api/sse` with buffering disabled and a long read timeout.
2. **Upload size limit**: `zhang-server` accepts request bodies up to **250 MiB** on standard API routes (such as receipt/document uploads) and `ZHANG_PLUGIN_MAX_BODY` (default `4MiB`) on router plugins. Raise your proxy's body size limit (for example Nginx's default `1m`) to match the largest attachment you plan to upload.
3. **Unauthenticated OpenAPI documentation routes**: `GET /openapi.json`, `GET /scalar`, and `GET /redoc` live outside `/api/` and are not gated by Zhang's authentication middleware (see [HTTP API](/reference/http-api/#interactive-api-documentation)). They expose only the static API schema and never return ledger data, but on public deployments you can optionally block them or restrict them to private networks at the reverse proxy.

### Nginx

```nginx
server {
    listen 443 ssl;
    # Nginx 1.25.1+; on older versions use `listen 443 ssl http2;` instead
    http2 on;
    server_name ledger.example.com;

    ssl_certificate     /etc/letsencrypt/live/ledger.example.com/fullchain.pem;
    ssl_certificate_key /etc/letsencrypt/live/ledger.example.com/privkey.pem;

    # Match your expected receipt/attachment size (Zhang accepts up to 250 MiB)
    client_max_body_size 50m;

    # Optional: block unauthenticated OpenAPI schema UIs on public instances
    location ~ ^/(openapi\.json|scalar|redoc)$ {
        return 404;
    }

    # SSE stream: disable buffering and compression, keep the connection open
    location = /api/sse {
        proxy_pass http://127.0.0.1:8000;
        proxy_http_version 1.1;
        proxy_set_header Connection "";
        proxy_set_header Host $host;
        # $http_host preserves non-standard ports (e.g. :8443) for passkey origins
        proxy_set_header X-Forwarded-Host $http_host;
        proxy_set_header X-Forwarded-Proto $scheme;
        proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;

        proxy_buffering off;
        proxy_cache off;
        gzip off;
        proxy_read_timeout 3600s;
    }

    location / {
        proxy_pass http://127.0.0.1:8000;
        proxy_http_version 1.1;
        proxy_set_header Host $host;
        proxy_set_header X-Forwarded-Host $http_host;
        proxy_set_header X-Forwarded-Proto $scheme;
        proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
    }
}
```

If you serve Nginx on a non-standard port (such as `:8443`), `$http_host` forwards that port in `X-Forwarded-Host` so WebAuthn passkey origins match; you can also set `ZHANG_PASSKEY_ORIGIN` explicitly.

### Caddy

Caddy provisions TLS certificates automatically and forwards `Host`, `X-Forwarded-For`, `X-Forwarded-Proto`, and `X-Forwarded-Host` by default. Set `flush_interval -1` on `/api/sse` so events stream immediately, and wrap optional blocks in a sibling `handle` so Caddy evaluates them ahead of the fallback `handle`:

```text
ledger.example.com {
    # Optional: block unauthenticated OpenAPI schema UIs on public instances
    @openapi path /openapi.json /scalar /redoc
    handle @openapi {
        respond 404
    }

    handle /api/sse {
        reverse_proxy 127.0.0.1:8000 {
            flush_interval -1
        }
    }

    handle {
        reverse_proxy 127.0.0.1:8000
    }
}
```

### Traefik

With Traefik (Docker provider), Traefik handles automatic TLS and sets `X-Forwarded-Proto`, `X-Forwarded-Host`, and `X-Forwarded-For`. Attach the container to Traefik's shared external network (replacing `proxy` below with your Traefik network name, and removing the host `ports:` mapping so Zhang is not exposed directly) and add router labels:

```yaml
services:
  zhang:
    image: kilerd/zhang:0.3.4
    restart: unless-stopped
    command: ["--no-report"]
    env_file:
      - .env
    volumes:
      - ./ledger:/data
      - zhang-cache:/root/.cache/zhang
    stop_grace_period: 15s
    networks:
      - proxy
    labels:
      - "traefik.enable=true"
      - "traefik.http.routers.zhang.rule=Host(`ledger.example.com`)"
      - "traefik.http.routers.zhang.entrypoints=websecure"
      - "traefik.http.routers.zhang.tls.certresolver=letsencrypt"
      - "traefik.http.services.zhang.loadbalancer.server.port=8000"
      # Optional (Traefik v3): restrict /openapi.json, /scalar, and /redoc on public instances
      - "traefik.http.routers.zhang-block-docs.rule=Host(`ledger.example.com`) && (Path(`/openapi.json`) || Path(`/scalar`) || Path(`/redoc`))"
      - "traefik.http.routers.zhang-block-docs.entrypoints=websecure"
      - "traefik.http.routers.zhang-block-docs.tls.certresolver=letsencrypt"
      - "traefik.http.routers.zhang-block-docs.middlewares=zhang-deny-docs"
      - "traefik.http.middlewares.zhang-deny-docs.ipallowlist.sourcerange=127.0.0.1/32"

networks:
  proxy:
    external: true

volumes:
  zhang-cache:
```

Traefik streams `text/event-stream` responses immediately by default; avoid attaching response-buffering or compression middleware to `/api/sse`. If you upload large attachments over slow connections, raise your entryPoint's `respondingTimeouts.readTimeout` (default `60s`, which covers reading the entire request body); if you customize `serversTransport.forwardingTimeouts`, ensure `responseHeaderTimeout` leaves enough room for slow ledger reloads.

## Health checks, logging, and telemetry

### Health checks

Choose the probe endpoint according to whether authentication is enabled:

| Instance configuration | Recommended liveness probe | Expected status & details |
| --- | --- | --- |
| Authentication enabled (`--auth` or `--passkey`) | `GET /api/auth/status` | `200 OK` without credentials; confirms the server is up and reports active auth methods. (`GET /api/info` returns `401 Unauthorized` without credentials.) |
| Authentication enabled (authenticated deep check) | `GET /api/info` with `Authorization: Basic` | `200 OK` when password login is enabled; also exposes `reload_failure` and `watch_failure`. |
| Authentication disabled (private LAN or public read-only demo) | `GET /api/info` | `200 OK` directly (used by [`render.yaml`](/deployment/render-demo/)); exposes `title`, `version`, `format`, `reload_failure`, and `watch_failure`. |

Example host-side probe:

```shell
# Unauthenticated liveness check (works with or without auth enabled)
curl -sf http://127.0.0.1:8000/api/auth/status

# Authenticated status check including reload_failure and watch_failure
curl -sf -u admin:your-password http://127.0.0.1:8000/api/info
```

:::tip[Watch for empty ledgers and inotify limits]
- A missing `--endpoint` file still starts an empty ledger and returns `200` on `/api/info`; verify your accounts appear after the first deploy.
- On busy Linux hosts or Docker nodes, watch `watch_failure` in `GET /api/info`. If inotify limits are exhausted, Zhang falls back to 5-second polling and logs the exact `sysctl` settings to raise—see [When the folder cannot be watched](/deployment/data-sources/local/#when-the-folder-cannot-be-watched).
:::

### Logging

Zhang writes logs to `stderr` using `env_logger` syntax:

- `ZHANG_LOG` overrides `RUST_LOG`; when neither is set, the default level is `info` (the official Docker image sets `RUST_LOG=info`).
- Noisy dependency targets (`wasmtime_wasi`, `gotcha`, `tracing::span`) are automatically capped at `warn` unless you name them explicitly (for example `ZHANG_LOG=info,zhang_core=debug`).
- ANSI color output is disabled automatically when `stderr` is not a terminal (such as Docker logs or systemd journald). Override with `RUST_LOG_STYLE=never|always` or `NO_COLOR=1`.

See [CLI Reference — Timezone, logging, and system variables](/reference/cli/#timezone-logging-and-system-variables).

### Telemetry and update checks

- **Anonymous usage report (`--no-report`)**: by default, `zhang serve` sends its version and build date once an hour to `https://zhang-cloud.kilerd.me/client_report`. Pass `--no-report` to disable it completely.
- **Release update check**: while at least one web UI browser tab is connected to `/api/sse`, the server checks GitHub Releases once a minute and broadcasts `NewVersionFound` when a newer tag is published. This check is independent of `--no-report`.

## Backups, upgrades, and rollbacks

Zhang stores no proprietary database: your plain-text ledger files, uploaded attachments, and passkey public keys are the entire state.

### Local file system ledgers

- **Include in backups**:
  - All ledger files (`main.zhang` / `main.bean`, `data/`, and any `include`d files).
  - Uploaded documents (`attachments/`).
  - Registered passkeys (`.zhang/passkeys.json`) if you use passkey login.
- **Exclude from backups**:
  - `.cache/documents/` (created under the server's working directory to cache documents fetched from remote data sources; see [The `.cache` folder](/deployment/data-sources/local/#the-cache-folder)).
  - Stray atomic-write temporary files (`.*.tmp`) if a crash interrupted a write.
  - The plugin disk cache directory (`ZHANG_PLUGIN_CACHE_DIR` / `/root/.cache/zhang`), which Zhang rebuilds automatically—except when running with `ZHANG_PLUGIN_REMOTE_HOSTS=none` (offline cache-only mode), where pinned remote plugins will not be re-downloaded on restore; in that setup, either back up the cache's `remote/` subdirectory as well or temporarily allow download hosts during recovery and re-run `zhang plugin fetch`.
- **Recommended patterns**: commit the ledger directory to a private Git repository on a schedule (with `.cache/` and `.*.tmp` in `.gitignore`), or run encrypted snapshots (such as `restic` or `borg`) to off-site storage.

### Remote data sources

- **[S3 / Cloudflare R2](/deployment/data-sources/s3/)**: enable bucket versioning and retention/lifecycle rules so accidental overwrites or deletions can be restored directly from object versions.
- **[WebDAV](/deployment/data-sources/webdav/)**: rely on your NAS or Nextcloud server's snapshot and off-site backup schedule.
- **[GitHub](/deployment/data-sources/github/)**: every write through the web UI creates a Git commit automatically; mirror the private repository to an independent backup location.

### Upgrades and rollbacks

Because Zhang does not run destructive schema migrations on your ledger files, upgrading and rolling back are symmetrical:

1. Back up the ledger (and `.zhang/passkeys.json`) and review the release notes—see [Upgrading](/deployment/upgrading/) and [Upgrading from 0.2 to 0.3](/deployment/upgrading-to-0-3/).
2. Update the pinned Docker image tag (for example `kilerd/zhang:0.3.4` → new version) and run `docker compose up -d`, or replace the binary and run `sudo systemctl restart zhang`.
3. Verify the version in **Settings** and inspect the error list on **Overview**.
4. To roll back, restore the previous pinned image tag or release binary and restart.

## Pre-launch security checklist

- [ ] **TLS everywhere**: HTTPS terminated by your reverse proxy with a valid certificate and `X-Forwarded-Proto: https` forwarded so `zhang_session` is marked `Secure` and passkeys work.
- [ ] **Authentication enabled**: `--auth` / `ZHANG_AUTH` and/or `--passkey` / `ZHANG_PASSKEY` configured with strong, unique secrets stored in a `0600`/`0640` environment file or secrets manager (not inline in `compose.yaml` or systemd `ExecStart`).
- [ ] **Persistent session secret**: `ZHANG_SESSION_SECRET` set to a fixed 32-byte random hex value (`openssl rand -hex 32`) so browser and mobile app sessions survive restarts.
- [ ] **Loopback or private binding**: Zhang listens on `127.0.0.1:8000` (or an internal container network) rather than exposing port `8000` directly to the internet.
- [ ] **Least-privilege plugin policy**: leave `--plugins read` (the default) or `--plugins off` (if you do not use budgets or plugins); enable `--plugins write` only when required. Keep `ZHANG_PLUGIN_ALLOWED_HOSTS` unset unless a plugin specifically needs outbound HTTP, and set `ZHANG_PLUGIN_REMOTE_HOSTS=none` after pre-warming with `zhang plugin fetch` for offline or locked-down hosts.
- [ ] **Public route exposure reviewed**: decide whether to restrict `/openapi.json`, `/scalar`, and `/redoc` at the reverse proxy. If you enable the [`zhang-mcp`](/guides/mcp/) router plugin, require authentication, configure `allowed_origins` explicitly for browser clients, and grant only the minimal `allowed_writes` kinds you actually need.
- [ ] **Backups and restore tested**: automated backups cover all ledger files, `attachments/`, and `.zhang/passkeys.json`, and you have verified restoring from them.

## Related

- [Installation](/getting-started/installation/) — Docker quick start, release binaries, and building from source.
- [Authentication](/deployment/authentication/) — passwords, passkeys, sessions, rate limiting, and mobile app sign-in.
- [Upgrading](/deployment/upgrading/) — upgrading Docker and binary installations safely.
- [HTTP API](/reference/http-api/) — authentication rules, SSE event format, and status codes.
- [CLI Reference](/reference/cli/) — complete list of flags, precedence rules, and environment variables.
