# zhang-mcp

An [MCP](https://modelcontextprotocol.io/) server for a zhang ledger, as one Lua script: `mcp.lua`. It gives an AI
assistant read tools over the queries the app runs (including `get_transaction` for lossless editable details) and,
when you grant write capabilities, tools to append transactions, account opens and commodity prices, and optionally
edit or delete existing transactions in place.
It runs inside zhang's Lua plugin runtime: nothing to build, nothing to install.

## Install

zhang bundles this script: a ledger declares it by the name `zhang:mcp`, with no file to copy, wherever the ledger is
stored (a local directory, S3 or R2, WebDAV, GitHub).

```zhang
option "features.plugin" "true"

plugin "zhang:mcp"
  timeout: "20s"
```

Reload. The endpoint is `POST /api/plugins/zhang-mcp/mcp`, behind zhang's own sign-in.

To let the assistant record entries, run zhang with `zhang serve --plugins write` (or `ZHANG_PLUGINS=write`; the
default, `read`, lets no plugin write), grant the writes and reload:

```zhang
plugin "zhang:mcp"
  timeout: "20s"
  allowed_writes: "transaction"
  allowed_writes: "open"
  allowed_writes: "price"
  ; Optional, granted independently:
  ; allowed_writes: "transaction_edit"
  ; allowed_writes: "transaction_delete"
```

The bundled copy is this file as it was when your zhang was built (`include_bytes!` in
`zhang-core/src/plugin/bundled.rs`), so updating zhang updates it, and it is granted only what its directive grants.

## Standalone Releases & Upgrading

`zhang-mcp` is versioned and released independently from Zhang core using `mcp-v<version>` tags (see
[`CHANGELOG.md`](./CHANGELOG.md)). Standalone `zhang-mcp-<version>.lua` scripts and `SHA256SUMS` are distributed
exclusively through `mcp-v<version>` GitHub Releases (without changing Zhang core's `latest` release), while Zhang core
`v*` releases continue to bundle `plugins/mcp/mcp.lua` inside the binary as `plugin "zhang:mcp"`.

To upgrade `zhang-mcp` independently (without rebuilding or restarting Zhang) or to customise the script:

1. Download `zhang-mcp-<version>.lua` and `SHA256SUMS` from a `mcp-v<version>` release and verify integrity:

   ```shell
   sha256sum -c SHA256SUMS          # Linux
   shasum -a 256 -c SHA256SUMS      # macOS
   ```

2. Place the verified file in your ledger as `plugins/mcp.lua` and switch your directive from `plugin "zhang:mcp"` to
   `plugin "plugins/mcp.lua"`, keeping all existing metadata lines. The HTTP endpoint stays
   `POST /api/plugins/zhang-mcp/mcp` (do not declare both side by side: they share the router name `zhang-mcp`).

3. Reloading and rolling back:
   - **Local disk (`fs`)**: atomically replace `plugins/mcp.lua` (e.g. `mv` within the same directory); `zhang serve`
     detects the change and hot-reloads the script automatically without recompiling WebAssembly.
   - **Remote storage (`s3`/R2, WebDAV, GitHub)**: upload `plugins/mcp.lua` and call `POST /api/reload`, or save it
     through `PUT /api/files/...` (which reloads synchronously).
   - **Verify & roll back**: check `GET /api/plugins/zhang-mcp` for `version`, `minHostVersion`, `apiVersion` (and
     `hostVersion` when reported by the host) and confirm there are no new plugin errors on the Overview page or via
     `POST /api/query/builtins/journals.errors` with body `{"params":{"size":100,"offset":0}}`. To roll back, restore
     the previous `plugins/mcp.lua` or switch the directive back to `plugin "zhang:mcp"`.

### Compatibility Boundary

- **`.lua`-only upgrade**: new or updated read tools, BQL queries, argument validation, output shaping, tool
  descriptions/instructions, MCP protocol revisions, and new write tools reusing existing write kinds (`transaction`,
  `open`, `price`, `transaction_edit`, `transaction_delete`).
- **Requires upgrading Zhang core**: new `WriteKind` directive types, new built-in queries or BQL functions, new
  `zhang.*` host functions, or HTTP header forwarding changes.

The guide, with the client setup, every tool and the write flow: https://zhang-accounting.kilerd.me/guides/mcp/
(the docs source is `docs/src/content/docs/guides/mcp.md`). The design, the specification rules and the deviations:
[`DESIGN.md`](./DESIGN.md). The end-to-end tests: `zhang-server/tests/mcp_plugin.rs`, which drives this file straight
from the repository.
