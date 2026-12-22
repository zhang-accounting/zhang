---
title: 插件
description: "plugin 指令的参考：语法、配置，以及可以授予插件的能力。"
sidebar:
  order: 11
---

`plugin` 指令把一个插件（WebAssembly 模块或 Lua 脚本）加载到账本中。插件可以在账本加载时转换账本、报告账本中的问题，或者在 `/api/plugins/` 下提供页面。这条指令指定模块、授予插件能力，并把设置传给插件。

## 语法

```text
plugin "<Module>" ["<Argument>" …]
  <key>: "<value>"
  …
```

| 部分 | 必填 | 说明 |
|---|---|---|
| `"<Module>"` | 是 | 模块的路径，相对于账本根目录：按扩展名（不区分大小写）区分 `.wasm` 模块、`.wat` 模块（WebAssembly 文本）或 `.lua` 脚本（见 [Lua 插件](/zh-cn/guides/lua-plugins/)）。没有扩展名的路径和以前一样是 wasm 模块；其他扩展名会被指名拒绝。绝对路径只有在账本根目录之下才被接受；根目录之外的模块会被拒绝，账本无法加载。`zhang:<name>` 指的不是文件，而是内置在张记账中的插件：见[内置插件](#内置插件)。写成 `https://` URL 时则按 `sha256` 校验加载远程 `.lua` 或 `.wasm` 插件：见[远程 HTTPS 插件](#远程-https-插件)。 |
| `"<Argument>"` | 否 | 位置参数，按原样传给插件。 |
| `<key>: "<value>"` | 否 | 元数据行：张记账授予插件的[能力](#能力)，以及插件自己的设置。 |

`plugin` 指令没有日期。它可以写在账本的任何文件中。

账本用一个选项启用插件之前，插件都处于关闭状态：

```zhang
option "features.plugin" "true"
```

`features.plugins` 同样可用。值为 `true`（不区分大小写）；其他任何值都让插件保持关闭。没有这个选项时，`plugin` 指令会被忽略，它们的模块也从不会被读取。

## 示例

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

第一个插件可以向 `api.frankfurter.dev` 发送 HTTP 请求，对它的每次调用最多可以运行 30 秒，并且它会收到设置 `base_currency`。第二个插件可以读取 `documents` 下的文件和 `statements/2024.csv` 这个文件。

## 内置插件

写成 `zhang:<name>` 的模块是内置在张记账中的插件。它从张记账程序本身加载，所以无需复制文件，也不会从账本的存储读取任何内容：放在本地磁盘上的账本，和放在 S3、WebDAV 或 GitHub 上的账本，都用同样的两行。这个版本的张记账内置了：

| 模块 | 插件 | 指南 |
|---|---|---|
| `zhang:mcp` | `zhang-mcp`，一个 MCP 服务器，让 AI 助手读取账本，并在你允许时记录条目。它是一个 Lua 脚本，即仓库中的 `plugins/mcp/mcp.lua` | [MCP 服务器](/zh-cn/guides/mcp/) |

```zhang
plugin "zhang:mcp"
  timeout: "20s"
```

内置插件的声明、授权和配置与其他插件完全相同：它的指令的元数据行授予它[能力](#能力)并传递设置，内置本身不授予任何权限，它的能力同样受[服务器允许的范围](#服务器允许的范围)限制，插件被关闭（`ZHANG_PLUGINS=off`）时它也不会加载。它的版本就是运行它的张记账所附带的版本，升级张记账即升级它；编辑账本永远不会改变它。未知的名字（例如 `zhang:nope`）会让加载失败，错误中会列出所有内置插件（插件被关闭时，它和其他模块一样只被报告）。想修改内置插件，就改为运行它的文件的一份副本，用路径来声明。

`zhang:` 前缀是保留的：以它开头的模块永远不会被当作文件读取。账本中名字以 `zhang:` 开头的文件，请写成 `./zhang:…` 来声明。

## 远程 HTTPS 插件

模块写成 `https://` URL 时，张记账会通过 HTTPS 下载 `.lua` 脚本（最大 1 MiB、UTF-8）或 `.wasm` 模块（最大 16 MiB），校验其 SHA-256 摘要，并持久化缓存到本地磁盘：

```zhang
plugin "https://github.com/zhang-accounting/zhang/releases/download/mcp-v0.4.0/zhang-mcp-0.4.0.lua"
  sha256: "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"
  timeout: "20s"
```

- **必须提供 `sha256`**：必须恰好声明一条 `sha256` 元数据，值为 64 位十六进制字符（允许首尾空白和可选的大小写不敏感 `sha256:` 前缀）。缺失、重复、格式非法或校验不匹配都会在任何代码运行前直接阻止账本加载。
- **严格的 URL 规则**：仅允许不带凭据（无 `user:pass@`）的 `https://` URL（拒绝 `http://`、`file://`、`s3://` 等）。URL 路径（剥离 `?query` 和 `#fragment` 后）必须以 `.lua` 或 `.wasm` 结尾（拒绝 `.wat` 与无扩展名 URL）。
- **逐跳防 SSRF 与安全重定向**：在 30 秒总超时内最多跟随 5 跳 HTTPS 重定向（兼容 GitHub Releases 302 跳转）；每一跳都会校验 `https://`、`ZHANG_PLUGIN_REMOTE_HOSTS` 与 DNS 解析结果（要求非空且全部 IP 均为公网地址，拦截私网、回环、链路本地、CGNAT、ULA、NAT64 及混合 DNS 解析结果）。日志与错误信息会自动剥离 `?query` 和 `#fragment`。
- **内容寻址持久缓存**：校验通过的插件原子写入 `<cache_root>/remote/<sha256>.<ext>`（与 `zhang-wasmtime-cache/` 平级，沿用 `ZHANG_PLUGIN_CACHE_DIR`、`$XDG_CACHE_HOME/zhang` 或 `~/.cache/zhang`，上限 128 MiB / 64 个文件，超出按修改时间从旧到新淘汰）。命中缓存时重新核验 `sha256`，完全离线、零联网加载；若缓存文件损坏或被篡改，直接报错并指明路径，不会静默删除。若缓存目录只读或已关闭（`ZHANG_PLUGIN_CACHE_DIR=`），张记账会输出告警并用内存中已验签的字节继续加载。
- **热重载**：更新账本中的 URL 和 `sha256` 会触发重新加载并推进账本指纹。`plugin_seed` 仍保持指令中的原始 URL；下载日志、错误信息与 Lua 脚本名会自动剥离 `?query` 和 `#fragment`。
- **CLI 管理命令（`zhang plugin`）**：使用 `zhang plugin install <URL> [PATH]`（支持 `--sha256`、`--checksums`、`-e/--endpoint` 与 `--source` / `ZHANG_DATA_SOURCE`）完成安全下载、校验、预热缓存以及在本地（`fs`）或远端（`s3`、`web-dav`、`github`）账本中的首次追加与安全原地升级；使用 `zhang plugin fetch [--offline | --force] [PATH]` 扫描账本及全部 `include` 子文件以批量预热、离线验收或强制重拉修复损坏缓存（见 [`zhang plugin`](/zh-cn/getting-started/installation/#zhang-plugin)）。

## 能力

除非指令授予，否则插件不能在它自己的内存之外做任何事，而且永远不会超过服务器允许的范围（[见下文](#服务器允许的范围)）。以下元数据键是能力：

| 键 | 授予 | 默认值 |
|---|---|---|
| `allowed_hosts` | 向这些主机发送 HTTP 请求，限于服务器允许的主机。多个主机就重复这个键。 | 不能访问网络 |
| `allowed_paths` | 以只读方式访问账本中的这些文件和目录。多个就重复这个键。 | 不能访问文件 |
| `allowed_writes` | 通过 router 插件的预览和提交，对账本执行这些种类的写入：`"transaction"`、`"open"`、`"price"`、`"transaction_edit"` 或 `"transaction_delete"`。各类权限正交独立，需要多种就重复这个键。仅在服务器允许写入时（`ZHANG_PLUGINS=write`）生效。 | 不能写入 |
| `timeout` | 对插件的一次调用最多可以运行多久，不超过服务器允许的时长。 | 60 秒，不超过服务器的限制（未设置时为 30 秒） |
| `seed` | 不授予任何东西。任意文本，混入插件生成随机值所用的种子。 | 无 |
| `stage` | 插件在加载账本时运行的阶段：`"booked"`，在张记账完成记账之后；或 `"raw"`，在记账之前。 | `"booked"` |

**`allowed_hosts`**：每个值是一个主机名，例如 `api.example.com`，与插件发出的每个请求的主机进行匹配。其中的 `*` 匹配任意字符，所以 `*.example.com` 授予 `example.com` 的所有子域名。端口和路径不参与匹配。无论主机是什么，请求都只会发往公网地址：解析到回环、私有、链路本地（例如云元数据服务 `169.254.169.254`）或其他非公网地址，或者解析到 Azure 的主机地址 `168.63.129.16` 的名称会被拒绝，请求连接的正是检查名称时得到的地址。重定向不会被跟随：插件收到 `3xx` 响应，对其 `location` 发出的请求和其他请求一样接受检查。允许的主机的任何端口都可以访问，服务器自己的公网地址也算作公网地址：只授予插件需要的主机，只对你信任的插件授予 `*`。

**`allowed_paths`**：每个值是一个文件或目录，相对于账本根目录，用 `/` 分隔：

- `"."` 授予整个账本根目录。目录授予它下面的所有内容，按路径的各部分逐一比较：`documents` 不授予 `documents-private`。
- 在已授予的目录下，隐藏的名称（以 `.` 开头的名称）只有在某个值明确写出它时才可读取。所以 `"."` 不会暴露 `.git` 或 `.env`，而 `".config"` 授予 `.config` 及其下的所有内容。
- 访问是只读的，账本根目录之外的任何内容都无法读取。单个文件最大 16 MiB，单次目录列表最多 10,000 个条目。
- 空值或绝对路径，或者含有 `..` 部分、反斜杠或 NUL 字符的值，不授予任何东西，并报告为 [`ParseInvalidMeta`](/zh-cn/reference/error-codes/#parseinvalidmeta)。
- 文件通过账本的数据源读取，所以这对存放在 S3、WebDAV 或 GitHub 上的账本同样有效。插件读取本地账本的某个文件时，`zhang serve` 会在该文件变化时重新加载账本。

:::danger[同时授予文件和网络]
同时获得 `allowed_paths` 和 `allowed_hosts` 的插件，可以把它读到的内容发送到你的机器之外。插件本来就会收到整个账本，所以只有对你在这两方面都信任的插件，才同时授予文件和主机。
:::

**`allowed_writes`**：每个值是插件可以执行的一种写入：`"transaction"`、`"open"`、`"price"`、`"transaction_edit"` 或 `"transaction_delete"`。各类权限完全正交独立（授予 `"transaction"` 绝不会自动授予 `"transaction_edit"` 或 `"transaction_delete"`）。它只对声明了自己会写入该种类的插件生效（插件的 `capabilities` 导出；Lua 脚本的 `writes` 表），并且只在插件作为 router 处理请求时生效。追加类指令与 `POST /api/transactions/preview` 同样校验并写入 `directive_output_path` 选定的文件；`"transaction_edit"` 与 `"transaction_delete"` 须为单条指令批次，按 `id` 和 `version` 受乐观锁与 tombstone 保护地原地改删账本文件中的交易。其他值会报告为 [`ParseInvalidMeta`](/zh-cn/reference/error-codes/#parseinvalidmeta)，并且不授予任何东西。宿主函数见[写入](/zh-cn/developers/writing-plugins/#写入)；每个插件申请的（`writes_requested`）和被授予的（`writes_granted`）写入种类见 `GET /api/plugins`。

:::danger[写入]
获得 `allowed_writes` 的插件可以按授予的种类修改你的账本（`"transaction"`/`"open"`/`"price"` 仅追加，`"transaction_edit"`/`"transaction_delete"` 支持原地改删）。行为良好的插件会在提交之前把改动展示给你，但张记账无法检查它是否这样做了：预览令牌只阻止在预览之后已经变化的账本上提交，而插件可以在一个请求里预览并提交。请按最小权限原则仅对你信任的插件授予所需种类。
:::

**`timeout`**：整数秒（`"90"`），或者带单位 `ms`、`s`、`m` 或 `h` 的整数（`"500ms"`、`"30s"`、`"2m"`）。它必须大于零，且不超过一天。无效的值会报告为 [`ParseInvalidMeta`](/zh-cn/reference/error-codes/#parseinvalidmeta)，插件使用默认值。如果一个键重复出现，以它的最后一个值为准。

**`stage`**：`"booked"` 让插件的 processor 和 mapper 在张记账完成记账之后运行：没有写金额的记账行带有张记账推算出的金额，成本写明它所匹配批次的单位成本和取得日期，跨多个批次的卖出是每个批次一行，与 Beancount 插件看到的一样。`"raw"` 让它们在记账之前运行，看到的是按原样写下的交易。其他值会报告为 [`ParseInvalidMeta`](/zh-cn/reference/error-codes/#parseinvalidmeta)，插件按 `"booked"` 运行。如果这个键重复出现，以它的最后一个值为准。见[阶段顺序约定](/zh-cn/developers/writing-plugins/#阶段顺序约定)。

**`seed`**：插件的种子只取决于它的指令：按原样书写的模块、在它之前声明同一模块的 `plugin` 指令的数量，以及 `seed` 的值。修改 `seed` 会改变插件由它派生的随机值（例如生成的 id），而不必移动这条指令。

## 行为

### 插件收到的设置

插件收到一组字符串设置：

1. 账本的每个选项，以选项的键为名；
2. 它的指令的每个元数据键（重复的键取最后一个值），`allowed_hosts` 除外。这些设置优先于同名的选项；
3. 张记账自己设置的键：`zhang.abi`，插件接口的版本；`zhang.plugin`，以 JSON 表示的整条指令，包括位置参数和每个元数据键的每个值；`zhang.seed`，插件的种子。以 `zhang.` 开头的键保留给张记账：对这三个键，张记账的值优先于同名的元数据键或选项。

插件还可以从 [`custom`](/zh-cn/reference/directives/custom/) 指令中读取随时间变化的设置。

### 加载与顺序

- 每次加载账本时，张记账都通过账本的数据源，从账本根目录读取模块。本地模块发生变化时，`zhang serve` 会重新加载账本。模块是账本的一个文件，和 `include` 一样用账本根目录内的路径来命名：根目录之外的路径会被拒绝，无论账本在本地磁盘还是远程存储上，错误中会写明该路径。
- 插件按其 `plugin` 指令的顺序运行，每次加载账本时都会运行，在张记账完成记账之后（声明了 `stage: "raw"` 的插件在记账之前运行），并且在张记账自己的步骤之前：先检查未开立的账户，然后[补齐](/zh-cn/reference/directives/balance/#用-with-pad-补齐)，然后检查余额。因此插件看到的是记账后的交易，此时补齐交易还不存在。插件从不会看到 `pad` 指令：由某条 `pad` 补齐的 `balance` 会以 `balance … with pad` 的样子交给它（见[阶段顺序约定](/zh-cn/developers/writing-plugins/#阶段顺序约定)）。
- 同一个模块声明两次，会得到两个独立的插件，各自有自己的设置和种子。
- 模块缺失或无法加载，或者插件调用失败或运行超过 `timeout`，都会让账本无法加载。如果 `zhang serve` 已经在运行，它会继续提供重新加载之前的账本。
- 网页界面的设置页面列出已加载的插件。router 插件在 `/api/plugins/<name>` 提供服务；见 [Router 插件](/zh-cn/guides/router-plugins/)。

## 服务器允许的范围

账本是文本，除了运行 `zhang serve` 的人，其他人也可能修改它：通过网页界面的文件编辑器、Git 仓库或存储桶。所以服务器用 `zhang serve` 的选项为 `plugin` 指令能授予的能力设置上限：

| 设置 | 允许 | 默认值 |
|---|---|---|
| `--plugins <off\|read\|write>`、`ZHANG_PLUGINS` | `off`：不加载任何插件。`read`：插件运行，但不修改任何东西。`write`：插件还可以在指令授予时写入账本。 | `read` |
| `ZHANG_PLUGIN_ALLOWED_HOSTS` | 任何插件最多能访问的主机：与 `allowed_hosts` 相同的模式，用逗号分隔；`*` 允许所有主机。 | 无：没有插件能访问网络 |
| `ZHANG_PLUGIN_REMOTE_HOSTS` | 缓存未命中时允许下载锁哈希（`sha256`）远程插件的公网 HTTPS 主机：`*` 允许任意公网 HTTPS 主机，`none`（或空字符串）强制纯离线仅使用本地缓存，逗号分隔的域名模式列表则同时约束初始 URL 与每一跳重定向。与 `ZHANG_PLUGIN_ALLOWED_HOSTS` 相互独立。 | `*` |
| `ZHANG_PLUGIN_MAX_TIMEOUT` | 对插件的一次调用最长能运行多久，写法与 `timeout` 相同。 | `30s` |
| `ZHANG_PLUGIN_MAX_MEMORY` | 一个插件实例最多能使用的内存，例如 `512MiB`。 | `256MiB` |

插件得到的是它的指令授予**并且**服务器允许的能力：指令写 `allowed_hosts: "*"`，而 `ZHANG_PLUGIN_ALLOWED_HOSTS=api.example.com` 时，插件只能访问 `api.example.com`。当指令请求的超过服务器允许的范围时，插件仍会加载，只是能力更少，并且这条指令会得到一个 [`PluginCapabilityReduced`](/zh-cn/reference/error-codes/#plugincapabilityreduced) 错误，指出需要修改的设置。使用 `--plugins off` 时，每条 `plugin` 指令都会得到一个 [`PluginsDisabled`](/zh-cn/reference/error-codes/#pluginsdisabled) 错误，没有插件运行。`zhang serve` 启动时会在日志中记录这些设置。

## 错误

| 错误 | 触发条件 |
|---|---|
| [`ParseInvalidMeta`](/zh-cn/reference/error-codes/#parseinvalidmeta) | `timeout`、`allowed_paths`、`allowed_writes` 或 `stage` 的值无效。错误指向这条 `plugin` 指令。 |
| [`PluginCapabilityReduced`](/zh-cn/reference/error-codes/#plugincapabilityreduced) | 指令授予的主机、超时或写入超过了服务器允许的范围。插件以服务器允许的能力运行。 |
| [`PluginsDisabled`](/zh-cn/reference/error-codes/#pluginsdisabled) | 服务器关闭了插件。插件不会加载。 |
| [`PluginError`](/zh-cn/reference/error-codes/#pluginerror) | 插件报告了账本中的问题。 |

## Beancount 兼容性

- Beancount 的插件是 Python 模块，例如 `plugin "beancount.plugins.auto_accounts"`。它们不能在张记账中运行。插件关闭时，这些指令会被忽略，账本可以加载。启用 `features.plugin` 时，张记账会查找以这个名字命名的模块文件，账本无法加载。
- Beancount 不接受 `plugin` 指令下的元数据。授予了能力的账本无法通过 `bean-check`。

## 相关页面

- [插件](/zh-cn/guides/plugins/)：启用和信任插件。
- [编写插件](/zh-cn/developers/writing-plugins/)：用 Rust SDK 构建插件，以及插件接口。
- [Router 插件](/zh-cn/guides/router-plugins/)：提供页面的插件。\n- [Lua 插件](/zh-cn/guides/lua-plugins/)：用 Lua 脚本编写 router 插件。
