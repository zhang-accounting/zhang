---
title: LSP 与编辑器集成
description: "使用内置的 zhang lsp 语言服务器连接 Visual Studio Code、Neovim、Helix 和 Zed，获得语义高亮、无损格式化、补全、悬停与实时诊断。"
sidebar:
  order: 12
---

张记账自 `v0.3.4` 起内置了符合 Language Server Protocol（LSP）规范的语言服务器 `zhang lsp`，通过标准输入输出（`stdio`）通信，同时支持张记账（`.zhang`）与 Beancount（`.bean`、`.beancount`、`.bc`）账本。

前台交互请求（语义高亮、无损格式化、补全、悬停、跳转到定义、文档大纲和折叠）直接基于与[网页编辑器](/zh-cn/guides/web-editor/)共享的 `zhang-syntax` 与 `zhang-lsp` 核心在内存缓冲区上即时响应；完整的多文件账本分析则在后台去抖线程中叠加未保存缓冲运行，既保证编辑低延迟，又能自动更新记账错误与符号快照。

## 支持的能力

| 能力 | LSP 方法 | 行为说明 |
| --- | --- | --- |
| 语义高亮 | `textDocument/semanticTokens/full` | 发布全部 16 类语义 token（`comment`、`date`、`directive`、`flag`、`payee`、`narration`、`string`、`accountRoot`、`accountSegment`、`number`、`operator`、`commodity`、`tag`、`link`、`metaKey`、`punctuation`）。 |
| 无损格式化 | `textDocument/formatting`、`textDocument/rangeFormatting` | 按 CJK 显示宽度对齐记账行金额与币种列，完整保留注释、空行、数字分隔符、算术表达式以及未写完的语法错误块。 |
| 智能补全 | `textDocument/completion` | 基于上下文补全账户、币种、交易对手、`#标签`、`^链接`、元数据键、指令、选项与预算（触发字符 `:`、`#`、`^`、`"`）。 |
| 悬停信息 | `textDocument/hover` | 展示账户状态与余额、币种精度与最新价格，以及指令和选项的语法说明。 |
| 跳转到定义 | `textDocument/definition` | 跨 `include` 文件从账户或币种跳转到对应的 `open` / `commodity` 定义行。 |
| 大纲与折叠 | `textDocument/documentSymbol`、`textDocument/foldingRange` | 生成指令与交易大纲，支持折叠多行交易块与注释段。 |
| 实时诊断 | `textDocument/publishDiagnostics` | 合并即时语法诊断（`zhang-syntax`）与完整账本业务校验（`zhang`）。 |

## 运行 `zhang lsp`

先确认已安装的 `zhang` 二进制包含 `lsp` 子命令：

```shell
zhang lsp --help
```

### 命令行参数

| 参数 | 默认值 | 说明 |
| --- | --- | --- |
| `--root <DIR>` | 自动发现 | 显式指定账本根目录，覆盖工作区根目录探测。 |
| `--entry <FILE>` | 自动发现 | 相对于账本根目录的主入口文件（例如 `main.zhang` 或 `main.bean`）。 |
| `--amount-column <N>` | `52` | 记账行金额与币种对齐的最小显示列（夹紧在 `0`–`200` 之间）；单笔交易账户更长时会自动外扩。 |
| `--plugins <off\|read\|all>` | `read` | 后台账本分析的插件策略：`off` 禁用全部插件；`read` 以只读离线方式运行本地和已缓存插件，不下载远端插件也不写盘；`all` 启用写级别插件与固定哈希远端插件下载，同时保持运行时网络主机禁用。 |

### 入口文件与方言发现顺序

`zhang lsp` 按以下优先级确定主入口文件：

1. 显式命令行参数（`--root` / `--entry`）。
2. 客户端在 `initializationOptions.entryFile` 中传入的入口路径。
3. 工作区根目录（`workspaceFolders` 或 `rootUri`）下依次探测 `main.zhang`、`main.bean`、`main.beancount`、`main.bc`。
4. 从首个打开的账本文件所在目录向上级目录查找（最多向上 16 层）。
5. 单文件回退：直接按当前文件扩展名独立分析。

通过 `include` 引入的所有子文件统一沿用主入口文件的方言（张记账或 Beancount）。

:::note
`zhang lsp` 仅向 `stdout` 输出 JSON-RPC 协议帧，日志全部输出到 `stderr`。如需排错，可在编辑器环境中设置 `ZHANG_LOG=debug`（或 `RUST_LOG=debug`）并在 LSP 输出面板中查看日志。如果环境中设置了 `EXTISM_ENABLE_WASI_OUTPUT`，请取消该变量或传入 `--plugins off`，避免插件输出干扰 JSON-RPC 帧。
:::

## Visual Studio Code

仓库在 `editors/vscode/` 提供了薄壳 VS Code 扩展，通过 stdio 启动 `zhang lsp`，默认为 `[zhang]` 与 `[beancount]` 开启 `editor.semanticHighlighting.enabled` 并将全部 16 类语义 token 映射为标准 TextMate scope，同时内置轻量 TextMate 回退语法（在服务器启动前或关闭语义高亮时生效）与 `language-configuration.json`（支持 `;` 注释切换、引号与括号配对及交易行缩进）。

### 本地构建与离线安装（`.vsix`）

