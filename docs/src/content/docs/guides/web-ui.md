---
title: Web UI Tour
description: Walk through every page in Zhang's web interface — Overview, Journals, Report, Balance Sheet, Budgets, Commodities, Documents, Raw Editing, Query, Tools, and Settings.
sidebar:
  order: 0
---

Zhang serves a full-featured web interface directly from your plain text ledger files. Every chart, table, and balance is computed from your files on disk (or remote storage), and edits made in the browser are written back to your ledger files and reloaded live over Server-Sent Events (SSE).

This tour walks through the navigation shell and all 11 sections of the web UI. Where a feature has its own in-depth guide, you will find a link to it at the end of the section.

## Navigation and layout

The interface adapts automatically between desktop and mobile viewports:

- **Desktop sidebar**: displays your ledger's title, Zhang version, live connection status (`Connected`, `Server offline`, or `No network`), a **Reload ledger** button, and the **+ New transaction** button. Below that are five primary pages (**Overview**, **Journals**, **Report**, **Balance sheet**, **Budget**), a collapsible **More** group (**Commodities**, **Documents**, **Raw Editing**, **Query** — opens automatically when one of its routes is active), a searchable **Accounts** quick tree (All accounts, Assets, and Liabilities with current balances), and a footer containing **Tools**, **Settings**, quick theme and language switches, a sign-out button (when authentication is enabled), and a collapse toggle (<kbd>Cmd</kbd>/<kbd>Ctrl</kbd>+<kbd>B</kbd>).
- **Mobile navigation**: uses a compact top bar (ledger title or back link on detail pages, plus a `+` button for new transactions) and a fixed bottom tab bar with **Overview**, **Journals**, **Accounts**, **Report**, and a **More** sheet containing the remaining seven pages alongside theme, language, reload, and sign-out controls.
- **Live reloads and failure banner**: edits saved in the web UI reload the ledger and refresh open views automatically over SSE. Automatic watching for external file edits applies only to [local file system ledgers](/deployment/data-sources/local/#when-zhang-reloads); ledgers stored on S3, WebDAV, or GitHub do not reload automatically after external changes and require clicking **Reload ledger** (or restarting the server). If a syntax error prevents a reload, Zhang keeps serving the last valid version and displays a top banner with the reason and a direct link to **Raw Editing**.

:::tip
Look for the magnifying-glass **Open query** button on cards and page headers across Overview, Journals, Report, Budgets, Commodities, and Documents. Clicking it opens the exact BQL query behind that view in the **Query** page so you can inspect, tweak, or export the underlying data as CSV.
:::

## Overview (`/`)

**Overview** is your landing dashboard for the trailing 30 days. If your ledger has no entries in the last 30 days, Zhang automatically anchors the 30-day window to the date of the latest entry and notes the range in the header.

![Zhang Overview dashboard in light theme](../../../assets/screenshots/overview-light.png)

- **Key figures**: four summary cards at the top show **Asset Balance** (net total of assets and liabilities), **Liability** (outstanding balance), **Income**, and **Expenses** (with transaction count) for the 30-day period. Each card includes an **Open query** shortcut.
- **Net worth & cash flow charts**: the **Net worth** line chart plots your daily combined asset and liability balance, and the **Income & expenses** chart plots daily income above the zero line and expenses below. Use **Open report** in the header to explore custom periods.
- **This month's budgets**: shows up to five open budgets for the active month ordered by spending activity, each with `activity / assigned`, a progress bar (highlighted in red when overspent), usage percentage, and amount left or over. Click **View all** to jump to **Budget**.
- **Recent activity & ledger health**: lists your four most recent entries (click any row to preview or edit) with a **View all** link to **Journals**. The footer reports ledger health — either *Ledger is healthy, no errors* or a clickable error count (also badged beside **Overview** in the navigation) that opens the error list with file/line locations and **Open in Raw Editing** deep-links.

Both light and dark themes follow every chart, card, and editor palette across the app:

![Zhang Overview dashboard in dark theme](../../../assets/screenshots/overview-dark.png)

## Journals (`/journals`)

**Journals** lists every transaction, balance check (`Check`), and balance pad (`Pad`) in reverse chronological order, grouped by day.

![Zhang Journals page showing transactions grouped by day](../../../assets/screenshots/journals-light.png)

- **Search and filtering**: type in the search box to filter by payee, narration, or account. Click any `#tag` or `^link` pill on an entry to add it as an active filter chip; combine multiple filters or clear them in one click.
- **Row details**: each entry shows its direction flow (`from → to`), tags, links, flags (`!` for flagged entries), unbalanced or failed-check badges, and attachment indicators.
- **Preview and edit**: click any entry to open its detail modal (postings, running balances after each posting, metadata, tags, links, attached documents, or balance-check diagnostics) or edit a transaction directly and write changes back to its ledger file.

See [Recording Transactions](/guides/recording-transactions/) for details on recording and editing entries, tags, links, and metadata.

## Report (`/report`)

**Report** analyzes income, expenses, and net worth over any time period you choose, valued in your ledger's `operating_currency`.

![Zhang Report page with net worth, cash flow, and account breakdowns](../../../assets/screenshots/report-light.png)

- **Date range picker**: defaults to the current month; only when the latest entry is more than 30 days old does it switch to that entry's month and add a **Latest activity** preset. Pick a preset (**This month**, **Last month**, **Last 3 months**, **Last 12 months**, **This year**, **Last year**, or **Latest activity** when shown) or select any custom start and end date.
- **Summary metrics**: displays **Asset Balance** at the end of the period, period **Income**, period **Expenses**, and **Transactions** count with the **Net** cash flow (`income − expenses`).
- **Adaptive charts**: **Net worth** and **Income & expenses** charts automatically switch between **Daily**, **Weekly**, and **Monthly** intervals depending on the length of the chosen date range.
- **Account breakdowns and rankings**: horizontal bar charts break down **Expenses by account** and **Income by account** from largest to smallest with amounts and percentage shares, followed by **Top 10 expenses** and **Top 10 incomes** tables.

Every card on **Report** links directly to its underlying query in `/explore`; see [Built-in Queries](/reference/builtin-queries/) for the full catalog.

## Balance sheet / Accounts (`/accounts`)

Labelled **Balance sheet** in the desktop sidebar and **Accounts** on mobile, this page organizes every account into a hierarchical tree across the five standard types: **Assets**, **Liabilities**, **Equity**, **Income**, and **Expenses**.

![Zhang Accounts and Balance sheet tree view](../../../assets/screenshots/accounts-light.png)

- **Rolled-up balances**: parent groups and account types roll up balances across all sub-accounts. When an account or group holds multiple commodities, Zhang displays the converted total prefixed with `≈` in your operating currency alongside the individual commodity amounts.
- **Search and tree controls**: filter by account name or `alias`, toggle **Hide closed accounts**, expand or collapse the entire tree with **Expand all** / **Collapse all**, or manually refresh.
- **Account detail view (`/accounts/:accountName`)**: click any account to inspect its alias, `Open`/`Closed` status, combined balance (own balance plus sub-accounts), and four tabs:
  - **Journals**: paginated postings affecting the account and its sub-accounts.
  - **Documents**: receipts and statements attached to the account, with drag-and-drop upload.
  - **Balance history**: chart of the account's balance after each posting day.
  - **Balance check**: assert the current balance for each commodity or pad the difference from another account.

See [Balances and Padding](/guides/balances/) for workflows around assertions and padding.

## Budget (`/budgets`)

**Budget** provides monthly zero-based envelope budgeting powered by the bundled `zhang:budget` plugin.

![Zhang Budget page showing monthly envelopes and progress](../../../assets/screenshots/budgets-light.png)

- **Month navigation**: use the month switcher arrows (or **This month**) to move between months. The selected month is preserved in the URL (`?year=...&month=...`).
- **Monthly totals**: top summary cards aggregate **Assigned**, **Activity**, **Available**, and overall **Used** percentage across all open budgets for that month, even when **Hide budgets with nothing assigned** is switched on. When open budgets span multiple commodities, **Assigned**, **Activity**, and **Available** list each commodity separately while **Used** is calculated from the first commodity.
- **Categorized envelopes**: budgets are grouped by their `category` metadata (budgets without one appear under **Uncategorized**), with per-category totals and individual progress cards.
- **Budget detail view (`/budgets/:budgetName`)**: open any budget card to see its linked expense accounts and every event for the month — assigned amounts (`budget-add`), transfers (`budget-transfer`), and contributing postings.

See [Budgets](/guides/budgets/) for setup instructions, rollover rules, and multi-currency conversion behavior.

## Commodities (`/commodities`)

**Commodities** tracks every currency, fund, stock, or other unit declared in your ledger with its latest valuation and total holdings.

![Zhang Commodities page showing currencies and investments](../../../assets/screenshots/commodities-light.png)

- **Grouped overview**: commodities are organized by their `group` metadata (or a default group when omitted). Your `operating_currency` carries an **Operating** badge, and every row shows the commodity's symbol (`prefix`/`suffix`), **Latest price**, **Price date**, and total **Holdings**.
- **Commodity detail view (`/commodities/:commodityName`)**: click any commodity to view:
  - **Key figures**: total holdings, latest price with quote date, number of open lots, and configured `precision` / `rounding`.
  - **Price history chart**: plots historical `price` directives over time. If a commodity is quoted in more than one currency, Zhang renders a separate chart per quote currency on its own vertical scale so smaller quotes are never flattened.
  - **Lots and Prices tabs**: **Lots** lists every account holding the commodity with acquisition date, unit cost, price, and quantity (clicking a row jumps to that account); **Prices** lists every recorded price directive newest-first.

See [Lots and Cost Basis](/guides/lots-and-cost-basis/) and the [`commodity` directive reference](/reference/directives/commodity/) for details.

## Documents (`/documents`)

**Documents** gathers all receipts, bank statements, and attachments associated with accounts or transactions across your ledger.

- **Grid and list layouts**: switch between a month-grouped thumbnail **Grid** and a **List** table showing file name, linked account and transaction badges, file type, date, and an external open button. Your layout preference is saved locally.
- **Inline preview**: image attachments open in a full-screen lightbox; PDFs and other document formats open in a new browser tab.
- **Upload**: click **Upload** to attach one or more files directly to an account via drag-and-drop or file picker. Zhang stores the file alongside your ledger and writes the corresponding `document` directive automatically.

See [Documents](/guides/documents/) for file storage paths and ledger directives.

## Raw Editing (`/edit`)

**Raw Editing** is Zhang's built-in browser source editor powered by a lazily loaded WebAssembly syntax and language engine (`zhang-editor-wasm`).

![Zhang Web Editor showing syntax highlighting, document outline, and format bar](../../../assets/screenshots/web-editor-light.png)

- **File tree and deep links**: browse every file in your ledger from the left sidebar (or mobile file switcher), or jump straight to a file and line via `/edit?file=<path>&line=<n>` (used automatically by error links and cross-file definitions).
- **IDE capabilities in the browser**: provides 16-kind semantic syntax highlighting, lossless CJK-aware formatting (<kbd>Shift</kbd>+<kbd>Alt</kbd>+<kbd>F</kbd>) and optional **Format on save**, merged real-time syntax and server ledger diagnostics, context-aware completion, hover cards, code folding, searchable **Outline** (<kbd>Cmd</kbd>/<kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>O</kbd>), and go-to-definition (<kbd>F12</kbd>).
- **Conflict-safe saving**: every save verifies the file's SHA-256 fingerprint so concurrent edits from transaction forms, uploads, or disk are never silently overwritten.

See [Web Editor](/guides/web-editor/) for the full feature guide and keyboard shortcuts.

## Query (`/explore`)

**Query** lets you ask ad-hoc questions against your ledger using Zhang's BQL-compatible query language.

![Zhang Query page running a BQL query with chart output](../../../assets/screenshots/query-light.png)

- **Query editor & shortcuts**: write `SELECT`, `BALANCES`, or `JOURNAL` queries with syntax highlighting and run them with **Run** or <kbd>Cmd</kbd>/<kbd>Ctrl</kbd>+<kbd>Enter</kbd>. Query errors include a position link that jumps the cursor straight to the offending line and column.
- **Examples, Saved queries, and Reference**: pick a built-in example chip below the editor, open the **Saved** menu to run `query` directives defined in your ledger, or open the **Reference** panel to filter available tables, columns, aggregates, and functions and insert them into the editor with a click.
- **Table, Chart, and CSV export**: results display row count and elapsed time, and can be downloaded via **Export CSV**. When the result shape is chartable (labels or dates followed by one or more numeric/inventory columns), toggle between **Table** and **Chart** — Zhang automatically selects an appropriate visualization (account treemap, bar chart, grouped bar chart, or time-series line chart) with a currency selector when multiple currencies appear.

See [Querying](/guides/querying/) and the [Query Language Reference](/reference/query-language/) for syntax, tables, and examples.

## Tools (`/tools`)

**Tools** provides maintenance utilities for keeping your ledger reconciled:

- **Batch balance (`/tools/batch-balance`)**: reconcile many accounts in one pass. Filter the account list, type the actual balance for each account you want to check (empty rows are skipped), and optionally pick a **Pad from** account — in a Zhang ledger this writes `balance … with pad`, while in a Beancount ledger it writes a padding transaction for the difference together with a `balance` assertion (see [Assert balances in the web UI](/guides/balances/#assert-balances-in-the-web-ui)).
  - **Mask current balance**: hides current ledger balances while you enter real statement amounts so you are not biased during reconciliation.
  - **Highlight mismatches**: flags rows where the typed balance differs from the current ledger balance and summarizes the mismatch count before you submit.
- Quick shortcuts to **Raw Editing** and **Query** also live here for convenience.

## Settings (`/settings`)

**Settings** combines browser-local preferences with live information about the connected ledger and server:

- **Install the app (PWA)**: an inline card at the top of Settings shows whether Zhang is already running as an installed app, offers a one-click **Install** button when supported by your browser, or displays step-by-step "Add to Home Screen" instructions for iOS and Android.
- **General**: switch interface **Language** (**English** or **中文**) and **Theme** (**Light**, **Dark**, or **System**). Preferences are stored per browser.
- **Passkeys**: when passkey authentication is enabled on the server, register new passkeys (Face ID, Touch ID, Windows Hello, or hardware security keys), view when each passkey was added, and remove passkeys you no longer need. See [Authentication](/deployment/authentication/#passkeys).
- **Ledger**: displays the ledger's `title`, `operating_currency`, Zhang server version and build date, an **Upgrade guide** prompt when a newer version is available, and a **Reload ledger** button.
- **GitHub repository**: direct link to the `zhang-accounting/zhang` repository for source code, issues, and contributions.
- **Options**: read-only table of every `option` directive active in your ledger.
- **Plugins**: lists all plugins loaded by the server with their version, plugin type, and an **Open** button for router plugins that expose their own routes. See [Plugins](/guides/plugins/).
- **API documentation**: direct links to the server's live **OpenAPI JSON** (`/openapi.json`), **Swagger UI** (`/swagger`), and **Scalar** (`/scalar`) documentation. See [HTTP API](/reference/http-api/).

## Related pages

- [Your First Ledger](/getting-started/first-ledger/): build a minimal ledger from scratch and launch the web UI.
- [Web Editor](/guides/web-editor/): deep dive into the browser Wasm editor and shortcuts.
- [Querying](/guides/querying/): practical BQL examples for the Query page.
- [Authentication](/deployment/authentication/): password and passkey sign-in for hosted instances.
