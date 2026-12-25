---
title: 项目结构
description: 张记账仓库中的 crate 和文件夹，账本如何在其中流转，以及如何在本地构建、运行和测试张记账。
sidebar:
  order: 2
---

张记账由一个 Rust workspace、一个 React 网页界面和这个文档站点组成，全部位于 [zhang-accounting/zhang](https://github.com/zhang-accounting/zhang) 仓库中。本页是写给贡献者的地图。

## 仓库结构

| 路径 | Crate | 作用 |
| --- | --- | --- |
| `zhang-syntax/` | `zhang-syntax` | 零 IO 的共享词法、语义高亮 token、无损块偏移格式化器与行级语法诊断，同时服务张记账与 Beancount。 |
| `zhang-lsp/` | `zhang-lsp` | 基于 `zhang-syntax` 的零 IO 编辑器语言功能：补全、悬停、跳转到定义、折叠与大纲，所需的账本符号来自快照（`GET /api/editor/context`）。 |
| `zhang-ast/` | `zhang-ast` | 所有 crate 共用的指令类型（`Directive`、`Transaction`、`Posting`、`Account`、金额、日期），以及表示账本错误种类的 `ErrorKind`。 |
| `zhang-shared/` | `zhang-shared` | 原生与 WASM crate 共用的可移植逻辑：精确十进制算术（`decimal`）、价格估值（`prices`），以及插件宿主与 SDK 共享的插件 ABI 传输结构（`plugin_abi`）。 |
| `zhang-core/` | `zhang-core` | 加载账本：张记账文本格式的解析器和导出器（`src/data_type/text/`）、`DataSource` trait、选项、处理流水线（`src/pipeline/`）、记账、加载对每条指令的判定结果（`src/outcome.rs`），以及 WASM 插件运行时（`src/plugin/`，feature `plugin_runtime`，基于 [Extism](https://extism.org/)）。 |
| `extensions/beancount/` | `beancount` | Beancount 的解析器和导出器，用于以 `.bean`、`.beancount` 或 `.bc` 结尾的主文件。 |
| `zhang-query/` | `zhang-query` | 兼容 BQL 的查询引擎，在内存中已加载的账本上执行查询。 |
| `zhang-server/` | `zhang-server` | HTTP API（axum 和 gotcha，后者也负责生成 OpenAPI 描述）、身份认证（`src/auth/`）、文件监视和重新加载（`src/watch.rs`），以及网页界面：启用 `frontend` feature 时从 `frontend/dist` 嵌入。 |
| `zhang-cli/` | `zhang` | `zhang` 二进制文件（`src/main.rs`），包含 `zhang serve`、`zhang update`、`zhang plugin`、基于 stdio 的语言服务器子命令 `zhang lsp`（`src/lsp.rs`、`src/lsp/`），以及本地文件系统、S3、WebDAV 和 GitHub 的数据源，基于 [Apache OpenDAL](https://opendal.apache.org/)（`src/opendal.rs`）。 |
| `zhang-plugin-sdk/` | `zhang-plugin-sdk` | WASM 插件的 Rust SDK，`examples/` 中有五个示例插件（`balances`、`budget`、`guard`、`lots`、`summary`）。见[编写插件](/zh-cn/developers/writing-plugins/)。 |
| `zhang-testkit/` | `zhang-testkit` | 集成测试共用支撑库（仅 `tests/` 使用）：账本夹具、账本构造器、黄金文件比对以及张记账/Beancount 双语共享测试场景。 |
| `plugins/` | | 官方内置 Lua 插件：`plugins/budget/budget.lua`（`zhang:budget`）与 `plugins/mcp/`（`zhang:mcp` MCP 服务器、变更日志与说明）。 |
| `tools/lua-runtime/` | | 可复现构建脚本（`prepare.py`、`build.py`）、锁定工具链配置（`PINS.toml`）及随仓保存的 Lua 5.4.8 C 源码，用于编译内置 `lua-runtime.wasm`。 |
| `vendor/extism/` | `extism` | 通过 `[patch.crates-io]` 引入的带补丁 Extism 1.41.0 运行时，增强了线性内存与表上限、实例化超时控制及张记账共享 Wasmtime 代码缓存。 |
| `bindings/editor-wasm/` | `zhang-editor-wasm` | 供网页版源码编辑器使用的轻量 WebAssembly 绑定（高亮、无损格式化、语法诊断，以及 `zhang-lsp` 的语言功能），通过 `wasm-pack --target web` 构建。 |
| `bindings/wasm/` | `zhang-wasm` | 用 wasm-pack 编译为 WebAssembly 的解析器，供在线 Playground 使用。 |
| `editors/vscode/` | | 基于 `zhang lsp` 的薄壳 Visual Studio Code 扩展，支持 `.zhang` 与 Beancount 账本，提供语义高亮映射、轻量 TextMate 回退语法、单元测试与离线 `.vsix` 打包。见[LSP 与编辑器集成](/zh-cn/guides/lsp-and-editors/)。 |
| `frontend/` | | 网页界面：React、TypeScript、Vite 和 Tailwind CSS。 |
| `docs/` | | 本站点，用 Astro 和 Starlight 构建。见 `docs/README.md`。 |
| `scripts/` | | 辅助构建脚本，例如 `scripts/build-editor-wasm.sh`。 |
| `deploy/render/` | | 与仓库根目录 `render.yaml` Blueprint 配套的在线 Demo 构建与启动脚本（`build.sh`、`start.sh`）。 |
| `integration-tests/` | | 端到端测试用例：每个用例一个文件夹，包含一个账本以及它必须产生的 API 响应。 |
| `examples/` | | 一个示例账本，`examples/main.zhang`。 |
| `assets/` | | 仓库静态素材（如 `screenshot.png` 与 `TestFlight_Light.svg`）。 |

## 账本在代码中的流转

1. **读取。** `zhang serve` 为所选的后端构建数据源（`zhang-cli/src/opendal.rs`），并在一个阻塞线程上用服务器的选项（`zhang_server::analysis::load_options`）调用 `Ledger::load_with_options`（`zhang-core/src/ledger.rs`）。数据源读取主文件，用张记账解析器或 Beancount 解析器解析它，并顺着 `include` 指令（包括通配符）继续读取。结果是一组指令（`zhang-ast`），每条指令都带有它所在的文件和位置。
2. **选项与插件。** 首先应用选项。然后获取并注册 `plugin` 指令的模块（`zhang-core/src/plugin/`）。
3. **流水线。** 指令按日期排序，并依次经过 `zhang-core/src/pipeline/` 中的各个阶段：先是按声明顺序执行的 WASM 插件（processor 和 mapper），然后是内置阶段 `ActiveAccounts`、`Pad` 和 `BalanceCheck`。每个阶段都能看到整个指令流，可以修改它，也可以报告错误。
4. **折叠。** 账本把结果折叠一次（`zhang-core/src/ledger.rs` 中的 `Ledger::fold`，检查位于 `zhang-core/src/process/`），记下指令本身没有的信息（`zhang-core/src/outcome.rs`）：每笔交易和每个余额断言的 id、张记账处理指令的顺序、每个余额断言的检查结果，以及每个文档所在的位置。记账器（`zhang-core/src/booking/`）把记账行与批次进行匹配，每个问题都会成为一个带有 `ErrorKind` 的错误。
5. **查询与服务。** `zhang-query` 在已加载的账本上执行查询。`zhang-server` 在 `/api/` 下以 HTTP API 的形式提供账本（处理函数位于 `zhang-server/src/routes/`），在 `/openapi.json` 提供 OpenAPI 描述，把请求路由给 router 插件，并在文件变化时重新加载账本。
6. **网页界面。** `frontend/` 中的 React 应用通过根据 OpenAPI 描述生成的类型化客户端（`frontend/src/api/schemas.ts`）调用 API，并监听 `/api/sse`，在重新加载后刷新。

写入则沿相反方向进行：路由构建一条指令，数据类型把它导出为文本（张记账或 Beancount 语法），数据源把它追加到 `directive_output_path` 选项所指定的文件中，然后账本重新加载。

**只用 `zhang-core` 加载账本。** 预算由内置脚本 `zhang:budget`（`plugins/budget/budget.lua`）计算，它是一个分析器：需要插件运行时（`plugin_runtime` feature）和一个执行分析的宿主（`zhang_core::analysis::AnalysisHost`），后者由查询引擎提供。不带这两者、通过 `Ledger::load` 或 `Ledger::process` 用 `zhang-core` 加载账本的程序得不到预算：用到预算的账本会有一个 [`ExtensionUnavailable`](/zh-cn/reference/error-codes/#extensionunavailable) 错误，`reason` 为 `this zhang does not run the bundled zhang:budget script`（没有该 feature 时为 `this build has no plugin runtime`，例如 Playground），预算表会返回不可用的错误。要解释预算，请用 `Ledger::load_with_options` 和 `zhang serve` 使用的选项 `zhang_server::analysis::load_options(policy)` 加载，或者使用自己的 `LoadOptions`：在 `default_plugins` 中放入 `zhang_core::analysis::DefaultPlugin::budget()`，在 `analysis` 中放入一个 `AnalysisHost`。张记账没有其他的预算实现：RFC #698 P5 删除了原生预算代码，核心只把预算指令作为语法保留。

## 在本地构建和运行

你需要稳定版 Rust 工具链、`wasm32-unknown-unknown` target（`rustup target add wasm32-unknown-unknown`）、[wasm-pack](https://drager.github.io/wasm-pack/)（CI 固定为 0.13.1），以及 Node.js 22.22 或更高版本和 [pnpm](https://pnpm.io/) 9。插件 SDK 的测试也使用 `wasm32-unknown-unknown`；没有它时，这些测试在本地会被跳过。

在 `frontend/` 中运行 `pnpm dev` 或 `pnpm build` 之前，需先构建一次编辑器 WebAssembly 包（修改 `zhang-syntax`、`zhang-lsp` 或 `bindings/editor-wasm` 后也需重新运行）：

```shell
./scripts/build-editor-wasm.sh
```

`zhang-server` 的 `frontend` feature 会嵌入 `frontend/dist`，启用这个 feature 时该文件夹必须存在。如果你还没有构建网页界面，可以像 CI 一样创建一个空文件夹：

```shell
mkdir -p frontend/dist
```

开发服务器时，在示例账本上运行它。不启用 `frontend` feature 时，它只提供 API：

```shell
cargo run -p zhang -- serve examples --no-report
```

开发网页界面时，先按上面的方式在 8000 端口启动服务器，再启动 Vite 开发服务器，它会把 `/api` 代理到 `http://localhost:8000`（设置 `VITE_API_ENDPOINT` 可以使用其他地址）：

```shell
cd frontend
pnpm install
pnpm dev
```

然后打开 `http://localhost:3000`。

像发布工作流那样构建嵌入了网页界面的发布版二进制文件：

```shell
./scripts/build-editor-wasm.sh
cd frontend && pnpm install && pnpm build && cd ..
cargo build --release --bin zhang --features frontend
```

## 测试与检查

CI（`.github/workflows/build-latest.yml`）会在每个 pull request 上运行以下检查：

| 检查 | 命令 |
| --- | --- |
| Rust 测试 | 分三组运行的 `cargo nextest run`（`zhang-query`、`zhang-server`、其余部分）、`cargo test --doc`，以及 `cargo test -p zhang-core`（不含插件运行时） |
| 格式 | `cargo +nightly fmt --all -- --check` |
| Lint | `cargo clippy --all-features --all-targets -- -D warnings -D clippy::dbg_macro -A clippy::empty_docs`，针对 `--target wasm32-unknown-unknown` 检查 `zhang-plugin-sdk` 及全部五个示例插件（`guard`、`summary`、`lots`、`balances`、`budget`），以及 `editor-wasm` 任务中针对 `--target wasm32-unknown-unknown -p zhang-syntax -p zhang-editor-wasm` 的检查 |
| WebAssembly 绑定 | 在 `bindings/wasm` 中运行 `wasm-pack build`、`wasm-pack test --node` 与 `wasm-pack pack`；在 `bindings/editor-wasm` 中运行 `./scripts/build-editor-wasm.sh`、体积极限校验与 `wasm-pack test --node` |
| Lua 运行时 | 校验 `zhang-core/src/plugin/lua/lua-runtime.wasm.sha256`，并从 `tools/lua-runtime/` 重新编译 `lua-runtime.wasm` 验证逐字节一致 |
| 网页界面 | 在 `frontend` 中运行 `pnpm run prettier:check`、`pnpm lint`、`pnpm test` 和 `pnpm build`，并验证 `zhang-server --features frontend` 的 `.wasm` 嵌入与 MIME |
| 文档站点 | 在 `docs` 中运行 `pnpm install` 与 `pnpm build`（`astro check && astro build`） |
| VS Code 扩展 | 在 `editors/vscode` 中运行 `pnpm install --frozen-lockfile`、`pnpm run typecheck`、`pnpm run build`、`pnpm test` 与离线 `vsce package` 打包校验 |
| 拼写 | [typos](https://github.com/crate-ci/typos)，配置在 `_typos.toml` 中 |

Rust 测试包含 `integration-tests/` 中的端到端用例。每个文件夹包含一个 `main.zhang` 或 `main.bean`，以及一个 `validations.json`：一组 API URI，每个 URI 带有若干 JSONPath 表达式及其必须返回的值。网页界面也有单元测试：在 `frontend` 中运行 `pnpm test`。测试如何分层、新测试放在哪里以及它们遵循的约定，见[测试](/zh-cn/developers/testing/)页。

`docs` 任务会在每个 pull request 上运行 `astro check && astro build`，在合入前校验类型与页面构建（不包含站内死链检查）；部署到 Cloudflare Pages 仅在推送到 `main` 和 `develop` 时触发。本地预览方式见 `docs/README.md`。

## 从哪里入手

- **语法**：张记账的解析器和导出器在 `zhang-core/src/data_type/text/`，Beancount 的在 `extensions/beancount/`。
- **新的检查或错误**：在 `zhang-ast/src/error.rs` 中为 `ErrorKind` 添加一个变体，并在 `zhang-core` 的某个流水线阶段或 `process` 处理函数中报告它。把它的消息添加到 `frontend/public/locales/*/translation.json` 的 `ERROR` 中，并在[错误码](/zh-cn/reference/error-codes/)中添加一节。
- **API 接口**：`zhang-server/src/routes/` 中的处理函数，在 `zhang-server/src/lib.rs` 中注册。然后在 `frontend` 中运行 `pnpm api` 重新生成类型化客户端，它会从正在运行的服务器读取 `http://localhost:8000/openapi.json`。错误用 `ServerError`（`zhang-server/src/error.rs`）返回：所有 API 错误（包括提取器的拒绝）都使用同一个 JSON 正文 `{"message": "..."}`，网页界面会显示它。
- **查询语言**：`zhang-query`，以及[查询语言参考](/zh-cn/reference/query-language/)。
- **网页界面的页面**：`frontend/src/pages/`，路由在 `frontend/src/router.tsx`，导航在 `frontend/src/layout/nav-links.ts`，文本在 `frontend/public/locales/en/` 和 `frontend/public/locales/zh/`。
- **插件**：[编写插件](/zh-cn/developers/writing-plugins/)以及 `zhang-plugin-sdk/examples/` 中的示例。
- **账本读取方面的 bug**：在 `integration-tests/` 中添加一个能复现它的用例。
