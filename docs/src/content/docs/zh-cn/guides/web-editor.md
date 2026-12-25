---
title: 网页编辑器
description: 直接在浏览器中编辑 .zhang 与 Beancount 账本文件，享受基于 WebAssembly 的语法高亮、无损格式化、实时诊断、智能补全、悬停卡片、代码折叠、文档大纲与跳转定义。
sidebar:
  order: 11
---

张记账的网页界面内置了源码编辑器，位于侧边栏的**编辑**页面（`/edit`）。它在按需加载的 Web Worker 中运行轻量级 WebAssembly 语法与语言引擎（`zhang-editor-wasm`，与 `zhang lsp` 共享 `zhang-syntax` 和 `zhang-lsp` 核心），无需在本地安装任何编辑器插件，即可为 `.zhang` 与 Beancount（`.bean`、`.beancount`、`.bc`）账本提供接近 IDE 的编辑体验。

![张记账网页编辑器（浅色主题），展示语义高亮、文档大纲与格式化工具栏](../../../../assets/screenshots/web-editor-light.png)

## 打开与切换文件

- 从导航栏进入**编辑**（或直接访问 `/edit`）。桌面端左侧展示账本的完整文件树；移动端在编辑器顶部提供浮动文件切换器。
- 支持通过 `/edit?file=<路径>&line=<行号>` 直达指定文件与行号。在总览的错误列表中点击**在编辑页中打开**时，就会通过该链接打开对应文件并把光标居中定位到指令所在行。
- 编辑器会自动从服务端识别账本方言（`zhang` 或 `beancount`），进入 `/edit` 时拉取 `GET /api/editor/context` 符号快照，并在每次保存或收到 SSE 重载事件后自动刷新。
- 缓冲区有未保存修改时，文件名旁和底部状态栏都会显示未保存标记；切换文件或离开页面前会弹出确认提示，避免意外丢弃修改。

:::note
Web Worker 与 `.wasm` 模块仅在你访问 `/edit` 时才会懒加载。浏览总览、流水等其他页面不会下载或启动编辑器引擎。
:::

## 语义语法高亮

编辑器支持全部 16 类语义 token（`comment`、`date`、`directive`、`flag`、`payee`、`narration`、`string`、`accountRoot`、`accountSegment`、`number`、`operator`、`commodity`、`tag`、`link`、`metaKey`、`punctuation`），采用高对比度配色并自动适配网页界面的浅色与深色主题。语法分析经过 40 ms 去抖，在中文等输入法组合（IME）期间暂停异步更新，并通过单调递增的文档版本号丢弃过期 Worker 响应，保证大文件输入流畅不闪烁。

![张记账网页编辑器（深色主题），展示语义高亮与大纲浮层](../../../../assets/screenshots/web-editor-dark.png)

## 无损格式化与保存时格式化

按 <kbd>Shift</kbd>+<kbd>Alt</kbd>+<kbd>F</kbd> 或点击底部工具栏的**格式化**按钮即可格式化：

- **整文件或选区格式化**：未选中文本时格式化整个文件；选中文本时，仅格式化与所选行相交的指令块。
- **无损且感知 CJK 宽度**：按东亚字符显示宽度对齐记账行的金额与货币列（默认最小对齐列为 `52`），同时原样保留注释、空行、原始数字写法、算术表达式以及尚未写完的语法错误块。
- **最小行级变更**：编辑器只下发变化行的最小 diff，而非整篇替换，因此光标位置稳定，并且可以用一次 <kbd>Ctrl</kbd>+<kbd>Z</kbd> / <kbd>Cmd</kbd>+<kbd>Z</kbd> 撤销整个格式化操作。

### 保存时格式化

底部状态栏中的**保存时格式化**开关**默认关闭**，避免保存时意外改动 Git diff 中无关的行。你的开关偏好会保存在浏览器的 `localStorage`（`zhang.rawEdit.formatOnSave`）中。

开启后，保存时会先执行整文件格式化（超时上限 2 秒），再提交给服务端。如果格式化失败或超时，张记账会按原文保存并弹出警告提示，绝不会阻塞保存或丢失修改。

## 保存与冲突保护

按 <kbd>Cmd</kbd>+<kbd>S</kbd>（macOS）/ <kbd>Ctrl</kbd>+<kbd>S</kbd>（Windows/Linux）或点击**保存**，即可写入文件并触发账本重载；点击**放弃修改**可将缓冲区恢复为上次保存的内容。

