---
title: 生产部署指南
description: 使用 Docker Compose 或 Linux systemd 在 Nginx、Caddy、Traefik 反向代理后部署张记账，涵盖 SSE 实时流、健康检查、备份回滚与安全检查清单。
---

本指南面向长期稳定运行的服务器部署场景：锁定发布版本、避免凭据暴露在命令行、在 TLS 反向代理后正确配置 Server-Sent Events（SSE）实时重载通道、在开启身份认证时选择正确的健康检查端点，以及建立可靠的备份与安全加固策略。

初次安装与 `zhang serve` 全部命令行参数请先参阅[安装](/zh-cn/getting-started/installation/)与[命令行参考](/zh-cn/reference/cli/)。

## Docker Compose

官方镜像 [`kilerd/zhang`](https://hub.docker.com/r/kilerd/zhang/tags) 同时提供 `linux/amd64` 与 `linux/arm64` 多架构构建。生产环境建议锁定具体版本标签（例如 `kilerd/zhang:0.3.4`）而非 `latest`，确保升级完全可控。

先在 `compose.yaml` 同级目录创建 `.env` 文件并收紧权限（`chmod 600 .env`），避免密钥进入版本库或 Shell 历史记录。若值中包含 `$`（或空格加 `#`），务必用单引号包裹——Docker Compose 会对不加引号和双引号的 `.env` 值执行变量替换，可能导致密码被静默改写，甚至在 `$` 开头的密码下展开为空密码：

```dotenv
# .env（chmod 600 .env）
ZHANG_AUTH='admin:replace-with-a-strong-password'
# 可选：启用 WebAuthn 通行密钥（可单独使用或与密码并存）
# ZHANG_PASSKEY='replace-with-a-long-random-registration-secret'
# 使用 openssl rand -hex 32 生成一次并持久化保存
ZHANG_SESSION_SECRET=replace-with-64-hex-chars
TZ=Asia/Shanghai
ZHANG_LOG=info
```

编写 `compose.yaml`：

```yaml
services:
  zhang:
    image: kilerd/zhang:0.3.4
    container_name: zhang
    restart: unless-stopped
    # 仅绑定宿主机回环地址，所有外部流量统一经由反向代理进入
    ports:
      - "127.0.0.1:8000:8000"
    # 镜像 ENTRYPOINT 已是 ["./zhang", "serve", "/data", "--port", "8000"]
    # 在此追加额外参数（Beancount 账本可加上 "--endpoint", "main.bean"）
    command: ["--no-report"]
    env_file:
      - .env
    volumes:
      - ./ledger:/data
      # 插件编译代码与远程插件缓存的独立命名卷
      # 切勿放在 /data 内部，张记账会拒绝与账本目录重叠的缓存路径
      - zhang-cache:/root/.cache/zhang
    # 张记账最多等待 5 秒排空在途请求 + 2 秒结束阻塞任务（合计 7 秒）
    stop_grace_period: 15s

volumes:
  zhang-cache:
```

启动服务：

```shell
docker compose up -d
```

容器部署需要特别注意以下几点：

- **切勿在容器内配置 `curl` 或 `wget` 健康检查**：`kilerd/zhang` 基于 `gcr.io/distroless/cc-debian12` 构建，镜像内**不含** Shell、`curl` 或 `wget`。如果在 Compose 中写容器内 `curl`/`wget` 的 `healthcheck`，探针必然一直失败；请改为从宿主机、反向代理或外部监控系统探测（见[健康检查](#健康检查)）。
- **优雅停机**：`zhang serve` 作为 PID 1 直接捕获 `SIGTERM` 与 `SIGINT`——收到首次信号后会停止接收新连接、立即关闭活跃 SSE 流、等待最多 5 秒让在途 HTTP 请求完成（避免写盘中断），再等待最多 2 秒让后台阻塞任务（重载、查询或插件调用）退出；收到第二次信号时立即退出（`SIGTERM` 退出码 `143`）。
- **插件缓存卷**：容器默认以 `root` 运行（`HOME=/root`），Wasmtime 编译产物（`zhang-wasmtime-cache`）与远程插件缓存（`remote/`）默认保存在 `/root/.cache/zhang`。挂载独立命名卷（`zhang-cache`）既能避免重建容器后重复编译插件，又天然满足张记账的缓存安全校验（目录属主必须为运行用户，且组和其他用户不可写，即无 `0o022` 写权限；`0700` 是张记账自动创建该目录时的默认权限）。
- **宿主机文件属主**：由于镜像以 `root` 运行，容器在 `/data` 中新创建的文件与目录（如 `data/YYYY/MM.zhang`、`attachments/` 与 `.zhang/passkeys.json`）在宿主机上归属 `root`。详见[本地文件系统 — 文件权限](/zh-cn/deployment/data-sources/local/#文件权限)。

## Linux systemd 服务

如果在 Linux 主机上直接运行[预编译二进制文件](/zh-cn/getting-started/installation/#预编译二进制文件)，建议创建独立的非 root 系统用户，并通过 `EnvironmentFile` 保管敏感环境变量，避免密码与密钥出现在 `ps` 进程列表或 unit 文件中。

1. 创建系统用户与目录：

```shell
sudo useradd --system --home-dir /var/lib/zhang --shell /usr/sbin/nologin zhang
sudo install -d -o zhang -g zhang -m 0750 /var/lib/zhang /var/lib/zhang/ledger
sudo install -d -o zhang -g zhang -m 0700 /var/cache/zhang
sudo install -d -o root -g zhang -m 0750 /etc/zhang
```

2. 创建仅允许 `root` 和 `zhang` 组读取的环境配置文件 `/etc/zhang/zhang.env`：

```shell
sudo install -o root -g zhang -m 0640 /dev/null /etc/zhang/zhang.env
```

```dotenv
# /etc/zhang/zhang.env
ZHANG_AUTH=admin:replace-with-a-strong-password
# ZHANG_PASSKEY=replace-with-a-long-random-registration-secret
ZHANG_SESSION_SECRET=replace-with-64-hex-chars
ZHANG_PLUGIN_CACHE_DIR=/var/cache/zhang
TZ=Asia/Shanghai
ZHANG_LOG=info
```

3. 创建 `/etc/systemd/system/zhang.service`：

```ini
[Unit]
Description=Zhang Accounting Server
After=network-online.target
Wants=network-online.target

[Service]
Type=simple
User=zhang
Group=zhang
# 将工作目录设在账本目录之外，使远程数据源的 .cache/documents/ 不混入账本目录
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

4. 重新加载 systemd、启用服务并查看日志：

```shell
sudo systemctl daemon-reload
sudo systemctl enable --now zhang
sudo systemctl status zhang
journalctl -u zhang -f
```

:::note
`zhang serve` 将所有日志输出到 `stderr`，由 `systemd` 自动接入 journald。若启动时账本无法加载（例如语法错误或 `ZHANG_PLUGIN_*` 变量配置非法），`zhang` 会将原因输出到 `stderr` 并以退出码 `1` 退出，触发 `Restart=on-failure` 并在 `journalctl -u zhang` 中留下完整记录。
:::

## 反向代理与 HTTPS

生产环境应通过终止 TLS 的反向代理对外提供服务，不要直接向公网暴露 `8000` 端口。HTTPS 同时也是浏览器保存 `Secure` 会话 Cookie 以及启用 WebAuthn [通行密钥](/zh-cn/deployment/authentication/#域名与反向代理)的必要前提。

### 服务端实际读取的转发头

`zhang-server` 读取以下三个转发请求头，且始终取最右侧一项（即紧邻张记账的反向代理追加的值）：

| 请求头 | 回退来源 | 用途 |
| --- | --- | --- |
| `X-Forwarded-Proto` | `http` | 值为 `https` 时为 `zhang_session` Cookie 添加 `Secure` 属性，并作为 WebAuthn 通行密钥 Origin 的协议部分。 |
| `X-Forwarded-Host` | `Host` | 决定 WebAuthn 通行密钥 Origin 的主机（及端口）以及默认 Relying Party ID。 |
| `X-Forwarded-For` | TCP 对端 IP | 用于登录失败限流（单个 IPv4 或 IPv6 `/64` 15 分钟内 5 次，全局 50 次）。 |

若前端经过多层代理（例如 CDN + Nginx），请显式配置 `ZHANG_PASSKEY_ORIGIN` 与 `ZHANG_PASSKEY_RP_ID`。详见[身份认证 — 反向代理](/zh-cn/deployment/authentication/#反向代理)。

### SSE 实时流、请求体上限与 OpenAPI 路由

配置反向代理时，请重点关注以下三项：

1. **SSE 实时重载通道（`GET /api/sse`）**：网页界面通过 `/api/sse` 保持长连接，接收 `Reload`、`ReloadFailed` 与 `NewVersionFound` 事件（服务端每 10 秒发送 `: ping` 心跳注释）。若代理开启响应缓冲或 gzip 压缩，事件会被延迟或卡住；读超时过短也会导致连接反复断开。请为 `/api/sse` 关闭缓冲并调大读超时。
2. **上传体积上限**：`zhang-server` 对常规 API 路由（如票据/文档上传）允许最大 **250 MiB** 请求体，对 Router 插件受 `ZHANG_PLUGIN_MAX_BODY`（默认 `4MiB`）约束。请根据实际附件大小调高反向代理的请求体上限（例如 Nginx 默认仅 `1m`）。
3. **未鉴权的 OpenAPI 文档路由**：`GET /openapi.json`、`GET /scalar` 与 `GET /redoc` 位于 `/api/` 之外，不经过张记账认证中间件（见[HTTP API 参考](/zh-cn/reference/http-api/#交互式-api-文档)）。它们仅返回静态接口定义、绝不泄露账本数据；但公网部署可按需在反向代理层屏蔽或仅允许内网访问。

### Nginx

```nginx
server {
    listen 443 ssl;
    # Nginx 1.25.1+ 推荐写法；旧版本请改用 `listen 443 ssl http2;`
    http2 on;
    server_name ledger.example.com;

    ssl_certificate     /etc/letsencrypt/live/ledger.example.com/fullchain.pem;
    ssl_certificate_key /etc/letsencrypt/live/ledger.example.com/privkey.pem;

    # 按附件大小调整（张记账常规接口上限为 250 MiB）
    client_max_body_size 50m;

    # 可选：公网实例屏蔽未鉴权的 OpenAPI 文档入口
    location ~ ^/(openapi\.json|scalar|redoc)$ {
        return 404;
    }

    # SSE 实时流：关闭缓冲与压缩，保持长连接
    location = /api/sse {
        proxy_pass http://127.0.0.1:8000;
        proxy_http_version 1.1;
        proxy_set_header Connection "";
        proxy_set_header Host $host;
        # 使用 $http_host 保留非标准端口（如 :8443），确保通行密钥 origin 一致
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

若 Nginx 监听在非标准端口（如 `:8443`），`$http_host` 会在 `X-Forwarded-Host` 中保留端口号以匹配 WebAuthn 通行密钥 origin；也可以显式设置 `ZHANG_PASSKEY_ORIGIN`。

### Caddy

Caddy 会自动申请与续期 TLS 证书，并默认传递 `Host`、`X-Forwarded-For`、`X-Forwarded-Proto` 与 `X-Forwarded-Host`。为 `/api/sse` 设置 `flush_interval -1` 即可保证事件即时推送；可选的屏蔽规则需写在同级 `handle` 块中，才能在兜底 `handle` 之前生效：

```text
ledger.example.com {
    # 可选：公网实例屏蔽未鉴权的 OpenAPI 文档入口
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

在 Docker 环境下使用 Traefik 时，Traefik 可自动签发证书并设置 `X-Forwarded-Proto`、`X-Forwarded-Host` 与 `X-Forwarded-For`。将容器接入 Traefik 所在的共享外部网络（将下方的 `proxy` 替换为你的 Traefik 实际网络名，并移除宿主机 `ports:` 映射以避免绕过代理），通过标签声明路由即可：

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
      # 可选（Traefik v3）：在公网实例上限制 /openapi.json、/scalar 与 /redoc 仅允许本机访问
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

Traefik 默认对 `text/event-stream` 响应即时刷出数据，不要为 `/api/sse` 挂载响应缓冲或压缩中间件。如果在慢速网络下上传大附件，请适当调高入口（entryPoint）的 `respondingTimeouts.readTimeout`（默认 `60s`，覆盖整个请求体读取时间）；如果自定义了 `serversTransport.forwardingTimeouts`，请确保 `responseHeaderTimeout` 为较慢的账本重载留足余量。

## 健康检查、日志与遥测控制

### 健康检查

请根据是否开启身份认证选择对应的探测路由：

| 部署配置 | 推荐探活端点 | 预期响应与说明 |
| --- | --- | --- |
| 开启认证（`--auth` 或 `--passkey`） | `GET /api/auth/status` | 无需凭据即返回 `200 OK`，确认进程存活与已启用的认证方式。（未认证访问 `GET /api/info` 会返回 `401 Unauthorized`。） |
| 开启认证（带凭据深度检查） | 携带 `Authorization: Basic` 请求 `GET /api/info` | 开启密码登录时返回 `200 OK`，可进一步检查 `reload_failure` 与 `watch_failure`。 |
| 未开启认证（内网环境或公开只读演示） | `GET /api/info` | 直接返回 `200 OK`（[`render.yaml`](/zh-cn/deployment/render-demo/) 采用此路径），返回 `title`、`version`、`format`、`reload_failure` 与 `watch_failure`。 |

宿主机侧探测示例：

```shell
# 免认证存活探测（无论是否开启身份认证均适用）
curl -sf http://127.0.0.1:8000/api/auth/status

# 带凭据状态检查，同时观察 reload_failure 与 watch_failure
curl -sf -u admin:your-password http://127.0.0.1:8000/api/info
```

:::tip[留意空账本与 inotify 上限]
- 如果 `--endpoint` 指向的主文件不存在，张记账仍会以空账本启动并对 `/api/info` 返回 `200`；首次上线后请登录检查账户与交易是否正常载入。
- 在容器密集的 Linux 宿主机上，建议关注 `GET /api/info` 中的 `watch_failure`。当 inotify 配额耗尽时，张记账会降级为每 5 秒轮询并在日志中打印需要调大的 `sysctl` 参数，详见[无法监视文件夹时](/zh-cn/deployment/data-sources/local/#无法监视文件夹时)。
:::

### 日志

张记账采用 `env_logger` 语法将日志输出到 `stderr`：

- `ZHANG_LOG` 优先级高于 `RUST_LOG`；两者均未设置时默认为 `info`（官方 Docker 镜像默认设置 `RUST_LOG=info`）。
- 噪声较多的依赖目标（`wasmtime_wasi`、`gotcha`、`tracing::span`）默认被限制在 `warn` 及以上，除非过滤器显式点名（例如 `ZHANG_LOG=info,zhang_core=debug`）。
- 当 `stderr` 不是交互终端（如 Docker 日志或 systemd journald）时自动关闭 ANSI 颜色；可用 `RUST_LOG_STYLE=never|always` 或 `NO_COLOR=1` 显式覆盖。

详见[命令行参考 — 时区、日志与系统环境](/zh-cn/reference/cli/#时区日志与系统环境)。

### 遥测与版本更新检查

- **匿名版本上报（`--no-report`）**：默认情况下，`zhang serve` 每小时向 `https://zhang-cloud.kilerd.me/client_report` 上报一次版本号与构建日期。传入 `--no-report` 可彻底关闭。
- **新版本检测**：当至少有一个网页界面标签页连接着 `/api/sse` 时，服务端每分钟查询一次 GitHub Releases，发现新版本后推送 `NewVersionFound` 事件。该检查独立于 `--no-report`。

## 备份、升级与回滚

张记账没有专有数据库：纯文本账本文件、上传的附件以及通行密钥公钥就是全部持久状态。

### 本地文件系统账本

- **必须纳入备份**：
  - 全部账本文件（`main.zhang` / `main.bean`、`data/` 及所有被 `include` 引入的文件）。
  - 上传附件目录（`attachments/`）。
  - 若启用了通行密钥登录，包含 `.zhang/passkeys.json`。
- **可排除备份**：
  - `.cache/documents/`（位于服务端工作目录下，用于缓存从远程数据源打开过的文档，见[`.cache` 文件夹](/zh-cn/deployment/data-sources/local/#cache-文件夹)）。
  - 写入中途异常中断残留的原子写入临时文件（`.*.tmp`）。
  - 插件磁盘缓存目录（`ZHANG_PLUGIN_CACHE_DIR` / `/root/.cache/zhang`），重启时会自动重建——但若启用了 `ZHANG_PLUGIN_REMOTE_HOSTS=none`（纯离线仅用缓存模式），恢复备份时远程插件不会自动重新下载；此时需一并备份缓存目录下的 `remote/` 子目录，或在恢复期间临时放开下载主机限制后重跑 `zhang plugin fetch`。
- **推荐做法**：将账本目录托管在私有 Git 仓库中并定时提交推送（在 `.gitignore` 中忽略 `.cache/` 与 `.*.tmp`），或配合 `restic` / `borg` 做加密异地快照。

### 远程数据源

- **[S3 / Cloudflare R2](/zh-cn/deployment/data-sources/s3/)**：开启存储桶对象版本控制与生命周期保留策略，误覆盖或误删时可直接按历史版本恢复。
- **[WebDAV](/zh-cn/deployment/data-sources/webdav/)**：依托 NAS 或 Nextcloud 自身的快照与异地备份机制。
- **[GitHub](/zh-cn/deployment/data-sources/github/)**：网页界面的每次写入都会自动生成一条 Git commit；建议另行镜像备份该私有仓库。

### 升级与回滚

由于张记账不会在升级过程中破坏性地转换账本格式，升级与回滚流程完全对称：

1. 备份账本（含 `.zhang/passkeys.json`）并阅读对应版本的发布说明——详见[升级](/zh-cn/deployment/upgrading/)与[从 0.2 升级到 0.3](/zh-cn/deployment/upgrading-to-0-3/)。
2. 更新锁定的 Docker 镜像版本标签（如 `kilerd/zhang:0.3.4` → 新版本）并执行 `docker compose up -d`，或替换二进制文件后执行 `sudo systemctl restart zhang`。
3. 登录网页界面，在**设置**页面核对版本号，并在**总览**页面检查错误列表。
4. 如需回滚，切回上一版本的镜像标签或二进制文件并重启即可。

## 上线前安全检查清单

- [ ] **全链路 HTTPS**：由反向代理终止 TLS 并配置有效证书，同时转发 `X-Forwarded-Proto: https`，确保 `zhang_session` 带有 `Secure` 标记且通行密钥可用。
- [ ] **已开启身份认证**：已配置 `--auth` / `ZHANG_AUTH` 和/或 `--passkey` / `ZHANG_PASSKEY`，强凭据存放在 `0600`/`0640` 环境文件或密钥管理服务中（不直接硬编码进 `compose.yaml` 或 systemd `ExecStart`）。
- [ ] **会话密钥已持久化**：已将 `ZHANG_SESSION_SECRET` 设为固定的 32 字节随机十六进制值（`openssl rand -hex 32`），保证重启后浏览器与移动端会话不失效。
- [ ] **仅限回环或内网监听**：张记账监听在 `127.0.0.1:8000`（或容器内部网络），未向公网直接暴露 `8000` 端口。
- [ ] **插件最小权限**：无写入需求时保持默认 `--plugins read`（不使用预算与插件时可设 `--plugins off`），仅在明确需要时启用 `--plugins write`；无联网插件需求时不设置 `ZHANG_PLUGIN_ALLOWED_HOSTS`；离线或高安全环境先执行 `zhang plugin fetch` 预热缓存，再以 `ZHANG_PLUGIN_REMOTE_HOSTS=none` 运行。
- [ ] **公网暴露面已复核**：确认是否在反向代理层屏蔽或限流 `/openapi.json`、`/scalar` 与 `/redoc`；若启用了 [`zhang-mcp`](/zh-cn/guides/mcp/) Router 插件，务必开启身份认证、按需显式配置 `allowed_origins`，并仅授予实际需要的最小 `allowed_writes` 写入种类。
- [ ] **备份与恢复演练通过**：自动备份已覆盖全部账本文件、`attachments/` 与 `.zhang/passkeys.json`，并实际验证过可完整恢复。

## 相关页面

- [安装](/zh-cn/getting-started/installation/) — Docker 快速上手、预编译二进制文件与从源码构建。
- [身份认证](/zh-cn/deployment/authentication/) — 密码、通行密钥、会话管理、限流与移动端登录。
- [升级](/zh-cn/deployment/upgrading/) — Docker 与二进制安装的安全升级步骤。
- [HTTP API 参考](/zh-cn/reference/http-api/) — 认证规则、SSE 事件格式与状态码说明。
- [命令行参考](/zh-cn/reference/cli/) — 全部子命令参数、优先级规则与环境变量速查。
