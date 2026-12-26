---
title: Writing Plugins
description: How to write WASM plugins for Zhang with the Rust SDK, and the plugin ABI v1 reference — the plugin directive and its capabilities, the stage order, config keys, host functions, determinism, custom-directive config, router plugins and analyzers with their tables.
sidebar:
  order: 1
---

A plugin is a WebAssembly module that Zhang runs while it loads a ledger, or when an HTTP request reaches it. With a plugin you can:

- **transform** the ledger: add, change or remove directives, e.g. generate recurring transactions, split expenses or tag entries;
- **validate** it: report problems in the ledger's error list without changing anything;
- **serve** pages and data: answer HTTP requests under `/api/plugins/{name}`, e.g. a custom report;
- **analyse** it: publish tables that queries read, and diagnostics, computed from the loaded ledger.

Plugins are built with [Extism](https://extism.org/), so any language with an Extism plug-in kit works. This guide uses the Rust SDK, `zhang-plugin-sdk`, and documents the ABI underneath it for everyone else.

:::caution[Trust]
A plugin sees your whole ledger. Only declare plugins you trust, and grant each one only the capabilities it needs.
:::

## Enabling plugins

Plugins are off by default. Turn them on in the ledger:

```zhang
option "features.plugin" "true"
```

`features.plugins` works too. Without the option, `plugin` directives are ignored and their modules are never read.

## The `plugin` directive

```zhang
plugin "plugins/guard.wasm" "strict"
  threshold: "500 CNY"
  allowed_paths: "guard"
  timeout: "10s"
```

- The first value is the module. Zhang reads it through the ledger's data source, so the path is relative to the ledger root, and works the same for ledgers on S3, WebDAV or GitHub.
- The following values are **positional arguments** (here `"strict"`). Beancount's `plugin "module" "config"` passes its config string this way.
- The meta lines hold the **capabilities** Zhang grants the plugin (below) and the plugin's own **config** (here `threshold`).

Meta keys starting with `zhang.` are reserved for values Zhang sets.

### Capabilities

A plugin can do nothing outside its own memory unless its directive grants it, and the server running it caps every grant ([what the server allows](/reference/directives/plugin/#what-the-server-allows)): by default no host, at most 30 seconds a call, read-only. Write your plugin to cope with less than its directive asks for, and say in its documentation what an operator has to allow.

| Meta | Grants | Default |
|---|---|---|
| `allowed_hosts` | HTTP requests to these hosts, within `ZHANG_PLUGIN_ALLOWED_HOSTS`, to public addresses only and without following redirects. Repeat the key for several hosts. | no network at all |
| `allowed_paths` | read-only access to these files and directories of the ledger. Repeat the key for several. | no file access |
| `timeout` | how long one call into the plugin may run: whole seconds (`"90"`) or a number with a unit `ms`, `s`, `m` or `h` (`"500ms"`, `"2m"`), at most a day and at most `ZHANG_PLUGIN_MAX_TIMEOUT` | 60 seconds, at most `ZHANG_PLUGIN_MAX_TIMEOUT` (30 seconds unless set) |
| `seed` | nothing; any text, mixed into the plugin's [seed](#determinism) | none |
| `stage` | where the plugin's processor and mapper run: `"booked"`, after Zhang has booked the transactions, or `"raw"`, before, on the transactions as written (see [the stage order contract](#the-stage-order-contract)) | `"booked"` |

An invalid `timeout`, `allowed_paths` or `stage` value is reported as a [`ParseInvalidMeta`](/reference/error-codes/#parseinvalidmeta) error on the directive, and the plugin gets the default.

#### `allowed_paths`

```zhang
plugin "plugins/receipts.wasm"
  allowed_paths: "documents"
  allowed_paths: "statements/2024.csv"
```

- Each value is a file or a directory, relative to the ledger root and written with `/`. `"."` grants the whole root.
- A directory grants everything under it, compared component by component: `documents` does not grant `documents-private/`.
- **The dot rule:** below a grant, a hidden name (one starting with `.`) is readable only when a value names it. So `"."` does not expose `.git/config`, `.env` or `.cache/`, while `".config"` grants `.config/…`, and `"documents/.receipts"` grants exactly that directory. Listings leave hidden entries out.
- A value that is empty or absolute, or that holds a `..` component, a NUL or a backslash, grants nothing.
- Access is **read-only**, and nothing outside the ledger root can be reached: on a local disk, a symlink is followed only while it stays inside the grant. A file can be at most 16 MiB, and a listing at most 10 000 entries.
- Only a processor or mapper reads files. Every file or directory a plugin reads is recorded, and `zhang serve` reloads a local ledger when one of them changes, appears or disappears.

:::danger[Files and network together]
`allowed_paths` together with `allowed_hosts` lets a plugin send what it reads off your machine. A plugin already receives the whole ledger, so grant files and hosts together only to a plugin you would trust with both.
:::

## Plugin types

A plugin declares what it is in its `supported_type` export, and can be several things at once.

| Type | Export | Runs | Input → output |
|---|---|---|---|
| `Processor` | `processor` | once per load | the whole directive stream → the new stream |
| `Mapper` | `mapper` | once per directive, in one plugin instance for the whole stream | one directive → the directives replacing it (none, itself, or several) |
| `Router` | `router` | once per HTTP request, each in a fresh instance | the request → the response |
| `Analyzer` | `manifest`, `analyze` | once per load, after Zhang's checks ([Analyzers](#analyzers)) | the records it consumes, and queries → diagnostics and the rows of its tables |

A plugin that is both a processor and a mapper runs its processor first. A type Zhang does not know is ignored with a warning, so a plugin written for a newer Zhang still loads.

Every run is a fresh instance: a processor's load, a mapper's stream and a router's request each start from the module's initial state, and nothing survives from one to the next. What is reused is the compiled code. Zhang compiles a module once per process, the first time a plugin runs it, and builds every instance from the compiled code in a fraction of a millisecond, giving each instance its own settings (its config, allowed hosts, timeout and memory limit): a reload, and so every write, compiles nothing, and plugins running the same module share its compiled code, as every Lua script shares the interpreter's. Runs happening at the same time each get their own compiled copy, so one request's timeout cannot stop another's. Between runs, a module keeps one compiled copy in memory (about 2 MiB for the Lua interpreter, 3 MiB for a plugin of 800 KiB built with the SDK); the Lua interpreter and the server's other built-in modules keep up to 3 more between them, for requests running at the same time. The code of a ledger's own module is kept while the loaded ledger runs it: once the ledger is reloaded with the module edited, the old version's code is freed. A change to the config the plugin receives (its directive and the ledger's options) or to a Lua script takes effect on the next load without compiling; a changed module file is compiled anew on the next load.

## The stage order contract

While Zhang loads a ledger, the directive stream runs through these stages, in this order:

1. **your plugins declared `stage: "raw"`**, in the order their `plugin` directives are declared;
2. **booking**: every transaction is booked, as Beancount books before its plugins run. A posting written without an amount gets the amount interpolated from the others; a cost becomes the per-unit cost and acquisition date of the lot it books against; a sale across several lots becomes one posting per lot. A transaction Zhang cannot book (two postings without an amount, say) is left as written;
3. **your other plugins**, in the order their `plugin` directives are declared;
4. **booking again**, only when a plugin ran in step 3: what the plugins added or changed is booked against the real lots, so the next steps see the stream exactly as Zhang will build the ledger from it. Booking a booked transaction again changes nothing, so a plugin that changed nothing costs nothing here;
5. **active accounts**: postings to accounts that are not open are reported;
6. **pad**: each `pad` and `balance … with pad` adds the padding transaction (flag `P`) its assertion needs;
7. **balance check**: each balance assertion is checked. It books nothing: a failing one is an error;
8. **validate**: the final stream is booked again, including padding transactions and anything stages left unbooked. Booking errors, transaction imbalances and closes of nonzero accounts are reported once. Its final lots and accepted transactions are passed to the store.

Then the store is built from this validated stream, without booking again. Rejected transactions remain in the directive stream but add no postings or lots. Transaction IDs and journal rows follow the same rules as before.

Stage errors precede store materialization errors. Final booking, transaction balance, booking-method and nonzero-close errors now appear with the stage errors, ahead of errors reported while building the store (for example, an undefined budget). Their kinds, spans and metadata are unchanged.

What a plugin sees:

- **The full stream**, sorted by date: undated directives (`option`, `plugin`, `include`, comments) first; within one date, `open` and `commodity`, then balance directives, then everything else. Zhang re-sorts the stream after every stage, so a plugin may return directives in any order of dates; directives of the same date and kind keep the order the plugin returns them in, which is the order of their day.
- Every directive kind, including `custom`, `option` and `plugin` directives. Options and plugins are applied before the stages run, so an `option` or `plugin` directive a plugin adds has no effect.
- **Booked transactions**, as a Beancount plugin sees them: every posting has an amount, every cost has a per-unit number and a date, and a sale across several lots is several postings, one per lot. A posting booking changed carries a [`written`](#exports) field with what the user wrote; pass it through. A plugin declared `stage: "raw"` sees the transactions **as written** instead: a posting written without an amount has none yet, and costs are not matched to lots. Choose it for a plugin that rewrites postings before booking, such as one filling in accounts or amounts.
- **Booked legs stay booked.** A leg names the lot booking matched before your plugins ran. A plugin that changes the stream so that the leg would now book differently, by inserting an earlier sale of that lot, say, does not re-book it: Zhang books the final stream once more in the validate stage, reports what no longer fits as an error on the transaction (a lot sold short is a [`NoEnoughCommodityLot`](/reference/error-codes/#noenoughcommoditylot)), and keeps the leg as it is, as Beancount keeps what a plugin returns. The per-unit cost of a leg bought at a total cost, `{{1000 USD}}` over 3 units, is the quotient to 28 significant digits, as in Beancount (`333.3333333333333333333333333 USD`), the cost queries show; the total as written is in the leg's `written.cost`.
- The `balance` directives themselves, but not the padding transactions (flag `P`) the pad stage creates: it runs after the plugins.
- **No `pad` directives.** ABI v1 predates the [`pad` directive](/reference/directives/balance/#the-pad-directive), and a plugin built against an older `zhang-ast` cannot read it. So Zhang sets every `pad` aside before it calls a plugin. A `balance` that a `pad` serves is shown to the plugin as the `balance … with pad` it was before Zhang had `pad`, with the pad's account: a plugin sees the stream a Beancount ledger gave it before. What the plugin returns is its word, and Zhang puts each `pad` back only where it pads what the plugin returned:
  - a `pad` whose `balance … with pad`s all come back as `balance … with pad`, of one account from one pad account, is put back with that account and pad account, so a plugin may rename either or change the pad account. Its balances turn back into `balance`s, with their tolerance, and keep everything else the plugin changed in them. A plugin that changes nothing gets exactly the stream it was given;
  - a `pad` one of whose `balance … with pad`s the plugin dropped, turned into a plain `balance`, or gave another account or pad account than the others, is left out, and so is a `pad` that, put back, would serve other balances than the ones it stood for (when a plugin moves one to another date, or adds a balance of the account before one). Every `balance … with pad` the plugin returned then pads its own assertion, as a `balance … with pad` does;
  - a `pad` that serves no balance is invisible to a plugin, which cannot change or drop it. It is put back as it is, and must still serve none: put back where it would serve one, it is left out.

  A `pad` left out pads nothing, and is reported as an [`UnusedPad`](/reference/error-codes/#unusedpad) error, as a `pad` put back that pads nothing is.

  A `pad` put back serves only the balances it stood for. Any other `balance` the plugin returns, such as one it adds or one it turned into a plain `balance`, is not padded by a `pad` it could not see, and is checked as it is.

  Pads are not visible to plugins yet; exposing them is future ABI work.

**Why plugins run before pad and balance check.** Running plugins first means a pad is sized after every transaction a plugin adds, so the account always ends at the amount you wrote. Beancount runs `pad` before plugins and checks `balance` after them, so there a transaction a plugin adds to a padded account makes the assertion fail. For a working beancount ledger the padded amount is the same either way. Only a plugin that inspects the padding transactions themselves notices the difference, and it still sees the `balance` directive.

## Quickstart with the Rust SDK

`zhang-plugin-sdk` lives in the Zhang repository and is not on crates.io yet; its Cargo crate version stays fixed at `0.1.0`, so pin the git dependency to the Zhang release tag (`tag = "vX.Y.Z"`) you run: the directives cross the boundary in `zhang-ast`'s JSON shape, and a plugin built against an older `zhang-ast` cannot read a directive kind a newer Zhang added. Zhang keeps the kinds added since ABI v1 (the `pad` directive) away from v1 plugins.

1. Create a library crate and make it a `cdylib`:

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

2. Write the plugin. `plugin!` exports `name`, `version`, `supported_type` (derived from the handlers you give) and the handlers, and does the JSON for you:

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
       // flat config, the directive's meta, and `custom "large-expense" …` directives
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

3. Build it for `wasm32-unknown-unknown`:

   ```sh
   rustup target add wasm32-unknown-unknown
   cargo build --release --target wasm32-unknown-unknown
   cp target/wasm32-unknown-unknown/release/large_expense.wasm ~/ledger/plugins/
   ```

4. Declare it in the ledger:

   ```zhang
   option "features.plugin" "true"
   plugin "plugins/large_expense.wasm"
     threshold: "500 CNY"

   2024-07-01 custom "large-expense" "threshold" 300 CNY
   ```

What the SDK offers:

| Module | For |
|---|---|
| `plugin!` | the exports, with typed handlers: `processor` (`fn(Stream) -> Result<Stream, Error>`), `mapper` (`fn(Spanned<Directive>) -> Result<Stream, Error>`), `router` (`fn(Request) -> Result<Response, Error>`), and `analyzer` / `manifest` (`fn(Input) -> Result<Output, Error>` / `fn() -> Manifest`) |
| `config` | `Config::load()`, `get` (flat keys), `abi`, `plugin` (arguments and multi-valued meta), `meta`, `option`, `seed`, `resolve`, and `Values` to parse numbers, amounts, dates, booleans and accounts |
| `custom` | `entries(name, &stream)` and `latest(…)` for [`custom` config](#config-in-custom-directives) |
| `clock` | `now()`, `today()`, `rng()`, `rng_for(&directive)` |
| `fs` | `read_file`, `read_to_string`, `list_dir` |
| `errors` | `emit_error(message)`, `emit_error_at(span, message, metas)` |
| `prices` | `PriceMap::from_stream(&stream)`, `rate(base, quote, date)`, `convert(amount, target, date)` for [exchange rates](#exchange-rates) |
| `realization` | `SparseRealization` for [selected account quantities and costs](#selected-account-balances) |
| `router` | `Request`, `Response`, `query(bql)`, `query_with_params(bql, &Params)` with `Param` for user input, `query_builtin(name, &params)`, `schema()`, `ledger_info()`, `write_preview(&directives)`, `write_commit(&directives, token)` |
| `analysis` | `Manifest`, `Input`, `Output`, `Diagnostic`, and `convert(&conversions)` for [analyzers](#analyzers) publishing diagnostics and query tables |
| `decimal` | Zhang's exact decimal arithmetic (`add`, `sub`, `mul`, `div`, `mul_in_context`, `per_unit`—28 significant digits on division, matching Beancount) |

On a native target the SDK still compiles: `plugin!` exports nothing and host functions answer `unavailable`, so `cargo test` runs your plugin logic without Zhang, with a `Config::from_map(...)` standing in for the host's config. Five complete plugins live in [`zhang-plugin-sdk/examples`](https://github.com/zhang-accounting/zhang/tree/main/zhang-plugin-sdk/examples): three processors (`guard`, `lots`, which shows the booked view, and `balances`, which records running quantities and costs), a router (`summary`), and an analyzer (`budget`). Zhang's own tests build and run them.

## Determinism

A ledger should load the same way every time. Zhang cannot enforce it, so it is a contract:

- **Read the time from Zhang**, with the `zhang_now` host function (`clock::now()` / `clock::today()` in the SDK). Zhang reads its clock once per load, so every plugin sees the same instant, in the ledger's timezone. Reading it makes the ledger depend on the date, and `zhang serve` reloads such a ledger at midnight.
- **Derive randomness from the seed**, the `zhang.seed` config (`clock::rng()` and `clock::rng_for(&directive)` in the SDK). The seed depends only on the plugin's directive — its module path, its position among directives of the same module, and its `seed` meta — so generated ids and links stay the same on every reload. `rng_for` also mixes in the directive's text, so an id does not move when other parts of the file change.
- **Build for `wasm32-unknown-unknown`.** A plugin built for WASI can read the host's real clock and entropy, which Zhang cannot intercept; such a plugin is not reproducible.

## Config in `custom` directives

Config that changes over time belongs in the ledger, as dated `custom` directives whose first value is the plugin's name:

```zhang
2024-01-01 custom "large-expense" "threshold" 100 CNY
2024-07-01 custom "large-expense" "threshold" "150 CNY"
```

An entry dated 2024-03-05 sees the threshold of 2024-01-01; one dated 2024-08-01 the one of 2024-07-01. Values stay strings: `100 CNY` arrives as the two values `"100"` and `"CNY"`, and the SDK's `Values::amount` reads both shapes. `Values::account` (like `Account::from_str`) accepts only a name the ledger can read back, such as `Assets:Bank`: `Assets`, `Assets:` and `Assets:My Bank` are errors, so a plugin never writes a posting to an account Zhang cannot read.

`Config::resolve(key, date, entry_meta)` looks a setting up in this order, the first one holding the key winning:

1. the metadata of the entry being processed;
2. the latest `custom "<plugin>" "<key>" …` dated on or before the entry (of several on one day, the last);
3. the meta of the plugin's `plugin` directive;
4. a ledger option of that name.

Only a processor sees the whole stream, so only a processor can read `custom` config; a mapper sees one directive at a time.

## Exchange rates

Zhang never precomputes prices for plugins. A processor that needs exchange rates builds them from the stream it receives, with the SDK's `PriceMap`:

```rust
use zhang_plugin_sdk::prices::PriceMap;

let prices = PriceMap::from_stream(&stream);
let rate = prices.rate("USD", "CNY", date);              // Option<BigDecimal>
let value = prices.convert(&posting_units, "CNY", date); // Option<Amount>
```

It gives the same rates as Zhang's query engine uses for `convert`, `value` and `getprice`, so a plugin's valuations agree with Zhang's. The rules are beancount's:

- The rate on a date is the **latest `price` on or before it**. There is no rate before the first price.
- Prices of a pair on **the same day replace each other**: the last one in the stream wins.
- A pair without prices of its own uses the **inverse** of the opposite pair, `1 / rate`; zero prices have no inverse and are skipped.
- A pair quoted **in both directions** has one merged history. The direction with more prices is kept and the other one is inverted into it, so the rate is the latest quote in either direction. Of two quotes on the same day, the one of the less-quoted direction wins.
- A commodity's rate to itself is 1.

**Precision:** rates from `price` directives are exact. An inverse that terminates is exact too (`1 / 8 = 0.125`); one that does not is rounded half-even to 28 significant digits, as beancount's decimal context and Zhang's query engine do (`1 / 7 = 0.1428571428571428571428571429`). `convert` rounds a product to 28 significant digits only when it has more.

**Implicit prices:** `PriceMap::from_stream_with_implicit` also takes the prices written on postings, `@` per unit and `@@` in total, like beancount's `implicit_prices` plugin. Zhang itself does not use them, so the rates they add differ from what Zhang shows; it is an opt-in for plugins ported from beancount. A posting without units, which only a plugin running `stage: "raw"` sees, is skipped: it carries no price yet.

## Selected account balances

A plugin that needs balances for a few accounts can build a `SparseRealization` from its booked stream. The host does not precompute it, and the helper keeps only the requested account totals:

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

- `Exact` counts only the named account's postings; `Subtree` also includes its descendants. `Assets:Bank:Cash` belongs to `Assets:Bank`, but `Assets:Banking` does not. Overlapping targets have independent totals, and duplicate targets count once.
- `units` and `cost` are ordered maps by commodity. Units are the booked quantities; cost is units times each lot's resolved per-unit cost, or the units themselves when there is no cost. For example, buying 10 AAPL at 100 USD and 10 at 110 USD, then selling 15, leaves `5 AAPL` and `550 USD` at cost. Every split leg counts once, and interpolated postings count too. Posting prices (`@` / `@@`) and `Posting.written` do not affect the sums.
- Arithmetic is exact. Zero totals are removed; a missing commodity means zero. A requested account with no postings still has an empty balance, while `get` returns `None` for an unrequested account. `accounts()` lists only the requested accounts, in name order.
- For a running balance, start with `SparseRealization::new(accounts, scope)` and call `apply(&entry.data)` in stream order. Non-transactions, including balance assertions, do nothing. Pads count only when their transactions are present: ordinary plugins run before the built-in pad stage and do not see padding it has yet to generate.
- The helper never books or infers. A matching posting without units, or with a cost missing its number/date or still marked as total, returns `UnbookedPosting` with its account and current posting index. **None of that transaction updates any balance.** A validator can report it with `errors::emit_error_at` and continue. Unbooked postings outside the requested accounts are ignored. A raw-stage plugin should not use this helper to infer balances.

The `balances` example processor records these running totals in transaction metadata and reports unbooked input as plugin errors. This helper computes cost totals, not market value; use `PriceMap` to convert an amount at a date's exchange rate.

## Reporting errors

There are two ways for a plugin to say something is wrong:

- **Report it** with `zhang_emit_error` (`errors::emit_error` / `emit_error_at`). The problem becomes a [`PluginError`](/reference/error-codes/#pluginerror) in the ledger's error list, on the directive whose span you pass (or the plugin's directive), with the metas `plugin`, `message` and your own. The ledger still loads. This is how validators work.
- **Fail** the call: return an error from the handler (or trap, or panic). A failing processor or mapper aborts the whole load, and a call running past its `timeout` does too. Use it for problems the user must fix before the ledger means anything, such as invalid plugin config.

The `timeout` also bounds the module's initialisation, which runs whenever an instance is built: its start function, a reactor's `_initialize` and a WASI module's constructors. A module whose initialisation runs past it fails the load, with an error saying so (``plugin ... cannot be loaded: its start function or initialisation (`_initialize`) ran longer than its timeout of 10s``), rather than holding up every load and every write after it. The memory the initialisation takes counts toward the plugin's memory limit (`ZHANG_PLUGIN_MAX_MEMORY`) as a call's does, together with the memory the module starts with and the 1 MiB of Extism's kernel: a module whose initialisation grows past the limit fails the load the same way (``... needed more than the 256 MiB the server allows a plugin (ZHANG_PLUGIN_MAX_MEMORY)``). The module's tables count toward the same limit, 8 bytes an element, from their declared size on: a table declared or grown past what is left of the limit fails the load, or the call growing it.

## Router plugins

A router plugin serves `/api/plugins/{name}` and every path below it, for any HTTP method:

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

- **Route:** `{name}` is the plugin's name; the request's `path` is the part below the route.
- **Authentication:** the routes sit behind Zhang's own sign-in. Only an allowlist of request headers reaches the plugin, never the credentials or a proxy's identity headers.
- **Read-only, unless granted writes:** a router reads the ledger only through `zhang_query`, `zhang_query_params` and `zhang_query_builtin` (BQL), `zhang_query_schema` and `zhang_ledger_info`; no host function changes it, except the [writes](#writes) a plugin declares, the ledger owner grants and the server allows (`ZHANG_PLUGINS=write`). Every request runs in a fresh instance, and the ledger it reads is not replaced by a reload while it runs.
- **Bind user input:** never write what a user typed into a query's text. `router::query_with_params` binds typed parameters, and the query is compiled against their types:

  ```rust
  use zhang_plugin_sdk::router::{self, Param, Params};

  let since = request.query_param("since").unwrap_or("1970-01-01"); // what the user typed
  let params = Params::new().bind("since", Param::Date(Some(since.to_owned())));
  let result = router::query_with_params("SELECT account, sum(position) WHERE date >= :since GROUP BY account", &params)?;
  ```

  A `Param` is `Bool`, `Int`, `Decimal` (as text, `"12.50"`), `Str`, `Date` (`YYYY-MM-DD`) or `Set`, each `None` for NULL. A value that cannot be read as its type, such as `Date(Some("soon"))`, is a `query` error without a position, e.g. `parameter :since must be a date string YYYY-MM-DD or null`; a parameter the query uses but the plugin does not bind is a `query` error at its position. `router::schema()` lists the tables, columns and functions a query can use, as `GET /api/query/schema` does, for a plugin that composes queries.
- **Security:** a router's pages are served from Zhang's own address, sandboxed: Zhang sends only the response headers it allows and adds `Content-Security-Policy: sandbox …`, so a script on such a page runs with an opaque origin and cannot use the visitor's session. Inline the page's scripts, styles and images. Escape everything you put into HTML.
- **Limits:** a request body of at most 4 MiB, 4 requests at once per plugin, 30 seconds per request (`ZHANG_PLUGIN_MAX_TIMEOUT`) and 256 MiB of memory per instance, unless the operator sets other limits.

[Router Plugins](/guides/router-plugins/) has the request and response JSON, the error statuses and the details.

## Analyzers

:::note[Stability]
The `Analyzer` type is stable from Zhang 0.3.0, the first release with analyzers. `analysis_abi` 1 (the manifest, the
records, the output, `zhang_convert`, the SDK's `analysis` module and the analyzers of Lua scripts) keeps its meaning:
a later release only adds to it, such as a field a reader ignores or another optional form, or brings a new
`analysis_abi` version for any other change. An analyzer that uses an addition needs the release that brought it. The
shorter output forms below (listed rows, `["12.50", "CNY"]` amounts, carried facts) are part of version 1, so they need
Zhang 0.3.0 or later, as every analyzer does.
:::

An analyzer reads the ledger once it is loaded and publishes what it finds: **diagnostics**, which join the ledger's
errors, and the rows of **tables** that queries read like Zhang's own (`SELECT * FROM #shop_items`). It changes nothing
in the ledger. It is the plugin type for derived data, such as budgets, which [RFC #698](/developers/rfc-698-budget-plugin/)
moves into the official plugin `zhang:budget`.

- **When:** at every load, and so at every write, which reloads the ledger: after booking and Zhang's own checks, before
  the errors are numbered. Analyzers run one after the other, in the order of their `plugin` directives.
- **What it reads:** the *records* of the directive kinds it consumes (if any), and BQL. Not the directive stream: a
  query aggregates in Zhang, exactly, and only the answer crosses the boundary.
- **What it may do:** nothing else. It reads no file and reaches no network, whatever its directive grants; its
  `timeout` (within `ZHANG_PLUGIN_MAX_TIMEOUT`) and the server's memory limit apply. It may run up to 10,000 queries.
  The analyses of one load share `ZHANG_PLUGIN_MAX_TIMEOUT`: each runs at most what the analyses before it left, and
  an analyzer whose turn comes once it has passed fails with the reason `timeout` without running.
- **When it fails** (a trap, its timeout, its memory, an output that does not hold, a manifest that does not), the
  ledger still loads, unlike with a failing processor: the plugin's directive gets one
  [`PluginAnalysisFailed`](/reference/error-codes/#pluginanalysisfailed) error, and a query of its tables or of its
  label columns answers that they are unavailable. The other analyzers are unaffected, and the next load tries again.

### The manifest

An analyzer declares `Analyzer` in `supported_type` and exports `manifest`, at most 1 MiB of JSON, read once while it
registers, so the tables are known before any analysis runs:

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

- **`consumes`** and **`open_meta`**: `consumes` lists the record kinds the plugin reads (`budget`, `budget-add`,
  `budget-transfer`, `budget-close`, or `custom:<type>` for `custom "<type>"` directives), and `open_meta` lists the
  metadata keys of `open` directives it reads through queries. When either list is non-empty and the ledger has no
  matching record and no `open` directive with any of those keys, Zhang skips calling `analyze` and the plugin's tables
  stay empty. When **both `consumes` and `open_meta` are empty or omitted**, the plugin is a **general ledger
  analyzer**: Zhang calls `analyze` on every loaded ledger (with `records: []`), so the plugin can inspect postings and
  accounts directly through BQL — for example reading posting-level metadata with `meta('…')` and running account
  balances with `account_balance`. Note that Zhang 0.3.4 and earlier silently skip analyzers whose `consumes` and
  `open_meta` are both empty; general ledger analyzers require a release after 0.3.4.
- **`diagnostics`**: the kinds it may report. Any other kind fails the analysis. An analyzer that only emits
  diagnostics (for example targeting transactions via `{"txn": "<id>"}`) does not need to declare any `tables`,
  `columns`, or `queries`.
- **Tables.** A *record table* (`"kind": "records"`) holds every row of the output, in the order published or sorted by
  the columns of `order`, which Zhang checks. A *series table* (`"kind": "series"`) holds per partition only the periods
  that have something, its facts, and Zhang fills the periods between and after them in every query, up to the
  partition's `until`, the current month with `extend_to_today`, and never past what the query's date filter keeps:
  `carry` copies the previous row's value, `zero` is zero in its commodity, `{"previous": "<column>"}` is the previous
  row's value of another column filled with `carry`. The period column holds the first day of each month, and the
  columns of `derive` its year or month. A column's type is one of `str`, `int`, `decimal`, `date`, `bool`, `amount`,
  `set` and `metas`; `wildcard` lists the columns `SELECT *` expands to (all of them by default).
- **Label columns** (`columns`): a `set` column of `postings` whose value, for a posting, is the labels whose
  predicate holds for it. The predicate is BQL over a posting, reading `:label` and the declared parameters, which each
  label binds in the output. It reads no running balance, no aggregate and no plugin table.
- **Named queries** (`queries`): BQL over the ledger's tables, its own included, with typed parameters, which the
  server lists and runs with its [built-in queries](/reference/builtin-queries/#http-api): `GET /api/query/builtins`,
  `POST /api/query/builtins/{name}`, the batch and `/text` forms, and the routers' `zhang_query_builtin`. A parameter's
  type is one of `bool`, `int`, `decimal`, `str`, `date` and `set`, and the query uses every parameter it declares, by
  name. Each must compile when the ledger loads, or the plugin gets none of its tables and queries, and is reported.
- **Names.** A table `items` of the namespace `shop` is `#shop_items`, a label column `items` is `postings.shop_items`,
  a named query `item` is `shop.item`. The namespace is the manifest's `namespace`, `[a-z][a-z0-9_]*`, or the plugin's
  name with every other character written `_`. Zhang's own names always win, and of two plugins declaring one name the
  first declared keeps it: the later plugin gets none of its tables, and is reported. A plugin whose namespace is one
  of the built-in queries' (`accounts`, `budgets`, `commodities`, `journals`, `ledger`, `postings`, `report`) declares
  no query. The budget tables (`#budgets`, `#budget_events`, `#budget_definitions`, `postings.budgets`) and the budget
  pages' queries (`budgets.*`) are kept for `zhang:budget`.
- **Limits.** A table has at most **64 columns**, and a ledger at most **16 label columns**, shared by all the plugins
  of the ledger, `zhang:budget` included (it has one). A plugin that would pass either limit gets none of its tables and
  columns, and is reported; the others keep theirs.

### `analyze`

The `analyze` export reads the records, in the order Zhang processed the ledger:

```json
{"records": [{"kind": "custom:shop", "seq": 41, "date": "2024-03-01", "time": "00:00:00", "has_time": false,
              "timestamp": 1709251200, "fields": {"values": ["apple", "1.50 CNY"]}, "meta": {"note": ["fresh"]},
              "file": "shop.zhang", "line": 12}],
 "ledger": {"title": null, "operating_currency": "CNY", "timezone": "Asia/Shanghai"},
 "last_transaction": {"seq": 980, "date": "2024-11-03"}}
```

`seq` is the record's row of `#entries`, which `#postings` numbers its transactions with too. The fields of the budget
kinds are `name` and `commodity` (`budget`), `name` and `amount` (`budget-add`), `from`, `to` and `amount`
(`budget-transfer`) and `name` (`budget-close`), an amount being `{"number": "500.00", "currency": "CNY"}`.
`time` and `timestamp` are the record's time of day and instant in the ledger's timezone; a time the timezone skips
(the hour a daylight-saving change jumps over) is read as the instant an hour later, and the record then also has
`written_time`, the time as written. `last_transaction` is the ledger's last transaction, of the latest date the one
Zhang processed last, with its `seq` and its date in the ledger's timezone: where a series that follows the
transactions ends at least, without a query of `#transactions`. A ledger without transactions has none.

It answers the diagnostics and the rows of its tables, by their names in the manifest:

```json
{"diagnostics": [{"kind": "UnknownItem", "target": {"seq": 41}, "metas": {"item": "pear"}, "message": "pear is no item"}],
 "tables": {"items": [{"item": "apple", "price": {"number": "1.50", "currency": "CNY"}, "$meta": {"origin": ["Fuji"]}}]},
 "series": {"stock": {"partitions": [{"key": {"item": "apple"}, "until": "2024-11-01", "until_cause": {"seq": 980},
                                      "first_cause": {"seq": 41},
                                      "rows": [{"date": "2024-03-01", "opening": "0", "sold": "4", "closing": "6"}]}]}},
 "labels": {"items": [{"label": "apple", "params": {"accounts": ["Expenses:Food"], "min": "0"}}]}}
```

- **A cell** is JSON as the query API writes one: a string, an integer, a boolean, a date `YYYY-MM-DD`, an amount
  `{"number": "1.50", "currency": "CNY"}` (or, shorter, `["1.50", "CNY"]`), a set as a list of strings, metadata as
  `[{"key", "value"}]`, or `null`. A decimal is text: a JSON number in a `decimal` or `amount` cell is refused, and so
  is a decimal (an amount's number too) of more than 1000 digits written out in full, before and after its point
  together, the bound of `zhang_convert` (`1e999` is 1000 digits, `0.` and 1000 digits after the point 1001). A row
  has a cell for every column (a series fact every column but its partition's and those derived from the period), and
  maybe its metadata under `$meta`, which `meta()` reads. A row of a record table may instead be the list of its cells
  in the order of the columns, maybe followed by its metadata: `["apple", ["1.50", "CNY"], {"origin": ["Fuji"]}]`. A
  series fact after a partition's first may leave out the cells of the columns filled with `carry`, and its `$meta`: it
  then has those of the fact before it, as a generated period does (`"$meta": {}` gives it no metadata). The shorter
  forms make the output smaller, which every load reads; they need zhang 0.3.0 or later, the first release with
  analyzers, whose `analysis_abi` 1 includes them.
- **A diagnostic** names a kind of its manifest and a target: `{"seq": n}`, an entry; `{"txn": "<id>"}`, a
  transaction; or `{"plugin": true}`, the plugin's directive. Zhang reports it as a
  [`PluginError`](/reference/error-codes/#pluginerror) with the metas `plugin`, `kind` (its kind), `message` and its own,
  on the target's directive. It has at most 32 metas of its own; a meta's key and value, the kind and the message are
  each cut at 4 KiB. Zhang names the transaction itself: a meta `txn_id` of the plugin's is dropped, and so is an
  `account_name`. A diagnostic of the phase `fold` (the default) goes with that directive's errors, after
  those of the directives before it and before those of the directives after it, so its id is stable; one of the phase
  `after_fold` comes after the errors of every directive, as a check that needs every price does. One at a transaction
  is among the transaction's errors and names it in `txn_id`. At most 10,000 are listed, then one more says how many
  there were.
- **Checked whole:** every cell of its column's type, the rows in their order, every partition with its key and its
  periods strictly increasing first days of months, every label binding each parameter, at most 1,000,000 values. Its
  JSON is at most 32 MiB, 4,000,000 values and 400,000 objects, counted before any of it is read. Anything that does
  not hold publishes nothing.

While it analyses, an analyzer reads the ledger with the query functions of a router (`zhang_query`,
`zhang_query_params`, `zhang_query_schema`, `zhang_ledger_info`), each query with the limits of `POST /api/query`, and
converts amounts with `zhang_convert`. The ledger's errors are not final yet, so `#errors` and the `errors` and
`balanced` columns are refused; so are its own tables and those of the analyzers after it. `zhang_now` gives the time
of the load, and makes the ledger depend on the date: `zhang serve` analyses it again at midnight. What it reports with
`zhang_emit_error` is dropped: its diagnostics are those of its output.

What an analyzer published belongs to the load that ran it: a reload, and a write, analyse the ledger again.

### With the Rust SDK

`plugin!` takes the analysis and the manifest after the other handlers. `zhang_plugin_sdk::analysis` has the types of
the manifest, the records and the output, and `convert`; the queries are those of `router`; `zhang_plugin_sdk::decimal`
adds up exactly, as Zhang does:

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
    // ... the rows of the tables, from `input` and `sold`
    Ok(output)
}
```

`zhang-plugin-sdk/examples/budget` is a whole analyzer: Zhang's budgets, their tables and their errors, computed from
the budget records and queries. Zhang's tests run it in place of the bundled script `zhang:budget` and check that it
answers the budget pages alike, its errors included, with the same ids, and the budget fuzzer compares the script
with it on generated ledgers ([Testing](/developers/testing/#the-differential-fuzzer)): written to the rules Zhang's
native budget code had before the script replaced it, it is the reference a change of the script is checked against.

### In Lua

A Lua script is an analyzer when its module table declares `types = { "Analyzer" }`: the manifest is fields of the
module table, `analyze` a function of the records that returns the output, and `zhang.convert` and `zhang.decimal`
convert and add up exactly. [Lua Plugins](/guides/lua-plugins/#analyzers) has an example and the rules.

## Lua plugins

A router or an analyzer can be a Lua script instead of a module: `plugin "plugins/report.lua"`. Zhang embeds a Lua 5.4 interpreter, itself a wasm plugin built from `tools/lua-runtime` in the repository, and pairs it with the script at load time: the interpreter is the module the sandbox runs, and the script reaches it through two reserved config keys, `zhang.script` (the source) and `zhang.script_name` (the module path as written, which messages name). Everything else is the wasm path: registration reads `name`, `version`, `supported_type` and an analyzer's `manifest` from the module table the script returns, the first router of a name serves it (a later one is reported), the directive's capabilities and `timeout` apply, every request is a fresh instance, and `GET /api/plugins` lists the script's own name and version.

```lua
local M = { name = "report", version = "0.1.0", types = { "Router" } }

function M.router(request)
  local balances = zhang.query("SELECT account, sum(position) AS balance GROUP BY account")
  return { json = balances }
end

return M
```

The host functions of this page are the `zhang` table (`zhang.query`, `zhang.query_params` with typed parameters, `zhang.query_builtin`, `zhang.query_schema`, `zhang.ledger_info`, `zhang.now`, `zhang.convert`, `zhang.config`, `zhang.emit_error`), and `{"Ok": …}`/`{"Err": …}` becomes a value or a raised Lua error. `zhang.decimal` adds, subtracts and compares decimals exactly, in the interpreter. Lua scripts are routers and analyzers in this release: a script declaring `Processor` or `Mapper` does not load, because `zhang.decimal` does not multiply or divide and the host takes back an amount turned into a JSON number ([why](/guides/lua-plugins/#no-processors-or-mappers-yet)). The script runs with `string`, `table`, `math`, `utf8` and `coroutine`, no `io`, `os` or `require`, with the memory limit of its instance (`ZHANG_PLUGIN_MAX_MEMORY`) less 32 MiB as its Lua memory, 224 MiB by default, and a 1 MiB script size. [Lua Plugins](/guides/lua-plugins/) has the whole API, the JSON rules and the errors.

## Writes

A router may append transactions, `open`s and `price`s — or edit and delete existing transactions in place — in two steps, when two switches are on: the plugin
**declares** the kinds it writes (`writes:` in `plugin!`, the `capabilities` export), and the ledger owner **grants**
them independently on the `plugin` directive with [`allowed_writes`](/reference/directives/plugin/#capabilities). Without the
declaration the write functions answer `unavailable`; without the grant, or for a kind not granted, `denied`.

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
    let preview = router::write_preview(&batch)?;       // the text, the file, the errors, and a token when clean
    match (request.path.as_str(), preview.token) {
        ("/commit", Some(token)) => Response::json(&router::write_commit(&batch, &token)?),
        _ => Response::json(&preview.entries),
    }
}
```

1. **Preview.** `write_preview` takes either a batch of up to 50 append directives (`transaction`, `open`, `price`) or
   a single in-place directive (`transaction_edit` / `TransactionEditWrite` or `transaction_delete` /
   `TransactionDeleteWrite`; mixing edit/delete with other directives in one batch is refused as `invalid`). Each
   `transaction` is read as `POST /api/transactions` reads one (without an `idempotency-key` meta, which that API
   writes its `Idempotency-Key` header under); each `open` takes `date`, `account`, `commodities`, `booking_method`,
   `metas`; each `price` (`PriceWrite`) takes `date`, `currency`, positive decimal string `amount`, optional
   `quote_currency` defaulting to `operating_currency`, and `metas`. Both `transaction_edit` and `transaction_delete`
   require the target transaction's UUID `id` and 64-char lowercase hex `version` (checked against the current source
   text and tombstones), refuse plugin-synthesized and `pad`/`balance` padding transactions, and return `id` and
   `original_text` in the preview entry (plus `edit_drops_text` for edits; on edits, an existing `idempotency-key` may
   be preserved unchanged, omitted optional fields keep their original values while explicit `null` clears them, and
   `Ledger::check_transaction_with` checks the edited transaction in place).
   Zhang validates append batches in order, an `open` earlier in the batch counting for the transactions after it, with the
   checks of `POST /api/transactions/preview`: for each entry, the text as the ledger's format writes it (the one a
   commit appends, byte for byte), the file it goes to by the `directive_output_path` option, the fields refused
   (`field_errors`), what the transaction is unbalanced by, and the errors the ledger would report, such as
   `AccountDoesNotExist` or `CommodityDoesNotDefine`. For a `price`, both `currency` and `quote_currency` must differ
   and must already be defined in the ledger at that date (by a `commodity` directive or `operating_currency`), or
   preview reports `CommodityDoesNotDefine` and mints no token. An `open` of an account the ledger has an `open` for already, at any date, is
   `already_open` and written nowhere when the commodities are the same, and a field error on `commodities`
   otherwise; an `open` of an account a `close` closed is a field error on `account` (`account_closed`, naming the
   close's date): a plugin opens only accounts the ledger never opened, so it cannot change an account's
   commodities, back-date them, or reopen a closed account. When every entry is clean and there is something to
   write, the preview carries a `token`.
2. **Commit.** `write_commit` takes the same batch with the token. Zhang recomputes the plan, checks the token, and
   appends the text with one write per file, as an API write does: the `include` of a new monthly file goes into the
   main file first, then the file gets all of its entries at once. On a local directory a file is replaced
   atomically (the text goes to a temporary file next to it, renamed over it; a symbolic link stays a link and the
   file keeps its permissions), so a crash or a full disk mid-write leaves the file as it was; on an object store
   (S3, GitHub, WebDAV) each file is replaced whole, per object. A batch spanning several files is not atomic across
   them: the files are written one after the other. The call returns once the text is in the files; the ledger is
   reloaded, as after `POST /api/transactions`, and the server logs
   `plugin <name> committed <n> directives (<bytes> bytes) to <file> generation <g>`. **Commit as the very last step
   of a request**: once it returned `Ok`, the entries are recorded. If the plugin fails after it (a trap, an error,
   its timeout), its answer is lost: the route answers the failure's status with the header `zhang-plugin-committed`
   and a `committed` object naming what was recorded ([Router Plugins](/guides/router-plugins/#isolation-and-errors)),
   so a client that reads them does not send the entries again; one that does not would retry a write that already
   happened. If a file cannot be written, the `io` error names the entries and
   files that were written and those that were not, the batch is void (every token with it) and the ledger reloads:
   tell the user what was recorded, and preview only the rest again.
3. **The token is optimistic concurrency control, not consent.** It is the host's HMAC of the ledger's generation (a
   counter moved on by every commit and by every reload that loaded other content than before, a plugin's code
   included: a wasm module or a Lua script edited in place; the file watcher's reload of unchanged files keeps it),
   the plugin's name, the files and the exact text, with an expiry 10 minutes out. It lets a commit find out that the ledger or the batch changed since the preview: a batch that differs, a
   token of another generation, an expired token, a ledger that is reloading after a write, or a second commit
   before that reload is a `conflict`, and the plugin previews again. It proves nothing about who saw the preview:
   the plugin mints its own tokens (it may preview and commit in the same request), and the commit plans and
   validates the batch again whatever the token says. Asking a person before a commit is the plugin's job, and
   `allowed_writes` is the owner's; the token only keeps a commit from landing on a ledger that moved under it. The
   host keeps no state per preview.

Amounts are strings (`"4.50"`): the host refuses a JSON number anywhere in a batch as `invalid`, naming the field, so
a float can never change a balance. The host adds no text or metadata of its own; a plugin that wants to mark what it
wrote adds a tag or metadata to the batch, where the user sees it in the preview. The two-file write (a new monthly
file and its `include`) has the same guarantees as the web UI. Every file is read before any is written, so a path
that cannot take the entries (a directory where the file goes, a file that is not text) fails the commit with nothing
written. When the file's write fails after its `include` landed, the `include` is taken out of the main file again,
and the error says so: the ledger loads as before, and never holds a file no `include` names, whose entries a retry
would silently add twice. Only when taking the `include` out fails too does it stay, and the error names it.

## ABI v1 reference

This is what crosses the boundary, for plugins written without the Rust SDK. Every change is additive: a field is never removed or made required, so a plugin compiled for an older Zhang keeps working.

### Exports

Inputs and outputs are Extism plug-in input and output, as JSON.

| Export | Input | Output |
|---|---|---|
| `name` | none | the plugin's name, a JSON string: `"guard"` |
| `version` | none | its version, a JSON string: `"0.1.0"` |
| `supported_type` | none | a JSON array of `"Processor"`, `"Mapper"`, `"Router"`, `"Analyzer"` |
| `processor` | the stream: an array of directives | the new stream |
| `mapper` | one directive | an array of directives |
| `router` | the request | the response |
| `manifest` (an analyzer) | none | its [manifest](#the-manifest) |
| `analyze` (an analyzer) | the [records](#analyze) it consumes | its diagnostics and the rows of its tables |
| `capabilities` (optional) | none | `{"writes": ["transaction", "open", "price"]}`, the kinds of directives the plugin appends with `zhang_write_preview` and `zhang_write_commit`; a kind this Zhang does not know is ignored |

A directive is the serde JSON of `zhang-ast`'s `Spanned<Directive>`, of a kind ABI v1 knows: Zhang never hands a plugin a `pad` directive (see [the stage order contract](#the-stage-order-contract)). For example:

```json
{"data": {"Comment": {"content": "; a note"}}, "span": {"start": 0, "end": 8, "content": "; a note", "filename": "/ledger/main.zhang", "line": 1, "column": 1}}
```

A number, such as the `number` of an amount, is a JSON string in plain notation with all its digits and decimal places (`"0.0000001"`, `"12.50"`), never with an exponent; a plugin may send back either form.

`start` and `end` are byte offsets in the file, `line` and `column` where the directive starts, 1-based, the column counting characters; both are left out for a directive that was not read from a file. A span a plugin sends back, to `zhang_emit_error`, may leave them out too.

An export fails by returning a non-zero code with an Extism error; for a processor or mapper that aborts the load.

A posting may carry a `written` field: what the user wrote when booking changed the posting, as `{"index": 0, "units": …, "cost": …}` (`index` is the position of the written posting; the legs of a reduction booking split across lots are adjacent and share it, `units` is `null` for a posting written without an amount, `cost` is the cost spec as written). It is advisory: Zhang never reads it for balances, lots or errors, only to show journal rows and exports as written. It is absent when Zhang left the posting as written, so such a posting serializes exactly as before the field existed, and a plugin built against an older `zhang-ast` drops it, which only changes how those rows look. Pass it through unchanged; a plugin that changes the units or cost of a posting should drop its `written` field, so the row shows what the plugin wrote. The legs of a split must stay adjacent, on one account, and keep their `written` for Zhang to show and export the posting as written; legs moved apart, or two postings given the same `index`, are shown and exported as booked, so nothing is lost.

### Config

Zhang hands every plugin instance a string-to-string Extism config:

| Key | Value |
|---|---|
| a ledger option's key | the option's value |
| a meta key of the `plugin` directive | its value, the last one of a repeated key; wins over an option of the same key. `allowed_hosts` is never passed this way |
| `zhang.abi` | the ABI version, `"1"` |
| `zhang.plugin` | the directive as written, as JSON: `{"module": "…", "args": ["…"], "meta": {"key": ["value", …]}}`, with every value of every meta key (`allowed_hosts` included) |
| `zhang.seed` | the plugin's seed, a decimal `u64` |
| `zhang.allowed_hosts` | the hosts the plugin may reach, a JSON array: its `allowed_hosts` within what the server allows. `zhang.plugin` keeps what the directive asked for |
| `zhang.timeout_ms` | how long one call may run, in milliseconds: its `timeout` (or the default) within what the server allows. The flat `timeout` key keeps what the directive asked for |
| `zhang.allowed_writes` | the kinds of directives the plugin may write, a JSON array such as `["transaction"]`: its `allowed_writes` within what the server allows, so `[]` unless the server runs with `--plugins write`. Read this, not `zhang.plugin`, to tell whether a write can succeed |
| `zhang.host_version` | the host Zhang version (`zhang-core`'s crate version, e.g. `"0.3.1"`); absent on Zhang 0.3.1 and earlier |
| `zhang.supported_writes` | every write kind this host supports, a JSON array of `WriteKind` names such as `["transaction","open","price"]`; absent on Zhang 0.3.1 and earlier. A plugin reads this to hide write tools whose kind an older host does not support |
| `zhang.max_memory` | the most memory one instance of the plugin may use, in bytes, a decimal `u64`: `ZHANG_PLUGIN_MAX_MEMORY` in whole pages of 64 KiB (`268435456` by default). It counts every linear memory of the instance, Extism's included, which holds the input, the output and the host functions' answers; growing past it fails the call |

A Zhang that sets no `zhang.abi` predates ABI v1: it sets none of the `zhang.*` keys and links none of the host functions below.

### Host functions

They live in the `extism:host/user` namespace. Arguments and results are `i64` offsets of Extism memory blocks. Every function returning a value answers JSON, `{"Ok": value}` or `{"Err": {"kind": "…", "message": "…"}}`, and none of them traps.

| Function | Argument | `Ok` value | Error kinds |
|---|---|---|---|
| `zhang_emit_error` | `{"message": "…", "span": {…}?, "metas": {"k": "v"}?}` | no result | none: an unreadable payload is itself reported |
| `zhang_now` | none | `{"now": "2024-03-16T00:30:00+08:00", "today": "2024-03-16", "timezone": "Asia/Shanghai"}` | none today; handle `Err` anyway |
| `zhang_read_file` | the path, UTF-8 | `{"content": "…", "encoding": "utf8" \| "base64"}` | `denied`, `not_found`, `too_large`, `unsupported`, `invalid` |
| `zhang_list_dir` | the path, UTF-8 | `{"entries": [{"name": "…", "kind": "file" \| "dir"}]}`, sorted by name | as `zhang_read_file` |
| `zhang_query` | the BQL text | `{"columns": [{"name": "…", "type": "…"}], "rows": [[…]]}` | `query` (with `line` and `column`), `invalid_input`, `unavailable` |
| `zhang_query_params` | `{"bql": "… :from …", "params": {"from": {"type": "date", "value": "2024-01-01"}}}` | as `zhang_query` | as `zhang_query`; a parameter problem is a `query` error naming the parameter |
| `zhang_query_builtin` | `{"name": "accounts.subtree", "params": {"account": "Expenses", "date": "2026-10-13", "time": "09:30:00"}}`: a [built-in query](/reference/builtin-queries/) by name, every parameter it declares as plain JSON (`null`, a boolean, an integer, a string, a list of strings) | as `zhang_query`: the query's columns and rows | `unavailable`, `invalid_input`, `query` (an unknown name, a parameter missing, unknown or not of its type) |
| `zhang_query_schema` | none | `{"tables": [{"name", "description", "columns": [{"name", "type", "description", "provided_by"}], "provided_by"}], "columns": […], "functions": [{"name", "signature", "description", "aggregate"}], "keywords": […]}`, the `data` of `GET /api/query/schema` for the served ledger; `provided_by` is the provider of a table or column that is not the core's (`zhang:budget` for the budget tables), else `null` | `unavailable` |
| `zhang_ledger_info` | none | `{"title": "…" \| null, "operating_currency": "CNY", "timezone": "Asia/Shanghai"}` | `unavailable` |
| `zhang_convert` | `[{"amount": {"number": "1.50", "currency": "USD"}, "target": "CNY", "date": "2024-03-01", "via": "USD"?}]`, at most 10,000 a call, each number of at most 1,000 digits written out | for each, the amount in `target` as `convert(position, target, date)` converts a position held at a cost in `via`, with the ledger's prices (`{"number", "currency"}`, exact), or `null` when no price converts it | `unavailable`, `invalid_input` |
| `zhang_write_preview` | `{"directives": [{"kind": "transaction", …}, {"kind": "open", …}, {"kind": "price", …}]}` | `{"ok", "file", "generation", "entries": [{"index", "kind", "file", "text", "field_errors", "unbalanced", "errors", "already_open"?}], "token"}` | `unavailable`, `denied`, `invalid_input`, `invalid`, `conflict`, `io` |
| `zhang_write_commit` | the same, with `"token"` | `{"file", "bytes", "entries", "generation"}` | as `zhang_write_preview` |

`zhang_write_preview` and `zhang_write_commit` append directives to the ledger, see [writes](#writes): a `transaction`
entry is the body of `POST /api/transactions` with `"kind": "transaction"`; an `open` entry is `{"kind": "open", "date",
"account", "commodities"?, "booking_method"?, "metas"?}`; a `price` entry is `{"kind": "price", "date", "currency",
"amount", "quote_currency"?, "metas"?}` (`quote_currency` defaults to the ledger's `operating_currency`, and both
commodities must already be defined). Every entry's `text`, `field_errors`, `unbalanced` and
`errors` are what `POST /api/transactions/preview` answers. The error kinds: `unavailable` outside a router request or
when the plugin declared no writes, `denied` when the server does not let plugins write (`--plugins read`, its
default), the directive grants nothing, or not the kind of an entry (checked before the input is read),
`invalid_input` when the block is not the JSON of a batch, `invalid` for more than 50 directives, more than 64 KiB of
text, an entry without a known `kind`, a JSON number anywhere, a transaction with an `idempotency-key` meta, or a batch the ledger
refuses (on a commit; a preview reports those per entry), `conflict` when the token is not for this ledger generation
or batch, expired, or the ledger is reloading after a write, and `io` when the file could not be written.

`zhang_query_params` binds named parameters (`from` binds `:from`; positional `$1` parameters cannot be bound), so a plugin binds what a user typed instead of writing it into the BQL. The query is compiled against the parameters' types. Each parameter is `{"type": "…", "value": …}`, with the value as the API's built-in queries take theirs; `null`, or no `value`, is NULL for any type:

| `type` | `value` |
|---|---|
| `bool` | `true` or `false` |
| `int` | an integer |
| `decimal` | a number, or a string such as `"12.50"`, which keeps its scale |
| `str` | a string |
| `date` | a string `YYYY-MM-DD` |
| `set` | a list of strings |

A type not in this table, or a value not of that shape, is a `query` error without a position, e.g. `parameter :from must be a date string YYYY-MM-DD or null`; a parameter the query uses but the input does not bind is a `query` error at its position; a parameter the query does not use is ignored. The whole input has the same size limit as a query's text, and an input that is not this JSON is `invalid_input`.

Where they work:

- `zhang_emit_error` reports into the error list from a processor or mapper. While the plugin registers (`name`, `version`, `supported_type`) what it reports is dropped, and in a router it is only logged. A run keeps at most 1,000 errors, 1 MiB of them in all (their messages, metas and spans): past that, the errors are dropped, and one more error says how many were.
- The files and directories a processor or mapper reads are recorded so that a change to them reloads the ledger: at most 10,000 of them, 1 MiB of paths in all, per run. Past that, every path the plugin's `allowed_paths` grant is recorded instead, so that any change under one reloads it.
- `zhang_now` works everywhere. In a router it reads the clock afresh for each request, and a call while registering does not make the ledger depend on the date.
- `zhang_read_file` and `zhang_list_dir` answer `denied` outside a processor or mapper, and for any path `allowed_paths` does not grant.
- `zhang_query`, `zhang_query_params`, `zhang_query_builtin`, `zhang_query_schema`, `zhang_ledger_info`, `zhang_write_preview` and `zhang_write_commit` answer `unavailable` outside a router request, but for the query functions, `zhang_ledger_info` and `zhang_convert`, which an analyzer calls while it analyses the ledger. An analysis runs no built-in query: `zhang_query_builtin` answers a `query` error there.

`zhang_query_params`, `zhang_query_schema`, `zhang_query_builtin`, `zhang_write_preview` and `zhang_write_commit` were added after `zhang_query`. A new host function is an addition a plugin can ignore, so the ABI version stays 1: a plugin that does not import them runs unchanged, and one that does fails to load, as below, on a Zhang without them.

### Minimum Zhang version

**Importing a host function makes a plugin fail to load on a Zhang that does not have it**, with an `unknown import` error, even if the plugin never calls it. The Rust SDK imports only the host functions your plugin actually calls.

| Feature | Zhang |
|---|---|
| `processor` and `mapper` exports, flat config (options and meta), `allowed_hosts` | 0.2.0 |
| `router` exports actually served, `zhang.abi`, `zhang.plugin`, `zhang.seed`, `zhang.allowed_hosts`, `zhang.timeout_ms`, every host function above but the write functions, `allowed_paths`, `timeout`, `seed`, `features.plugins`, unknown plugin types ignored | 0.3.0 |
| `zhang_write_preview`, `zhang_write_commit`, the `capabilities` export, `allowed_writes`, `zhang.allowed_writes` | 0.3.0 |
| the `Analyzer` type (`manifest`, `analyze`), `zhang_convert`, analyzers in Lua, `zhang.max_memory` | 0.3.0 |
| `WriteKind::Price` (`allowed_writes: "price"`, `PriceWrite`) | 0.3.1 |
| `zhang.host_version`, `zhang.supported_writes` | 0.3.2 |
| `WriteKind::TransactionEdit` (`"transaction_edit"`), `WriteKind::TransactionDelete` (`"transaction_delete"`), `journals.transaction` builtin, `#transactions.version` / `#entries.version` | 0.3.3 |
