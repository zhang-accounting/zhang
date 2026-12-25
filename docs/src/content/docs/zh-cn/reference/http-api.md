---
title: HTTP API 参考
description: 张记账 HTTP API 概览——OpenAPI 交互式文档入口、认证与会话机制、响应与错误格式、核心路由分组速查、SSE 实时事件流及已退役的 0.2 接口替代方案。
---

`zhang serve` 在与网页界面相同的监听地址和端口（默认 `http://localhost:8000`）的 `/api/` 路径下提供 JSON HTTP API。本页整理了当前全部有效路由、身份认证方式、通用响应与错误约定，以及 0.2 已退役接口的替代方案。

## 交互式 API 文档

每个运行中的 `zhang serve` 实例都会自动生成并提供实时 OpenAPI 文档路由：

| 路径 | 说明 |
| --- | --- |
| `GET /openapi.json` | 机器可读的 OpenAPI 3 规范 JSON（`frontend/` 中的 `pnpm api` 也据此生成 TypeScript 客户端类型）。 |
| `GET /scalar` | 基于 `/openapi.json` 渲染的 Scalar 交互式 API 文档界面。 |
| `GET /redoc` | 基于 `/openapi.json` 渲染的 ReDoc API 文档界面。 |

:::note
这三个文档路由位于 `/api/` 之外，不要求身份认证；它们仅描述静态 API 结构，不返回任何账本数据。此外，有三条动态或流式路由——`GET /api/sse`、`GET /api/documents/{file_path}` 和 `/api/plugins/{name}/*`——未出现在 `/openapi.json` 中，但均为现役接口，已在下文完整列出。
:::

## 身份认证与会话

使用 `--auth`（`ZHANG_AUTH`）或 `--passkey`（`ZHANG_PASSKEY`）开启登录后，除 `/api/auth/*`（以及 CORS `OPTIONS` 预检请求）外的全部 `/api/*` 路由都需要身份认证。未认证请求会收到 HTTP `401` 与 `{"message": "unauthorized"}`，且**不返回** `WWW-Authenticate` 质询头，脚本应主动携带凭据。

服务端接受以下三种凭据形式：

- **会话 Cookie**：`Cookie: zhang_session=<token>` — 由 `POST /api/auth/login` 或通行密钥登录签发，有效期 30 天（`HttpOnly; SameSite=Lax`，在 HTTPS 或 `X-Forwarded-Proto: https` 下自动附加 `Secure`）。
- **Bearer 令牌**：`Authorization: Bearer <token>` — 接受同一签名会话令牌（例如通过移动端登录流程获取）。
- **HTTP Basic**：`Authorization: Basic <base64(user:password)>` — 开启密码登录后可在每次请求中直接携带，适合脚本与 [MCP 客户端](/zh-cn/guides/mcp/)。

连续登录失败达到限流阈值后会返回 HTTP `429` 及 `Retry-After` 响应头。完整配置、通行密钥、反向代理请求头与移动端登录流程见[身份认证](/zh-cn/deployment/authentication/)。

### 认证路由（`/api/auth/*`）

| 方法与路径 | 说明 |
| --- | --- |
| `GET /api/auth/status` | 查询已启用的认证方式（`password`、`passkey`）、当前是否已登录及用户名。 |
| `POST /api/auth/login` | 使用用户名与密码登录（`{"username", "password"}`），设置 `zhang_session`。 |
| `POST /api/auth/logout` | 清除 `zhang_session` Cookie。 |
| `POST /api/auth/app/code` | 为移动端登录签发 60 秒一次性交换码（需已登录会话）。 |
| `POST /api/auth/app/exchange` | 用一次性交换码（及 PKCE 校验器）换取 Bearer 会话令牌。 |
| `POST /api/auth/passkey/register/start` | 启动 WebAuthn 通行密钥注册流程（需已登录会话或 `ZHANG_PASSKEY` 注册密钥）。 |
| `POST /api/auth/passkey/register/finish` | 完成通行密钥注册并将凭据写入 `.zhang/passkeys.json`。 |
| `POST /api/auth/passkey/login/start` | 启动 WebAuthn 通行密钥登录流程。 |
| `POST /api/auth/passkey/login/finish` | 完成通行密钥登录并设置 `zhang_session`。 |
| `GET /api/auth/passkeys` | 列出已注册的通行密钥（需认证）。 |
| `DELETE /api/auth/passkeys/{passkey_id}` | 删除指定通行密钥（需认证）。 |

