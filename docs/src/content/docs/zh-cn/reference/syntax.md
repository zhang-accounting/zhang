---
title: 账本语法总览
description: 张记账与 Beancount 账本的文件级语法规则——编码、方言选择、注释、日期时间、字符串转义、数字与表达式、缩进、标识符及全部指令速查索引。
---

本页集中说明张记账账本文件的词法与文件级语法规则。各条指令的完整语法与语义见[指令参考](/zh-cn/reference/directives/options/)，Beancount 迁移差异见[从 Beancount 迁移](/zh-cn/getting-started/from-beancount/)。

## 文件编码与方言

- **UTF-8 文本**：账本文件必须是合法的 UTF-8 文本。非 UTF-8 文件会导致加载失败（`InvalidUtf8`），且无法在网页编辑器中打开。换行符同时支持 LF（`\n`）与 CRLF（`\r\n`）。
- **字节顺序标记（BOM）**：文件开头的 UTF-8 BOM（`U+FEFF`）在加载时会自动剥离，通过网页编辑器或 `PUT /api/files/{file_path}` 保存时会原样保留。
- **方言判定**：张记账仅根据 `--endpoint` 指定的主入口文件扩展名（默认 `main.zhang`）**一次性**确定整本账本的方言：

| 主文件扩展名 | 方言 | `GET /api/info` 返回的 `format` |
| --- | --- | --- |
| `.zhang` | 张记账（Zhang） | `zhang` |
| `.bean`、`.beancount`、`.bc` | Beancount | `beancount` |

其他扩展名（或无扩展名）会在启动加载时报错 `UnknownLedgerFormat`。通过 `include` 引入的所有子文件统一沿用主文件的方言，不受子文件自身扩展名影响。

## 注释

注释既可以独占整行（行首可带空格或制表符），也可以作为行尾注释出现在指令、记账行或元数据行的末尾。

| 前缀 | `.zhang` 方言 | Beancount 方言 | 说明 |
| --- | --- | --- | --- |
| `;` | 支持 | 支持 | 张记账与 Beancount 通用标准注释前缀。 |
| `#` | 支持 | 支持 | 在 `.zhang` 中，行首或记账行空白后的 `#` 始终表示注释；交易首行与 `note`/`document` 中的 `#标签` 为标签。 |
| `//` | 支持 | 支持 | C 风格行注释。 |
| `*` | **不支持** | 支持 | 在 `.zhang` 中，`*` **永远不是**注释前缀，它只作为标记使用，顶层以 `*` 开头的行会报语法错误；在 Beancount 文件中，`*` 可作注释（兼容 Org-mode 标题）。 |

```zhang
; 顶层注释
# 这也是注释
// 这也是注释

2026-01-15 open Assets:Bank:Checking CNY  ; 指令行尾注释
```

在 Beancount 交易内部，带空格的记账行标记（如 `* Assets:Cash -10 USD` 或 `# Assets:Cash -10 USD`）会先于注释被解析为记账行，而不带空格的缩进 `*说明` 仍视为注释。在 `.zhang` 中，`#` 不能用作记账行标记。

## 日期与时间

日期按公历规则校验（含闰年）。年份必须为 4 位数字，月份和日期支持 1 至 2 位数字（推荐写成 `2026-01-05`，`2026-1-5` 也可解析）。

| 写法 | 示例 | `.zhang` 方言 | Beancount 方言 |
| --- | --- | --- | --- |
| 仅日期 | `2026-01-15` | 支持 | 支持 |
| 日期 + 时:分 | `2026-01-15 09:30` | 支持 | 不支持（改用 `time` 元数据） |
| 日期 + 时:分:秒 | `2026-01-15 09:30:45` | 支持 | 不支持（改用 `time` 元数据） |

