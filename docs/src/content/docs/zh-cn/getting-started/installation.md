---
title: 安装
description: 用 Docker、预编译二进制文件或从源码构建来运行张记账，以及 zhang serve 命令的选项。
sidebar:
  order: 2
---

张记账只有一个程序：`zhang`。它的 `serve` 命令加载账本，并在同一个端口上提供网页界面和 HTTP API。你可以用 Docker 运行它，下载预编译的二进制文件，或者从源码构建。

## Docker

镜像是 Docker Hub 上的 [`kilerd/zhang`](https://hub.docker.com/r/kilerd/zhang/tags)，支持 `linux/amd64` 和 `linux/arm64`：

- `kilerd/zhang:latest`：最新发布版。
- `kilerd/zhang:<version>`，例如 `kilerd/zhang:0.3.4`：指定的发布版。

镜像运行的是 `zhang serve /data --port 8000`。把存放账本的文件夹挂载到 `/data`，并发布 8000 端口：

```shell
docker run --name zhang -v "/path/to/ledger:/data" -p "8000:8000" kilerd/zhang:latest
```

打开 `http://localhost:8000`。张记账读取挂载文件夹中的 `main.zhang`。如果这个文件还不存在，张记账会以空账本启动，等你在网页界面中记录内容时再创建文件。

镜像名之后的参数会追加到 `zhang serve` 命令上，环境变量用 `-e` 传入。例如，读取一个 Beancount 主文件并启用密码登录：

```shell
docker run --name zhang -v "/path/to/ledger:/data" -p "8000:8000" \
  -e "ZHANG_AUTH=admin:change-me" \
  kilerd/zhang:latest --endpoint main.bean
```

镜像中没有系统时区。没有 [`timezone` 选项](/zh-cn/reference/directives/options/#timezone)的账本在镜像中使用 UTC，除非 `TZ` 给出它的时区，即 IANA 名称，例如 `Asia/Shanghai`：此时“今天”、“本月”以及新交易的时间都按这个时区计算。在 `docker run` 命令中加上 `-e "TZ=Asia/Shanghai"`，或者在下面 Compose 文件的 `environment` 中设置 `TZ`。账本中的选项优先于 `TZ`。

使用 Docker Compose：

```yaml
services:
  zhang:
    image: kilerd/zhang:latest
    ports:
      - "8000:8000"
    volumes:
      - ./ledger:/data
      # 插件编译后的代码，重新创建容器后仍然保留：使用单独的卷，不要用存放账本的卷，
      # 因为能写入它的任何东西都能在容器里运行代码（见下文）
      - zhang-cache:/root/.cache/zhang
    environment:
      ZHANG_AUTH: "admin:change-me"
      TZ: "Asia/Shanghai"
    restart: unless-stopped

volumes:
  zhang-cache:
```

镜像设置了 `RUST_LOG=info`，所以 `docker logs zhang` 会显示张记账在做什么，包括账本无法加载时的原因。镜像以 `root` 身份运行张记账：它在 `/data` 中创建的文件在宿主机上属于 `root`（见[文件权限](/zh-cn/deployment/data-sources/local/#文件权限)）。

[插件](/zh-cn/guides/plugins/#编译后的代码)编译后的代码保存在容器内的 `/root/.cache/zhang/zhang-wasmtime-cache`。重新创建的容器没有这些代码，会重新编译插件，每个插件需要一点时间：每个账本至少有一个插件，即计算[预算](/zh-cn/guides/budgets/#张记账如何计算预算)的 `zhang:budget`。要在重新创建容器后保留这些代码，请在 `/root/.cache/zhang` 挂载一个卷，例如 `-v zhang-cache:/root/.cache/zhang`（上面的 Compose 文件在这里挂载了命名卷 `zhang-cache`）；根文件系统只读（`--read-only`）时，如果没有挂载这样的卷，插件会在没有缓存的情况下运行。这个卷保存服务器会运行的原生代码，能写入它的任何东西都能在张记账的容器里运行代码：请使用单独的卷，属于 `root` 且只有它能写入（新建的命名卷就是这样），不要使用存放账本的卷，张记账会拒绝它。

## 预编译二进制文件

每个[发布版](https://github.com/zhang-accounting/zhang/releases)都附带名为 `zhang-<version>-<target>` 的二进制文件，其中已内置网页界面：

| 平台 | Target |
| --- | --- |
| Linux，x86-64 | `x86_64-unknown-linux-gnu` |
| Linux，ARM64 | `aarch64-unknown-linux-gnu` |
| macOS，Intel | `x86_64-apple-darwin` |
| macOS，Apple 芯片 | `aarch64-apple-darwin` |
| Windows，x86-64（未经测试） | `x86_64-pc-windows-msvc`，`.exe` 文件 |
| FreeBSD，x86-64（未经测试） | `x86_64-unknown-freebsd` |

下载对应平台的文件，重命名为 `zhang`，赋予可执行权限，并放到 `PATH` 中的某个文件夹里：

```shell
mv zhang-*-x86_64-unknown-linux-gnu zhang
chmod +x zhang
sudo mv zhang /usr/local/bin/
zhang serve /path/to/ledger
```

如果 macOS 拒绝打开用浏览器下载的二进制文件，用 `xattr -d com.apple.quarantine zhang` 去掉隔离标记。

### Windows 和 FreeBSD

Windows（x86-64）和 FreeBSD（x86-64）的二进制文件与其他平台的由同一个发布工作流构建，但**没有在真实机器上测试过**，由社区支持。Windows 上的二进制文件是 `.exe`（`zhang-<version>-x86_64-pc-windows-msvc.exe`），也可以继续使用 [Docker](#docker)。欢迎[反馈](https://github.com/zhang-accounting/zhang/issues)哪些能用、哪些不能用。

## 从源码构建

你需要稳定版 Rust 工具链（含 `wasm32-unknown-unknown` target）、[wasm-pack](https://drager.github.io/wasm-pack/)（用于构建网页编辑器的 WebAssembly 模块）、用于构建网页界面的 Node.js 和 [pnpm](https://pnpm.io/) 9，以及 C 编译器、`make` 和 `perl`（OpenSSL 需要从源码编译）。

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

生成的二进制文件是 `target/release/zhang`。`frontend` feature 会把 `frontend/dist` 中构建好的网页界面嵌入其中。没有这个 feature 时，服务器只返回一段简短的提示而不是网页界面，只有 HTTP API 可用。

## `zhang serve`

```shell
zhang serve [OPTIONS] <PATH>
```

| 选项 | 环境变量 | 默认值 | 说明 |
| --- | --- | --- | --- |
| `<PATH>` | | 必填 | 账本所在的文件夹。S3、WebDAV 和 GitHub 数据源会忽略它，使用各自的设置。 |
| `-e`, `--endpoint <FILE>` | | `main.zhang` | 主文件，相对于 `<PATH>`。扩展名决定格式：`.zhang`，或者 Beancount 的 `.bean`、`.beancount` 和 `.bc`。其他扩展名会使张记账报错退出。 |
| `--addr <ADDRESS>` | | `0.0.0.0` | 监听的地址。用 `127.0.0.1` 则只接受来自本机的连接。 |
| `-p`, `--port <PORT>` | | `8000` | 监听的端口。 |
| `--auth <USER:PASSWORD>` | `ZHANG_AUTH` | 无 | 启用密码登录。见[身份认证](/zh-cn/deployment/authentication/)。 |
| `--passkey <SECRET>` | `ZHANG_PASSKEY` | 无 | 启用通行密钥登录。值是注册通行密钥时需要的密钥。见[身份认证](/zh-cn/deployment/authentication/#通行密钥)。 |
| `--plugins <off\|read\|write>` | `ZHANG_PLUGINS` | `read` | [插件](/zh-cn/guides/plugins/#服务器允许的范围)能做什么：`off` 不加载插件，包括官方插件 `zhang:budget`，因此[预算](/zh-cn/guides/budgets/)也会关闭；`read` 运行插件但不修改任何东西，`write` 还允许插件在其指令授予时写入账本。 |
| `--source <SOURCE>` | `ZHANG_DATA_SOURCE` | `fs` | 账本存放的位置：`fs`（[本地文件系统](/zh-cn/deployment/data-sources/local/)）、`s3`（[S3](/zh-cn/deployment/data-sources/s3/)）、`web-dav`（[WebDAV](/zh-cn/deployment/data-sources/webdav/)）或 `github`（[GitHub](/zh-cn/deployment/data-sources/github/)）。 |
| `--no-report` | | 关闭 | 停止匿名使用报告：张记账每小时向 `https://zhang-cloud.kilerd.me/client_report` 发送一次它的版本号和构建日期。 |

命令行选项优先于对应的环境变量。不含冒号的 `--auth` 或 `ZHANG_AUTH` 值会被忽略，未知的 `ZHANG_DATA_SOURCE` 值会回退为 `fs`。无法读取的 `ZHANG_PLUGINS` 或 `ZHANG_PLUGIN_*` 值会让 `zhang serve` 报错退出并指出该变量，所以限制永远不会被悄悄忽略；无法使用或被张记账拒绝的 `ZHANG_PLUGIN_CACHE_DIR` 只会关闭缓存，并给出一条警告。`zhang serve` 启动时会在日志中记录插件能做什么。

其他环境变量：

| 变量 | 说明 |
| --- | --- |
| `ZHANG_SESSION_SECRET`、`ZHANG_PASSKEY_ORIGIN`、`ZHANG_PASSKEY_RP_ID`、`ZHANG_APP_RETURN_SCHEMES` | 会话、通行密钥和移动端登录，见[身份认证](/zh-cn/deployment/authentication/)。 |
| `ZHANG_S3_*`、`ZHANG_WEBDAV_*`、`ZHANG_GITHUB_*` | [S3](/zh-cn/deployment/data-sources/s3/)、[WebDAV](/zh-cn/deployment/data-sources/webdav/) 和 [GitHub](/zh-cn/deployment/data-sources/github/) 数据源的设置。 |
| `ZHANG_QUERY_MAX_RESULT_VALUES` | 一条[查询](/zh-cn/reference/query-language/)的结果最多能包含多少个值，超出后查询会被中止。默认为 `1000000`。在内存较小的机器上可以调低。 |
| `ZHANG_PLUGIN_ALLOWED_HOSTS` | [插件](/zh-cn/guides/plugins/#服务器允许的范围)最多能访问的主机，用逗号分隔，例如 `api.frankfurter.dev`；`*` 允许任何主机。默认为无：插件不能访问网络。 |
| `ZHANG_PLUGIN_REMOTE_HOSTS` | 缓存未命中时允许下载锁哈希（`sha256`）[远程插件](/zh-cn/reference/directives/plugin/#远程-https-插件)的公网 HTTPS 主机：`*`（默认）允许任意公网 HTTPS 主机，`none`（或空字符串）强制纯离线仅使用缓存，逗号分隔的主机白名单同时约束每一跳重定向。 |
| `ZHANG_PLUGIN_MAX_TIMEOUT` | 对插件的一次调用最长能运行多久，例如 `90s` 或 `2m`。默认为 `30s`。 |
| `ZHANG_PLUGIN_MAX_MEMORY` | 一个[插件](/zh-cn/guides/plugins/)实例最多能使用的内存，例如 `512MiB`。默认为 `256MiB`。 |
| `ZHANG_PLUGIN_CACHE_DIR` | [插件](/zh-cn/guides/plugins/#编译后的代码)在两次启动之间保存编译后代码（`zhang-wasmtime-cache`，最多约 128 MiB）与锁哈希远程插件（`remote`，上限 128 MiB / 64 文件）的目录。默认为 `$XDG_CACHE_HOME/zhang`，否则为 `~/.cache/zhang`。设为空值会关闭磁盘缓存。 |
| `ZHANG_PLUGIN_MAX_BODY`、`ZHANG_PLUGIN_MAX_CONCURRENCY` | [Router 插件](/zh-cn/guides/router-plugins/#限制)能收到的最大请求体（默认为 `4MiB`），以及一个 Router 插件能同时处理的请求数（默认为 `4`）。 |
| `TZ` | 没有 [`timezone` 选项](/zh-cn/reference/directives/options/#timezone)的账本所用的时区，即 IANA 名称，例如 `Asia/Shanghai` 或 `UTC`。默认为系统的时区，否则为 `UTC`（Docker 镜像中没有系统时区，所以是 `UTC`）。不是 IANA 名称的值（例如 POSIX 规则 `UTC0`）会被忽略，并留下一条警告。张记账只在启动时读取一次 `TZ`：重新加载账本时仍使用已读取的时区，所以修改 `TZ` 后请重新启动张记账。 |
| `ZHANG_LOG` | 日志过滤器，例如 `info`、`debug` 或 `zhang_core=trace`（[env_logger 语法](https://docs.rs/env_logger/latest/env_logger/#enabling-logging)）。不设置时使用 `RUST_LOG`；两者都不设置时级别为 `info`。Docker 镜像设置了 `RUST_LOG=info`。部分依赖的内部日志（`wasmtime_wasi`、`gotcha`、`tracing::span`）只显示警告和错误，除非过滤器写明了它们，例如 `info,wasmtime_wasi=trace`。只有输出是终端时日志才带颜色；`RUST_LOG_STYLE=always` 或 `never` 可以覆盖这一行为。 |

如果启动时账本无法加载（例如存在语法错误），或者端口已被占用，`zhang serve` 会在标准错误输出中打印原因并以退出码 1 退出，这样 systemd、Docker 和托管平台都能识别出启动失败。账目本身的问题，例如不平衡的交易，不会让服务器停止：它们会列在网页界面中。

## `zhang plugin`

用于管理锁 SHA-256 哈希的远程 HTTPS 插件及其本地磁盘缓存，同时支持本地（`fs`）和远端（`s3`、`web-dav`、`github`）账本存储：

```shell
# 下载、校验并预热本地缓存，向标准输出打印可直接粘贴的指令片段
zhang plugin install <HTTPS-URL> [--sha256 <HEX>] [--checksums <HTTPS-URL>]

# 下载、校验并预热缓存，同时在账本（含 include 子文件）中安全原地升级唯一匹配的指令，或在入口文件末尾追加
zhang plugin install <HTTPS-URL> <PATH> [-e <FILE>] [--source <SOURCE>] [--sha256 <HEX>] [--checksums <HTTPS-URL>]

# 扫描账本（含 include 引入的子文件）中声明的全部远程插件，预热缓存、离线核验或强制重拉修复
zhang plugin fetch [PATH] [-e <FILE>] [--source <SOURCE>] [--offline | --force]
```

| 选项 | 环境变量 | 默认值 | 说明 |
| --- | --- | --- | --- |
| `<PATH>` | | 可选 | 账本目录（`s3`、`web-dav`、`github` 数据源会使用各自的根目录配置；向远端存储写入时传 `.` 即可）。`install` 省略 `<PATH>` 时只向 stdout 输出指令片段，不修改任何账本。 |
| `-e`, `--endpoint <FILE>` | | `main.zhang` | 入口账本文件，相对于 `<PATH>`。 |
| `--source <SOURCE>` | `ZHANG_DATA_SOURCE` | `fs` | 数据源类型：`fs`、`s3`、`web-dav` 或 `github`，与 `zhang serve` 共用 `ZHANG_S3_*`、`ZHANG_WEBDAV_*` 和 `ZHANG_GITHUB_*` 环境变量。 |
| `--sha256 <HEX>` | | 无 | （仅 `install`）期望的 64 位十六进制 SHA-256 摘要（可带可选的 `sha256:` 前缀）；不匹配时直接报错，不写缓存也不改账本。 |
| `--checksums <HTTPS-URL>` | | 无 | （仅 `install`）标准 `SHA256SUMS` 文件的 HTTPS URL，复用同一套防 SSRF 与 `ZHANG_PLUGIN_REMOTE_HOSTS` 策略下载并按文件名核验。 |
| `--offline` | | 关闭 | （仅 `fetch`）不联网下载远程插件（远端存储数据源仍需读取账本文件），严格核验账本声明的全部远程插件均已在本地缓存且哈希完整，任意缺失或损坏返回非零退出码。 |
| `--force` | | 关闭 | （仅 `fetch`）强制重新安全下载并按账本锁定的 `sha256` 校验后原子覆盖缓存（用于修复损坏缓存）。 |

两个子命令均遵守 `ZHANG_PLUGIN_CACHE_DIR` 与 `ZHANG_PLUGIN_REMOTE_HOSTS`。

## 其他命令

- `zhang lsp` 通过 stdio 运行内置的 Language Server Protocol 语言服务器，支持 Visual Studio Code、Neovim、Helix 和 Zed，见 [LSP 与编辑器集成](/zh-cn/guides/lsp-and-editors/)以及[命令行参考中的 `zhang lsp`](/zh-cn/reference/cli/#zhang-lsp)。
- `zhang update` 把二进制文件替换为适用于你的平台的最新发布版，见[升级](/zh-cn/deployment/upgrading/#预编译二进制文件)。
- 全部子命令、参数、优先级规则与环境变量的完整速查表见[命令行参考](/zh-cn/reference/cli/)。
- 没有单独检查账本的命令：要检查账本，请启动 `zhang serve` 并查看网页界面中的错误列表（或在连接了 `zhang lsp` 的编辑器中打开账本）。

## 下一步

- [你的第一个账本](/zh-cn/getting-started/first-ledger/)编写一个小账本，并带你浏览网页界面。
- [从 Beancount 迁移](/zh-cn/getting-started/from-beancount/)介绍如何为现有的 Beancount 账本提供服务。
- [身份认证](/zh-cn/deployment/authentication/)保护其他人也能访问到的实例。
- [生产部署指南](/zh-cn/deployment/production/)涵盖 Docker Compose、systemd、HTTPS 反向代理（Nginx、Caddy、Traefik）、健康检查与备份策略。