该 VS Code 扩展目前尚未上架 Visual Studio Marketplace 或 Open VSX，GitHub Releases 也不附带预编译 `.vsix` 安装包。请先安装 `zhang` CLI（`v0.3.4` 或更高版本）并确保它在 `PATH` 中（见[安装](/zh-cn/getting-started/installation/)），然后克隆仓库并使用 Node.js 与 pnpm 9 本地打包并离线安装：

```shell
cd editors/vscode
pnpm install --frozen-lockfile
pnpm run build
pnpm exec vsce package --no-dependencies --out /tmp/zhang-vscode.vsix
code --install-extension /tmp/zhang-vscode.vsix
```

也可以在 VS Code 命令面板中执行 **Extensions: Install from VSIX...**，直接选择 `/tmp/zhang-vscode.vsix` 完成安装。

### 扩展配置项

| 配置项 | 类型 | 默认值 | 说明 |
| --- | --- | --- | --- |
| `zhang.lsp.path` | `string` | `"zhang"` | `zhang` CLI 可执行文件路径，支持 `PATH` 查找、前导 `~` 展开以及相对于首个工作区文件夹的相对路径。 |
| `zhang.lsp.entryFile` | `string` | `""` | 相对于工作区根目录的主入口文件（多根工作区按首个工作区文件夹解析，例如 `main.zhang` 或 `main.bean`）；留空则自动探测。 |
| `zhang.lsp.args` | `string[]` | `[]` | 附加到 `zhang lsp` 之后的额外命令行参数（例如 `["--root", "/path/to/ledger"]`）。请勿重复传入已由专用配置项管理的 `--amount-column`、`--plugins` 或 `--entry`（当已设置 `zhang.lsp.entryFile` 时），否则 `zhang lsp` 会因参数重复而报错退出。 |
| `zhang.format.amountColumn` | `integer` | `52` | 记账行金额与币种对齐的最小显示列（`0`–`200`）。 |
| `zhang.lsp.plugins` | `"off" \| "read" \| "all"` | `"read"` | 传给 `zhang lsp --plugins` 的插件执行策略。 |

扩展在每个窗口运行单个语言服务器，因此 `zhang.lsp.entryFile` 与 `zhang.format.amountColumn` 为窗口级配置；在多根工作区中，相对路径统一按首个工作区文件夹解析。修改上述任意配置项都会自动重启语言服务器；你也可以在命令面板中手动运行 **Zhang: Restart Language Server**（`zhang.lsp.restart`）。

## 其他编辑器

`zhang lsp` 遵循标准 LSP 3.17（stdio），任何支持 LSP 的编辑器都可以直接接入。

### Neovim

Neovim 0.11+ 内置 LSP 配置示例（`init.lua`）：

```lua
vim.filetype.add({
  extension = {
    zhang = 'zhang',
    bean = 'beancount',
    beancount = 'beancount',
    bc = 'beancount',
  },
})

vim.lsp.config('zhang_lsp', {
  cmd = { 'zhang', 'lsp', '--amount-column', '52', '--plugins', 'read' },
  filetypes = { 'zhang', 'beancount' },
  root_markers = { 'main.zhang', 'main.bean', 'main.beancount', 'main.bc', '.git' },
  -- 可选：当主入口不是默认文件名时指定相对路径
  -- init_options = { entryFile = 'ledgers/main.zhang' },
})

vim.lsp.enable('zhang_lsp')
```

### Helix

在 `~/.config/helix/languages.toml` 中添加语言服务器与语言配置：

```toml
[language-server.zhang-lsp]
command = "zhang"
args = ["lsp", "--amount-column", "52", "--plugins", "read"]
# 可选：
# config = { entryFile = "ledgers/main.zhang" }

[[language]]
name = "zhang"
scope = "source.zhang"
file-types = ["zhang"]
comment-token = ";"
roots = ["main.zhang", ".git"]
language-servers = ["zhang-lsp"]
auto-format = true

[[language]]
name = "beancount"
file-types = ["bean", "beancount", "bc"]
comment-token = ";"
roots = ["main.bean", "main.beancount", "main.bc", ".git"]
language-servers = ["zhang-lsp"]
```

### Zed（需配套 Zed 扩展）

Zed 的 `settings.json` 中 `lsp` 字段仅用于覆盖已有 Zed 扩展注册的语言服务器，无法仅靠 `settings.json` 注册新语言，本仓库目前暂未提供 Zed 扩展。若你已安装注册了 `zhang` / `beancount` 语言及 `zhang-lsp` 的配套 Zed 扩展，可在 `settings.json` 中按如下方式覆盖二进制路径、参数与 `initialization_options`：

```json
{
  "lsp": {
    "zhang-lsp": {
      "binary": {
        "path": "zhang",
        "arguments": ["lsp", "--amount-column", "52", "--plugins", "read"]
      },
      "initialization_options": {
        "entryFile": "main.zhang"
      }
    }
  }
}
```

:::tip
如果你的主账本文件名不是 `main.zhang`（例如 `ledger.zhang`），请在 `initialization_options` 中设置 `entryFile` 或通过 `--entry ledger.zhang` 指定，这样跨文件补全、悬停、跳转定义与完整账本诊断才能加载整棵 `include` 文件树。
:::