## 通用响应格式、分页与错误结构

- **标准 JSON 包装**：大多数 JSON 接口返回 HTTP `200` 及 `{"data": ...}`。
- **空体创建响应**：`PUT /api/files/{file_path}` 与 `POST /api/accounts/{account_name}/documents` 返回 HTTP `201 Created` 且响应体为空。
- **请求体上限**：常规 API 请求体上限为 **250 MiB**；`/api/plugins/*` 下的 Router 插件独立受 `ZHANG_PLUGIN_MAX_BODY`（默认 `4MiB`）约束。
- **分页规则**：分页接口接受 `page`（从 1 开始，默认 `1`）与 `size`（`1`–`1000`，默认 `100`）；越界返回 HTTP `400`。
  - `GET /api/journals` 返回 `{"data": {"total_count", "total_page", "page_size", "current_page", "records"}}`。
  - `GET /api/accounts/{account_name}/journals` 在 `data` 中直接返回行数组；传入 `page` 或 `size` 时在响应头附带 `X-Total-Count`（均省略时返回该账户全部流水，超出查询上限时返回 `400` 提示分页）。
- **统一错误体**：除一个例外外，所有 API 错误——包括请求提取器拒绝、不支持的 HTTP 方法（`405`）以及未知 `/api/*` 路径（`404`，绝不返回前端 HTML 页面）——均返回 JSON；唯一例外是常规接口请求体超过外层 `RequestBodyLimitLayer` 的 **250 MiB** 上限时，服务端返回纯文本格式的 HTTP `413` 而非 JSON：

```json
{ "message": "there is no file foo.zhang in the ledger's directory" }
```

BQL 查询错误（`POST /api/query`、`POST /api/query/csv` 及内置查询接口）返回 HTTP `400`，并附带从 1 开始的出错行列号（无位置信息时为 `null`）：

```json
{ "message": "expected an expression, found end of query", "line": 1, "column": 36 }
```

### 常见 HTTP 状态码

| 状态码 | 含义 |
| --- | --- |
| `400` | 输入非法、Base64 路径无效、分页越界、BQL 查询错误，或尝试编辑/删除由插件或 `pad` 生成的交易。 |
| `401` | 缺少或无效的凭据/会话。 |
| `403` | 存储后端拒绝读写，或文档路径（含符号链接）越出账本目录。 |
| `404` | 目标资源（交易、账户、商品、文件、文档、内置查询、通行密钥、Router 插件）或 `/api/*` 路由不存在。 |
| `405` | 该路径仅支持其他 HTTP 方法（例如对已退役的只读 `GET` 路径发请求，但同路径上的 `POST` 仍存在）。 |
| `409` | 冲突：文件打开后被并发修改（`expected_sha256` 不匹配）、磁盘上的账本无法加载，或重载失败。 |
| `412` | `If-Match` 中的版本与交易当前版本不匹配，或命中了近期已删除/替换的版本墓碑。 |
| `413` | 常规接口请求体超过 **250 MiB** 上限（由外层 `RequestBodyLimitLayer` 返回纯文本而非 JSON），或 Router 插件请求体超过 `ZHANG_PLUGIN_MAX_BODY` 上限（返回 JSON）。 |
| `415` | 目标文件不是合法的 UTF-8 文本。 |
| `428` | 缺少必填的 `If-Match` 请求头（`DELETE /api/transactions/{transaction_id}`）。 |
| `429` | 登录失败次数过多触发限流（附带 `Retry-After` 响应头）。 |
| `500`–`504` | 服务端内部错误，或 Router 插件运行异常（`501` 未导出 `router`、`502` 插件响应格式非法、`503` 并发/排队超限并附 `Retry-After`、`504` 超时）。 |

---

## 核心路由分组速查

### 服务信息、选项与重载

