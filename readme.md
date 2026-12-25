<div align="center">
  <img width="256" height="256" src="/docs/src/assets/logo.png" />
  <h1>账 Zhang</h1>
  <p>A self-hosted, plain text double-entry accounting tool that speaks beancount.</p>
</div>

![Build](https://img.shields.io/github/actions/workflow/status/zhang-accounting/zhang/build-latest.yml)
![Release](https://img.shields.io/github/v/release/zhang-accounting/zhang)
![Docker Pulls](https://img.shields.io/docker/pulls/kilerd/zhang)
![License](https://img.shields.io/github/license/zhang-accounting/zhang)

[Online Demo](https://zhang-demo.onrender.com/) · [Online Playground](https://zhang-cloud.kilerd.me/playground) · [Documentation](https://zhang-accounting.kilerd.me/) · [Discord](https://discord.gg/EGjwhnV267)

Zhang keeps your books in plain text files that you own, and serves a web UI on top of them: a dashboard,
journals, accounts, commodities, budgets, documents, reports, a query page and an in-browser Wasm editor. Edit the
files in your browser or local editor (with `zhang lsp` and a VS Code extension), record transactions in the web UI,
or connect an AI assistant over the built-in MCP server: Zhang writes new entries back to your files and reloads when
local files change.

![Zhang Accounting Web UI](assets/screenshot.png)

## Quick Start

### Online demo

Open the [online demo](https://zhang-demo.onrender.com/) to explore Zhang without installing anything. Its
fictional, read-only ledger includes multi-currency transactions, investments with cost lots, budgets, saved
queries and sample receipts. Browse the web UI, run queries and export CSV; changes to the shared ledger and
attachment uploads cannot be saved.

### Docker

```shell
docker run --name zhang -v "/your/data/path:/data" -p "8000:8000" kilerd/zhang:latest
```

Open <http://localhost:8000>. Zhang reads `main.zhang` from the data directory; pass `--endpoint` to use another
main file.

### Binary

Download a prebuilt binary for Linux or macOS (community-supported Windows and FreeBSD builds are also published) from
the [releases page](https://github.com/zhang-accounting/zhang/releases), then run:

```shell
zhang serve /your/data/path
```

`zhang serve --help` lists the options: `--endpoint`, `--port`, `--addr`, `--source`, `--auth`, `--passkey`,
`--plugins` and `--no-report`. Other subcommands include `zhang lsp` (Language Server Protocol), `zhang plugin`
(SHA-256 pinned remote plugins) and `zhang update`.

### Already using beancount?

Point Zhang at your beancount main file. No conversion is needed: files ending in `.bean`, `.beancount` or `.bc`
are read as beancount.

```shell
docker run --name zhang -v "/path/to/your/beancount:/data" -p "8000:8000" kilerd/zhang:latest --endpoint main.bean
```

See [Launching with Beancount Data](https://zhang-accounting.kilerd.me/getting-started/from-beancount/).

## Features

- **Plain text you own**: directives are independent, so a ledger can be split across files in any order.
  `include` accepts wildcards, such as `include "data/*/*.zhang"`.
- **Beancount compatible**: reads beancount ledgers directly, including `pad` and `balance`, `pushtag`/`poptag`,
  `pushmeta`/`popmeta`, costs and total costs, lot labels and posting metadata.
- **Lots and cost basis**: FIFO, LIFO and STRICT booking, interpolated amounts and exact decimal arithmetic.
  Balance assertions are exact unless you give a tolerance.
- **Query language**: a [BQL-compatible query language](https://zhang-accounting.kilerd.me/reference/query-language/)
  (`SELECT`, `BALANCES`, `JOURNAL`) in the web UI and over the API.
- **Budgets and documents**: [zero-based budgets](https://zhang-accounting.kilerd.me/reference/directives/budget/) in the
  spirit of YNAB, and receipts or statements attached to transactions and accounts.
- **In-browser editor, LSP & VS Code**: edit `.zhang` and beancount files in the browser with a WebAssembly syntax
  and language engine (highlighting, lossless formatting, diagnostics, completion, hover, folding, outline and
  go-to-definition), or use `zhang lsp` and the
  [VS Code extension](https://zhang-accounting.kilerd.me/guides/lsp-and-editors/) locally.
- **Built-in MCP server**: connect MCP-compatible AI assistants through the bundled
  [`zhang-mcp` plugin](https://zhang-accounting.kilerd.me/guides/mcp/) to inspect balances, spending, journals, BQL
  queries and errors, plus opt-in writes, with transactions previewed before they are recorded or edited.
- **Plugins**: opt-in [Lua](https://zhang-accounting.kilerd.me/guides/lua-plugins/) scripts and WebAssembly modules
  that transform or validate the ledger, or serve their own pages and APIs. Each plugin gets only the capabilities you
  grant (network hosts, file paths, writes, a time limit); manage SHA-256 pinned remote plugins with `zhang plugin`,
  or build custom modules with the Rust SDK. See
  [Plugins](https://zhang-accounting.kilerd.me/guides/plugins/) and
  [Writing Plugins](https://zhang-accounting.kilerd.me/developers/writing-plugins/).
- **Your data, anywhere**: local disk, [S3](https://zhang-accounting.kilerd.me/deployment/data-sources/s3/) (including
  Cloudflare R2), [WebDAV](https://zhang-accounting.kilerd.me/deployment/data-sources/webdav/) or a
  [GitHub repository](https://zhang-accounting.kilerd.me/deployment/data-sources/github/) as the data source.
- **Sign-in**: an optional login page with a password and
  [passkeys](https://zhang-accounting.kilerd.me/deployment/authentication/) (Face ID, Touch ID, Windows Hello,
  security keys).

## Documentation

- [Installation](https://zhang-accounting.kilerd.me/getting-started/installation/),
  [Web UI tour](https://zhang-accounting.kilerd.me/guides/web-ui/) and
  [upgrading](https://zhang-accounting.kilerd.me/deployment/upgrading/)
- [Authentication](https://zhang-accounting.kilerd.me/deployment/authentication/)
- [Directives](https://zhang-accounting.kilerd.me/reference/directives/options/): options, accounts, commodities, budgets,
  queries and transactions
- [Query language](https://zhang-accounting.kilerd.me/reference/query-language/),
  [built-in queries](https://zhang-accounting.kilerd.me/reference/builtin-queries/) and
  [error codes](https://zhang-accounting.kilerd.me/reference/error-codes/)
- [LSP and editors](https://zhang-accounting.kilerd.me/guides/lsp-and-editors/) and
  [MCP server](https://zhang-accounting.kilerd.me/guides/mcp/)
- [Plugins](https://zhang-accounting.kilerd.me/guides/plugins/),
  [Lua plugins](https://zhang-accounting.kilerd.me/guides/lua-plugins/),
  [router plugins](https://zhang-accounting.kilerd.me/guides/router-plugins/) and
  [writing plugins](https://zhang-accounting.kilerd.me/developers/writing-plugins/)

## Community and Support

Join the [Discord server](https://discord.gg/EGjwhnV267) for discussions, support and news, or open an
[issue](https://github.com/zhang-accounting/zhang/issues). iOS users can try the latest features through
[TestFlight](https://testflight.apple.com/join/3pm50he2).

[![Discord Banner 2](https://discord.com/api/guilds/1217736070045896704/widget.png?style=banner2)](https://discord.gg/EGjwhnV267)

## Star History

[![Star History Chart](https://api.star-history.com/svg?repos=zhang-accounting/zhang&type=Date)](https://star-history.com/#zhang-accounting/zhang&Date)

## Sponsors

[![Powered by DartNode](https://dartnode.com/branding/DN-Open-Source-sm.png)](https://dartnode.com "Powered by DartNode - Free VPS for Open Source")
