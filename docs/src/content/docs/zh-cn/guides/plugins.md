---
title: 插件
description: 用 plugin 指令在账本中启用 WebAssembly 与 Lua 插件，为插件授予能力，并决定信任哪些插件。
sidebar:
  order: 7
---

插件可以在不修改张记账本身的情况下为它增加功能。插件可以生成条目（周期性交易、分摊支出），按你自己的规则检查账本，或者提供自己的报表页面或 HTTP API。插件可以是 WebAssembly（WASM）模块或 Lua 脚本，张记账会在加载账本或处理请求时在沙箱中运行它们。

本指南介绍如何使用插件。要编写插件，见[编写插件](/zh-cn/developers/writing-plugins/)。这条指令的确切语法见 [`plugin`](/zh-cn/reference/directives/plugin/)。

## 启用插件

插件默认关闭。在账本中打开它：

```zhang
option "features.plugin" "true"
```

写成 `features.plugins` 也可以。没有这个选项时，张记账会忽略所有 `plugin` 指令，也从不读取模块。

## 添加插件

把插件的文件（`.wasm` 模块或 `.lua` 脚本）复制到账本目录中，例如 `plugins/` 下，然后声明它：

```zhang
option "features.plugin" "true"

plugin "plugins/large_expense.wasm"
  threshold: "500 CNY"
```