| 方法与路径 | 说明 |
| --- | --- |
| `GET /api/info` | 健康检查与账本基础信息：`title`、`version`、`build_date`、`format`（`zhang` 或 `beancount`）、`reload_failure`（上次重载失败时记录原因，期间继续服务旧账本）和 `watch_failure`（文件监听降级为轮询时记录原因）。 |
| `GET /api/options` | 返回全部账本选项。 |
| `POST /api/reload` | 同步从存储重新加载账本；若解析或加载失败返回 `409` 及错误原因，同时保留上一次有效账本继续服务。 |
| `GET /api/sse` | 订阅[实时事件流（SSE）](#实时事件流get-apisse)。 |

```shell
curl -s http://localhost:8000/api/info
```

### 交易与流水

所有交易写入接口均会在返回前同步重载账本，确保紧随其后的读取能立即看到最新结果。

| 方法与路径 | 说明 |
| --- | --- |
| `GET /api/journals` | 按时间倒序分页返回交易与余额断言。查询参数：`page`、`size`、`keyword`、`tags`、`links`。每笔交易包含 `id` 与 `version`（源码文本的 SHA-256 十六进制值；插件生成的交易为 `null`）。 |
| `POST /api/transactions` | 按 `directive_output_path` 追加一笔新交易，返回 `{"data": {"id", "version"}}`。若写盘成功但随后重载失败，或该交易在加载时被拒绝（例如省略金额无法推断），`id` 和 `version` 均可能为 `null`；客户端应先检查 `GET /api/info` 中的 `reload_failure`，切勿盲目重试。支持可选 `Idempotency-Key` 幂等头（见下）。 |
| `POST /api/transactions/preview` | 在不写盘的情况下校验并预览新建交易：返回导出文本 `text`、`field_errors`、`unbalanced` 差额与账本 `errors`。 |
| `PUT /api/transactions/{transaction_id}` | 原地替换既有交易并返回 `{"data": {"id", "version"}}`（若写盘成功但随后重载失败或该交易被加载拒绝，两者均可能为 `null`）。支持可选 `If-Match` 乐观锁（见下）。 |
| `DELETE /api/transactions/{transaction_id}` | 从源文件移除交易（关联的附件文件保留在目录中）。**必须**在 `If-Match` 中传入交易的 `version`（缺失返回 `428`）。 |
| `POST /api/transactions/{transaction_id}/preview` | 原地预览修改结果而不写盘（若携带 `If-Match` 会一并校验）。 |
| `POST /api/transactions/{transaction_id}/documents` | 通过 `multipart/form-data` 上传附件并在该交易下写入 `document` 元数据。 |

#### 乐观锁（`If-Match`）与幂等写入（`Idempotency-Key`）

- **乐观锁**：交易 ID 由文件位置派生，增删交易可能导致后续交易的 ID 变化。调用 `PUT`（推荐）与 `DELETE`（必填）时，请在 `If-Match` 中传入 `GET /api/journals` 返回的 `version`。若版本已变化或命中了近期删除/替换记录（内存墓碑），服务端会返回 HTTP `412` 并拒绝写入。
- **幂等创建**：调用 `POST /api/transactions` 时可附带 `Idempotency-Key: <key>`（长度 `1`–`128`，允许字符 `A-Z`、`a-z`、`0-9`、`.`、`_`、`~`、`-`，例如 UUID）。服务端会将该键作为 `idempotency-key` 元数据写入交易；使用相同键重试时不会重复记账，而是直接返回已有交易并附带响应头 `Idempotency-Replayed: true`。携带该请求头时，不要在请求体 `metas` 中同时传入 `idempotency-key`。

客户端记账流程参见[记录交易](/zh-cn/guides/recording-transactions/)。

### 文件读写与编辑器上下文

`/api/files/{file_path}` 与 `/api/documents/{file_path}` 中的 `{file_path}` 为相对于账本根目录的 UTF-8 路径的**标准 Base64 编码**。标准 Base64 可能包含 `/`，客户端既可以直接发送 `/`，也可以百分号编码为 `%2F`。

| 方法与路径 | 说明 |
| --- | --- |
| `GET /api/files` | 列出加载账本时访问过的全部文件（以 `/` 分隔的相对路径）。 |
| `GET /api/files/{file_path}` | 读取 UTF-8 账本文件，返回 `{"data": {"path", "content", "sha256"}}`（`content` 已剥离文件头 BOM，`sha256` 对去 BOM 后的字节计算）。 |
| `PUT /api/files/{file_path}` | 保存 UTF-8 `content` 并同步重载（`201 Created`）。传入上次 `GET` 拿到的 `expected_sha256` 可防止覆盖并发修改（不一致返回 `409`）；若原文件含 BOM 会自动保留。 |
| `GET /api/editor/context` | 获取[网页编辑器](/zh-cn/guides/web-editor/)使用的全账本符号快照：`format`、`operating_currency`、`accounts`（含状态、开闭日期、允许币种、余额、定义位置）、`commodities`、`payees`、`tags`、`links`、`meta_keys` 与 `budgets`。收到 `Reload` 事件后应重新拉取。 |

### 账户、商品、文档与统计图表

| 方法与路径 | 说明 |
| --- | --- |
| `GET /api/accounts` | 列出全部账户及其 `status`、`alias`、自身余额（`amount`）以及含子账户汇总余额（`balance_with_sub_accounts`、`amount_with_sub_accounts`）。 |
| `GET /api/accounts/{account_name}` | 查询单个账户的余额与详情（未知账户返回 `404`，非法账户名返回 `400`）。 |
| `GET /api/accounts/{account_name}/journals` | 按时间倒序返回该账户及所有子账户的记账行与余额断言；传入 `page` / `size` 时响应头带 `X-Total-Count`。 |
| `POST /api/accounts/{account_name}/balances` | 追加一条余额断言（`{"type": "Check", "amount": ...}`）或带补齐的余额断言（`{"type": "Pad", "amount": ..., "pad": ...}`）。 |
| `POST /api/accounts/batch-balances` | 一次批量追加多条余额断言/补齐（按最深子账户优先排序写入）。 |
| `POST /api/accounts/{account_name}/documents` | 通过 `multipart/form-data` 上传附件并追加 `document` 指令（`201 Created`）。 |
| `GET /api/commodities` | 列出全部商品及在 `Assets` 与 `Liabilities` 下的总持仓和主货币最新价格。 |
| `GET /api/commodities/{commodity_name}` | 返回单个商品的总持仓、批次明细、最新报价与历史价格。 |
| `GET /api/documents/{file_path}` | 下载账本目录内的文档文件（`{file_path}` 为标准 Base64 编码），返回原始字节与 `Content-Disposition: inline; filename="..."`；目录外路径或越界符号链接返回 `403`。 |
| `GET /api/statistic/graph` | 返回指定账本日期范围 `from` 至 `to`（`YYYY-MM-DD`，两端包含）按 `interval`（`Day`、`Week` 或 `Month`）聚合的净值走势与各类账户变动。 |

### BQL 与内置查询

所有查询均在账本读锁下于阻塞线程池中执行，受 10 秒超时与 `ZHANG_QUERY_MAX_RESULT_VALUES`（默认 `1000000`）约束。完整查询语法与参数类型见[查询语言](/zh-cn/reference/query-language/)和[内置查询](/zh-cn/reference/builtin-queries/)。

| 方法与路径 | 说明 |
| --- | --- |
| `POST /api/query` | 执行一条 BQL 查询：请求体 `{"query": "...", "count_total": false}`。 |
| `POST /api/query/csv` | 执行 BQL 查询并下载 `query.csv`（按币种拆列数值化；暴露 `Content-Disposition` 响应头）。 |
| `GET /api/query/schema` | 返回当前账本可用的表、列、聚合/标量函数与关键字（含分析器插件注册的表）。 |
| `GET /api/query/saved` | 返回账本中通过 `query` 指令保存的查询及其编译状态（`valid`、`error`）。 |
| `GET /api/query/builtins` | 列出所有可通过 HTTP 调用的内置查询及其参数定义和结果列。 |
| `POST /api/query/builtins` | 在同一次账本读锁下原子批量执行多条内置查询（`[{"name", "params", "count_total"}, ...]`）。 |
| `POST /api/query/builtins/{name}` | 绑定类型化 `params`（及可选 `count_total`）执行单条内置查询。 |
| `POST /api/query/builtins/{name}/text` | 将参数按 BQL 字面量代入内置查询，返回可直接粘贴到 `/explore` 运行的完整 BQL 文本。 |

```shell
curl -s -X POST http://localhost:8000/api/query/builtins/journals.errors \
  -H "Content-Type: application/json" \
  -d '{"params":{"size":100,"offset":0}}'
```

### 插件与 Router 插件路由

| 方法与路径 | 说明 |
| --- | --- |
| `GET /api/plugins` | 按声明顺序列出已加载插件，包含 `name`、`version`、`plugin_type`、`capabilities`、`route`、`writes_requested` 与 `writes_granted`。 |
| `ANY /api/plugins/{name}` 与 `ANY /api/plugins/{name}/{*path}` | 将任意 HTTP 方法转发给指定名称的 Router 插件（例如 `GET /api/plugins/zhang-mcp` 与 `POST /api/plugins/zhang-mcp/mcp`）。 |

Router 插件路由与其余 `/api/` 接口共用同一套身份认证，并受 `ZHANG_PLUGIN_MAX_BODY`（`4MiB`）和 `ZHANG_PLUGIN_MAX_CONCURRENCY`（每个插件默认 4 并发，另允许最多 16 个请求排队 5 秒，超限返回 `503` 及 `Retry-After`）保护。若插件在提交写入**之后**发生错误（例如构造响应时超时），错误响应会同时附带 `zhang-plugin-committed` 响应头以及与 `message` 并列的 `committed` 对象，避免客户端误重试。详情见 [Router 插件](/zh-cn/guides/router-plugins/)。

## 实时事件流（`GET /api/sse`）

`GET /api/sse` 建立 Server-Sent Events 长连接，推送以 `type` 字段区分的 JSON 事件：

| `type` | 附加字段 | 含义 |
| --- | --- | --- |
| `Connected` | — | 客户端建立连接后立即发送。 |
| `Reload` | — | 账本成功重载；客户端应刷新展示数据及 `/api/editor/context`。 |
| `ReloadFailed` | `file`（可为 `null` 的字符串）、`message`（字符串） | 重载失败；服务端继续提供上一次有效账本。 |
| `NewVersionFound` | `version`（字符串） | 检测到 GitHub 上有新版本发布。 |

服务端每 10 秒发送一次 `: ping` 心跳注释。每个连接维护 10 条事件缓冲；若慢消费者缓冲区已满且将遗漏 `Reload` 或 `ReloadFailed` 事件，服务端会主动关闭该流，促使客户端重连并拉取最新状态。

## 已退役的 0.2 端点

0.2 旧版网页界面使用的类型化读取接口已在 0.3 中移除，统一由 BQL 与内置查询替代。访问已退役路径会收到 JSON 格式的 HTTP `404`（`no route <METHOD> <PATH>`），若同一路径上仍有其他方法生效（例如 `POST` 上传），则会收到 HTTP `405`。

| 已退役的 0.2 接口 | 0.3+ 替代方式 |
| --- | --- |
| `GET /api/store` | 内置查询或 `POST /api/query` |
| `GET /api/budgets`、`/api/budgets/{name}`、`/api/budgets/{name}/interval/{year}/{month}` | `budgets.month`、`budgets.budget`、`budgets.budget_month`、`budgets.events`、`budgets.postings` |
| `GET /api/documents` | `journals.documents`（单文件下载仍保留在 `GET /api/documents/{file_path}`） |
| `GET /api/accounts/{account}/documents` | `accounts.documents`（`POST` 上传仍有效） |
| `GET /api/accounts/{account}/balances` | `accounts.balance_history`（`POST` 写入余额仍有效） |
| `GET /api/errors` | `journals.errors` |
| `GET /api/statistic/summary`、`GET /api/statistic/{type}` | `report.net_worth`、`report.liabilities`、`report.flows`、`report.transaction_count`、`report.account_totals`、`report.top_postings` |
| `GET /api/for-new-transaction`、`GET /api/for-new-document` | `ledger.now`、`journals.payees`、`journals.accounts`、`accounts.opened` |
| `POST /api/sql` | 使用 [BQL](/zh-cn/reference/query-language/) 调用 `POST /api/query` |

各接口的逐字段映射见[内置查询 — 已移除的接口](/zh-cn/reference/builtin-queries/#已移除的接口)，完整 API 行为变更见[从 0.2 升级到 0.3](/zh-cn/deployment/upgrading-to-0-3/)。