- 在 `.zhang` 文件中，指令、交易以及批次成本规格（`{150 USD, 2026-01-15 09:30}`）均支持带时间的写法。
- 在 Beancount 文件中，指令日期和批次成本日期均为纯日期；如需记录时间，可写在 `time: "09:30:00"` 元数据中，张记账会自动提升到指令上——但 `balance`、`pad` 和 `close` 除外，这三条指令上的 `time` 始终保留为普通元数据（例如 Beancount 的 `balance` 断言一律在该日期开始时检查，见[余额与补齐](/zh-cn/reference/directives/balance/)）。
- 日期时间所对应的时区按以下优先级解析：[`option "timezone"`](/zh-cn/reference/directives/options/#timezone) → `TZ` 环境变量 → 系统时区 → `UTC`。

## 字符串与转义规则

字符串用英文双引号（`"..."`）包裹，两种方言共用同一套解码器：

- **标准 JSON 转义**：`\"`、`\\`、`\/`、`\b`、`\f`、`\n`、`\r`、`\t` 以及 `\uXXXX`（四位十六进制数，支持 UTF-16 代理对）。
- **兼容旧版转义**：仍可解码旧版张记账曾输出的 `\$`（`$`）、`` \` ``（`` ` ``）、`\a`（BEL）、`\v`（VT）、`\e`（ESC）以及 `\u{H}`（1 至 6 位十六进制数）。
- **未知转义**：其他 `\X`（例如正则表达式中的 `\d+`）会按原样保留为 `\X` 两个字符。注意 Python Beancount 会去掉反斜杠。
- **语法错误**：非法的 `\u` 转义（非十六进制字符、空 `\u{}`、超过 6 位、大于 `10FFFF` 或孤立代理项）以及未闭合字符串（例如 `"abc\"`，其中 `\"` 转义了引号）都会在对应位置报解析错误。
- **导出规则**：写回 `.zhang` 文件时，张记账仅转义 `"`、`\`、`\n`/`\t`/`\r`，并将其他控制字符、双向控制符及不可见字符写为 `\uXXXX`；写回 Beancount 文件时，仅输出 Python Beancount 可解码的转义（`\"`、`\\`、`\n`、`\t`、`\r`、`\b`、`\f`）。

### 裸值（不带引号的值）

元数据值允许不加引号——包括裸词（`USD`、`TRUE`、`2026-01-15`）、账户名（`Assets:Bank`）、金额（`10 USD`）以及数字/算术表达式（`1,000`、`(1 + 2) * 3`）。裸词和账户名在遇到空白字符或 `" : ( ) ,` 时终止；由于 `;` 包含在裸词和账户名的字符集内，行尾 `;` 注释前必须留空格（若写成 `currency: USD; note`，解析出的值会是 `USD;`，只有数字和金额才会在紧跟的 `;` 前直接结束）。尽管解析器在少数指令位置（如 `option`、`document`）也接受单词裸字符串，但为清晰起见及保持 Beancount 兼容，建议一律使用双引号。

## 数字与算术表达式

凡是需要数值的地方（记账行金额、价格、余额断言、成本规格、裸数字元数据），张记账均支持十进制字面量与内联算术表达式：

- **分组分隔符**：整数部分首位数字之后可插入逗号（`,`）或下划线（`_`）（如 `1,234,567.89`、`1_000_000`）。
- **科学计数法**：支持 `e` 或 `E` 加可选 `+`/`-` 指数（如 `1e-4`、`2.5E6`）。
- **算术表达式**：支持一元负号 `-`、二元 `+`、`-`、`*`、`/` 与括号 `(...)`；乘除优先级高于加减，同级从左到右结合。

```zhang
2026-01-15 * "聚餐 AA"
  Expenses:Food:Dining   (128.50 + 18.00) / 3 CNY
  Assets:Bank:Checking
```

### 精度与上限

- **精确十进制运算**：加、减、乘运算保持精确；除法按银行家舍入（round-half-even）保留 **28 位有效数字**（与 Beancount 使用的 Python 默认十进制上下文一致）。例如 `1 / 3` 的结果为 `0.3333333333333333333333333333`。
- **数值上限**：每个数字字面量和表达式操作数的总位数不得超过 **999,999** 位，指数绝对值不得超过 **±999,999**。超出范围（`number out of range`）或除以零（`division by zero`）会在对应操作数处报解析错误。
- **普通小数输出**：张记账导出数字时（写回账本文件、HTTP API 响应、插件负载等）始终输出保留小数位数的普通十进制格式，不输出科学计数法。

## 缩进、元数据、标签与链接

### 缩进与制表符

缩进按列宽计算：每个空格计为 1 列，每个制表符（`\t`）推进到下一个 **4 列的整数倍**。

### 指令与交易元数据

指令下方的缩进 `key: value` 行为该指令附加元数据：

- **键名**：可为裸词（不含空白与 `" : ( ) ,`，且不以 `;`、`#`、`//`、`*` 开头），或双引号字符串（`"invoice-no": "INV-42"`）。
- **顺序与重复键**：元数据保留书写顺序，并允许同名键重复出现（例如多条 `document:` 或 `budget:`）。
- **非交易指令**：所有带日期指令（`open`、`close`、`balance`、`pad`、`commodity`、`price`、`note`、`document`、`event`、`query`、`custom`、`budget*`）以及 `plugin` 指令后均可紧跟缩进元数据行。
- **交易内部归属规则**：
  - 在 `.zhang` 文件中，只有当元数据行的缩进宽度**严格大于**其前一条记账行的缩进宽度时，才归属到该**记账行**；其余情况（位于第一条记账行之前，或与前一条记账行缩进相同/更浅），均归属到**整笔交易**。
  - 在 Beancount 文件（`.bean`、`.beancount`、`.bc`）中，第一条记账行之前的元数据归属整笔交易，而记账行之后的元数据一律归属前一条记账行，不看缩进（符合条件的 `time` 元数据除外）。详见[哪些行属于记账行](/zh-cn/reference/directives/transaction/#哪些行属于记账行)。

```zhang
2026-01-15 * "咖啡店" "早间拿铁" #travel ^trip-2026
  receipt: "R-1001"           ; 交易元数据
  Expenses:Food:Coffee  32 CNY
    note: "燕麦奶"            ; 记账行元数据（缩进比上方记账行更深）
  Assets:Bank:Checking
  source: "manual"            ; 交易元数据（与上方记账行同级缩进）
```

### 标签与链接

`#标签` 与 `^链接` 可写在交易首行以及 `note`、`document` 指令末尾；名称为不含空白和 `" : ( ) ,` 的裸词。

## 标识符字符集

### 账户名

账户名由五个区分大小写的根账户名之一，加上至少一段冒号分隔的子段构成：

```text
(Assets | Liabilities | Equity | Income | Expenses) (":" <子段>)+
```

- 根账户后必须至少有一级子段（单独的 `Assets` 非法）。
- 在 `.zhang` 中，子段允许包含除空白字符与 `" : ( ) ,` 之外的任意字符，支持中文和 Unicode（例如 `Assets:银行:活期`）。
- 若需与 Python Beancount 互通，每级子段建议使用以大写字母或数字开头的 ASCII 字母、数字和 `-`（见[账户](/zh-cn/reference/directives/account/)与[从 Beancount 迁移](/zh-cn/getting-started/from-beancount/)）。

### 商品（货币）名

商品或货币名必须以 ASCII 字母（`A`–`Z`、`a`–`z`）开头，后续可包含零个或多个 ASCII 字母、数字、`.`、`_`、`-` 或 `'`：

```text
[A-Za-z][A-Za-z0-9._'-]*
```

例如 `CNY`、`USD`、`AAPL`、`BRK.B`、`VOO_USD`。解析器允许小写字母，但推荐使用全大写以保持规范及兼容 Python Beancount。见[商品](/zh-cn/reference/directives/commodity/)。

## 全部指令速查索引

### 无日期指令

| 指令 | 支持方言 | 说明 | 详细参考 |
| --- | --- | --- | --- |
| `option` | Zhang、Beancount | 设置账本选项（`operating_currency`、`timezone`、`features.plugin` 等）。 | [选项](/zh-cn/reference/directives/options/) |
| `include` | Zhang、Beancount | 按相对路径或通配符（`*`）引入其他账本文件。 | [包含文件](/zh-cn/reference/directives/include/) |
| `plugin` | Zhang、Beancount | 声明本地插件、内置插件（`zhang:*`）或锁 SHA-256 的远程 HTTPS 插件。 | [插件](/zh-cn/reference/directives/plugin/) |
| `pushtag` / `poptag` | 仅 Beancount | 为后续交易压入或弹出默认 `#标签`。 | [交易（Beancount 兼容性）](/zh-cn/reference/directives/transaction/#beancount-兼容性) |
| `pushmeta` / `popmeta` | 仅 Beancount | 为后续指令压入或弹出默认元数据。 | [交易（Beancount 兼容性）](/zh-cn/reference/directives/transaction/#beancount-兼容性) |

### 带日期指令

| 指令 | 支持方言 | 说明 | 详细参考 |
| --- | --- | --- | --- |
| 交易（`*`、`!`、`txn` 等） | Zhang、Beancount | 记录包含记账行、成本、价格、标签与链接的复式记账交易。 | [交易](/zh-cn/reference/directives/transaction/) |
| `open` / `close` | Zhang、Beancount | 开立账户（可指定允许币种与记账方法）或关闭账户。 | [账户](/zh-cn/reference/directives/account/) |
| `commodity` | Zhang、Beancount | 声明商品/货币及其精度、舍入规则、前后缀与分组元数据。 | [商品](/zh-cn/reference/directives/commodity/) |
| `balance` / `pad` | Zhang、Beancount | 断言账户余额（支持 `~` 容差；Zhang 支持 `with pad`）或自动补齐差额。 | [余额与补齐](/zh-cn/reference/directives/balance/) |
| `price` | Zhang、Beancount | 记录某一日期的商品汇率或市场报价。 | [价格](/zh-cn/reference/directives/price/) |
| `note` / `event` | Zhang、Beancount | 为账户添加带日期备注，或记录具名事件。 | [备注与事件](/zh-cn/reference/directives/note-and-event/) |
| `document` | Zhang、Beancount | 将票据或附件文件关联到指定账户。 | [文档](/zh-cn/reference/directives/document/) |
| `query` | Zhang、Beancount | 在账本中保存具名 BQL 查询，供网页界面与 API 调用。 | [查询](/zh-cn/reference/directives/query/) |
| `custom` | Zhang、Beancount | 记录自定义带日期条目或随时间变化的插件配置。 | [自定义指令](/zh-cn/reference/directives/custom/) |
| `budget`、`budget-add`、`budget-transfer`、`budget-close` | Zhang（Beancount 中写为 `custom "budget*"`） | 创建预算信封、分配资金、在预算间划转与关闭预算。 | [预算](/zh-cn/reference/directives/budget/) |

## 相关页面

- [选项](/zh-cn/reference/directives/options/) — 全部内置 `option` 键及默认值。
- [错误码](/zh-cn/reference/error-codes/) — 阻止加载的语法错误与全部记账错误码。
- [从 Beancount 迁移](/zh-cn/getting-started/from-beancount/) — 张记账与 Beancount 的完整差异对照。
