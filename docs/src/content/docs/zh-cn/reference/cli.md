---
title: 命令行参考
description: zhang 全部子命令（serve、update、plugin、lsp）、命令行参数、优先级规则与环境变量的完整参考。
---

张记账分发为单个可执行程序 `zhang`。本页系统整理了全部子命令、命令行参数、默认值、优先级规则与环境变量。安装步骤与 Docker 配置请见[安装](/zh-cn/getting-started/installation/)。

## 基本用法与全局参数

```shell
zhang [OPTIONS] <COMMAND>
```

| 参数 | 说明 |
| --- | --- |
| `-h`, `--help` | 打印帮助信息（适用于顶层命令与每个子命令）。 |
| `-V`, `--version` | 打印张记账的发布版本号。 |

### 子命令一览

| 子命令 | 用途 |
| --- | --- |
| [`zhang serve`](#zhang-serve) | 加载账本并启动网页界面与 HTTP API 服务。 |
| [`zhang update`](#zhang-update) | 原地自更新至 GitHub 最新正式发布版。 |
| [`zhang plugin`](#zhang-plugin) | 安装、升级与预拉取锁 SHA-256 的远程 HTTPS 插件。 |
| [`zhang lsp`](#zhang-lsp) | 通过 stdio 启动 Language Server Protocol 语言服务器。 |

## 优先级与校验规则

- **命令行参数优先于环境变量**：`--auth` 优先于 `ZHANG_AUTH`，`--passkey` 优先于 `ZHANG_PASSKEY`，`--plugins` 优先于 `ZHANG_PLUGINS`，`--source` 优先于 `ZHANG_DATA_SOURCE`。
- **日志过滤器**：`ZHANG_LOG` 优先于 `RUST_LOG`；两者均未设置（或为空/仅空白字符）时默认为 `info`，且部分冗长依赖目标（`wasmtime_wasi`、`gotcha`、`tracing::span`）默认上限压至 `warn`（除非过滤器中显式点名）。
- **时区**：账本中的 `option "timezone"` 优先于 `TZ` 环境变量，其次使用系统时区，最后回退到 `UTC`。
- **插件缓存目录**：`ZHANG_PLUGIN_CACHE_DIR` 优先于 `$XDG_CACHE_HOME/zhang`，其次是 `$HOME/.cache/zhang`。将 `ZHANG_PLUGIN_CACHE_DIR=""` 设为空字符串可显式关闭磁盘缓存。
- **参数校验行为**：
  - 无效的 `ZHANG_PLUGINS` 或 `ZHANG_PLUGIN_*` 值会让 `zhang serve` 立刻以退出码 `1` 报错并指出变量名，避免安全与资源上限被悄悄忽略。
  - 不含 `:` 的 `--auth` / `ZHANG_AUTH` 会被忽略；空的 `ZHANG_PASSKEY` 会被忽略；无法识别的 `ZHANG_DATA_SOURCE` 会回退为 `fs`。
  - 无效的 `TZ` 或 `ZHANG_QUERY_MAX_RESULT_VALUES` 会输出警告并回退默认值；不可用或被拒绝的 `ZHANG_PLUGIN_CACHE_DIR` 在 `zhang serve` 下会输出警告并关闭磁盘缓存照常运行，但 `zhang plugin install` 与需要下载的 `zhang plugin fetch` 在缓存关闭或不可写时会报错退出。

---

## `zhang serve`

加载账本，并在同一端口上提供网页界面与 HTTP API。

```shell
zhang serve [OPTIONS] <PATH>
```

| 参数 | 环境变量 | 默认值 | 说明 |
| --- | --- | --- | --- |
| `<PATH>` | | 必填 | 账本目录。`s3`、`web-dav` 和 `github` 数据源会忽略该路径，改用各自环境变量指定的根目录。 |
| `-e`, `--endpoint <FILE>` | | `main.zhang` | 相对于 `<PATH>` 的主账本文件。扩展名决定账本方言：`.zhang`，或 Beancount 的 `.bean` / `.beancount` / `.bc`。其他扩展名会报错退出。 |
| `--addr <ADDRESS>` | | `0.0.0.0` | 监听地址。传入 `127.0.0.1` 仅接受本机连接。 |
| `-p`, `--port <PORT>` | | `8000` | 监听端口。 |
| `--auth <USER:PASSWORD>` | `ZHANG_AUTH` | 无 | 启用密码登录（见[身份认证](/zh-cn/deployment/authentication/)）。 |
| `--passkey <SECRET>` | `ZHANG_PASSKEY` | 无 | 启用通行密钥登录；该值为未登录时注册新通行密钥所需的密钥（见[通行密钥](/zh-cn/deployment/authentication/#通行密钥)）。 |
| `--source <SOURCE>` | `ZHANG_DATA_SOURCE` | `fs` | 数据源后端：`fs`、`s3`、`web-dav` 或 `github`。 |
| `--plugins <off\|read\|write>` | `ZHANG_PLUGINS` | `read` | 服务端插件能力上限：`off` 禁用全部插件，包括 `zhang:budget`（因此[预算](/zh-cn/guides/budgets/)也会关闭）；`read` 只读运行插件；`write` 允许在指令声明了 `allowed_writes` 时写入账本。 |
| `--no-report` | | 关闭 | 关闭每小时一次的匿名统计上报（向 `https://zhang-cloud.kilerd.me/client_report` 发送版本号与构建日期）。 |

### 生命周期与退出码

- **启动失败**（例如主文件语法错误、端口被占用、缺少远端存储必填环境变量或插件策略值无效）会向 `stderr` 打印原因并以退出码 `1` 退出。账本内部的记账业务错误（如交易不平衡）不会阻止启动，而是显示在网页界面的错误列表中。
- **优雅停机**：在 Unix 平台上，`SIGINT`（Ctrl+C）和 `SIGTERM`（Docker、Kubernetes、systemd 发送的停止信号）会停止接收新连接并等待在途请求完成；再次发送信号则会立即退出（`SIGINT` 退出码 `130`，`SIGTERM` 退出码 `143`）。

---

## `zhang update`

从 GitHub Releases 下载适用于当前平台的最新版本，原地替换 `zhang` 可执行文件。

```shell
zhang update [OPTIONS]
```

| 参数 | 默认值 | 说明 |
| --- | --- | --- |
| `-v`, `--verbose` | 关闭 | 显示下载进度与详细更新输出。 |

升级前的备份建议见[升级指南](/zh-cn/deployment/upgrading/#预编译二进制文件)。

---

## `zhang plugin`

管理锁 SHA-256 哈希的远程 HTTPS 插件（`.lua` 或 `.wasm`）及其本地磁盘缓存，同时支持本地（`fs`）与远端（`s3`、`web-dav`、`github`）账本存储。两个子命令均遵守 `ZHANG_DATA_SOURCE`、对应存储后端的凭据环境变量、`ZHANG_PLUGIN_REMOTE_HOSTS` 和 `ZHANG_PLUGIN_CACHE_DIR`。

### `zhang plugin install`

下载远程 HTTPS 插件、校验其 SHA-256 摘要、预热本地磁盘缓存（`<缓存目录>/remote/`），并打印可直接粘贴的指令片段或直接更新账本文件。

```shell
zhang plugin install [OPTIONS] <URL> [PATH]
```

| 参数 | 环境变量 | 默认值 | 说明 |
| --- | --- | --- | --- |
| `<URL>` | | 必填 | `.lua` 或 `.wasm` 插件模块的 HTTPS URL。 |
| `[PATH]` | | 可选 | 账本目录（远端存储后端传 `.` 即可）。省略时只向 `stdout` 输出指令片段，不修改任何账本文件。 |
| `-e`, `--endpoint <FILE>` | | `main.zhang` | 相对于 `<PATH>` 的主账本文件。 |
| `--source <SOURCE>` | `ZHANG_DATA_SOURCE` | `fs` | 数据源后端：`fs`、`s3`、`web-dav` 或 `github`。 |
| `--sha256 <HEX>` | | 无 | 期望的 64 位十六进制 SHA-256 摘要（可带可选的 `sha256:` 前缀）；不匹配时直接报错，不写缓存也不改账本。 |
| `--checksums <HTTPS-URL>` | | 无 | 标准 `SHA256SUMS` 文件的 HTTPS URL，复用同一套防 SSRF 与 `ZHANG_PLUGIN_REMOTE_HOSTS` 策略下载并按文件名匹配。若与 `--sha256` 冲突会直接报错。 |

传入 `[PATH]` 时，张记账会在发起网络下载前先扫描整个账本（含 `include` 子文件）：若存在唯一一条匹配的远程 `plugin` 指令，则保留原有元数据并原地更新；若没有匹配，则在入口文件末尾追加；若存在多条歧义匹配，则报错退出而不做修改。

### `zhang plugin fetch`

扫描账本（含 `include` 子文件）中声明的全部远程 HTTPS `plugin` 指令，用于预热缓存、离线核验或强制修复损坏缓存。

```shell
zhang plugin fetch [OPTIONS] [PATH]
```

| 参数 | 环境变量 | 默认值 | 说明 |
| --- | --- | --- | --- |
| `[PATH]` | | `.` | 账本目录（远端后端使用各自配置的根目录，忽略该参数）。 |
| `-e`, `--endpoint <FILE>` | | `main.zhang` | 相对于 `<PATH>` 的主账本文件。 |
| `--source <SOURCE>` | `ZHANG_DATA_SOURCE` | `fs` | 数据源后端：`fs`、`s3`、`web-dav` 或 `github`。 |
| `--offline` | | 关闭 | 与 `--force` 互斥。不联网下载远程插件（远端存储后端仍需读取账本文件），严格校验所有已声明远程插件均已在本地缓存且哈希完好，缺失或损坏则返回非零退出码。 |
| `--force` | | 关闭 | 与 `--offline` 互斥。强制重新经 HTTPS 下载全部声明的远程插件，按指令锁定的 `sha256` 校验后原子覆盖本地缓存。 |

---

## `zhang lsp`

通过 `stdio` 启动符合 LSP 3.17 的语言服务器，支持 `.zhang` 与 Beancount 账本。VS Code、Neovim、Helix 和 Zed 的集成配置见 [LSP 与编辑器集成](/zh-cn/guides/lsp-and-editors/)。

```shell
zhang lsp [OPTIONS]
```

| 参数 | 默认值 | 说明 |
| --- | --- | --- |
| `--root <DIR>` | 自动发现 | 显式指定账本根目录，覆盖工作区根目录探测。 |
| `--entry <FILE>` | 自动发现 | 相对于账本根目录的主入口文件（例如 `main.zhang` 或 `main.bean`）。 |
| `--amount-column <N>` | `52` | 记账行金额与货币对齐的最小显示列（夹紧在 `0`–`200` 之间）。 |
| `--plugins <off\|read\|all>` | `read` | 后台账本分析的插件策略：`off` 禁用全部插件；`read` 以只读离线方式运行本地和已缓存插件，不下载远端插件也不写编译缓存；`all` 启用写级别插件与锁哈希远端下载，同时保持运行时网络主机禁用。 |

### Stdio 安全与退出码

- `zhang lsp` 仅向 `stdout` 写入 LSP JSON-RPC 帧，日志全部输出到 `stderr`。若环境中设置了 `EXTISM_ENABLE_WASI_OUTPUT` 且 `--plugins` 不为 `off`，`zhang lsp` 会拒绝启动，避免 WASI 输出污染协议帧。
- 遵循 LSP 3.17 退出码约定：正常完成 `shutdown` + `exit` 或在 `shutdown` 前到达 EOF 返回 `0`；未 `shutdown` 即 `exit` 或 `shutdown` 后未收到 `exit` 即关闭 stdin 返回 `1`。

---

## 环境变量速查表

### 数据源

| 变量 | 默认值 | 适用子命令 | 说明 |
| --- | --- | --- | --- |
| `ZHANG_DATA_SOURCE` | `fs` | `serve`、`plugin` | 数据源后端：`fs`、`s3`、`web-dav` 或 `github`，会被 `--source` 覆盖。 |
| `ZHANG_S3_BUCKET` | `s3` 时必填 | `serve`、`plugin` | S3 存储桶名称。 |
| `ZHANG_S3_ROOT` | `/` | `serve`、`plugin` | 存储桶内的根路径前缀。 |
| `ZHANG_S3_ENDPOINT` | 回退 `AWS_ENDPOINT_URL` / `AWS_ENDPOINT` / `AWS_S3_ENDPOINT`，否则 `https://s3.amazonaws.com` | `serve`、`plugin` | 自定义 S3 兼容端点 URL（如 Cloudflare R2、MinIO）。 |
| `ZHANG_S3_REGION` | 回退 `AWS_REGION` / `AWS_DEFAULT_REGION`（三者均未设则必填） | `serve`、`plugin` | S3 区域（如 `us-east-1`，R2 使用 `auto`）；三者均未设时启动失败。 |
| `ZHANG_S3_ACCESS_KEY_ID` | 标准 AWS 凭据链 | `serve`、`plugin` | S3 Access Key ID；未设置时回退至 `AWS_ACCESS_KEY_ID`、`~/.aws` 或实例元数据。 |
| `ZHANG_S3_SECRET_ACCESS_KEY` | 标准 AWS 凭据链 | `serve`、`plugin` | S3 Secret Access Key；未设置时回退至 `AWS_SECRET_ACCESS_KEY`、`~/.aws` 或实例元数据。 |
| `ZHANG_S3_SESSION_TOKEN` | 标准 AWS 凭据链 | `serve`、`plugin` | 临时 STS Session Token（如使用）；未设置时沿用标准 AWS 凭据链。 |
| `ZHANG_S3_VIRTUAL_HOST_STYLE` | 关闭 | `serve`、`plugin` | 设为 `true` 或 `1` 以启用虚拟主机风格 URL。 |
| `ZHANG_WEBDAV_ENDPOINT` | `web-dav` 时必填 | `serve`、`plugin` | WebDAV 服务器基础 URL。 |
| `ZHANG_WEBDAV_ROOT` | `web-dav` 时必填 | `serve`、`plugin` | WebDAV 服务器上的账本根路径。 |
| `ZHANG_WEBDAV_USERNAME` | 空 | `serve`、`plugin` | WebDAV 用户名。 |
| `ZHANG_WEBDAV_PASSWORD` | 空 | `serve`、`plugin` | WebDAV 密码。 |
| `ZHANG_GITHUB_TOKEN` | `github` 时必填 | `serve`、`plugin` | 具有仓库读写权限的 GitHub Personal Access Token。 |
| `ZHANG_GITHUB_USER` | `github` 时必填 | `serve`、`plugin` | GitHub 仓库所有者（个人账号或组织）。 |
| `ZHANG_GITHUB_REPO` | `github` 时必填 | `serve`、`plugin` | GitHub 仓库名。 |

各存储后端的配置示例见[本地文件系统](/zh-cn/deployment/data-sources/local/)、[S3](/zh-cn/deployment/data-sources/s3/)、[WebDAV](/zh-cn/deployment/data-sources/webdav/) 和 [GitHub](/zh-cn/deployment/data-sources/github/)。

### 身份认证与移动端登录

| 变量 | 默认值 | 说明 |
| --- | --- | --- |
| `ZHANG_AUTH` | 无 | `用户名:密码` 凭据，用于启用密码登录；会被 `--auth` 覆盖。不含 `:` 的值会被忽略。 |
| `ZHANG_PASSKEY` | 无 | 注册密钥，用于启用 WebAuthn 通行密钥（保存在 `.zhang/passkeys.json`）；会被 `--passkey` 覆盖。 |
| `ZHANG_PASSKEY_RP_ID` | 从请求推断 | 通行密钥校验使用的 Relying Party ID（域名或 `localhost`）。 |
| `ZHANG_PASSKEY_ORIGIN` | 从请求推断 | 反向代理后显式指定通行密钥来源 URL（如 `https://ledger.example.com`）。 |
| `ZHANG_SESSION_SECRET` | 每次启动随机生成 | 签发 30 天会话令牌的 HMAC 密钥；设为固定值可在重启后保持登录状态。 |
| `ZHANG_APP_RETURN_SCHEMES` | `zhang-app` | 逗号分隔的额外移动端登录回调 URL scheme（浏览器内置 scheme 如 `http`/`https` 会被忽略并警告）。 |

详情见[身份认证](/zh-cn/deployment/authentication/)。

### 插件与 Router 限制

| 变量 | 默认值 | 适用子命令 | 说明 |
| --- | --- | --- | --- |
| `ZHANG_PLUGINS` | `read` | `serve` | 插件执行级别：`off`、`read` 或 `write`，会被 `--plugins` 覆盖。 |
| `ZHANG_PLUGIN_ALLOWED_HOSTS` | 无 | `serve` | 逗号分隔的插件运行时可访问主机白名单（如 `api.frankfurter.dev, *.example.com`；`*` 允许任意公网主机）。内网、回环及非公网地址始终禁止。 |
| `ZHANG_PLUGIN_REMOTE_HOSTS` | `*` | `serve`、`plugin` | 缓存未命中时允许下载锁 SHA-256 远程插件的公网 HTTPS 主机。`*` 允许任意公网主机；`none` 或空字符串（`""`）强制纯离线模式；逗号分隔的主机模式同时约束初始 URL 与每一跳重定向。 |
| `ZHANG_PLUGIN_MAX_TIMEOUT` | `30s` | `serve` | 单次插件调用（及单次加载中全部分析器的总预算）的最长耗时。支持纯秒数（`90`）或带 `ms`/`s`/`m`/`h` 单位的整数，上限 `24h`。 |
| `ZHANG_PLUGIN_MAX_MEMORY` | `256MiB` | `serve` | 单个插件实例的线性内存上限（按 64 KiB Wasm 页向下取整；Lua 脚本可用上限为该值减 32 MiB，低于 128 MiB 时减 25%）。支持字节数或 `KiB`/`MiB`/`GiB`（`K`/`M`/`G`/`KB`/`MB`/`GB`）。 |
| `ZHANG_PLUGIN_CACHE_DIR` | `$XDG_CACHE_HOME/zhang` 或 `~/.cache/zhang` | `serve`、`plugin`、`lsp`（`read` 只读取已缓存的远程插件；`all` 可读写） | 编译后 Wasmtime 代码（`zhang-wasmtime-cache`，软上限约 128 MiB）与远程插件缓存（`remote/`，上限 128 MiB / 64 文件）的根目录。设为 `""` 关闭磁盘缓存；与当前服务的账本目录重叠时会被拒绝。 |
| `ZHANG_PLUGIN_MAX_BODY` | `4MiB` | `serve` | Router 插件接收的最大 HTTP 请求体大小（超出返回 `413`）。 |
| `ZHANG_PLUGIN_MAX_CONCURRENCY` | `4` | `serve` | 每个 Router 插件的最大并发请求数（正整数；超出后最多允许 16 个请求排队等待 5 秒，否则返回 `503` 及 `Retry-After`）。 |

### 查询引擎

| 变量 | 默认值 | 说明 |
| --- | --- | --- |
| `ZHANG_QUERY_MAX_RESULT_VALUES` | `1000000` | `/api/query` 与 `/api/query/csv` 单次 BQL 查询允许返回的最大单元格值数量，超出返回 HTTP `400`。仅在启动时读取一次，小内存机器可调低。 |

### 时区、日志与系统环境

| 变量 | 默认值 | 说明 |
| --- | --- | --- |
| `TZ` | 系统时区，否则 `UTC` | 账本未写 `option "timezone"` 时采用的 IANA 时区名（如 `Asia/Shanghai`、`Europe/Berlin`、`UTC`，可带前导 `:`）。启动时读取一次；非 IANA 值（如 `UTC0`）会被忽略并警告。 |
| `ZHANG_LOG` | 回退至 `RUST_LOG`，否则 `info` | [`env_logger` 语法](https://docs.rs/env_logger/latest/env_logger/#enabling-logging)的日志过滤器（如 `debug`、`zhang_core=trace`），输出到 `stderr`。 |
| `RUST_LOG` | `info` | `ZHANG_LOG` 未设置或为空时的回退日志过滤器；官方 Docker 镜像默认设置 `RUST_LOG=info`。 |
| `RUST_LOG_STYLE` | `auto` | 控制 `stderr` 日志颜色输出：`auto`、`always` 或 `never`。 |
| `NO_COLOR` | 未设置 | `env_logger` 遵循的通用无色终端环境变量。 |
| `XDG_CACHE_HOME` / `HOME` | 系统环境 | 当 `ZHANG_PLUGIN_CACHE_DIR` 未设置时用于计算默认缓存目录（`$XDG_CACHE_HOME/zhang`，否则 `$HOME/.cache/zhang`）；相对路径会被忽略。 |
| `EXTISM_ENABLE_WASI_OUTPUT` | 未设置 | 若设置该变量且 `--plugins` 不为 `off`，`zhang lsp` 会拒绝启动以防止 WASI 输出破坏 LSP JSON-RPC 帧。 |

---

## 常用命令示例

仅监听本机回环地址运行本地账本：

```shell
zhang serve ~/ledger --addr 127.0.0.1 --port 8000
```

运行 Beancount 账本，同时开启密码登录、通行密钥与持久化会话：

```shell
ZHANG_AUTH="admin:change-me" \
ZHANG_PASSKEY="registration-secret" \
ZHANG_SESSION_SECRET="long-random-secret" \
zhang serve ~/beancount --endpoint main.bean
```

启用插件写入（例如 [`zhang-mcp`](/zh-cn/guides/mcp/)）并显式限制插件资源：

```shell
ZHANG_PLUGIN_MAX_TIMEOUT=60s \
ZHANG_PLUGIN_MAX_MEMORY=256MiB \
zhang serve ~/ledger --plugins write
```

连接 Cloudflare R2（S3 兼容存储）上的账本：

```shell
ZHANG_DATA_SOURCE=s3 \
ZHANG_S3_BUCKET=my-ledger \
ZHANG_S3_ENDPOINT=https://<account-id>.r2.cloudflarestorage.com \
ZHANG_S3_REGION=auto \
ZHANG_S3_ACCESS_KEY_ID=... \
ZHANG_S3_SECRET_ACCESS_KEY=... \
zhang serve .
```

安装带校验的远程插件，并在容器/离线部署前预热与核验缓存：

```shell
zhang plugin install \
  https://github.com/zhang-accounting/zhang/releases/download/mcp-v0.5.0/zhang-mcp-0.5.0.lua \
  ~/ledger \
  --checksums https://github.com/zhang-accounting/zhang/releases/download/mcp-v0.5.0/SHA256SUMS

# 启动前离线验证全部远程插件缓存完好
zhang plugin fetch ~/ledger --offline
ZHANG_PLUGIN_REMOTE_HOSTS=none zhang serve ~/ledger --plugins write
```

为非默认入口文件启动 `zhang lsp` 并将调试日志输出到 `stderr`：

```shell
ZHANG_LOG=debug zhang lsp --root ~/ledger --entry books/main.zhang --amount-column 60
```
