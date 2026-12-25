---
title: 编写插件
description: 如何用 Rust SDK 为张记账编写 WASM 插件，以及插件 ABI v1 参考：plugin 指令及其能力、阶段顺序、配置键、宿主函数、确定性、custom 指令配置、router 插件，以及分析器和它们的表。
sidebar:
  order: 1
---

插件是一个 WebAssembly 模块，张记账在加载账本时，或者在 HTTP 请求到达它时运行它。用插件可以：

- **转换**账本：添加、修改或删除指令，例如生成周期性交易、拆分支出或给条目打标签；
- **校验**账本：在账本的错误列表中报告问题，而不做任何修改；
- **提供**页面和数据：响应 `/api/plugins/{name}` 下的 HTTP 请求，例如一份自定义报表；
- **分析**账本：根据加载完成的账本计算并发布可供查询的表，以及诊断。

插件基于 [Extism](https://extism.org/) 构建，所以任何有 Extism plug-in kit 的语言都可以使用。本指南使用 Rust SDK `zhang-plugin-sdk`，并为其他所有人记录了它底层的 ABI。

:::caution[信任]
插件能看到你的整个账本。只声明你信任的插件，并且只授予每个插件它所需要的能力。
:::

## 启用插件

插件默认关闭。在账本中开启它们：

```zhang
option "features.plugin" "true"
```

`features.plugins` 也可以。没有这个选项时，`plugin` 指令会被忽略，它们的模块也从不会被读取。

## `plugin` 指令

```zhang
plugin "plugins/guard.wasm" "strict"
  threshold: "500 CNY"
  allowed_paths: "guard"
  timeout: "10s"
```

- 第一个值是模块。张记账通过账本的数据源读取它，所以路径相对于账本根目录，并且对存放在 S3、WebDAV 或 GitHub 上的账本同样适用。
- 之后的值是**位置参数**（这里是 `"strict"`）。Beancount 的 `plugin "module" "config"` 就是这样传递它的配置字符串的。
- 元数据行包含张记账授予插件的**能力**（见下文）以及插件自己的**配置**（这里是 `threshold`）。

以 `zhang.` 开头的元数据键保留给张记账设置的值。

### 能力

除非它的指令授予，插件在自己的内存之外什么也做不了，而且运行它的服务器会为每项授予设置上限（[服务器允许的范围](/zh-cn/reference/directives/plugin/#服务器允许的范围)）：默认没有主机、每次调用最多 30 秒、只读。编写插件时要能应对比指令请求的更少的能力，并在插件文档中说明运维者需要允许什么。

| 元数据 | 授予 | 默认值 |
|---|---|---|
| `allowed_hosts` | 向这些主机发起 HTTP 请求，限于 `ZHANG_PLUGIN_ALLOWED_HOSTS` 允许的主机，只发往公网地址，并且不跟随重定向。多个主机时重复这个键。 | 完全不能联网 |
| `allowed_paths` | 对账本中这些文件和目录的只读访问。多个时重复这个键。 | 不能访问文件 |
| `timeout` | 对插件的一次调用最多可以运行多久：整数秒（`"90"`），或者带单位 `ms`、`s`、`m` 或 `h` 的数字（`"500ms"`、`"2m"`），最长一天，并且不超过 `ZHANG_PLUGIN_MAX_TIMEOUT` | 60 秒，不超过 `ZHANG_PLUGIN_MAX_TIMEOUT`（未设置时为 30 秒） |
| `seed` | 不授予任何东西；任意文本，混入插件的[种子](#确定性) | 无 |
| `stage` | 插件的 processor 和 mapper 在哪个阶段运行：`"booked"`，在张记账完成记账之后；或 `"raw"`，在记账之前，看到的是按原样写下的交易（见[阶段顺序约定](#阶段顺序约定)） | `"booked"` |

无效的 `timeout`、`allowed_paths` 或 `stage` 值会在该指令上报告为 [`ParseInvalidMeta`](/zh-cn/reference/error-codes/#parseinvalidmeta) 错误，插件则使用默认值。

#### `allowed_paths`

```zhang
plugin "plugins/receipts.wasm"
  allowed_paths: "documents"
  allowed_paths: "statements/2024.csv"
```

- 每个值是一个文件或目录，相对于账本根目录，用 `/` 分隔。`"."` 授予整个根目录。
- 目录会授予其下的所有内容，按路径组成部分逐段比较：`documents` 不会授予 `documents-private/`。
- **点规则：** 在授予的路径之下，隐藏名称（以 `.` 开头的名称）只有在某个值明确写出它时才可读取。所以 `"."` 不会暴露 `.git/config`、`.env` 或 `.cache/`，而 `".config"` 授予 `.config/…`，`"documents/.receipts"` 恰好授予那个目录。列出目录时不包含隐藏条目。
- 空值、绝对路径，或者含有 `..` 组成部分、NUL 字符或反斜杠的值，不授予任何东西。
- 访问是**只读**的，并且账本根目录之外的任何内容都无法访问：在本地磁盘上，符号链接只有在仍处于授予范围内时才会被跟随。单个文件最大 16 MiB，一次列出目录最多 10 000 个条目。
- 只有 processor 或 mapper 能读取文件。插件读取的每个文件或目录都会被记录下来，当其中任何一个发生变化、出现或消失时，`zhang serve` 会重新加载本地账本。

:::danger[同时授予文件和网络]
同时授予 `allowed_paths` 和 `allowed_hosts`，插件就能把它读到的内容发送到你的机器之外。插件本来就会收到整个账本，所以只有对你在这两方面都信任的插件，才同时授予文件和主机。
:::

## 插件类型

插件在它的 `supported_type` 导出函数中声明自己是什么，并且可以同时是多种类型。

| 类型 | 导出函数 | 何时运行 | 输入 → 输出 |
|---|---|---|---|
| `Processor` | `processor` | 每次加载一次 | 整个指令流 → 新的指令流 |
| `Mapper` | `mapper` | 每条指令一次，整个指令流共用一个插件实例 | 一条指令 → 替换它的指令（零条、它自己或多条） |
| `Router` | `router` | 每个 HTTP 请求一次，每次都在新的实例中 | 请求 → 响应 |
| `Analyzer` | `manifest`、`analyze` | 每次加载一次，在张记账的检查之后（[分析器](#分析器)） | 它读取的记录和查询 → 诊断和它的表的行 |

同时是 processor 和 mapper 的插件会先运行 processor。张记账不认识的类型会被忽略并给出警告，所以为更新版本的张记账编写的插件仍然可以加载。

每次运行都是新的实例：processor 的一次加载、mapper 的一条指令流、router 的一个请求，各自都从模块的初始状态开始，彼此之间不会残留任何状态。被复用的只有编译结果。每个进程里，张记账只在插件第一次运行某个模块时编译它一次，之后每个实例都从这份编译结果创建，耗时不到一毫秒，并各自得到自己的设置（它的配置、allowed hosts、timeout 和内存上限）：重新加载，也就是每次写入，都不再编译；运行同一模块的插件共用它的编译结果，所有 Lua 脚本都共用解释器的编译结果。同时进行的运行各自使用自己的一份编译结果，所以一个请求的超时不会打断另一个请求。两次运行之间，每个模块在内存中保留一份编译结果（Lua 解释器约 2 MiB，用 SDK 构建的 800 KiB 插件约 3 MiB）；Lua 解释器和服务器其他内置模块合计最多再多保留 3 份，供同时进行的请求使用。账本自己的模块，其编译结果只在已加载的账本运行它时保留：模块修改后、账本重新加载，旧版本的编译结果即被释放。插件收到的配置（它的指令和账本的选项）或 Lua 脚本发生变化后，下一次加载即生效，无需编译；模块文件变化后，下一次加载会重新编译它。

## 阶段顺序约定

张记账加载账本时，指令流按以下顺序依次经过这些阶段：

1. **声明了 `stage: "raw"` 的插件**，按照它们的 `plugin` 指令声明的顺序；
2. **记账**：对每笔交易记账，就像 Beancount 在运行插件之前先记账一样。没有写金额的记账行得到由其他记账行推算出的金额；成本变成它所匹配批次的单位成本和取得日期；跨多个批次的卖出变成每个批次一行。张记账无法记账的交易（例如有两行没写金额）保持原样；
3. **你的其他插件**，按照它们的 `plugin` 指令声明的顺序；
4. **再次记账**，仅当第 3 步有插件运行时：插件添加或改动的内容按真实的批次记账，后面的步骤看到的指令流与张记账据以构建账本的完全一致。对已记账的交易再记账不会有任何改变，所以什么都没改的插件在这里没有任何开销；
5. **活跃账户**：报告对未开设账户的记账行；
6. **补齐**：为每条 `pad` 和 `balance … with pad` 添加其断言所需的补齐交易（标记为 `P`）；
7. **余额检查**：检查每条余额断言。这一阶段不做任何记账：不成立的断言是一条错误；
8. **最终校验（validate）**：对最终指令流再记账一次，包括补齐交易和各阶段留下的未记账内容。记账错误、交易不平衡与非零余额账户关闭错误只报告一次，最终持仓与可入账交易交给 Store。

然后由已校验的指令流构建 Store，不再重复记账。被拒绝的交易保留在指令流中，但不产生流水或持仓。交易 ID 和流水行沿用原有规则。

阶段错误排在 Store 写入过程中报告的错误之前。最终记账、交易平衡、记账方法与非零余额关闭错误现在属于阶段错误，会出现在写入错误（例如未定义预算）之前。错误类型、span 和元数据保持不变。

插件能看到的内容：

- **完整的指令流**，按日期排序：没有日期的指令（`option`、`plugin`、`include`、注释）在最前；同一日期内，先是 `open` 和 `commodity`，然后是余额指令，最后是其他所有指令。张记账在每个阶段之后都会重新排序，所以插件可以按任意日期顺序返回指令；同一日期、同一种类的指令保持插件返回它们的顺序，也就是它们在当天的顺序。
- 所有类型的指令，包括 `custom`、`option` 和 `plugin` 指令。选项和插件在各阶段运行之前就已应用，所以插件添加的 `option` 或 `plugin` 指令不起作用。
- **记账后的交易**，与 Beancount 插件看到的一样：每个记账行都有金额，每个成本都有单位成本数字和日期，跨多个批次的卖出是多行，每个批次一行。被记账改动过的记账行带有 [`written`](#导出函数) 字段，记录用户原本写下的内容；请原样传递它。声明了 `stage: "raw"` 的插件看到的则是**按原样写下**的交易：没有写金额的记账行此时还没有金额，成本也还没有与批次匹配。在记账之前改写记账行的插件（例如补全账户或金额的插件）应选择它。
- **记账后的行保持不变。** 每一行记录的是你的插件运行之前记账所匹配到的批次。插件如果改动了指令流，使这一行本可以匹配到别的批次（例如插入了一笔更早卖出该批次的交易），张记账也不会重新为它记账：最终校验阶段会对最终的指令流再记账一次，把不再成立的部分作为该交易上的错误报告（卖空的批次报告为 [`NoEnoughCommodityLot`](/zh-cn/reference/error-codes/#noenoughcommoditylot)），并保留这一行，就像 Beancount 保留插件返回的内容一样。以总成本买入的行（例如 3 个单位的 `{{1000 USD}}`）的单位成本是与 Beancount 一样保留 28 位有效数字的商（`333.3333333333333333333333333 USD`），也就是查询显示的成本；原样写下的总成本在该行的 `written.cost` 中。
- `balance` 指令本身，但看不到补齐阶段创建的补齐交易（标记为 `P`）：补齐阶段在插件之后运行。
- **看不到 `pad` 指令。** ABI v1 早于 [`pad` 指令](/zh-cn/reference/directives/balance/#pad-指令)，基于较旧 `zhang-ast` 构建的插件无法读取它。所以张记账在调用插件之前会把每条 `pad` 放到一边。由某条 `pad` 补齐的 `balance` 会以张记账支持 `pad` 之前的样子，即带有该 `pad` 填充账户的 `balance … with pad`，交给插件：插件看到的指令流与以前 Beancount 账本给它的一样。插件返回的内容以插件为准，张记账只在 `pad` 仍然补齐插件所返回内容的地方把它放回：
  - 如果一条 `pad` 的所有 `balance … with pad` 都以同一账户、同一填充账户的 `balance … with pad` 返回，这条 `pad` 会以该账户和填充账户放回，所以插件可以重命名二者之一或更换填充账户。这些余额会变回带着原有容差的 `balance`，并保留插件对它们做的其他所有修改。什么都不改的插件会原样拿回它收到的指令流；
  - 如果插件丢弃了一条 `pad` 的某条 `balance … with pad`、把它变成了普通的 `balance`，或者给了它与其他几条不同的账户或填充账户，这条 `pad` 就会被略去；放回后会补齐它原本所代表之外的余额的 `pad` 也会被略去（例如插件把某条余额移到了另一天，或者在某条余额之前添加了该账户的余额）。此时插件返回的每条 `balance … with pad` 都像 `balance … with pad` 一样补齐它自己的断言；
  - 不补齐任何余额的 `pad` 对插件不可见，插件无法修改或丢弃它。它会原样放回，并且仍然必须不补齐任何余额：放回后如果会补齐某条余额，它就会被略去。

  被略去的 `pad` 不补齐任何金额，会报告为 [`UnusedPad`](/zh-cn/reference/error-codes/#unusedpad) 错误，与放回后不补齐任何金额的 `pad` 一样。

  放回的 `pad` 只补齐它原本所代表的余额。插件返回的其他任何 `balance`，例如它添加的，或者它变成普通 `balance` 的，都不会被它看不到的 `pad` 补齐，而是按原样检查。

  插件目前还看不到 `pad`；向插件开放它是今后 ABI 的工作。

**为什么插件在补齐和余额检查之前运行。** 先运行插件，意味着补齐金额是在插件添加的所有交易之后才计算的，所以账户最终总是等于你写下的金额。Beancount 在插件之前运行 `pad`，在插件之后检查 `balance`，因此在 Beancount 中，插件向被补齐的账户添加的交易会使断言不成立。对于一个正常工作的 Beancount 账本，两种方式的补齐金额相同。只有检查补齐交易本身的插件才会注意到差别，而且它仍然能看到 `balance` 指令。

## 使用 Rust SDK 快速上手

`zhang-plugin-sdk` 位于张记账仓库中，还没有发布到 crates.io；它的 Cargo crate 版本号固定为 `0.1.0`，请通过 Git tag（`tag = "vX.Y.Z"`）固定到你所运行的张记账发布版：指令以 `zhang-ast` 的 JSON 结构跨越边界传递，基于较旧 `zhang-ast` 构建的插件无法读取较新张记账新增的指令类型。张记账不会把 ABI v1 之后新增的类型（`pad` 指令）交给 v1 插件。

1. 创建一个库 crate，并把它设为 `cdylib`：

   ```toml
   # Cargo.toml
   [package]
   name = "large-expense"
   version = "0.1.0"
   edition = "2021"

   [lib]
   crate-type = ["cdylib"]

   [dependencies]
   zhang-plugin-sdk = { git = "https://github.com/zhang-accounting/zhang", tag = "vX.Y.Z" }
   ```

2. 编写插件。`plugin!` 会导出 `name`、`version`、`supported_type`（根据你提供的处理函数推导）以及各个处理函数，并替你处理 JSON：

   ```rust
   // src/lib.rs
   use zhang_plugin_sdk::config::Config;
   use zhang_plugin_sdk::{custom, errors, plugin, Directive, Error, Stream};

   const NAME: &str = "large-expense";

   plugin! {
       name: NAME,
       version: env!("CARGO_PKG_VERSION"),
       processor: process,
   }

   fn process(stream: Stream) -> Result<Stream, Error> {
       // 扁平配置、指令的元数据，以及 `custom "large-expense" …` 指令
       let config = Config::load().with_custom(custom::entries(NAME, &stream));
       for directive in &stream {
           let Directive::Transaction(txn) = &directive.data else { continue };
           let date = txn.date.naive_date();
           let Some(threshold) = config.resolve("threshold", date, Some(&txn.meta)) else { continue };
           let threshold = threshold.amount(0)?;
           for posting in &txn.postings {
               if let Some(units) = &posting.units {
                   if units.commodity == threshold.commodity && units.number > threshold.number {
                       errors::emit_error_at(&directive.span, format!("{} is a large expense", posting.account.name()), [("rule", "threshold")]);
                   }
               }
           }
       }
       Ok(stream)
   }
   ```

3. 为 `wasm32-unknown-unknown` 构建它：

   ```sh
   rustup target add wasm32-unknown-unknown
   cargo build --release --target wasm32-unknown-unknown
   cp target/wasm32-unknown-unknown/release/large_expense.wasm ~/ledger/plugins/
   ```

4. 在账本中声明它：

   ```zhang
   option "features.plugin" "true"
   plugin "plugins/large_expense.wasm"
     threshold: "500 CNY"

   2024-07-01 custom "large-expense" "threshold" 300 CNY
   ```

SDK 提供的内容：

| 模块 | 用途 |
|---|---|
| `plugin!` | 导出函数，以及带类型的处理函数：`processor`（`fn(Stream) -> Result<Stream, Error>`）、`mapper`（`fn(Spanned<Directive>) -> Result<Stream, Error>`）、`router`（`fn(Request) -> Result<Response, Error>`）以及 `analyzer` / `manifest`（`fn(Input) -> Result<Output, Error>` / `fn() -> Manifest`） |
| `config` | `Config::load()`、`get`（扁平键）、`abi`、`plugin`（参数和多值元数据）、`meta`、`option`、`seed`、`resolve`，以及用来解析数字、金额、日期、布尔值和账户的 `Values` |
| `custom` | 用于 [`custom` 配置](#custom-指令中的配置)的 `entries(name, &stream)` 和 `latest(…)` |
| `clock` | `now()`、`today()`、`rng()`、`rng_for(&directive)` |
| `fs` | `read_file`、`read_to_string`、`list_dir` |
| `errors` | `emit_error(message)`、`emit_error_at(span, message, metas)` |
| `prices` | 用于[汇率](#汇率)的 `PriceMap::from_stream(&stream)`、`rate(base, quote, date)`、`convert(amount, target, date)` |
| `realization` | 用于[指定账户数量和成本汇总](#指定账户余额)的 `SparseRealization` |
| `router` | `Request`、`Response`、`query(bql)`、用 `Param` 绑定用户输入的 `query_with_params(bql, &Params)`、`query_builtin(name, &params)`、`schema()`、`ledger_info()`、`write_preview(&directives)`、`write_commit(&directives, token)` |
| `analysis` | 用于[分析器](#分析器)发布诊断和查询表的 `Manifest`、`Input`、`Output`、`Diagnostic` 与 `convert(&conversions)` |
| `decimal` | 张记账的精确十进制算术（`add`、`sub`、`mul`、`div`、`mul_in_context`、`per_unit`——除法保留 28 位有效数字，与 Beancount 一致） |

在原生 target 上 SDK 依然可以编译：`plugin!` 不导出任何东西，宿主函数返回 `unavailable`，所以 `cargo test` 可以在没有张记账的情况下运行你的插件逻辑，并用 `Config::from_map(...)` 代替宿主提供的配置。[`zhang-plugin-sdk/examples`](https://github.com/zhang-accounting/zhang/tree/main/zhang-plugin-sdk/examples) 中有五个完整的插件：三个 processor（`guard`、展示记账后视图的 `lots`、记录数量和成本累计值的 `balances`）、一个 router（`summary`）和一个 analyzer（`budget`）。张记账自己的测试会构建并运行它们。

## 确定性

账本每次加载的结果应当相同。张记账无法强制保证这一点，所以这是一项约定：

- **从张记账读取时间**，使用 `zhang_now` 宿主函数（SDK 中为 `clock::now()` / `clock::today()`）。张记账每次加载只读取一次时钟，所以每个插件看到的都是同一时刻，使用账本的时区。读取时间会让账本依赖于日期，`zhang serve` 会在午夜重新加载这样的账本。
- **从种子派生随机数**，即 `zhang.seed` 配置（SDK 中为 `clock::rng()` 和 `clock::rng_for(&directive)`）。种子只取决于插件的指令：它的模块路径、它在同一模块的指令中的位置，以及它的 `seed` 元数据，所以生成的 id 和链接在每次重新加载时都保持不变。`rng_for` 还会混入指令的文本，所以文件其他部分发生变化时，id 不会改变。
- **为 `wasm32-unknown-unknown` 构建。** 为 WASI 构建的插件可以读取宿主真实的时钟和熵源，张记账无法拦截；这样的插件不可复现。

## `custom` 指令中的配置

随时间变化的配置应当放在账本中，写成带日期的 `custom` 指令，其第一个值是插件的名称：

```zhang
2024-01-01 custom "large-expense" "threshold" 100 CNY
2024-07-01 custom "large-expense" "threshold" "150 CNY"
```

日期为 2024-03-05 的条目看到的是 2024-01-01 的阈值；日期为 2024-08-01 的条目看到的是 2024-07-01 的阈值。值保持为字符串：`100 CNY` 会作为 `"100"` 和 `"CNY"` 两个值传入，SDK 的 `Values::amount` 两种形式都能读取。`Values::account`（与 `Account::from_str` 一样）只接受账本能读回的账户名，例如 `Assets:Bank`：`Assets`、`Assets:` 和 `Assets:My Bank` 都会报错，因此插件不会向 Zhang 读不了的账户写入分录。

`Config::resolve(key, date, entry_meta)` 按以下顺序查找设置，第一个包含该键的来源胜出：

1. 正在处理的条目的元数据；
2. 日期在该条目当天或之前的最新一条 `custom "<plugin>" "<key>" …`（同一天有多条时取最后一条）；
3. 插件的 `plugin` 指令的元数据；
4. 同名的账本选项。

只有 processor 能看到整个指令流，所以只有 processor 能读取 `custom` 配置；mapper 每次只能看到一条指令。

## 汇率

张记账从不为插件预先计算价格。需要汇率的 processor 可以用 SDK 的 `PriceMap`，从它收到的指令流中构建汇率：

```rust
use zhang_plugin_sdk::prices::PriceMap;

let prices = PriceMap::from_stream(&stream);
let rate = prices.rate("USD", "CNY", date);              // Option<BigDecimal>
let value = prices.convert(&posting_units, "CNY", date); // Option<Amount>
```

它给出的汇率与张记账查询引擎在 `convert`、`value` 和 `getprice` 中使用的相同，所以插件的估值与张记账一致。规则与 Beancount 相同：

- 某一天的汇率是**该日或之前最新的一条 `price`**。第一条价格之前没有汇率。
- 同一货币对**在同一天的价格会相互替换**：指令流中的最后一条胜出。
- 自身没有价格的货币对使用反方向货币对汇率的**倒数** `1 / rate`；价格为零时没有倒数，会被跳过。
- **两个方向都有报价**的货币对共用一条合并后的历史。保留价格较多的那个方向，另一个方向取倒数后并入其中，所以汇率是两个方向中最新的报价。同一天有两个方向的报价时，报价较少的方向胜出。
- 商品对自身的汇率为 1。

**精度：** 来自 `price` 指令的汇率是精确的。能除尽的倒数也是精确的（`1 / 8 = 0.125`）；除不尽的倒数按银行家舍入法（half-even）保留 28 位有效数字，与 Beancount 的 decimal 上下文和张记账的查询引擎相同（`1 / 7 = 0.1428571428571428571428571429`）。`convert` 只有在乘积超过 28 位有效数字时才会将其舍入到 28 位。

**隐含价格：** `PriceMap::from_stream_with_implicit` 还会采用记账行上写的价格，即单价 `@` 和总价 `@@`，与 Beancount 的 `implicit_prices` 插件相同。张记账本身不使用这些价格，所以它们添加的汇率与张记账显示的不同；这是为从 Beancount 移植过来的插件提供的可选功能。没有写数量的记账行会被跳过：只有以 `stage: "raw"` 运行的插件才会看到这样的记账行，它此时还没有价格。

## 指定账户余额

插件只需要少数账户的余额时，可以从收到的已记账指令流构建 `SparseRealization`。宿主不会预先计算它，helper 只保留指定账户的累计值：

```rust
use zhang_plugin_sdk::realization::{AccountScope, SparseRealization};

let balances = SparseRealization::from_stream(
    &stream,
    ["Assets:Broker", "Income:Gains"],
    AccountScope::Subtree,
)?;
let broker = balances.get("Assets:Broker").unwrap();
let shares = broker.units.get("AAPL").cloned().unwrap_or_default();
let usd_cost = broker.cost.get("USD").cloned().unwrap_or_default();
```

- `Exact` 只累计指定账户自身的分录；`Subtree` 还包含子账户。`Assets:Bank:Cash` 属于 `Assets:Bank`，`Assets:Banking` 则不属于。重叠的目标账户各自独立累计，重复的目标账户只计算一次。
- `units` 和 `cost` 是按币种排序的映射。数量取已记账数量，成本取数量乘以每个 lot 解析后的单价；没有成本时使用数量本身。例如分别以 100 USD 和 110 USD 买入各 10 AAPL，再卖出 15，剩余数量为 `5 AAPL`、成本为 `550 USD`。每条拆分分录只计算一次，补全的隐含分录也会计算。分录价格（`@` / `@@`）和 `Posting.written` 不影响累计值。
- 运算保持精确。归零的累计值会删除，缺失的币种表示零。指定但没有分录的账户仍有空余额；未指定的账户，`get` 返回 `None`。`accounts()` 只列出指定账户，按名称排序。
- 需要逐条累计时，先调用 `SparseRealization::new(accounts, scope)`，再按指令流顺序调用 `apply(&entry.data)`。包括余额断言在内的非交易指令不改变余额。补账只有在其交易已存在于指令流中时才会计算：普通插件运行在内置 pad stage 之前，看不到它尚未生成的补账交易。
- helper 不执行 booking，也不推断金额。匹配的分录缺少数量，或成本缺少金额、日期或仍是总成本时，会返回 `UnbookedPosting`，包含账户和当前分录索引。**该交易不会改变任何账户的累计值。** 校验插件可以用 `errors::emit_error_at` 报告问题并继续。指定账户之外的未记账分录会忽略。raw stage 插件不应使用此 helper 推断余额。

`balances` 示例 processor 将这些累计值写入交易元数据，并把未记账输入报告为插件错误。此 helper 汇总成本；需要按某日汇率换算金额时，使用 `PriceMap`。

## 报告错误

插件有两种方式表示出了问题：

- 用 `zhang_emit_error`（`errors::emit_error` / `emit_error_at`）**报告**。问题会成为账本错误列表中的一个 [`PluginError`](/zh-cn/reference/error-codes/#pluginerror)，挂在你传入其 span 的指令上（或者插件自己的指令上），带有元数据 `plugin`、`message` 以及你自己的元数据。账本仍然会加载。校验类插件就是这样工作的。
- 让调用**失败**：从处理函数返回错误（或者 trap、panic）。processor 或 mapper 失败会中止整个加载，调用运行超过它的 `timeout` 也一样。这种方式用于用户必须先修复、否则账本就没有意义的问题，例如无效的插件配置。

`timeout` 同样限制模块的初始化代码，它们在每次创建实例时运行：模块的 start 函数、reactor 的 `_initialize` 和 WASI 模块的构造函数。初始化运行超过 `timeout` 的模块会让加载失败，并给出说明原因的错误（``plugin ... cannot be loaded: its start function or initialisation (`_initialize`) ran longer than its timeout of 10s``），而不会拖住之后的每一次加载和每一次写入。初始化占用的内存与调用一样计入插件的内存上限（`ZHANG_PLUGIN_MAX_MEMORY`），模块的初始内存和 Extism 内核的 1 MiB 也一并计入：初始化时内存增长超过上限的模块同样会让加载失败（``... needed more than the 256 MiB the server allows a plugin (ZHANG_PLUGIN_MAX_MEMORY)``）。模块的表（table）也计入同一上限，每个元素按 8 字节计，从声明的初始大小算起：声明或增长后超出剩余上限的表会让加载失败，或让增长它的调用失败。

## Router 插件

router 插件为 `/api/plugins/{name}` 及其下的所有路径提供服务，支持任意 HTTP 方法：

```rust
use zhang_plugin_sdk::router::{self, Request, Response};
use zhang_plugin_sdk::{plugin, Error};

plugin! {
    name: "summary",
    version: env!("CARGO_PKG_VERSION"),
    router: route,
}

fn route(request: Request) -> Result<Response, Error> {
    match request.path.as_str() {
        "/balances" => Response::json(&router::query("SELECT account, sum(position) AS balance GROUP BY account")?),
        _ => Ok(Response::text("not found").with_status(404)),
    }
}
```

- **路由：** `{name}` 是插件的名称；请求的 `path` 是路由之下的部分。
- **身份认证：** 这些路由位于张记账自己的登录保护之后。只有允许列表中的请求头会传给插件，凭据和代理的身份请求头永远不会。
- **只读，除非被授予写入：** router 只能通过 `zhang_query`、`zhang_query_params` 和 `zhang_query_builtin`（BQL）、`zhang_query_schema` 和 `zhang_ledger_info` 读取账本；没有任何宿主函数能修改账本，唯一的例外是插件声明、由账本所有者授予、并且服务器允许（`ZHANG_PLUGINS=write`）的[写入](#写入)。每个请求都在新的实例中运行，运行期间它读取的账本不会被重新加载替换。
- **绑定用户输入：** 永远不要把用户输入的内容写进查询文本。`router::query_with_params` 绑定带类型的参数，查询按参数的类型编译：

  ```rust
  use zhang_plugin_sdk::router::{self, Param, Params};

  let since = request.query_param("since").unwrap_or("1970-01-01"); // 用户输入的内容
  let params = Params::new().bind("since", Param::Date(Some(since.to_owned())));
  let result = router::query_with_params("SELECT account, sum(position) WHERE date >= :since GROUP BY account", &params)?;
  ```

  `Param` 是 `Bool`、`Int`、`Decimal`（文本形式，如 `"12.50"`）、`Str`、`Date`（`YYYY-MM-DD`）或 `Set`，各自的 `None` 表示 NULL。无法按其类型读取的值（如 `Date(Some("soon"))`）是一个没有位置的 `query` 错误，例如 `parameter :since must be a date string YYYY-MM-DD or null`；查询用到但插件没有绑定的参数是一个带位置的 `query` 错误。`router::schema()` 像 `GET /api/query/schema` 一样列出查询可用的表、列和函数，供拼装查询的插件使用。
- **安全：** router 的页面由张记账自己的地址提供，但在沙箱中运行：张记账只发送它允许的响应头，并加上 `Content-Security-Policy: sandbox …`，所以这类页面上的脚本以不透明的源运行，无法使用访问者的会话。请把页面的脚本、样式和图片内联到页面中。放进 HTML 的所有内容都要转义。
- **限制：** 请求体最大 4 MiB，每个插件同时处理 4 个请求，每个请求最多 30 秒（`ZHANG_PLUGIN_MAX_TIMEOUT`），每个实例最多 256 MiB 内存，除非运维者设置了其他限制。

[Router 插件](/zh-cn/guides/router-plugins/)介绍了请求和响应的 JSON、错误状态码以及更多细节。

## 分析器

:::note[稳定性]
`Analyzer` 类型从张记账 0.3.0（第一个带有分析器的发布版）起是稳定的。`analysis_abi` 1（清单、记录、输出、`zhang_convert`、SDK 的 `analysis` 模块以及 Lua 脚本的分析器）保持它的含义：之后的发布版只会在其上增加内容，例如读取方会忽略的字段或另一种可选形式；其他任何改变都会带来新的 `analysis_abi` 版本。使用了某项新增内容的分析器需要带来它的那个发布版。下文较短的输出形式（按列表给出的行、`["12.50", "CNY"]` 形式的金额、沿用的事实）属于版本 1，因此与所有分析器一样需要张记账 0.3.0 或更高版本。
:::

分析器在账本加载完成后读取账本，并发布它的发现：**诊断**，会加入账本的错误列表；以及**表**的行，查询读取它们就像读取张记账自己的表一样（`SELECT * FROM #shop_items`）。它不修改账本中的任何内容。这是用于派生数据的插件类型，例如预算：[RFC #698](/developers/rfc-698-budget-plugin/) 把预算迁移到官方插件 `zhang:budget` 中。

- **何时运行**：每次加载时，因此每次写入时也会运行（写入会重新加载账本）：在记账和张记账自己的检查之后，在错误被编号之前。多个分析器按 `plugin` 指令的顺序依次运行。
- **读取什么**：它所消费的指令种类的*记录*（如有），以及 BQL。不读取指令流：查询在张记账中精确地完成聚合，只有答案跨越边界。
- **可以做什么**：除此之外什么都不能做。无论指令授予了什么，它都不读取文件，也不访问网络；它的 `timeout`（不超过 `ZHANG_PLUGIN_MAX_TIMEOUT`）和服务器的内存上限照常生效。它最多可以运行 10,000 次查询。一次加载的所有分析共用 `ZHANG_PLUGIN_MAX_TIMEOUT`：每个分析最多运行之前的分析剩下的时间；轮到某个分析器时若已超过这个时间，它不会运行，并以原因 `timeout` 失败。
- **失败时**（trap、超时、内存不足、输出不成立、清单不成立），账本仍会加载，这与失败的 processor 不同：插件的指令上会有一个 [`PluginAnalysisFailed`](/zh-cn/reference/error-codes/#pluginanalysisfailed) 错误，查询它的表或标签列会回答它们不可用。其他分析器不受影响，下一次加载会重新尝试。

### 清单

分析器在 `supported_type` 中声明 `Analyzer`，并导出 `manifest`（最多 1 MiB 的 JSON）。张记账在注册插件时读取一次清单，所以在任何分析运行之前，表就已经确定：

```json
{"analysis_abi": 1,
 "namespace": "shop",
 "consumes": ["custom:shop"],
 "open_meta": ["shop"],
 "diagnostics": [{"kind": "UnknownItem"}, {"kind": "Unpriced", "phase": "after_fold"}],
 "tables": [
   {"name": "items", "kind": "records", "description": "Items of the shop.",
    "columns": [{"name": "item", "type": "str"}, {"name": "price", "type": "amount"}], "order": ["item"]},
   {"name": "stock", "kind": "series", "description": "Stock per month.",
    "columns": [{"name": "item", "type": "str", "fill": "carry"}, {"name": "date", "type": "date"},
                {"name": "year", "type": "int"}, {"name": "opening", "type": "decimal", "fill": {"previous": "closing"}},
                {"name": "sold", "type": "decimal", "fill": "zero"}, {"name": "closing", "type": "decimal", "fill": "carry"}],
    "period": {"column": "date", "unit": "month", "derive": {"year": "year"}}, "partition": ["item"],
    "extend_to_today": true}],
 "columns": [
   {"table": "postings", "name": "items", "description": "The items of a posting.",
    "predicate": "account IN :accounts AND number >= :min", "params": {"accounts": "set", "min": "decimal"}}],
 "queries": [
   {"name": "item", "description": "One item of the shop, with its price.",
    "bql": "SELECT item, price FROM #shop_items WHERE item = :item", "params": [{"name": "item", "type": "str"}]}]}
```

- **`consumes` 与 `open_meta`**：`consumes` 列出插件读取的记录种类（`budget`、`budget-add`、`budget-transfer`、`budget-close`，或表示 `custom "<type>"` 指令的 `custom:<type>`）；`open_meta` 列出它通过查询读取的 `open` 指令元数据键。当两者任一非空，且账本中没有匹配的记录、也没有带这些键的 `open` 指令时，张记账会跳过调用 `analyze`，插件的表保持为空。当**`consumes` 和 `open_meta` 都为空或省略**时，该插件视为**全账本分析器**：每次账本加载时张记账都会调用 `analyze`（`records` 为空数组），让插件直接通过 BQL 检视全账本数据——例如用 `meta('…')` 读取分录级元数据、用 `account_balance` 读取账户累计余额。注意：张记账 0.3.4 及更早版本会静默跳过同时不声明 `consumes` 和 `open_meta` 的分析器；全账本分析器需要 0.3.4 之后包含此改动的版本。
- **`diagnostics`**：它可以报告的诊断种类。报告其他种类会使分析失败。仅发出诊断的分析器（例如通过 `{"txn": "<id>"}` 将诊断挂在交易上）无需声明任何 `tables`、`columns` 或 `queries`。
- **表**。*记录表*（`"kind": "records"`）保存输出中的每一行，顺序为发布的顺序，或者按 `order` 中的列排序（张记账会检查）。*序列表*（`"kind": "series"`）每个分区只保存有内容的周期，即它的事实；张记账在每次查询时填充事实之间和之后的周期，直到分区的 `until`、在 `extend_to_today` 时直到当前月份，但不会超过查询的日期过滤条件保留的范围：`carry` 复制上一行的值，`zero` 是以其商品计的零，`{"previous": "<列>"}` 是上一行中另一个以 `carry` 填充的列的值。周期列保存每个月的第一天，`derive` 中的列是它的年份或月份。列的类型是 `str`、`int`、`decimal`、`date`、`bool`、`amount`、`set` 和 `metas` 之一；`wildcard` 列出 `SELECT *` 展开的列（默认是全部列）。
- **标签列**（`columns`）：`postings` 的一个 `set` 列，它在一条分录上的值是谓词对该分录成立的那些标签。谓词是针对一条分录的 BQL，读取 `:label` 和声明的参数，每个标签在输出中绑定这些参数。它不读取累计余额、聚合，也不读取插件的表。
- **命名查询**（`queries`）：针对账本各表（包括它自己的表）、带有类型化参数的 BQL，服务器把它们与[内置查询](/zh-cn/reference/builtin-queries/#http-api)一起列出和执行：`GET /api/query/builtins`、`POST /api/query/builtins/{name}`、批量形式和 `/text` 形式，以及路由插件的 `zhang_query_builtin`。参数类型是 `bool`、`int`、`decimal`、`str`、`date` 和 `set` 之一，查询必须按名称用到它声明的每个参数。每个查询都必须在账本加载时能够编译，否则插件得不到它的任何表和查询，并会被报告。
- **名称**。命名空间 `shop` 的表 `items` 名为 `#shop_items`，标签列 `items` 名为 `postings.shop_items`，命名查询 `item` 名为 `shop.item`。命名空间是清单中的 `namespace`（`[a-z][a-z0-9_]*`），或者把插件名称中其他字符写成 `_` 后得到的名称。张记账自己的名称总是优先；两个插件声明同一个名称时，先声明的插件保留它：后声明的插件得不到它的任何表，并会被报告。命名空间与内置查询的命名空间（`accounts`、`budgets`、`commodities`、`journals`、`ledger`、`postings`、`report`）相同的插件不能声明查询。预算表（`#budgets`、`#budget_events`、`#budget_definitions`、`postings.budgets`）和预算页面的查询（`budgets.*`）保留给 `zhang:budget`。
- **上限**。一张表最多 **64 列**，一个账本最多 **16 个标签列**，由账本的所有插件共享，包括 `zhang:budget`（它占用一个）。超出任一上限的插件得不到它的任何表和列，并会被报告；其他插件保留它们的表和列。

### `analyze`

导出函数 `analyze` 按张记账处理账本的顺序读取记录：

```json
{"records": [{"kind": "custom:shop", "seq": 41, "date": "2024-03-01", "time": "00:00:00", "has_time": false,
              "timestamp": 1709251200, "fields": {"values": ["apple", "1.50 CNY"]}, "meta": {"note": ["fresh"]},
              "file": "shop.zhang", "line": 12}],
 "ledger": {"title": null, "operating_currency": "CNY", "timezone": "Asia/Shanghai"},
 "last_transaction": {"seq": 980, "date": "2024-11-03"}}
```

`seq` 是记录在 `#entries` 中的行，`#postings` 也用它给交易编号。预算记录的字段是 `name` 和 `commodity`（`budget`）、`name` 和 `amount`（`budget-add`）、`from`、`to` 和 `amount`（`budget-transfer`）以及 `name`（`budget-close`），金额写作 `{"number": "500.00", "currency": "CNY"}`。`time` 和 `timestamp` 是记录在账本时区中的时刻和时间戳；时区跳过的时间（夏令时切换跳过的那一小时）会被读作一小时之后的时刻，这时记录还带有 `written_time`，即书写的时间。`last_transaction` 是账本的最后一笔交易：日期最晚的交易中张记账最后处理的那一笔，带有它的 `seq` 和它在账本时区中的日期。随交易延伸的序列至少延伸到它，不必查询 `#transactions`。没有交易的账本没有这一项。

它返回诊断和它的表的行，按清单中的名称：

```json
{"diagnostics": [{"kind": "UnknownItem", "target": {"seq": 41}, "metas": {"item": "pear"}, "message": "pear is no item"}],
 "tables": {"items": [{"item": "apple", "price": {"number": "1.50", "currency": "CNY"}, "$meta": {"origin": ["Fuji"]}}]},
 "series": {"stock": {"partitions": [{"key": {"item": "apple"}, "until": "2024-11-01", "until_cause": {"seq": 980},
                                      "first_cause": {"seq": 41},
                                      "rows": [{"date": "2024-03-01", "opening": "0", "sold": "4", "closing": "6"}]}]}},
 "labels": {"items": [{"label": "apple", "params": {"accounts": ["Expenses:Food"], "min": "0"}}]}}
```

- **单元格**是查询 API 写出的 JSON：字符串、整数、布尔值、`YYYY-MM-DD` 日期、金额 `{"number": "1.50", "currency": "CNY"}`（或更短的 `["1.50", "CNY"]`）、字符串列表表示的集合、`[{"key", "value"}]` 表示的元数据，或者 `null`。小数是文本：`decimal` 或 `amount` 单元格中的 JSON 数字会被拒绝；小数（包括金额的 number）完整写出时，小数点前后合计超过 1000 位的也会被拒绝，这是 `zhang_convert` 的上限（`1e999` 是 1000 位，`0.` 后接 1000 位是 1001 位）。每一行对每一列都有一个单元格（序列的事实行不包括分区列和由周期派生的列），还可以在 `$meta` 下带有它的元数据，供 `meta()` 读取。记录表的一行也可以写成按列顺序排列的单元格列表，后面可以再跟它的元数据：`["apple", ["1.50", "CNY"], {"origin": ["Fuji"]}]`。分区中第一个事实行之后的事实行可以省略以 `carry` 填充的列的单元格以及它的 `$meta`：这时它沿用前一个事实行的值，和生成的周期一样（`"$meta": {}` 表示它没有元数据）。这些更短的写法让输出更小，而每次加载都要读取输出；它们需要张记账 0.3.0 或更高版本，这是第一个带有分析器的版本，它的 `analysis_abi` 1 就包含这些写法。
- **诊断**指明清单中的一个种类和一个目标：`{"seq": n}` 表示一个条目；`{"txn": "<id>"}` 表示一笔交易；`{"plugin": true}` 表示插件的指令。张记账在目标的指令上把它报告为 [`PluginError`](/zh-cn/reference/error-codes/#pluginerror)，元数据为 `plugin`、`kind`（它的种类）、`message` 和它自己的元数据。它自己的元数据最多 32 项；每项元数据的键和值、种类和消息各自截断到 4 KiB。交易由张记账自己指明：插件给出的 `txn_id` 元数据会被丢弃，`account_name` 也是。阶段为 `fold`（默认）的诊断与该指令的错误放在一起，在它之前的指令的错误之后、在它之后的指令的错误之前，所以它的 id 是稳定的；阶段为 `after_fold` 的诊断排在所有指令的错误之后，就像需要所有价格的检查那样。指向交易的诊断属于该交易的错误，并在 `txn_id` 中指明它。最多列出 10,000 个，之后再用一个诊断说明总数。
- **整体检查**：每个单元格都符合所在列的类型，各行符合声明的顺序，每个分区都有它的键，其周期是严格递增的月初日期，每个标签都绑定了列的每个参数，最多 1,000,000 个值。它的 JSON 最多 32 MiB、4,000,000 个值和 400,000 个对象，在读取任何内容之前就会计数。任何一项不成立，就什么都不发布。

分析期间，分析器用 router 的查询函数读取账本（`zhang_query`、`zhang_query_params`、`zhang_query_schema`、`zhang_ledger_info`），每次查询都有 `POST /api/query` 的限制，并用 `zhang_convert` 换算金额。此时账本的错误还没有最终确定，所以 `#errors` 以及 `errors` 和 `balanced` 列会被拒绝；它自己的表和它之后的分析器的表也一样。`zhang_now` 给出这次加载的时间，并使账本依赖于日期：`zhang serve` 会在午夜重新分析。它用 `zhang_emit_error` 报告的内容会被丢弃：它的诊断就是它输出中的诊断。

分析器发布的内容属于运行它的那次加载：重新加载和写入都会重新分析账本。

### 使用 Rust SDK

`plugin!` 在其他处理函数之后接受分析函数和清单。`zhang_plugin_sdk::analysis` 提供清单、记录和输出的类型，以及 `convert`；查询使用 `router` 中的函数；`zhang_plugin_sdk::decimal` 像张记账一样精确地相加：

```rust
use zhang_plugin_sdk::analysis::{Diagnostic, Input, Manifest, Output, Target};
use zhang_plugin_sdk::{plugin, router, serde_json, Error};

plugin! {
    name: "shop",
    version: env!("CARGO_PKG_VERSION"),
    analyzer: analyze,
    manifest: manifest,
}

fn manifest() -> Manifest {
    serde_json::from_str(include_str!("../manifest.json")).expect("the manifest is JSON")
}

fn analyze(input: Input) -> Result<Output, Error> {
    let sold = router::query("SELECT account, sum(number) AS sold WHERE account ~ '^Income:Shop' GROUP BY account")?;
    let mut output = Output::default();
    for record in &input.records {
        if record.fields["values"].as_array().is_none_or(|values| values.is_empty()) {
            output.diagnostics.push(Diagnostic {
                kind: "UnknownItem".into(),
                target: Target { seq: Some(record.seq), ..Target::default() },
                ..Diagnostic::default()
            });
        }
    }
    // ... 由 `input` 和 `sold` 得到表的行
    Ok(output)
}
```

`zhang-plugin-sdk/examples/budget` 是一个完整的分析器：根据预算记录和查询计算张记账的预算、预算表和预算错误。张记账的测试用它替代内置脚本 `zhang:budget` 运行，并检查它对预算页面的回答完全相同，包括错误及其 id；预算模糊测试也在生成的账本上把脚本与它比较（[测试](/zh-cn/developers/testing/#差分模糊测试)）：它按脚本取代之前张记账原生预算代码的规则写成，是检查脚本改动的参照。

### 用 Lua 编写

模块表声明 `types = { "Analyzer" }` 的 Lua 脚本就是一个分析器：清单是模块表的字段，`analyze` 是一个接收记录、返回输出的函数，`zhang.convert` 和 `zhang.decimal` 精确地换算和累加。示例和规则见 [Lua 插件](/zh-cn/guides/lua-plugins/#分析器)。

## Lua 插件

router 或分析器可以是一个 Lua 脚本而不是模块：`plugin "plugins/report.lua"`。张记账内嵌了一个 Lua 5.4 解释器，它本身就是由仓库中 `tools/lua-runtime` 构建的 wasm 插件；加载时张记账把它和脚本配对：沙箱运行的模块是解释器，脚本通过两个保留配置键交给它，`zhang.script`（源码）和 `zhang.script_name`（指令中写的模块路径，错误消息用它指名）。其余都走 wasm 路径：注册时从脚本返回的模块表读取 `name`、`version`、`supported_type` 以及分析器的 `manifest`，同名时先声明的 router 提供路由（后声明的会被报告），指令的能力和 `timeout` 照常生效，每个请求都是全新的实例，`GET /api/plugins` 列出脚本自己的名字和版本。

```lua
local M = { name = "report", version = "0.1.0", types = { "Router" } }

function M.router(request)
  local balances = zhang.query("SELECT account, sum(position) AS balance GROUP BY account")
  return { json = balances }
end

return M
```

本页的宿主函数在 Lua 中是 `zhang` 表（`zhang.query`、带类型参数的 `zhang.query_params`、`zhang.query_builtin`、`zhang.query_schema`、`zhang.ledger_info`、`zhang.now`、`zhang.convert`、`zhang.config`、`zhang.emit_error`），`{"Ok": …}`/`{"Err": …}` 变成返回值或抛出的 Lua 错误。`zhang.decimal` 在解释器中精确地加、减和比较小数。本版本中 Lua 脚本可以是 router 和分析器：声明 `Processor` 或 `Mapper` 的脚本不会加载，因为 `zhang.decimal` 不做乘法和除法，而宿主会收回被改成 JSON 数字的金额（[原因](/zh-cn/guides/lua-plugins/#暂不支持-processor-和-mapper)）。脚本拥有 `string`、`table`、`math`、`utf8` 和 `coroutine`，没有 `io`、`os` 和 `require`，它的 Lua 内存是实例的内存限制（`ZHANG_PLUGIN_MAX_MEMORY`）减去 32 MiB，默认 224 MiB，脚本大小上限 1 MiB。完整的 API、JSON 规则和错误见 [Lua 插件](/zh-cn/guides/lua-plugins/)。

## 写入

当两个开关同时打开时，router 可以分两步向账本追加交易、`open` 和 `price`，或原地修改与删除已有交易：插件**声明**自己写入的种类（`plugin!` 中的 `writes:`，即 `capabilities` 导出），账本所有者在 `plugin` 指令上用 [`allowed_writes`](/zh-cn/reference/directives/plugin/#能力) 逐项独立**授予**它们。没有声明时，写入函数返回 `unavailable`；没有授予，或者某种类没有被授予时，返回 `denied`。

```rust
use zhang_plugin_sdk::router::{self, PostingWrite, Request, Response, TransactionWrite, UnitWrite, WriteDirective, WriteKind};
use zhang_plugin_sdk::{plugin, Error};

plugin! {
    name: "recorder",
    version: env!("CARGO_PKG_VERSION"),
    router: route,
    writes: [WriteKind::Transaction, WriteKind::Open, WriteKind::Price],
}

fn route(request: Request) -> Result<Response, Error> {
    let batch = vec![WriteDirective::Transaction(TransactionWrite {
        datetime: "2026-10-13".into(),
        payee: "Blue Bottle".into(),
        narration: Some("coffee".into()),
        postings: vec![
            PostingWrite { account: "Expenses:Coffee".into(), unit: Some(UnitWrite::Amount { number: "4.50".into(), commodity: "USD".into() }), ..Default::default() },
            PostingWrite { account: "Assets:Cash".into(), ..Default::default() },
        ],
        ..Default::default()
    })];
    let preview = router::write_preview(&batch)?;       // 文本、文件、错误，以及没有问题时的令牌
    match (request.path.as_str(), preview.token) {
        ("/commit", Some(token)) => Response::json(&router::write_commit(&batch, &token)?),
        _ => Response::json(&preview.entries),
    }
}
```

1. **预览。** `write_preview` 接受一批最多 50 条追加指令（`transaction`、`open`、`price`），或单条原地指令（`transaction_edit` / `TransactionEditWrite` 或 `transaction_delete` / `TransactionDeleteWrite`，不可与其他指令混排）。`transaction` 与 `POST /api/transactions` 请求体一致（新建禁带 `idempotency-key` 元数据）；`open` 取 `date`、`account`、`commodities`、`booking_method`、`metas`；`price`（`PriceWrite`）取 `date`、`currency`、严格大于 0 的十进制字符串 `amount`、可选 `quote_currency`（默认 `operating_currency`）及 `metas`。`transaction_edit` 与 `transaction_delete` 均强制要求目标交易的 UUID `id` 与 64 位小写 hex `version`（校验当前版本与 tombstone），拒绝插件合成交易与 `pad`/`balance` 补平交易，并在预览条目中返回 `id` 与 `original_text`（编辑还返回 `edit_drops_text`；编辑允许原样保留既有 `idempotency-key`，未传的可选字段保留原值、显式 `null` 清除，并原地执行试算校验）。张记账按顺序校验追加批次，批次中靠前的 `open` 对它之后的交易生效，检查项与 `POST /api/transactions/preview` 相同：对每个条目给出账本格式写出的文本（提交时逐字节追加的就是它）、按 `directive_output_path` 选项选定的文件、被拒绝的字段（`field_errors`）、交易的不平衡额，以及账本会报告的错误，例如 `AccountDoesNotExist` 或 `CommodityDoesNotDefine`。对于 `price`，`currency` 和 `quote_currency` 必须不同，且在该日期都必须已在账本中声明（由 `commodity` 指令或 `operating_currency` 定义），否则预览会报告 `CommodityDoesNotDefine` 且不签发令牌。对账本中已经有 `open` 指令的账户再 `open`（无论日期如何），商品相同时结果是 `already_open`，不会写到任何地方；商品不同时是 `commodities` 上的字段错误；对已被 `close` 关闭的账户再 `open`，是 `account` 上的字段错误（`account_closed`，指明关闭日期）：插件只能开立账本从未开立过的账户，所以它不能更改账户的商品、把商品倒填到更早日期，也不能重新开立已关闭的账户。当每个条目都没有问题、并且确实有内容要写时，预览带有 `token`。
2. **提交。** `write_commit` 接受同一批指令和令牌。张记账重新计算写入计划、检查令牌，然后像 API 写入那样每个文件写一次：新的月份文件的 `include` 先写入主文件，然后该文件一次性收到它的全部条目。在本地目录上，文件是原子替换的（文本先写到旁边的临时文件，再重命名覆盖原文件；符号链接仍是链接，文件权限保持不变），所以写到一半崩溃或磁盘写满时文件保持原样；在对象存储（S3、GitHub、WebDAV）上，每个文件按对象整体替换。跨多个文件的一批写入不是原子的：文件是一个接一个写的。调用返回时文本已经在文件里；账本重新加载，与 `POST /api/transactions` 之后一样，服务器记录一行日志 `plugin <name> committed <n> directives (<bytes> bytes) to <file> generation <g>`。**把提交放在请求的最后一步**：它返回 `Ok` 之后条目已经记录。如果插件在此之后失败（trap、错误、超时），它的回答就丢失了：路由以失败的状态码回答，并带上 `zhang-plugin-committed` 头和指明已记录内容的 `committed` 对象（见 [Router 插件](/zh-cn/guides/router-plugins/#隔离与错误)），读取它们的客户端就不会再次发送这些条目；不读取的客户端则会重试一次已经发生的写入。某个文件无法写入时，`io` 错误会指明已写入和未写入的条目与文件，整批作废（所有令牌随之作废），账本重新加载：告诉用户记录了什么，只对其余条目重新预览。
3. **令牌是乐观并发控制，不是同意。** 它是宿主对账本代（每次提交、以及每次加载到与之前不同内容的重新加载都会推进的计数器，插件的代码也算在内：就地修改的 wasm 模块或 Lua 脚本；文件监视器对未改变文件的重新加载不会推进它）、插件名称、文件和精确文本做的 HMAC，并附带 10 分钟后的过期时间。它让提交能够发现账本或批次在预览之后发生了变化：批次有差异、令牌属于另一代、令牌过期、账本正在写入后重新加载、或者在那次重新加载之前再提交一次，都是 `conflict`，插件应重新预览。它不能证明谁看过预览：令牌由插件自己取得（它可以在同一个请求里预览并提交），而且无论令牌如何，提交都会重新规划并校验整批指令。提交之前征求用户同意是插件的职责，`allowed_writes` 是账本所有者的决定；令牌只防止提交落在一个已经变化的账本上。宿主不为预览保存任何状态。

金额是字符串（`"4.50"`）：批次中任何位置出现 JSON 数字，宿主都以 `invalid` 拒绝并指明字段，所以浮点数永远不会改变余额。宿主不会加入自己的文本或元数据；想标记自己写入内容的插件，在批次里加标签或元数据，用户会在预览中看到。两个文件的写入（新的月份文件及其 `include`）与网页界面有同样的保证。写入任何文件之前，所有文件都先被读取，所以无法接收条目的路径（文件位置上是一个目录，或者文件不是文本）会让提交失败，什么都不写入。如果 `include` 已经写入、文件本身的写入却失败了，这条 `include` 会从主文件中再次移除，错误中会说明这一点：账本照旧可以加载，也绝不会出现一个没有被 `include` 的文件——那样的文件里的条目会在重试时被悄悄记录两次。只有在移除 `include` 也失败时它才会留下，错误中会指出它。

## ABI v1 参考

本节说明跨越边界传递的内容，供不使用 Rust SDK 编写的插件参考。所有变化都是增量的：字段永远不会被移除或改为必填，所以为较旧张记账编译的插件可以继续工作。

### 导出函数

输入和输出是 Extism plug-in 的输入和输出，格式为 JSON。

| 导出函数 | 输入 | 输出 |
|---|---|---|
| `name` | 无 | 插件的名称，一个 JSON 字符串：`"guard"` |
| `version` | 无 | 它的版本，一个 JSON 字符串：`"0.1.0"` |
| `supported_type` | 无 | 由 `"Processor"`、`"Mapper"`、`"Router"`、`"Analyzer"` 组成的 JSON 数组 |
| `processor` | 指令流：一个指令数组 | 新的指令流 |
| `mapper` | 一条指令 | 一个指令数组 |
| `router` | 请求 | 响应 |
| `manifest`（分析器） | 无 | 它的[清单](#清单) |
| `analyze`（分析器） | 它消费的[记录](#analyze) | 它的诊断和它的表的行 |
| `capabilities`（可选） | 无 | `{"writes": ["transaction", "open", "price", "transaction_edit", "transaction_delete"]}`，插件用 `zhang_write_preview` 和 `zhang_write_commit` 执行的写入种类；这个版本的张记账不认识的种类会被忽略 |

一条指令是 `zhang-ast` 中 `Spanned<Directive>` 的 serde JSON，并且是 ABI v1 认识的类型：张记账从不把 `pad` 指令交给插件（参见[阶段顺序约定](#阶段顺序约定)）。例如：

```json
{"data": {"Comment": {"content": "; a note"}}, "span": {"start": 0, "end": 8, "content": "; a note", "filename": "/ledger/main.zhang", "line": 1, "column": 1}}
```

数字（例如金额的 `number`）是以普通记法写出的 JSON 字符串，保留全部数字和小数位（`"0.0000001"`、`"12.50"`），从不使用指数记法；插件回传时两种写法都可以。

`start` 和 `end` 是指令在文件中的字节偏移，`line` 和 `column` 是指令开始的行号和列号，从 1 起算，列号按字符计；指令不是从文件读取的时，这两个字段省略。插件回传的 span（传给 `zhang_emit_error` 的）也可以省略它们。

导出函数通过返回非零代码并附带 Extism 错误来表示失败；对于 processor 或 mapper，这会中止加载。

记账行可以带有 `written` 字段：当记账改变了这个记账行时，它记录用户原本写下的内容，形如 `{"index": 0, "units": …, "cost": …}`（`index` 是原记账行在交易中的位置，一笔减持被拆到多个批次时，拆出的几行相邻并共用同一个 `index`；没写金额的记账行 `units` 为 `null`；`cost` 是原样写下的成本说明）。它只是辅助信息：张记账从不用它计算余额、批次或错误，只用它把流水和导出按原样显示。张记账没有改动的记账行不带这个字段，所以其序列化结果与该字段出现之前完全相同；基于旧版 `zhang-ast` 构建的插件会丢掉它，影响的只是这些行的显示方式。请原样传递它；插件改动了某个记账行的数量或成本时，应去掉它的 `written` 字段，这样流水显示的就是插件写入的内容。一笔拆分出的几行必须保持相邻、属于同一账户并保留各自的 `written`，张记账才会按原样显示和导出这个记账行；被挪开的行，或者两个记账行共用同一个 `index`，会按记账后的样子显示和导出，所以不会丢失任何内容。

### 配置

张记账为每个插件实例提供一个字符串到字符串的 Extism 配置：

| 键 | 值 |
|---|---|
| 账本选项的键 | 该选项的值 |
| `plugin` 指令的元数据键 | 它的值，重复的键取最后一个；优先于同名的选项。`allowed_hosts` 永远不会以这种方式传递 |
| `zhang.abi` | ABI 版本，`"1"` |
| `zhang.plugin` | 按原样写下的指令，格式为 JSON：`{"module": "…", "args": ["…"], "meta": {"key": ["value", …]}}`，包含每个元数据键的所有值（包括 `allowed_hosts`） |
| `zhang.seed` | 插件的种子，一个十进制的 `u64` |
| `zhang.allowed_hosts` | 插件能访问的主机，一个 JSON 数组：它的 `allowed_hosts` 中服务器允许的部分。`zhang.plugin` 保留指令请求的内容 |
| `zhang.timeout_ms` | 一次调用最长能运行多久，单位为毫秒：它的 `timeout`（或默认值）在服务器允许的范围内的值。扁平的 `timeout` 键保留指令请求的内容 |
| `zhang.allowed_writes` | 插件能写入的指令种类，一个 JSON 数组，例如 `["transaction"]`：它的 `allowed_writes` 中服务器允许的部分，所以除非服务器以 `--plugins write` 运行，否则为 `[]`。要判断写入能否成功，读这个键，而不是 `zhang.plugin` |
| `zhang.host_version` | 宿主张记账版本（来自 `zhang-core` 的 crate 版本，例如 `"0.3.1"`）；在张记账 0.3.1 及更早版本上不存在 |
| `zhang.supported_writes` | 当前宿主支持的所有写入指令种类，一个 `WriteKind` 名称的 JSON 数组，例如 `["transaction","open","price"]`；在张记账 0.3.1 及更早版本上不存在。插件可读取它以自动隐藏老宿主不支持的写入工具 |
| `zhang.max_memory` | 插件的一个实例最多能使用的内存，单位为字节，一个十进制 `u64`：以 64 KiB 的整页计的 `ZHANG_PLUGIN_MAX_MEMORY`（默认 `268435456`）。它计入实例的所有线性内存，包括 Extism 自己的内存，其中存放输入、输出和宿主函数的回答；超过它会让调用失败 |

没有设置 `zhang.abi` 的张记账早于 ABI v1：它不设置任何 `zhang.*` 键，也不链接下面的任何宿主函数。

### 宿主函数

它们位于 `extism:host/user` 命名空间中。参数和结果都是 Extism 内存块的 `i64` 偏移量。每个有返回值的函数都返回 JSON：`{"Ok": value}` 或 `{"Err": {"kind": "…", "message": "…"}}`，并且都不会 trap。

| 函数 | 参数 | `Ok` 值 | 错误类型 |
|---|---|---|---|
| `zhang_emit_error` | `{"message": "…", "span": {…}?, "metas": {"k": "v"}?}` | 无返回值 | 无：无法读取的参数本身会被报告 |
| `zhang_now` | 无 | `{"now": "2024-03-16T00:30:00+08:00", "today": "2024-03-16", "timezone": "Asia/Shanghai"}` | 目前没有；但仍要处理 `Err` |
| `zhang_read_file` | 路径，UTF-8 | `{"content": "…", "encoding": "utf8" \| "base64"}` | `denied`、`not_found`、`too_large`、`unsupported`、`invalid` |
| `zhang_list_dir` | 路径，UTF-8 | `{"entries": [{"name": "…", "kind": "file" \| "dir"}]}`，按名称排序 | 同 `zhang_read_file` |
| `zhang_query` | BQL 文本 | `{"columns": [{"name": "…", "type": "…"}], "rows": [[…]]}` | `query`（带 `line` 和 `column`）、`invalid_input`、`unavailable` |
| `zhang_query_params` | `{"bql": "… :from …", "params": {"from": {"type": "date", "value": "2024-01-01"}}}` | 同 `zhang_query` | 同 `zhang_query`；参数问题是一个指明参数名的 `query` 错误 |
| `zhang_query_builtin` | `{"name": "accounts.subtree", "params": {"account": "Expenses", "date": "2026-10-13", "time": "09:30:00"}}`：按名称运行一条[内置查询](/zh-cn/reference/builtin-queries/)，它声明的每个参数都以普通 JSON 给出（`null`、布尔值、整数、字符串、字符串列表） | 与 `zhang_query` 相同：查询的列和行 | `unavailable`、`invalid_input`、`query`（名称未知，参数缺失、未知或类型不符） |
| `zhang_query_schema` | 无 | `{"tables": [{"name", "description", "columns": [{"name", "type", "description", "provided_by"}], "provided_by"}], "columns": […], "functions": [{"name", "signature", "description", "aggregate"}], "keywords": […]}`，即当前服务账本的 `GET /api/query/schema` 的 `data`；不属于核心的表或列的 `provided_by` 是其提供者（预算表为 `zhang:budget`），其余为 `null` | `unavailable` |
| `zhang_ledger_info` | 无 | `{"title": "…" \| null, "operating_currency": "CNY", "timezone": "Asia/Shanghai"}` | `unavailable` |
| `zhang_convert` | `[{"amount": {"number": "1.50", "currency": "USD"}, "target": "CNY", "date": "2024-03-01", "via": "USD"?}]`，每次最多 10,000 项，每个数字写出后最多 1,000 位 | 对每一项，按账本的价格换算到 `target` 的金额（`{"number", "currency"}`，精确），与 `convert(position, target, date)` 换算一个以 `via` 计成本的持仓相同；没有价格可以换算时为 `null` | `unavailable`、`invalid_input` |
| `zhang_write_preview` | `{"directives": [{"kind": "transaction", …}, {"kind": "open", …}, {"kind": "price", …}]}` | `{"ok", "file", "generation", "entries": [{"index", "kind", "file", "text", "field_errors", "unbalanced", "errors", "already_open"?}], "token"}` | `unavailable`、`denied`、`invalid_input`、`invalid`、`conflict`、`io` |
| `zhang_write_commit` | 同上，外加 `"token"` | `{"file", "bytes", "entries", "generation"}` | 同 `zhang_write_preview` |

`zhang_write_preview` 和 `zhang_write_commit` 向账本追加指令，见[写入](#写入)：`transaction` 条目是 `POST /api/transactions` 的请求体加上 `"kind": "transaction"`；`open` 条目是 `{"kind": "open", "date", "account", "commodities"?, "booking_method"?, "metas"?}`；`price` 条目是 `{"kind": "price", "date", "currency", "amount", "quote_currency"?, "metas"?}`（`quote_currency` 缺省取账本 `operating_currency`，且两种货币都必须已在账本中声明）。每个条目的 `text`、`field_errors`、`unbalanced` 和 `errors` 与 `POST /api/transactions/preview` 的答复相同。错误类型：在 router 请求之外或插件没有声明写入时是 `unavailable`；服务器不允许插件写入（`--plugins read`，默认值）、指令没有授予任何写入、或没有授予某个条目的种类时是 `denied`（在读取输入之前就检查）；内存块不是批次的 JSON 时是 `invalid_input`；超过 50 条指令、文本超过 64 KiB、条目没有已知的 `kind`、任何位置出现 JSON 数字、交易带有 `idempotency-key` 元数据、或者账本拒绝这批指令（提交时；预览则逐条报告）时是 `invalid`；令牌不属于当前账本代或这批指令、已过期、或账本正在写入后重新加载时是 `conflict`；文件无法写入时是 `io`。

`zhang_query_params` 绑定命名参数（`from` 绑定 `:from`；位置参数 `$1` 不能绑定），插件因此可以绑定用户输入的内容，而不是把它写进 BQL。查询按参数的类型编译。每个参数是 `{"type": "…", "value": …}`，值的写法与 API 的内置查询相同；`null` 或缺少 `value` 对任何类型都表示 NULL：

| `type` | `value` |
|---|---|
| `bool` | `true` 或 `false` |
| `int` | 整数 |
| `decimal` | 数字，或保留小数位数的字符串，如 `"12.50"` |
| `str` | 字符串 |
| `date` | `YYYY-MM-DD` 字符串 |
| `set` | 字符串列表 |

不在此表中的类型，或形状不符的值，是一个没有位置的 `query` 错误，例如 `parameter :from must be a date string YYYY-MM-DD or null`；查询用到但输入没有绑定的参数是一个带位置的 `query` 错误；查询没有用到的参数会被忽略。整个输入与查询文本有同样的大小上限，不是上述 JSON 的输入返回 `invalid_input`。

它们在哪里可用：

- `zhang_emit_error` 在 processor 或 mapper 中把问题报告到错误列表。插件注册期间（`name`、`version`、`supported_type`）报告的内容会被丢弃，在 router 中则只会写入日志。一次运行最多保留 1,000 条错误，合计 1 MiB（消息、元数据和 span）：超出后的错误会被丢弃，并另加一条错误说明丢弃了多少条。
- processor 或 mapper 读取的文件和目录会被记录下来，它们变化时账本会重新加载：每次运行最多记录 10,000 个，路径合计 1 MiB。超出后改为记录插件 `allowed_paths` 授权的每个路径，其下任何变化都会让账本重新加载。
- `zhang_now` 在任何地方都可用。在 router 中，它为每个请求重新读取时钟；在注册期间调用它不会让账本依赖于日期。
- `zhang_read_file` 和 `zhang_list_dir` 在 processor 或 mapper 之外，以及对 `allowed_paths` 未授予的任何路径，都返回 `denied`。
- `zhang_query`、`zhang_query_params`、`zhang_query_builtin`、`zhang_query_schema`、`zhang_ledger_info`、`zhang_write_preview` 和 `zhang_write_commit` 在 router 请求之外返回 `unavailable`；但查询函数、`zhang_ledger_info` 和 `zhang_convert` 在分析器分析账本时可用。分析期间不运行内置查询：`zhang_query_builtin` 会返回 `query` 错误。

`zhang_query_params`、`zhang_query_schema`、`zhang_query_builtin`、`zhang_write_preview` 和 `zhang_write_commit` 晚于 `zhang_query` 加入。新增宿主函数是插件可以忽略的扩展，所以 ABI 版本仍然是 1：不导入它们的插件照常运行，导入了它们的插件在没有它们的张记账上无法加载（见下文）。

### 最低版本要求

**导入某个宿主函数，会使插件在没有该函数的张记账上无法加载**，报 `unknown import` 错误，即使插件从未调用它。Rust SDK 只会导入你的插件实际调用的宿主函数。

| 功能 | 张记账版本 |
|---|---|
| `processor` 和 `mapper` 导出函数、扁平配置（选项和元数据）、`allowed_hosts` | 0.2.0 |
| 真正提供服务的 `router` 导出函数、`zhang.abi`、`zhang.plugin`、`zhang.seed`、`zhang.allowed_hosts`、`zhang.timeout_ms`、上面除写入函数之外的所有宿主函数、`allowed_paths`、`timeout`、`seed`、`features.plugins`、忽略未知插件类型 | 0.3.0 |
| `zhang_write_preview`、`zhang_write_commit`、`capabilities` 导出函数、`allowed_writes`、`zhang.allowed_writes` | 0.3.0 |
| `Analyzer` 类型（`manifest`、`analyze`）、`zhang_convert`、Lua 分析器、`zhang.max_memory` | 0.3.0 |
| `WriteKind::Price`（`allowed_writes: "price"`、`PriceWrite`） | 0.3.1 |
| `zhang.host_version`、`zhang.supported_writes` | 0.3.2 |
| `WriteKind::TransactionEdit`（`"transaction_edit"`）、`WriteKind::TransactionDelete`（`"transaction_delete"`）、`journals.transaction` 内置查询、`#transactions.version` / `#entries.version` | 0.3.3 |