每次保存都会携带加载文件时记录的 `expected_sha256` 指纹。如果文件在你打开之后被其他操作改写过——例如在网页表单中记录了交易、上传了文档，或外部编辑器修改了磁盘文件——服务端会返回 HTTP `409`，编辑器会弹出冲突提示栏，让你选择**重新加载文件**或**继续编辑**，绝不静默覆盖外部改动。

## 实时诊断

编辑器在行号栏、行内波浪线与底部状态栏中合并展示两类诊断：

| 诊断来源 | 视觉标记 | 说明 |
| --- | --- | --- |
| **语法** | 红色波浪线与错误计数 | 由浏览器内的 `zhang-editor-wasm` 在输入过程中即时计算的行级语法错误。 |
| **账本** | 警告波浪线与警告计数 | 来自服务端账本校验的完整业务错误（`journals.errors`，单次最多拉取 2,000 条），在保存和重载后自动更新。 |

- 两类诊断在输入与输入法组合过程中都会随文档变更原生重映射，不会乱跳；删除出错的指令会立刻移除对应的账本诊断，撤销删除则自动恢复。
- 点击底部状态栏中的诊断计数徽章可跳转到下一处诊断（也可以使用 <kbd>F8</kbd> 跳转下一处诊断，或 <kbd>Cmd</kbd>/<kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>M</kbd> 打开诊断列表面板）。

## 智能补全

编辑器提供覆盖整个账本的上下文补全：

- **补全内容**：账户（支持别名与中文分段匹配）、货币（优先推荐 `operating_currency`）、交易对手、`#标签`、`^链接`（最近使用优先）、元数据键、指令关键字、选项以及预算名称。
- **自动与手动触发**：在非空白字符后输入时自动弹出（输入法组合期间暂停；当已输入文本与候选项完全一致时自动隐藏）；随时可按 <kbd>Ctrl</kbd>+<kbd>Space</kbd> 显式触发，包括空行和缩进行。
- **不误改的回车行为**：补全菜单打开时默认不预选第一项（`selectOnOpen: false`），因此在输入新标签或新账户名后直接按 <kbd>Enter</kbd> 会正常换行，而不会意外替换文本。按 <kbd>Tab</kbd> 接受首位候选项（无适用候选时回退为正常行缩进），或用 <kbd>↑</kbd>/<kbd>↓</kbd> 选中后按 <kbd>Enter</kbd> 确认，按 <kbd>Esc</kbd> 关闭。

## 悬停信息卡片

将鼠标悬停在符号上，即可查看自适应浅色/深色主题的详情卡片：

- **账户**：`使用中` / `已关闭` 状态徽章、别名、开立/关闭日期、允许的货币、各货币当前余额，以及跳转定义提示。
- **货币**：精度设置、以主货币计价的最新价格（含报价日期），以及跳转定义提示。
- **指令或选项**：语法格式与简短说明。

## 代码折叠

点击行号栏旁的折叠箭头，可折叠或展开以下区块：

- 多行**交易**块
- 指令下方的缩进**元数据**块
- 连续的**注释**块

已缓存的折叠范围会在编辑时随文本变化自动映射，输入过程中折叠标记不会闪烁。

## 可搜索文档大纲

点击编辑器顶部的**大纲**按钮（同时显示当前文件的符号总数），或按 <kbd>Cmd</kbd>+<kbd>Shift</kbd>+<kbd>O</kbd>（macOS）/ <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>O</kbd>（Windows/Linux）打开大纲浮层：

- 支持按符号名称、详情、指令类型（`transaction`、`open`、`close`、`commodity`、`price`、`balance`、`pad`、`budget`、`budget-add`、`budget-transfer`、`budget-close` 等；界面徽章会将其中四类缩写为 `txn`、`b-add`、`b-xfer`、`b-close`，筛选时请使用原始完整类型名）、日期或行号（例如 `L42` 或 `42`）实时筛选。
- 使用 <kbd>↑</kbd>/<kbd>↓</kbd> 选择条目并按 <kbd>Enter</kbd>（兼容输入法，确认中文候选词不会误触发跳转）或鼠标点击，即可直达对应行；按 <kbd>Esc</kbd> 关闭。

## 跳转到定义

