---
title: 更新日志
description: 张记账与内置 zhang-mcp 插件近期版本的用户可见新特性与重要变更汇总。
---

本页按版本倒序梳理张记账核心与独立发布的 `zhang-mcp` 插件的用户可见新能力及重要变更。完整的技术变更记录请见仓库中的 [`CHANGELOG.md`](https://github.com/zhang-accounting/zhang/blob/main/CHANGELOG.md) 与 [`plugins/mcp/CHANGELOG.md`](https://github.com/zhang-accounting/zhang/blob/main/plugins/mcp/CHANGELOG.md)。

## v0.3.4 — 2026-12-23

- **浏览器内 WebAssembly 编辑器（`/edit`）**：网页源码编辑器升级为按需加载的 `zhang-editor-wasm` Web Worker，提供全部 16 类语义高亮、感知 CJK 宽度的无损格式化（<kbd>Shift</kbd>+<kbd>Alt</kbd>+<kbd>F</kbd> 与可选的保存时格式化）、实时语法诊断与服务端账本诊断合并展示、智能补全、浅色/深色悬停卡片、代码折叠、可搜索文档大纲（<kbd>Cmd</kbd>/<kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>O</kbd>）以及同文件/跨文件跳转定义。见[网页编辑器](/zh-cn/guides/web-editor/)。
- **内置 LSP 服务器（`zhang lsp`）**：新增基于 stdio 的原生 Language Server Protocol 子命令，与网页编辑器共享 `zhang-syntax` 和 `zhang-lsp` 核心，支持 `.zhang` 与 Beancount 账本的后台未保存缓冲多文件分析，并采用零写盘默认插件策略。见 [LSP 与编辑器集成](/zh-cn/guides/lsp-and-editors/)与 [`zhang lsp`](/zh-cn/reference/cli/#zhang-lsp)。
- **薄壳 Visual Studio Code 扩展**：在 `editors/vscode/` 提供由 `zhang lsp` 驱动的 VS Code 扩展，内置语义 token 映射、轻量 TextMate 回退语法、工作区感知的二进制解析与离线 `.vsix` 打包。
- **编辑器符号快照接口**：新增只读 `GET /api/editor/context` 接口，为编辑器工具提供账本账户、余额、货币、最新价格、交易对手、标签、链接、元数据键与预算快照。

## `zhang-mcp` v0.5.0 — 2026-12-22

*沿独立的 `mcp-v*` 轨道发布，并随张记账 `v0.3.3` 及后续版本内置分发。*

- **交易详情读取**：在 `transactions` 返回中新增 `version` 列（在 `<= 0.3.2` 旧宿主上自动回退），并新增由 `journals.transaction` 驱动的只读工具 `get_transaction`。
- **原地编辑交易**：新增两步式 `preview_edit_transaction` / `edit_transaction` 工具，受独立的 `allowed_writes: "transaction_edit"` 授权控制（需要张记账 `>= 0.3.3`）。
- **原地删除交易**：新增一步式 `delete_transaction` 工具，受 `allowed_writes: "transaction_delete"` 独立授权控制，未授权时默认隐藏，并带乐观锁与墓碑冲突保护。
- 配置与升级方法见 [MCP 服务器](/zh-cn/guides/mcp/)。

## v0.3.3 — 2026-12-22

- **插件原地编辑与删除交易能力**：Router 插件现可在 `allowed_writes` 中独立声明 `transaction_edit` 与 `transaction_delete` 写入权限（绝不从 `transaction` 继承），由宿主强制执行 `id` + `version` 乐观锁、墓碑冲突保护、HMAC 预览令牌与幂等键校验。
- **BQL 查询表新增 `version` 列**：`#transactions` 与 `#entries` 现暴露文件交易的 `version` 摘要，方便并发修改校验。
- **内置 `journals.transaction` 投影**：新增仅限插件宿主调用的单笔交易无损投影，返回未拆分的 `written_postings`、精确区分 `null` 与 `""` 的 `narration`、`has_time`、`version`、`raw_text` 与 `edit_drops_text`。见 [`journals.transaction`](/zh-cn/reference/builtin-queries/#journalstransaction)。
- **内置 `zhang-mcp` 升级至 `0.5.0`**。

## v0.3.2 — 2026-12-15 *（及 `zhang-mcp` v0.4.0 — 2026-12-14）*

- **锁 SHA-256 的远程 HTTPS 插件**：`plugin` 指令现支持加载锁定 `sha256` 摘要的远程 `.lua` 与 `.wasm` 模块，内置防 SSRF 逐跳下载、内容寻址持久化缓存（`<缓存目录>/remote/`），并可通过 `ZHANG_PLUGIN_REMOTE_HOSTS` 控制允许的下载主机。见[远程 HTTPS 插件](/zh-cn/reference/directives/plugin/#远程-https-插件)。
- **CLI 插件管理子命令（`zhang plugin`）**：新增 `zhang plugin install` 与 `zhang plugin fetch`，支持在 `fs`、`s3`、`web-dav`、`github` 后端上安装、原地升级（含 `include` 子文件）、摘要核验（`--sha256` / `--checksums`）以及离线核验或强制修复缓存（`--offline` / `--force`）。见 [`zhang plugin`](/zh-cn/reference/cli/#zhang-plugin)。
- **`zhang-mcp` 独立发布轨道（`mcp-v0.4.0`）**：`zhang-mcp` 通过 `mcp-v*` 标签独立发布并附带 `SHA256SUMS`，并借助宿主注入的 `zhang.host_version` 与 `zhang.supported_writes` 自动协商能力。

## v0.3.1 — 2026-12-14

- **插件价格写入能力**：新增 `WriteKind::Price`（`allowed_writes: "price"`），允许 Router 插件校验并追加 `price` 汇率指令。
- **MCP `add_price` 工具**：`zhang:mcp` 新增一步写入工具 `add_price`，在授予 `price` 写入权限时可记录货币/资产价格。见 [MCP 服务器](/zh-cn/guides/mcp/)。

## v0.3.0 — 2026-11-24

汇总了超过 350 项改动的大版本，覆盖账本记账校验、查询引擎、插件体系、预算与身份认证。**从 0.2.x 升级前请务必先阅读[升级到 0.3](/zh-cn/deployment/upgrading-to-0-3/)。**

- **兼容 Beancount 的校验与批次记账**：完整支持 `pad`、FIFO / LIFO / STRICT 批次匹配、按商品分别配平、分录级标记与元数据，以及更完善的账本错误码。见[批次与成本](/zh-cn/guides/lots-and-cost-basis/)和[错误码](/zh-cn/reference/error-codes/)。
- **原生 BQL 查询引擎（`/explore`）**：以原生精确十进制 BQL 引擎取代 DuckDB SQL 页面，支持 `SELECT`、`BALANCES`、`JOURNAL`、会计期间、`PIVOT BY`、`unnest()`、自动图表、CSV 导出、保存查询与 HTTP 内置查询。见[查询语言](/zh-cn/reference/query-language/)与[内置查询](/zh-cn/reference/builtin-queries/)。
- **Lua 5.4 与 WebAssembly 插件体系**：在 WebAssembly 插件之外新增免编译的嵌入式 Lua Router 与 Analyzer 插件、扩展表、服务端能力上限（`--plugins`、`ZHANG_PLUGIN_*`）、编译代码磁盘缓存（`zhang-wasmtime-cache`）以及 `zhang-plugin-sdk` Rust SDK。见[使用插件](/zh-cn/guides/plugins/)和 [Lua 插件](/zh-cn/guides/lua-plugins/)。
- **内置 MCP 服务器（`zhang:mcp`）**：内置位于 `/api/plugins/zhang-mcp/mcp` 的 Model Context Protocol 服务器，提供 12 个只读工具与按需开启的写入工具。见 [MCP 服务器](/zh-cn/guides/mcp/)。
- **预算迁移为官方插件 `zhang:budget`**：零基预算全面迁至内置 Lua 分析器插件，支持多币种精确换算与按月关闭状态。见[预算](/zh-cn/guides/budgets/)。
- **通行密钥与移动端登录**：以登录页取代浏览器 Basic 弹窗，新增 WebAuthn 通行密钥（`--passkey`）、跨重启持久化会话（`ZHANG_SESSION_SECRET`）以及带 PKCE 校验的移动端登录交接。见[身份认证](/zh-cn/deployment/authentication/)。
- **时区回退规则变更**：未写 `option "timezone"` 的账本改为依次读取 `TZ` 环境变量、系统时区，最后回退到 `UTC`（不再默认 UTC+8）。

## 早期里程碑

- **v0.2.0（2026-10-02）**：基于 `shadcn/ui` 重构全新网页界面并支持响应式抽屉与 PWA；`.zhang` 与 Beancount 解析器从 `pest` 迁移至 `nom`；新增 S3 数据源、通配符 `include`、OpenAPI 接口文档以及 Beancount 余额容差、批次标签与 `pushmeta`/`popmeta`。
- **v0.1.0 – v0.1.10（2024）**：首个公开版本系列，确立纯文本复式记账核心、Beancount 兼容、网页仪表盘、预算、货币、文档以及 WebDAV / GitHub 数据源。

---

## 完整发布历史

- [GitHub Releases](https://github.com/zhang-accounting/zhang/releases) — 各平台预编译二进制、独立 `zhang-mcp` 脚本与校验和文件。
- [`CHANGELOG.md`](https://github.com/zhang-accounting/zhang/blob/main/CHANGELOG.md) — 张记账核心完整变更日志。
- [`plugins/mcp/CHANGELOG.md`](https://github.com/zhang-accounting/zhang/blob/main/plugins/mcp/CHANGELOG.md) — `zhang-mcp` 完整变更日志。
- [升级指南](/zh-cn/deployment/upgrading/) — Docker 容器与预编译二进制的安全升级步骤。
