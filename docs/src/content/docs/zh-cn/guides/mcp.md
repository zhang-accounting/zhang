---
title: MCP 服务器
description: 通过张记账内置的 MCP 插件 zhang-mcp，让 Claude 等 AI 助手读取你的账本，并记录你认可的条目：提供余额、支出、流水、BQL 和交易等工具。
sidebar:
  order: 10
---

[MCP](https://modelcontextprotocol.io/)（Model Context Protocol）是 Claude Code、Claude.ai 等 AI 助手和 LLM 客户端调用工具的协议。`zhang-mcp` 是张记账的 MCP 服务器，一个内置在张记账中的 [Lua 插件](/zh-cn/guides/lua-plugins/)：在账本里写两行就能启用，无需下载或复制任何文件。声明之后，助手就能通过运行和网页界面相同的查询来回答"上个月我在吃饭上花了多少"或"我的净资产是多少"这样的问题；如果你允许，它还能在向你展示将要写入的确切文本之后，记录你描述的条目。

读取是默认的，不需要别的设置。写入默认关闭，需要服务器允许插件写入，并由你按需逐项授予（见下文）：追加授权（`"transaction"`、`"open"`、`"price"`）只能添加新条目，原地修改（`"transaction_edit"`）与删除（`"transaction_delete"`）独立授权且未授予时严格隐藏；行为良好的客户端会在写入前征求你的同意。

## 安装

启用插件并声明内置插件，写在账本的任意文件中：

```zhang
option "features.plugin" "true"

plugin "zhang:mcp"
  timeout: "20s"
```

重新加载。**设置**页面会列出 `zhang-mcp` 并附有**打开**链接；`GET /api/plugins/zhang-mcp/` 会描述这个服务器及其端点所在。

`zhang:mcp` 指的是内置在张记账程序里的那份插件。它不从账本的存储读取任何内容，所以放在本地目录的账本，和放在 S3 或 R2、WebDAV、GitHub 上的账本（往里面复制文件很麻烦）用起来完全一样。它的版本就是构建该版张记账时内嵌的版本，升级张记账即升级它。内置不会给它任何额外权限：它能读写的只有它的 `plugin` 指令所允许的内容，和一份脚本文件副本完全相同。想脱离张记账独立升级 `zhang-mcp` 或修改脚本，请[运行你自己的副本](#运行你自己的副本)。

MCP 端点是 `POST <你的张记账地址>/api/plugins/zhang-mcp/mcp`，例如 `http://localhost:8000/api/plugins/zhang-mcp/mcp`。

`plugin` 指令的设置：

| 元数据 | 含义 | 默认值 |
|---|---|---|
| `timeout` | 一个请求最多可以运行多久，见[插件](/zh-cn/guides/plugins/#授予能力) | 30 秒，即服务器的上限（`ZHANG_PLUGIN_MAX_TIMEOUT`，运维方可以调高）；`"20s"` 足够 |
| `allowed_origins` | 允许调用端点的浏览器来源（`scheme://host[:port]`），用逗号分隔（`"https://ledger.example.com, http://localhost:5173"`）或重复该键。不设置时，只有张记账自己在 `localhost` 或 `127.0.0.1` 上提供的页面可以调用；部署在域名或反向代理之后的张记账要在这里列出那个地址 | 无 |
| `max_rows` | 任何工具最多返回的行数 | `"1000"` |
| `write_tag` | `add_transaction` 给每条新增条目加上的标签，便于日后查找（`edit_transaction` 不会自动追加）；`""` 关闭 | `"mcp"` |
| `allowed_writes` | 张记账自己的授权，每种一行：`"transaction"`、`"open"`、`"price"`、`"transaction_edit"` 和 `"transaction_delete"`。各类权限彼此独立，见[记录条目](#记录条目) | 无 |

### 运行你自己的副本

`zhang-mcp` 拥有独立于张记账本体（`v*`）的发布周期（GitHub Releases 上的 `mcp-v<version>` 标签，变更记录见 `plugins/mcp/CHANGELOG.md`）。张记账本体仍内置最新 `mcp.lua`（`plugin "zhang:mcp"`）以保证开箱即用；你既可以直接通过锁 `sha256` 的 `https://` URL 引用独立发布版（无需上传文件，本地磁盘、S3/R2、WebDAV 和 GitHub 账本均可直接使用），也可以在账本目录内放置脚本副本以自定义脚本。

#### 方式 A：通过 HTTPS URL 锁哈希直接引用独立发布版

直接用 `zhang plugin install` 安装或原地升级 `mcp-v<version>` 独立发布版（自动按该 Release 的 `SHA256SUMS` 校验、预热本地缓存，并在原地升级时完整保留原有的 `timeout`、`allowed_origins`、`allowed_writes` 等元数据）：

```shell
# 本地账本（省略 /path/to/ledger 时只向标准输出打印可直接粘贴的指令片段）
zhang plugin install \
  https://github.com/zhang-accounting/zhang/releases/download/mcp-v0.5.0/zhang-mcp-0.5.0.lua \
  --checksums https://github.com/zhang-accounting/zhang/releases/download/mcp-v0.5.0/SHA256SUMS \
  /path/to/ledger

# 远端存储账本（S3/R2、WebDAV 或 GitHub），复用与 `zhang serve` 相同的 ZHANG_DATA_SOURCE / ZHANG_* 环境变量
ZHANG_DATA_SOURCE=s3 zhang plugin install \
  https://github.com/zhang-accounting/zhang/releases/download/mcp-v0.5.0/zhang-mcp-0.5.0.lua \
  --checksums https://github.com/zhang-accounting/zhang/releases/download/mcp-v0.5.0/SHA256SUMS \
  .
```

如果账本中原先声明了 `plugin "zhang:mcp"`，安装远程发布版后请将其移除，避免两者因同为 `zhang-mcp` 路由名而冲突。

也可以手动填写指令（同样**不要**与 `plugin "zhang:mcp"` 并存）：

```zhang
plugin "https://github.com/zhang-accounting/zhang/releases/download/mcp-v0.5.0/zhang-mcp-0.5.0.lua"
  sha256: "<来自 SHA256SUMS 的 64 位十六进制摘要>"
  timeout: "20s"
```

张记账会在下载时核验 SHA-256，并将脚本持久化缓存到 `<cache_root>/remote/<sha256>.lua`，后续重启和重载均可离线生效。后续升级可再次运行 `zhang plugin install <新URL> --checksums <新SHA256SUMS> <账本路径>` 原地替换；也可用 `zhang plugin fetch [--offline | --force] [账本路径]` 预热、离线验收或修复缓存。可通过 `ZHANG_PLUGIN_REMOTE_HOSTS` 约束下载主机或开启纯离线模式（见[远程 HTTPS 插件](/zh-cn/reference/directives/plugin/#远程-https-插件)）。

#### 方式 B：从 `zhang:mcp` 切换到账本内的 `plugins/mcp.lua`

1. 从 `mcp-v<version>` [release](https://github.com/zhang-accounting/zhang/releases) 下载 `zhang-mcp-<version>.lua` 与 `SHA256SUMS`（独立 MCP 脚本由 `mcp-v*` Releases 统一分发；也可直接从仓库获取 `plugins/mcp/mcp.lua`），并先做完整性校验：

   ```shell
   sha256sum -c SHA256SUMS          # Linux
   shasum -a 256 -c SHA256SUMS      # macOS
   ```

2. 将校验通过的文件放到账本目录中，例如 `plugins/mcp.lua`（若账本存放在 S3/R2、WebDAV 或 GitHub，请上传到账本存储对应的同一路径）。
3. 把指令中的 `plugin "zhang:mcp"` 直接替换为 `plugin "plugins/mcp.lua"`，原有全部元数据行原样保留（**不要**与 `zhang:mcp` 并存：两者路由名均为 `zhang-mcp`，先声明的生效，后声明的会报 `PluginError` 并被忽略）：

   ```zhang
   plugin "plugins/mcp.lua"
     timeout: "20s"
   ```

对外端点依然是 `POST /api/plugins/zhang-mcp/mcp`，MCP 客户端无需任何改动。

#### 2. 热更新、验收与回滚

- **本地磁盘（`ZHANG_DATA_SOURCE=fs`）**：备份旧文件（`cp plugins/mcp.lua plugins/mcp.lua.bak`），校验新版 `SHA256SUMS` 后，在账本目录内使用 `mv` 原子覆盖 `plugins/mcp.lua`（不要使用指向账本目录外的软链接）。`zhang serve` 会自动监听变更并热重载脚本，期间无需重编 WebAssembly。
- **远端存储（`s3`/R2、WebDAV、GitHub）**：本地校验 `SHA256SUMS` 后，上传 `plugins/mcp.lua` 并调用 `POST /api/reload`，或通过 `PUT /api/files/cGx1Z2lucy9tY3AubHVh` 保存并同步重载（若新脚本报错，服务端返回 `409` 并继续服务旧版本，不会中断）。
- **验收**：请求 `GET /api/plugins/zhang-mcp` 检查 `version`、`minHostVersion`、`apiVersion`（以及宿主上报时的 `hostVersion`），并确认总览页面的错误列表或 `POST /api/query/builtins/journals.errors`（请求体 `{"params":{"size":100,"offset":0}}`）无新增插件错误。
- **回滚**：将 `plugins/mcp.lua.bak` 移回 `plugins/mcp.lua`（或上传旧版后重载），或直接把指令改回 `plugin "zhang:mcp"`。

#### 3. 哪些变更可只升 `.lua`，哪些仍须升张记账宿主

| 变更类型 | 仅升级 `.lua` | 需升级张记账宿主 |
|---|---|---|
| 新增或改进只读工具、BQL 查询、输出裁剪、参数校验、工具说明与指令 | 可以 | 不需要 |
| MCP 协议修订版升级或传输层修复 | 可以 | 不需要 |
| 基于既有写入能力（`transaction`、`open`、`price`、`transaction_edit`、`transaction_delete`）的新写入工具 | 可以 | 不需要 |
| 新增 `WriteKind` 写入指令类型（例如未来的 `balance`、`note` 写入） | 不可以 | 需要 |
| 新增内置查询（`zhang.query_builtin`）、新 BQL 函数或新 `zhang.*` Lua 宿主 API | 不可以 | 需要 |
| 修改 HTTP 请求头转发白名单或宿主能力边界 | 不可以 | 需要 |

在早于 Lua 插件运行时的旧版张记账（例如 0.2.x）上，账本会直接加载失败并在错误中指出脚本或缺失的宿主函数；在带有 Lua 运行时但缺少 `zhang.query_builtin`（Lua API version 1）的张记账上，请求会返回 HTTP `501` 并提示所需最低宿主版本；当新宿主通过 `zhang.supported_writes` 上报支持的写入类型时，新版 `mcp.lua` 会自动隐藏老宿主不支持的写入工具（优雅降级；在张记账 `0.3.1` 及更早版本上回退集严格收紧为 `transaction`、`open` 和 `price`，不会暴露新增的编辑、删除与详情工具）。在插件内置之前发布的张记账会对 `plugin "zhang:mcp"` 回答 `"plugin module not found: zhang:mcp"`，在该类版本上请直接运行脚本副本。

## 连接客户端

[启用登录](/zh-cn/deployment/authentication/)后，MCP 客户端在每个请求中以 `Authorization` 请求头发送凭据。张记账不使用 OAuth，所以要在添加服务器时就配置好这个请求头。最简单的凭据是用户名和密码的 HTTP Basic 形式：

```shell
printf 'admin:admin888' | base64    # → YWRtaW46YWRtaW44ODg=
```

### Claude Code

```shell
claude mcp add --transport http zhang http://localhost:8000/api/plugins/zhang-mcp/mcp \
  --header "Authorization: Basic YWRtaW46YWRtaW44ODg="
```

然后在 Claude Code 会话中直接提问：工具以 `mcp__zhang__*` 的名字出现。`claude mcp list` 显示连接状态，`claude mcp remove zhang` 移除它。没有启用登录时（本机上没有 `--auth` 的张记账），省略 `--header` 即可。

除了密码，会话令牌也可以用作 `--header "Authorization: Bearer <token>"`：已登录浏览器的 `zhang_session` cookie 的值，或[移动应用登录](/zh-cn/deployment/authentication/#移动端登录)返回的令牌。会话 30 天后过期。

### MCP Inspector

[Inspector](https://github.com/modelcontextprotocol/inspector) 是手动试用服务器的参考客户端：

```shell
npx @modelcontextprotocol/inspector --cli http://localhost:8000/api/plugins/zhang-mcp/mcp \
  --transport http --header "Authorization: Basic YWRtaW46YWRtaW44ODg=" --method tools/list

npx @modelcontextprotocol/inspector --cli http://localhost:8000/api/plugins/zhang-mcp/mcp \
  --transport http --header "Authorization: Basic YWRtaW46YWRtaW44ODg=" \
  --method tools/call --tool-name spending --tool-arg from=2026-09-01 --tool-arg to=2026-09-30
```

### Claude.ai 和其他客户端

任何使用 Streamable HTTP 的客户端都使用同样的 URL 和请求头。Claude.ai 这类托管客户端从其提供方的网络访问服务器，所以张记账必须能从互联网通过 HTTPS 访问、启用登录，并且客户端要允许你设置一个固定的 `Authorization` 请求头（请查看其连接器设置；张记账不提供 OAuth 流程）。只支持 stdio 的客户端需要一个 stdio 到 HTTP 的桥接，例如 `mcp-remote`。

服务器同时支持当前的 MCP 修订版（2026-07-28）和现今客户端使用的早期版本（2025-03-26 到 2025-11-25）。它从不使用流式响应，也不保存会话，因此可以经过任何反向代理。

## 可以问什么

- "我的净资产是多少？"
- "九月我在吃饭上花了多少，按月分？"
- "显示 Assets:Bank:Checking 最近的十条记录。"
- "找出今年和 Landlord 的交易。"
- "哪些条目有错误？"
- "AAPL 的最新价格是多少？"
- "运行 `SELECT account, sum(position) WHERE under(account, 'Expenses') AND date >= 2026-01-01 GROUP BY account`。"
- 开启写入后："记一笔今天在 Blue Bottle 用现金买咖啡花的 4.50 CNY。"

助手会被告知这个账本是什么、金额是精确的小数、写 BQL 之前要先读 schema，开启写入时还会被告知在记录任何内容之前先把预览展示给你，所以它能自己组合这些工具。

## 工具

| 工具 | 回答 | 运行 |
|---|---|---|
| `ledger_info` | 标题、记账本位币、时区，以及按账本时钟的今天日期和时间 | 账本的选项和时钟 |
| `schema` | BQL 的表、列和函数 | `GET /api/query/schema` 返回的内容 |
| `query` | 一条 BQL 查询的行，最多 `limit` 行 | 和查询页面一样运行该查询 |
| `accounts` | 账户及其开户、关户日期、别名和状态；`prefix` 取一棵子树，`status` 查看已关闭的 | `accounts.list` / `accounts.subtree` |
| `balances` | 每个账户每种货币的余额，按今天的价格折算成记账本位币；`account` 取一棵子树 | `accounts.balances` / `accounts.subtree_balances` |
| `net_worth` | 某一天（默认今天）结束时的净资产：每种货币的数量和按一种货币折算的价值 | `report.net_worth`，报表页面的数字 |
| `spending` | 一棵子树（默认 `Expenses`）从 `from` 到 `to` 的支出，按账户、按月或按货币分组 | `report.account_totals` 和插件自己的两条查询 |
| `journal` | 一个账户及其子账户的分录，附每条之后的余额，分页 | `accounts.journal_page` |
| `transactions` | 匹配关键字、收款人、标签和日期范围的交易，最新在前（含 `version`） | 插件自己对 `#transactions` 的查询 |
| `get_transaction` | 按 `id` 读取单笔交易完整无损的可编辑详情（`version`、`file`、`date`、`has_time`、`narration`、未拆分 `written_postings`、`raw_text`、`edit_drops_text`） | 服务端 `journals.transaction` 投影 |
| `payees` | 所有收款人，排序 | `journals.payees` |
| `errors` | 账本的错误及其源文本，分页 | `journals.errors` |
| `prices` | 每种（或一种）商品在某货币中的最新价格，即估值所用的价格 | `commodities.latest_prices` / `commodities.latest_price` |
| `preview_transaction` | 一笔交易将被写入的确切文本、文件、错误，以及（干净时的）`token`；不写入任何内容 | 和网页界面预览相同的校验 |
| `add_transaction` | 追加用该 `token` 预览过的那笔交易 | 和网页界面相同的追加 |
| `open_account` | 一次调用追加一条 `open` 指令；账户已以相同商品开户时不写入 | 同样的追加 |
| `add_price` | 一次调用追加一条 `price` 指令记录汇率；两种货币都必须已在账本中声明 | 同样的追加 |
| `preview_edit_transaction` | 按 `id` + `version` 预览原地修改交易，返回 `original_text`、新 `text`、`edit_drops_text` 和 `token`；未授 `transaction_edit` 时隐藏 | 与 `PUT /api/transactions/{id}` 预览相同的校验 |
| `edit_transaction` | 用预览 `token` 原地替换交易并返回新 `version`；未授 `transaction_edit` 时隐藏 | 带乐观锁的原地文件替换 |
| `delete_transaction` | 按 `id` + `version` 单步原地删除交易（含 tombstone 保护）；未授 `transaction_delete` 时严格隐藏 | 带乐观锁的原地文件删除 |

这些具名查询就是应用的[内置查询](/zh-cn/reference/builtin-queries/)，按名称运行，所以这里的答案就是网页界面显示的答案。每个结果同时以文本和结构化 JSON 返回，采用 `POST /api/query` 的单元格编码：小数和日期是字符串，金额是 `{number, currency}`。失败的查询会以工具错误返回，并指出行和列，助手据此自行纠正。写入工具只在指令授予写入、并且服务器允许写入时存在。

## 记录条目

两个开关。服务器的：只有用 `zhang serve --plugins write`（或 `ZHANG_PLUGINS=write`）启动的张记账才允许插件写入；默认值 `read` 不允许任何插件写入，无论它的指令授予了什么。账本的：张记账的授权，写在 `plugin` 指令里：

```zhang
plugin "zhang:mcp"
  timeout: "20s"
  allowed_writes: "transaction"        ; 张记账允许这个插件追加交易
  allowed_writes: "open"               ; ……以及 open 指令
  allowed_writes: "price"              ; ……以及 price 指令
  allowed_writes: "transaction_edit"   ; 可选：允许原地修改已有交易
  allowed_writes: "transaction_delete" ; 可选：允许原地删除已有交易
```

`allowed_writes` 和 `allowed_paths`、`allowed_hosts` 是同一类行。每种权限完全正交独立：授予 `"transaction"` 绝不会自动继承 `"transaction_edit"` 或 `"transaction_delete"`。没有任何授权、或者服务器以只读方式运行插件时，写入工具根本不会被列出；服务器不允许的授权会作为 [`PluginCapabilityReduced`](/zh-cn/reference/error-codes/#plugincapabilityreduced) 报告在指令上。授予任一写入权限时，追加类工具会被列出（未授予的那一种会回答应添加的配置行），而 `preview_edit_transaction`/`edit_transaction` 与 `delete_transaction` 仅在各自对应权限被授予时才会在 `tools/list` 与 `instructions` 中出现。内置插件和副本的授权方式相同；只有在你信任副本的代码时才把授权给它：见 `plugin` 指令的[能力](/zh-cn/reference/directives/plugin/)。

一笔交易是这样被记录的：

1. 助手带着日期、收款人、摘要和分录调用 `preview_transaction`（金额是 `"4.50"` 这样的小数字符串；和网页界面一样，可以有一条分录不写金额；没写货币的分录使用记账本位币）。张记账用和网页界面预览完全相同的方式校验它，回答将要写入的文本、将要写入的文件（由 [`directive_output_path`](/zh-cn/guides/recording-transactions/#新条目写入的位置) 决定）、所有错误，以及只有在一切干净时才给出的 `token`。
2. 助手把这段文本展示给你并询问。指令文本要求它这样做；Claude Code、Claude Desktop 等客户端在运行非只读工具之前也会自己向你确认。
3. 你同意后，它用相同的参数和 token 调用 `add_transaction`。张记账检查这个 token 正是它为当前账本状态下这段确切文本签发的那一个，然后追加文本并重新加载。token 保证条目只按预览的样子写入，并且不会写进预览之后已经变化的账本；它并不代表你的同意，征求同意是助手的事，弹出确认是客户端的事。条目带有 `#mcp` 标签（`write_tag`），所以用 `transactions` 加 `tags: ["mcp"]`，或者流水页的标签筛选，就能找到助手记录的全部条目。

token 的有效期是十分钟，并且只对一个账本状态有效：在此期间写入的任何内容（你自己、网页界面或另一个助手写的）都会使它失效，`add_transaction` 会回答"账本已变化，请重新运行 `preview_transaction`"。助手随后会重新预览并把新文本展示给你。token 不能重复使用：条目写入之后，同一个 token 会被拒绝。

账户永远不会被顺手创建。预览报告 `AccountDoesNotExist` 时，助手被要求先问你，然后用 `open_account` 显式开户（客户端同样会请你批准），再重新预览。账户已以相同商品开户时，`open_account` 不写入任何内容。

汇率通过 `add_price` 一次调用追加（接收 `date`、`currency`、严格大于 0 的十进制字符串 `amount`、可选的 `quote_currency` 默认记账本位币，以及可选的 `metas`），同样由客户端弹出审批确认。`currency` 和 `quote_currency` 在该日期都必须已在账本中声明（`commodity` 指令或 `operating_currency`），否则在写入任何内容前就会被拒绝。

原地修改与删除已有交易（需分别授予 `"transaction_edit"` / `"transaction_delete"`）：

- 修改或删除前先调用 `get_transaction(id)` 读取完整无损的原字段、`version`（源文本 64 位小写 SHA-256）、`raw_text` 与 `edit_drops_text`。
- 修改走双步流程（`preview_edit_transaction` → `edit_transaction`，均必填 `id` 与 `version`）：省略可选顶层字段表示保留原值，显式传入 `null` 表示清除字段，且编辑时不会自动追加 `write_tag`（`#mcp`）。`postings` 为整组替换：每条分录必须写明 `amount`（带显式 `currency` 的小数字符串，编辑绝不默认使用记账本位币），或显式传 `amount: null` 表示由账本推算；只有能匹配到原分录的条目才会继承省略的 `cost`/`price`/`comment`/`flag`/`metas`，因此修改账户名（或修改同一账户多条分录的金额）时必须带全该分录的所有字段以免丢失。预览同时返回 `original_text` 与新 `text` 以及 `edit_drops_text` 告警，便于确认后再提交。
- 删除走单步流程（`delete_transaction(id, version)`，带 `destructiveHint: true`），并通过 tombstone 机制防止相同文本的相邻交易被误删。注意：若两笔内容完全相同的交易相邻且已删除其中一笔，顶上同一位置的孪生交易会在 24 小时内（或服务重启前）受 tombstone 保护，期间无法经 MCP 修改或删除，请在网页界面中编辑，或在账本文件中直接删除。
- 无论修改（文本长度变化时）还是删除，都会偏移同一文件后续交易的字节偏移量并导致其 `id` 重算；同时提交后会异步重载账本，操作其他交易前须重新查询，遇到 `conflict` 时稍候重查再试。

## 限制

- `limit` 默认 200 行；请求超过 `max_rows`（1000）会得到一个指出上限的错误。被截断的结果会标明 `truncated: true`；助手可以提高 `limit`、缩小查询，或者对 `journal`、`transactions` 和 `errors` 用 `offset` 翻页。
- 每条查询有和查询页面相同的 10 秒时间限制和结果大小限制；整个请求受插件的 `timeout` 限制。
- 超过 1 MiB 的请求体会被拒绝，超过 2 KiB 的 `Origin` 或 `Host` 头也一样。工具的文本参数有上限，并在其 schema 中写明（`maxLength`）：BQL 16 KiB，账户名 1 KiB，其他文本 4 KiB。
- 每次调用写入一笔交易、一条 `open` 或一条 `price`；预览 token 存活十分钟；每个重新加载周期只提交一条条目（下一条要等重新加载完成，这只需片刻）。

## 排错

| 现象 | 原因 | 处理 |
|---|---|---|
| `401 {"message": "unauthorized"}` | 启用了登录，而客户端没有发送有效的 `Authorization` 请求头 | 按上文加上 `--header`；检查 `user:password` 的 base64 |
| 每个请求都 `403` | 客户端是一个浏览器页面，其来源既不是张记账自己的 `localhost` 地址，也没有被列出；经过会改写 `Host` 的反向代理、或通过域名或局域网地址访问的张记账同样需要列出 | 把该页面的来源加入 `allowed_origins` |
| `405` | 客户端尝试打开 GET 流（较老的客户端可能尝试一次，然后继续用 POST） | 无需处理：服务器不提供流 |
| `504 {"message": "plugin zhang-mcp ran longer than its timeout"}` | 一条查询运行超过了插件的 `timeout` | 提高 `timeout`，或缩小查询 |
| 账本加载失败，错误提到 `mcp.lua` 或某个宿主函数 | 张记账比插件旧 | 升级张记账，或使用你的张记账版本自带的插件 |
| 账本加载失败："plugin module not found: zhang:mcp" | 这个张记账发布于插件内置之前 | 升级张记账，或[运行](#运行你自己的副本)你的张记账版本自带的插件副本 |
| 客户端说服务器需要 OAuth | 在配置请求头之前它收到了 `401` | 先配置请求头；张记账的 `401` 不带 OAuth 元数据 |
| 助手说它没有记录交易的工具 | 指令中没有 `allowed_writes` 行，或者服务器以只读方式运行插件（默认如此，此时账本会为 `allowed_writes` 报告 `PluginCapabilityReduced`） | 加上[记录条目](#记录条目)中的那几行并重新加载；用 `--plugins write`（或 `ZHANG_PLUGINS=write`）启动张记账 |
| 助手说张记账不允许插件写入交易、开户或记录汇率 | 缺少对应种类的 `allowed_writes` 行 | 加上错误信息中指出的那一行并重新加载 |
| `add_transaction` 回答账本已变化 | 预览之后有内容被写入，或 token 超过十分钟，或它已被用过 | 让助手重新预览并把新文本展示给你 |
| `add_transaction` 以 `504`（或 `500`）失败，但条目已经在账本里 | 请求在条目写入之后失败，例如到了插件的 `timeout`；响应会说明条目已经记录（`zhang-plugin-committed` 头和 `committed` 对象），但很多客户端只把失败交给助手 | 再次记录之前，先让助手用 `transactions` 加 `tags: ["mcp"]` 查找它：新的预览会签发新的 token，所以从头重试的助手会把条目记录两次。经常发生时请提高 `timeout` |

## 安全

- 工具返回的一切，包括收款人、摘要和元数据，都会发送给助手的模型。只连接你信任其提供方处理你账本的客户端。
- 未启用登录时，任何能访问该端口的人都能通过这个端点读取账本，就像通过 API 的其他部分一样；开启写入后还能按已授予的 `allowed_writes` 权限修改账本（包括在授予对应权限时修改或删除交易）。请启用登录，或把张记账绑定到 localhost。
- 写入按能力种类独立授权（`transaction`、`open`、`price`、`transaction_edit`、`transaction_delete`）：仅开追加授权无法修改或删除已有记录，编辑/删除工具未显式授权时严格隐藏。每次写入均与网页界面一样经过校验，受乐观锁保护（`token` 以及改/删必填的 `version`、`get_unchanged` 和 tombstone），并由张记账记录日志。
- 插件不能访问网络、不能读取文件；它不持有凭据（张记账从不把 `Authorization` 请求头传给插件）。
- 网页不能凭你浏览器的会话调用这个端点：`Origin` 检查只放行张记账自己在 `localhost` 上提供的页面和你在 `allowed_origins` 中列出的来源，所以恶意网站无法通过 DNS 重绑定访问你机器上的张记账。