从任意账户或货币引用直接跳转到对应的 `open` 或 `commodity` 定义行：

- 按住 <kbd>Cmd</kbd>（macOS）或 <kbd>Ctrl</kbd>（Windows/Linux）并将鼠标悬停在符号上可预览下划线链接，点击即可跳转；也可将光标置于符号上按 <kbd>F12</kbd>。
- **同文件跳转**：直接滚动并居中定位到定义行，并结合当前缓冲区的实时符号表，即使上方增删了未保存行，或刚刚新写了尚未保存的 `open` / `commodity` 指令，也能准确跳转。
- **跨文件跳转**：导航至 `/edit?file=<目标文件>&line=<行号>`。若当前文件有未保存修改，切换前会先提示确认。

## 快捷键速查表

| 操作 | macOS | Windows / Linux |
| --- | --- | --- |
| 保存文件并重载账本 | <kbd>Cmd</kbd>+<kbd>S</kbd> | <kbd>Ctrl</kbd>+<kbd>S</kbd> |
| 格式化文档或选区 | <kbd>Shift</kbd>+<kbd>Alt</kbd>+<kbd>F</kbd> | <kbd>Shift</kbd>+<kbd>Alt</kbd>+<kbd>F</kbd> |
| 打开文件大纲 | <kbd>Cmd</kbd>+<kbd>Shift</kbd>+<kbd>O</kbd> | <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>O</kbd> |
| 跳转到定义 | <kbd>Cmd</kbd>+点击 或 <kbd>F12</kbd> | <kbd>Ctrl</kbd>+点击 或 <kbd>F12</kbd> |
| 手动触发补全 | <kbd>Ctrl</kbd>+<kbd>Space</kbd> | <kbd>Ctrl</kbd>+<kbd>Space</kbd> |
| 接受首位补全 | <kbd>Tab</kbd>（或 <kbd>↑</kbd>/<kbd>↓</kbd> + <kbd>Enter</kbd>） | <kbd>Tab</kbd>（或 <kbd>↑</kbd>/<kbd>↓</kbd> + <kbd>Enter</kbd>） |
| 跳转到下一处诊断 | 点击状态栏诊断徽章 或 <kbd>F8</kbd> | 点击状态栏诊断徽章 或 <kbd>F8</kbd> |
| 打开诊断面板 | <kbd>Cmd</kbd>+<kbd>Shift</kbd>+<kbd>M</kbd> | <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>M</kbd> |

## 网页编辑器与 `zhang lsp` / VS Code 的选择

网页编辑器与 [`zhang lsp`](/zh-cn/guides/lsp-and-editors/) 底层共享同一套 `zhang-syntax` 和 `zhang-lsp` 引擎，高亮、无损格式化、补全、悬停、折叠、大纲与跳转定义的体验保持一致。你可以按场景选择：

| 对比维度 | 网页编辑器（`/edit`） | `zhang lsp` + VS Code / Neovim / Helix |
| --- | --- | --- |
| 部署成本 | 零配置，内置在 `zhang serve` 中 | 需要本地 `zhang` 二进制及编辑器配置或 VS Code `.vsix` |
| 远端数据源（`s3`、`web-dav`、`github`） | 开箱即用，经服务端直接读写 | 仅面向本地工作区文件 |
| 移动端 / 临时浏览器修改 | 支持 | 面向桌面编辑器 |
| 账本诊断刷新时机 | 语法即时；账本业务错误在保存/重载后刷新 | 语法即时；完整多文件账本检查在后台基于未保存缓冲实时刷新 |
| 自定义格式化对齐列（`--amount-column`） | 固定默认值（`52`） | 支持自定义（`0`–`200`） |
| 多文件重构、Git 工作流、自定义键位 | 每次专注单个文件 | 完整的本地编辑器与 Git 生态 |

## 相关页面

- [网页界面导览](/zh-cn/guides/web-ui/)：带图完整浏览网页界面的全部功能区。
- [LSP 与编辑器集成](/zh-cn/guides/lsp-and-editors/)：在 Visual Studio Code、Neovim、Helix 或 Zed 中配置 `zhang lsp`。
- [你的第一个账本](/zh-cn/getting-started/first-ledger/#网页界面导览)：快速上手并在网页界面中记录第一笔交易。
- [错误码](/zh-cn/reference/error-codes/)：了解各项账本诊断的触发原因与修复方式。