- 第一个值是模块。它的路径相对于账本根目录，与这条指令写在哪个文件中无关。对于存放在 [S3、WebDAV 或 GitHub](/zh-cn/deployment/data-sources/s3/) 上的账本，张记账也从该存储中读取模块，所以请把它和账本文件放在一起。
- 模块之后的值是传给插件的参数，元数据行是它的设置（这里是 `threshold`）。插件支持哪些参数和设置由它的作者决定。插件还会收到账本的选项。
- 有些元数据键不是设置，而是你授予插件的**能力**，见[下文](#授予能力)。
- 插件按声明的顺序运行。声明两次的模块会运行两次。
- 每次加载账本时，张记账都从账本的存储中读取每个本地模块，不保留副本。本地磁盘上的模块发生变化时，`zhang serve` 会重新加载账本。
- 写成 `zhang:<name>` 的模块是内置在张记账中的插件，无需复制文件：`plugin "zhang:mcp"` 就是 [MCP 服务器](/zh-cn/guides/mcp/)。见[内置插件](/zh-cn/reference/directives/plugin/#内置插件)。
- 写成 `https://` URL 并附带 `sha256` 元数据时，张记账会安全下载锁哈希的 `.lua` 或 `.wasm` 插件并缓存到 `<cache_root>/remote/<sha256>.<ext>`，后续启动与重载可完全离线运行。可使用 `zhang plugin install <URL> [PATH]` 下载校验（支持 `--sha256` / `--checksums`）、预热缓存并在本地或远端（`s3`、`web-dav`、`github`）账本中写入或原地升级指令，并使用 `zhang plugin fetch [--offline | --force] [PATH]` 批量预热、离线验收或修复缓存。见[远程 HTTPS 插件](/zh-cn/reference/directives/plugin/#远程-https-插件)。

## 插件能做什么

插件会声明自己是什么，并且可以同时是以下几种：

- **processor** 接收账本的所有条目，返回张记账接下来使用的条目。它可以添加、修改或删除条目，也可以只检查条目并报告问题。
- **mapper** 做同样的事，但一次处理一个条目。
- **router** 在 `/api/plugins/{name}` 下提供页面和数据，例如自定义报表。见 [Router 插件](/zh-cn/guides/router-plugins/)。router 也可以用 Lua 脚本编写，无需编译：见 [Lua 插件](/zh-cn/guides/lua-plugins/)。张记账内置了一个这样的脚本，用 `plugin "zhang:mcp"` 声明：[MCP 服务器](/zh-cn/guides/mcp/)，让 AI 助手读取账本，并在你允许时记录条目。

由 processor 或 mapper 所做的修改只在账本加载期间存在。你的文件保持原样。

## 授予能力

除了自己的内存之外，插件不能做任何其指令没有授予的事：

| 元数据 | 允许插件 | 没有时 |
|---|---|---|
| `allowed_hosts` | 向这些主机发送 HTTP 请求，限于服务器允许的主机。有多个主机时重复这个键。 | 无网络访问 |
| `allowed_paths` | 读取账本中的这些文件和目录。有多个时重复这个键。 | 无文件访问 |
| `allowed_writes` | 在处理请求时（比如一个记账助手）对账本执行这些种类的写入：`"transaction"`、`"open"`、`"price"`、`"transaction_edit"` 或 `"transaction_delete"`，并且只在 `zhang serve` 以 `--plugins write`（`ZHANG_PLUGINS=write`）运行时生效。各种类彼此独立，需要多种就重复这个键。 | 不能写入 |
| `timeout` | 每次调用最多运行这么久，不超过服务器允许的时长：整秒数（`"90"`），或带单位 `ms`、`s`、`m` 或 `h` 的数字（`"500ms"`、`"2m"`） | 60 秒，不超过服务器的限制（未设置时为 30 秒） |
| `seed` | 不增加任何权限。可以是任意文本：它会改变插件派生随机值所用的种子。 | 默认种子 |

```zhang
plugin "plugins/fx-rates.wasm"
  allowed_hosts: "api.frankfurter.dev"
  timeout: "30s"

plugin "plugins/receipts.wasm"
  allowed_paths: "documents"
  allowed_paths: "statements/2024.csv"
```

关于 `allowed_paths`：

- 每个值是一个文件或目录，相对于账本根目录，用 `/` 分隔。`"."` 表示整个根目录。
- 访问是只读的，并且限于账本根目录，无论在本地磁盘还是远程存储上都是如此。
- 以点开头的名称是隐藏的：在已授权的目录下，只有某个值明确指定了 `.git` 或 `.env`，插件才能读取它们。
- 绝对路径或包含 `..` 的值不授予任何权限。
- 只有 processor 和 mapper 能读取文件。对于本地账本，插件读取过的文件发生变化时，`zhang serve` 会重新加载。

关于 `allowed_writes`：

- 它只对声明了自己会写入的 router 插件生效（由插件作者决定），并且只限于你授予的种类：每种权限完全正交独立，只获得 `"transaction"` 的插件不能开立账户，也不能修改或删除已有交易。
- 追加类写入（`"transaction"`、`"open"`、`"price"`）经过与网页界面完全相同的检查并原样追加，不会改删既有条目；`"transaction_edit"` 和 `"transaction_delete"` 则按交易 `id` 与 `version` 带乐观锁原地替换或删除单笔交易。每次写入后账本会重新加载，服务器也会为每次写入记录一行日志。
- 为人设计的插件会在添加之前把每个条目展示给你。只对你信任的插件授予写入。

张记账无法使用的值，例如 `timeout: "soon"`，会在 `plugin` 指令上报告为 [`ParseInvalidMeta`](/zh-cn/reference/error-codes/#parseinvalidmeta) 错误，插件则使用默认值。

关于 `allowed_hosts`：请求只会发往公网地址。解析到本机、私有网络或云元数据服务（`169.254.169.254`、Azure 的 `168.63.129.16`）的主机会被拒绝，重定向也不会被跟随。允许的主机的任何端口都可以访问，服务器自己的公网地址也算作公网地址，所以只授予插件需要的主机。插件的域名解析最多同时进行 8 个，其中任何一个插件最多 2 个：当某个插件所访问主机的域名服务器不响应时，这个插件的后续请求会失败而不会堆积，其他插件仍能正常解析域名。

## 服务器允许的范围

能修改你的账本文件的人，无论是通过网页界面的文件编辑器、Git 仓库还是存储桶，都能写 `plugin` 指令。所以最终决定权在服务器而不是账本，由 `zhang serve` 的选项设置：

| 设置 | 默认值 | 作用 |
|---|---|---|
| `--plugins` / `ZHANG_PLUGINS` | `read` | `off` 不加载任何插件，包括官方插件 `zhang:budget`（见下文）；`read` 运行插件，插件不修改任何东西；`write` 还允许插件在其指令授予时写入账本。 |
| `ZHANG_PLUGIN_ALLOWED_HOSTS` | 无 | 插件可以访问的主机，用逗号分隔，例如 `api.frankfurter.dev,*.example.com`；`*` 允许任何主机。只有插件的 `allowed_hosts` 和这个设置都允许时，插件才能访问一个主机。 |
| `ZHANG_PLUGIN_REMOTE_HOSTS` | `*` | 缓存未命中时允许下载锁哈希（`sha256`）远程插件的公网 HTTPS 主机：`*` 允许任意公网 HTTPS 主机，`none`（或空字符串）禁止联网下载、仅离线加载已缓存插件，逗号分隔的域名白名单会约束初始 URL 及每一跳重定向。与 `ZHANG_PLUGIN_ALLOWED_HOSTS` 彼此独立。 |
| `ZHANG_PLUGIN_MAX_TIMEOUT` | `30s` | 对插件的一次调用最长能运行多久。 |
| `ZHANG_PLUGIN_MAX_MEMORY` | `256MiB` | 一个插件实例最多能使用的内存。 |

所以默认情况下，插件以只读方式运行，没有任何网络访问，每次调用最多 30 秒。当指令授予的更多时，插件仍会以服务器允许的能力加载，错误列表会在该指令上显示一个 [`PluginCapabilityReduced`](/zh-cn/reference/error-codes/#plugincapabilityreduced) 错误，指出需要修改的设置。使用 `--plugins off` 时，每条 `plugin` 指令会显示一个 [`PluginsDisabled`](/zh-cn/reference/error-codes/#pluginsdisabled) 错误。

**官方插件 `zhang:budget`。**[预算](/zh-cn/guides/budgets/)由 `zhang:budget` 解释，它是每个账本都有的官方插件：不需要 `plugin` 指令，账本的 `features.plugin` 选项也不会关闭它，所以账本的任何选项都不会关闭预算。可以写 `plugin "zhang:budget"` 指令，它不会加载第二份。`zhang:budget` 目前没有任何选项：该指令上的参数或元数据，以及第二条这样的指令，都不起任何配置作用，错误列表会用 [`PluginError`](/zh-cn/reference/error-codes/#pluginerror) 指出这一点。只有服务器的开关会停止它：使用 `--plugins off` 时预算会关闭，预算页面会返回预算表不可用的错误，错误列表会显示一个 [`ExtensionUnavailable`](/zh-cn/reference/error-codes/#extensionunavailable) 错误，`zhang serve` 也会在启动时记录这一点。

`zhang:budget` 是张记账内置的 [Lua 插件](/zh-cn/guides/lua-plugins/)，一个分析器：它在每次加载时读取账本，所以每次写入后也会读取，并且不修改任何东西。它是预算唯一的实现，和其他插件一样运行：第一次运行时会被编译（见[编译后的代码](#编译后的代码)），**设置**页面和 `GET /api/plugins` 会以 `Analyzer` 类型列出它，无论指令怎么写，它得到的都不会超过上面的设置所允许的。预算所需时间超过 `ZHANG_PLUGIN_MAX_TIMEOUT` 或内存超过 `ZHANG_PLUGIN_MAX_MEMORY` 的账本加载时没有预算页面，也没有预算错误，并带有一个说明原因的 [`PluginAnalysisFailed`](/zh-cn/reference/error-codes/#pluginanalysisfailed) 错误。

例如，要让上面的汇率插件获取汇率，这样启动服务器：

```shell
ZHANG_PLUGIN_ALLOWED_HOSTS=api.frankfurter.dev zhang serve /path/to/ledger
```

:::danger[同时授予文件和网络访问]
同时拥有 `allowed_paths` 和 `allowed_hosts` 的插件可以把它读到的内容发送到你的机器之外。插件本来就会收到你的整个账本，所以只有当你在这两方面都信任一个插件时，才同时授予它两者。
:::

### 编译后的代码

张记账在第一次运行插件前会把它编译成原生代码，[Lua 插件](/zh-cn/guides/lua-plugins/)需要几百毫秒；编译后的代码保存在缓存里，下次启动或重新加载时直接读回，不必再编译。编译只用一个线程，因此一次编译占用的内存（Lua 插件约 60 MiB）在任何机器上都一样，插件编译完后即归还。缓存目录是 `ZHANG_PLUGIN_CACHE_DIR`，默认为 `$XDG_CACHE_HOME/zhang`，否则为 `~/.cache/zhang`。张记账把代码保存在其中的子目录 `zhang-wasmtime-cache` 里，这个子目录由张记账创建，不放其他任何东西：其中不属于缓存的内容会被删除，子目录之外的东西不会被动到。缓存最多保留约 128 MiB：超出后，最久未用的代码会被删除，最多每小时一次。把 `ZHANG_PLUGIN_CACHE_DIR` 设为空值（`ZHANG_PLUGIN_CACHE_DIR=`）会关闭缓存。

缓存保存服务器会运行的原生代码，运行前不做校验，能写入它的人就能以服务器的身份运行代码。因此在 Linux 和 macOS 上，只有缓存目录和 `zhang-wasmtime-cache` 都属于运行张记账的用户、都不能被其所属组或其他用户写入，并且 `zhang-wasmtime-cache` 不是符号链接时，张记账才会使用缓存；张记账创建的目录只有该用户能读写。位于 `zhang serve` 所服务账本的文件夹中的缓存目录也会被拒绝，否则文件监视器会看到每一次编译。缓存被拒绝，或者目录无法创建或写入时（例如在只读文件系统上），插件仍会加载，只是每次启动都重新编译，`zhang serve` 会在启动时记录一条说明原因的警告。无论哪种情况，运行中的服务器对一个模块只编译一次：重新加载，也就是每次写入，都复用已经编译好的代码，账本自己的插件和内置插件都是如此。账本自己的模块，其代码只在服务器所服务的账本运行它时保留，因此模块修改后，旧版本的代码在下一次重新加载时即被释放；两次运行之间，每个模块的代码在内存中保留一份，Lua 解释器多保留几份，供同时进行的请求使用。

### 远程插件缓存

通过 `https://` 下载的远程插件单独保存在平级子目录 `<cache_root>/remote/<sha256>.<ext>`（不会放进 `zhang-wasmtime-cache/`），上限 128 MiB 且最多 64 个文件（超出后按修改时间从旧到新淘汰）。每次读取 `remote/` 都会重新计算并核验文件的 SHA-256：命中缓存时零联网、完全离线加载；若校验不匹配则直接拒绝加载并提示路径，绝不静默删除文件。由于读取阶段强制核验 SHA-256，显式配置 `ZHANG_PLUGIN_CACHE_DIR`（如容器内预烘焙的只读挂载卷）不会因目录权限非 `0o700` 或 UID 不一致而拒绝读取；若缓存未命中且目录只读无法落盘，张记账会打印告警并继续使用内存中已验签的字节加载插件。

## 决定信任哪些插件

每个插件都会收到你的**整个账本**：每一个条目和每一个选项。它可以在张记账检查和显示条目之前修改它们，从而改变张记账展示给你的内容。

沙箱阻止的是：

- 网络访问，`allowed_hosts` 中服务器也允许的主机的公网地址除外；
- 读取文件，`allowed_paths` 在账本根目录内授予的除外；
- 写入文件，包括你的账本文件，在服务器允许写入时 `allowed_writes` 授予的那几种账本写入除外；
- 运行超过 `timeout`；
- 使用超过服务器允许的内存：每个插件实例 256 MiB，除非 `zhang serve` 的环境变量 `ZHANG_PLUGIN_MAX_MEMORY` 设置了其他大小（例如 `512MiB`）。

Router 插件的页面由张记账自己的地址提供，但[在沙箱中运行](/zh-cn/guides/router-plugins/#页面在沙箱中运行)：这样的页面上的脚本无法凭你浏览器的会话调用张记账的 API。

只声明你信任的插件，最好是能读到源代码的插件，并且只授予每个插件它所需要的能力。

## 查看已加载的插件

- **设置**页面按运行顺序列出已加载的插件，包括它们的名称、版本和类型。Router 插件附有指向其页面的链接。
- `GET /api/plugins` 以 JSON 返回同样的列表，并附上每个插件能访问的主机（它的 `allowed_hosts` 中服务器允许的部分）、每个 Router 插件的路由，以及每个插件申请的（`writes_requested`）和在服务器允许范围内被授予的（`writes_granted`）写入种类。要检查 `allowed_paths` 和 `timeout`，请阅读账本中的 `plugin` 指令。

## 插件出错时

- 插件报告的问题会以 [`PluginError`](/zh-cn/reference/error-codes/#pluginerror) 的形式出现在账本的错误列表中，附带插件的名称和消息，位于插件所指向的条目或它的 `plugin` 指令上。账本仍会加载。
- 插件失败，即返回错误、崩溃、运行超时或内存不足，会让整个账本无法加载，无法加载的模块也是如此，例如路径上没有模块。张记账启动时遇到这种情况会带着错误退出。运行期间，它会继续提供最后一次成功加载的版本，网页界面的每个页面都会以**账本重新加载失败**横幅显示该错误，直到重新加载成功。超时消息会指出是哪次调用运行过久；如果插件需要更多时间，请调大它的 `timeout`。内存不足的消息会给出限制；如果插件需要更多内存，例如要处理非常大的账本，请调大 `ZHANG_PLUGIN_MAX_MEMORY`。

## 插件、补齐与余额断言

张记账先对每笔交易记账，再运行你的插件，然后检查每个账户是否已开设，接着补齐，最后检查余额断言。声明了 `stage: "raw"` 的插件则在记账之前运行。因此：

- 插件添加的交易会计入补齐所要达到的金额和断言检查的余额。插件向未开设的账户添加的记账行，会像你自己写的一样被报告。
- 插件能看到你的 `balance` 和 `balance … with pad` 指令，但看不到补齐交易，因为它们在插件运行之后才添加。插件看不到 `pad` 指令：由某条 `pad` 补齐的 `balance` 会以 `balance … with pad` 的样子交给它。见[编写插件](/zh-cn/developers/writing-plugins/#阶段顺序约定)。
- 插件看到的是记账之后的交易，与 Beancount 插件一样：缺失的金额已经填上，成本是其批次的单位成本，跨多个批次的卖出会拆成每个批次一条记账行。声明了 `stage: "raw"` 的插件看到的是记账之前、你所写的交易：要补全账户或金额的插件应选择它。
- 插件添加的 `option` 或 `plugin` 指令不起作用。

补齐和断言的工作方式见[余额](/zh-cn/guides/balances/)。

## Beancount 插件

Beancount 的插件是 Python 代码，张记账不运行它们。在没有 `features.plugin` 的 Beancount 账本中，张记账会忽略 `plugin "beancount.plugins.auto_accounts"` 这样的行。打开 `features.plugin` 后，它会尝试把这些行作为 WASM 模块加载，账本将无法加载。见[从 Beancount 迁移](/zh-cn/getting-started/from-beancount/#兼容性)。
