---
title: Project Structure
description: The crates and folders of the Zhang repository, how a ledger flows through them, and how to build, run and test Zhang locally.
sidebar:
  order: 2
---

Zhang is a Rust workspace, a React web UI and this documentation site, all in the [zhang-accounting/zhang](https://github.com/zhang-accounting/zhang) repository. This page is a map for contributors.

## Repository layout

| Path | Crate | What it does |
| --- | --- | --- |
| `zhang-syntax/` | `zhang-syntax` | Zero-IO lexical grammar, semantic syntax highlighting tokens, lossless block-offset formatter, and line-level syntax diagnostics shared by Zhang and beancount. |
| `zhang-lsp/` | `zhang-lsp` | Zero-IO language features for editors on top of `zhang-syntax`: completion, hover, go to definition, folding, and outline, from a snapshot of the ledger's symbols (`GET /api/editor/context`). |
| `zhang-ast/` | `zhang-ast` | The directive types shared by every crate (`Directive`, `Transaction`, `Posting`, `Account`, amounts, dates), and `ErrorKind`, the kinds of ledger errors. |
| `zhang-shared/` | `zhang-shared` | Portable logic shared by native and WASM crates: exact decimal arithmetic (`decimal`), price valuation (`prices`), and plugin ABI wire types (`plugin_abi`) shared between the host and plugin SDK. |
| `zhang-core/` | `zhang-core` | Loading a ledger: the Zhang text parser and exporter (`src/data_type/text/`), the `DataSource` trait, options, the processing pipeline (`src/pipeline/`), booking, what a load decides about each directive (`src/outcome.rs`), and the WASM plugin runtime (`src/plugin/`, feature `plugin_runtime`, built on [Extism](https://extism.org/)). |
| `extensions/beancount/` | `beancount` | The beancount parser and exporter, used for main files ending in `.bean`, `.beancount` or `.bc`. |
| `zhang-query/` | `zhang-query` | The BQL-compatible query engine, which evaluates queries over the ledger loaded in memory. |
| `zhang-server/` | `zhang-server` | The HTTP API (axum and gotcha, which also generates the OpenAPI description), authentication (`src/auth/`), file watching and reloads (`src/watch.rs`), and the web UI, embedded from `frontend/dist` with the `frontend` feature. |
| `zhang-cli/` | `zhang` | The `zhang` binary (`src/main.rs`), including `zhang serve`, `zhang update`, `zhang plugin`, the stdio Language Server Protocol subcommand `zhang lsp` (`src/lsp.rs`, `src/lsp/`), and the data source for the local file system, S3, WebDAV and GitHub, built on [Apache OpenDAL](https://opendal.apache.org/) (`src/opendal.rs`). |
| `zhang-plugin-sdk/` | `zhang-plugin-sdk` | The Rust SDK for WASM plugins, with five example plugins (`balances`, `budget`, `guard`, `lots`, `summary`) in `examples/`. See [Writing Plugins](/developers/writing-plugins/). |
| `zhang-testkit/` | `zhang-testkit` | Shared integration-test support (`tests/` only): fixture ledgers, ledger builders, golden-file comparisons, and shared Zhang/Beancount dialect test scenarios. |
| `plugins/` | | Official bundled Lua plugins: `plugins/budget/budget.lua` (`zhang:budget`) and `plugins/mcp/` (`zhang:mcp` MCP server, changelog, and README). |
| `tools/lua-runtime/` | | Reproducible build scripts (`prepare.py`, `build.py`), pinned toolchain (`PINS.toml`), and vendored Lua 5.4.8 C sources that produce the embedded `lua-runtime.wasm`. |
| `vendor/extism/` | `extism` | Vendored Extism 1.41.0 runtime patched via `[patch.crates-io]` for linear-memory/table limits, instantiation timeouts, and Zhang's shared Wasmtime code cache. |
| `bindings/editor-wasm/` | `zhang-editor-wasm` | Lightweight WebAssembly binding for the web UI raw editor (highlighting, lossless formatting, syntax diagnostics, and the language features of `zhang-lsp`), built with `wasm-pack --target web`. |
| `bindings/wasm/` | `zhang-wasm` | The parsers compiled to WebAssembly with wasm-pack, for the online playground. |
| `editors/vscode/` | | Thin Visual Studio Code extension for `.zhang` and Beancount ledgers powered by `zhang lsp`, with semantic token scopes, a lightweight TextMate fallback grammar, unit tests, and offline `.vsix` packaging. See [LSP and Editors](/guides/lsp-and-editors/). |
| `frontend/` | | The web UI: React, TypeScript, Vite and Tailwind CSS. |
| `docs/` | | This site, built with Astro and Starlight. See `docs/README.md`. |
| `scripts/` | | Helper build scripts, including `scripts/build-editor-wasm.sh`. |
| `deploy/render/` | | Build and start scripts (`build.sh`, `start.sh`) paired with the root `render.yaml` Blueprint for the online demo. |
| `integration-tests/` | | End-to-end test cases: one folder per case, with a ledger and the API responses it must produce. |
| `examples/` | | An example ledger, `examples/main.zhang`. |
| `assets/` | | Static repository assets (such as `screenshot.png` and `TestFlight_Light.svg`). |

## How a ledger flows through the code

1. **Read.** `zhang serve` builds the data source for the chosen backend (`zhang-cli/src/opendal.rs`) and calls `Ledger::load_with_options` (`zhang-core/src/ledger.rs`) on a blocking thread, with the server's options (`zhang_server::analysis::load_options`). The data source reads the main file, parses it with the Zhang parser or the beancount parser, and follows the `include` directives, wildcards included. The result is a list of directives (`zhang-ast`) with the file and position each one comes from.
2. **Options and plugins.** The options are applied first. Then the modules of the `plugin` directives are fetched and registered (`zhang-core/src/plugin/`).
3. **Pipeline.** The directives are sorted by date and go through the stages of `zhang-core/src/pipeline/`, in order: the WASM plugins (processors and mappers) in the order they are declared, then the built-in stages `ActiveAccounts`, `Pad` and `BalanceCheck`. Every stage sees the whole stream, may change it, and may report errors.
4. **Fold.** The ledger folds the result once (`Ledger::fold` in `zhang-core/src/ledger.rs`, with the checks in `zhang-core/src/process/`). It records what the directives do not say themselves (`zhang-core/src/outcome.rs`): the id of each transaction and balance assertion, the order zhang processes the directives in, what each balance assertion found, and where each document is. Postings are booked against lots by the booker (`zhang-core/src/booking/`), and every problem becomes an error with an `ErrorKind`.
5. **Query and serve.** `zhang-query` runs queries over the loaded ledger. `zhang-server` exposes the ledger as the HTTP API under `/api/` (handlers in `zhang-server/src/routes/`), with its OpenAPI description at `/openapi.json`, routes requests to router plugins, and reloads the ledger when its files change.
6. **Web UI.** The React app in `frontend/` calls the API through a typed client generated from the OpenAPI description (`frontend/src/api/schemas.ts`), and listens to `/api/sse` to refresh after a reload.

Writes go the other way: a route builds a directive, the data type exports it as text (Zhang or beancount syntax), and the data source appends it to the file that the `directive_output_path` option names, then the ledger reloads.

**Loading with `zhang-core` alone.** Budgets are computed by the bundled script `zhang:budget` (`plugins/budget/budget.lua`), an analyzer: it needs the plugin runtime (the `plugin_runtime` feature) and a host for its analysis (`zhang_core::analysis::AnalysisHost`), which the query engine provides. A program that loads ledgers with `zhang-core` without them, through `Ledger::load` or `Ledger::process`, gets no budget: a ledger that uses budgets has one [`ExtensionUnavailable`](/reference/error-codes/#extensionunavailable) error, with the `reason` `this zhang does not run the bundled zhang:budget script` (`this build has no plugin runtime` without the feature, as in the playground), and its budget tables answer that they are unavailable. To interpret budgets, load with `Ledger::load_with_options` and the options `zhang serve` uses, `zhang_server::analysis::load_options(policy)`, or with your own `LoadOptions` holding `zhang_core::analysis::DefaultPlugin::budget()` in `default_plugins` and an `AnalysisHost` in `analysis`. Zhang has no other implementation of budgets: RFC #698 P5 deleted the native budget code, and the core keeps the budget directives as syntax only.

## Building and running locally

You need a stable Rust toolchain, the `wasm32-unknown-unknown` target (`rustup target add wasm32-unknown-unknown`), [wasm-pack](https://drager.github.io/wasm-pack/) (0.13.1 in CI), and Node.js 22.22 or newer with [pnpm](https://pnpm.io/) 9. The plugin SDK tests also use `wasm32-unknown-unknown`; without it they are skipped locally.

Before running `pnpm dev` or `pnpm build` in `frontend/`, build the editor WebAssembly package once (and rerun it after changing `zhang-syntax`, `zhang-lsp`, or `bindings/editor-wasm`):

```shell
./scripts/build-editor-wasm.sh
```

The `frontend` feature of `zhang-server` embeds `frontend/dist`, which must exist when the feature is on. Like CI, create an empty folder if you have not built the web UI:

```shell
mkdir -p frontend/dist
```

To work on the server, run it on the example ledger. Without the `frontend` feature it serves the API only:

```shell
cargo run -p zhang -- serve examples --no-report
```

To work on the web UI, start the server as above on port 8000, then the Vite dev server, which proxies `/api` to `http://localhost:8000` (set `VITE_API_ENDPOINT` to use another address):

```shell
cd frontend
pnpm install
pnpm dev
```

and open `http://localhost:3000`.

To build a release binary with the web UI embedded, as the release workflow does:

```shell
./scripts/build-editor-wasm.sh
cd frontend && pnpm install && pnpm build && cd ..
cargo build --release --bin zhang --features frontend
```

## Tests and checks

CI (`.github/workflows/build-latest.yml`) runs these on every pull request:

| Check | Command |
| --- | --- |
| Rust tests | `cargo nextest run` in three groups (`zhang-query`, `zhang-server`, the rest), `cargo test --doc`, and `cargo test -p zhang-core` (without the plugin runtime) |
| Formatting | `cargo +nightly fmt --all -- --check` |
| Lints | `cargo clippy --all-features --all-targets -- -D warnings -D clippy::dbg_macro -A clippy::empty_docs`, the same for `--target wasm32-unknown-unknown` across `zhang-plugin-sdk` and all five example plugins (`guard`, `summary`, `lots`, `balances`, `budget`), and `--target wasm32-unknown-unknown -p zhang-syntax -p zhang-editor-wasm` in the `editor-wasm` job |
| WebAssembly bindings | `wasm-pack build`, `wasm-pack test --node`, and `wasm-pack pack` in `bindings/wasm`; `./scripts/build-editor-wasm.sh`, size-budget check, and `wasm-pack test --node` in `bindings/editor-wasm` |
| Lua runtime | Verifies `zhang-core/src/plugin/lua/lua-runtime.wasm.sha256` and rebuilds `lua-runtime.wasm` from `tools/lua-runtime/` to confirm byte-for-byte reproducibility |
| Web UI | `pnpm run prettier:check`, `pnpm lint`, `pnpm test`, and `pnpm build` in `frontend`, plus `zhang-server --features frontend` `.wasm` MIME/embed tests |
| Documentation | `pnpm install` and `pnpm build` (`astro check && astro build`) in `docs` |
| VS Code extension | `pnpm install --frozen-lockfile`, `pnpm run typecheck`, `pnpm run build`, `pnpm test`, and offline `vsce package` verification in `editors/vscode` |
| Spelling | [typos](https://github.com/crate-ci/typos), configured in `_typos.toml` |

The Rust tests include the end-to-end cases of `integration-tests/`. Each folder holds a `main.zhang` or `main.bean` and a `validations.json`: a list of API URIs, each with JSONPath expressions and the values they must return. The web UI has unit tests too: `pnpm test` in `frontend`. How the tests are layered, where a new one goes and the conventions they follow are on the [Testing](/developers/testing/) page.

The `docs` job runs `astro check && astro build` on every pull request so type errors and page build failures fail CI before merge (it does not run an internal link checker); Cloudflare Pages deployment runs only on pushes to `main` and `develop`. See `docs/README.md` to preview locally.

## Where to start

- **Syntax**: the Zhang parser and exporter in `zhang-core/src/data_type/text/`, the beancount ones in `extensions/beancount/`.
- **A new check or error**: a variant of `ErrorKind` in `zhang-ast/src/error.rs`, reported from a pipeline stage or a `process` handler in `zhang-core`. Add its message to `ERROR` in `frontend/public/locales/*/translation.json` and a section to [Error Codes](/reference/error-codes/).
- **An API endpoint**: a handler in `zhang-server/src/routes/`, registered in `zhang-server/src/lib.rs`. Then regenerate the typed client with `pnpm api` in `frontend`, which reads `http://localhost:8000/openapi.json` from a running server. Answer an error with a `ServerError` (`zhang-server/src/error.rs`): every API error has one JSON body, `{"message": "..."}`, which the web UI shows, the rejections of the extractors included.
- **The query language**: `zhang-query`, and the [query language reference](/reference/query-language/).
- **A page of the web UI**: `frontend/src/pages/`, the routes in `frontend/src/router.tsx`, the navigation in `frontend/src/layout/nav-links.ts`, and the texts in `frontend/public/locales/en/` and `frontend/public/locales/zh/`.
- **A plugin**: [Writing Plugins](/developers/writing-plugins/) and the examples in `zhang-plugin-sdk/examples/`.
- **A bug in how a ledger is read**: add a case to `integration-tests/` that reproduces it.
