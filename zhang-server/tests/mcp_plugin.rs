//! `zhang-mcp` (`plugins/mcp/mcp.lua`), the MCP server plugin, end to end: the script is copied from the repository
//! into a fixture ledger and driven through the real server router with whole JSON-RPC sessions, legacy
//! (`initialize`) and modern (2026-07-28), the write sessions (preview → open → preview → add → the file holds the
//! text → a replay conflicts) and the read-only ones. The tools answer the app's figures by running the server's
//! built-in queries through `zhang.query_builtin`, so there is no copy of their text to keep in step.
//!
//! No build step: the script runs on the Lua interpreter the host embeds. The legacy, modern and write sessions also
//! run against `plugin "zhang:mcp"`, the copy of the script built into zhang, with no file in the ledger.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use axum::body::Body;
use axum::http::{Method, Request};
use axum::Router;
use serde_json::{json, Value};
use tempfile::TempDir;
use tokio::sync::RwLock;
use zhang_core::clock::Clock;
use zhang_core::data_source::{DataSource, LocalFileSystemDataSource};
use zhang_core::data_type::text::ZhangDataType;
use zhang_core::ledger::Ledger;
use zhang_core::plugin::http::{FORWARDED_REQUEST_HEADERS, FORWARDED_RESPONSE_HEADERS};
use zhang_core::plugin_policy::{PluginLevel, PluginPolicy};
use zhang_server::broadcast::Broadcaster;
use zhang_server::routes::plugin_router::PluginSettings;
use zhang_server::{create_server_app, start_reload_listener, ReloadSender};
use zhang_testkit::http::{call, router_of, send, serve_config, Reply, Settings};

const ENDPOINT: &str = "/api/plugins/zhang-mcp/mcp";
const META_VERSION: &str = "io.modelcontextprotocol/protocolVersion";
const META_CAPABILITIES: &str = "io.modelcontextprotocol/clientCapabilities";
const META_SERVER_INFO: &str = "io.modelcontextprotocol/serverInfo";

/// the thirteen read tools on Zhang >= 0.3.3, in the order `tools/list` returns them
const READ_TOOLS: [&str; 13] = [
    "ledger_info",
    "schema",
    "query",
    "accounts",
    "balances",
    "net_worth",
    "spending",
    "journal",
    "transactions",
    "get_transaction",
    "payees",
    "errors",
    "prices",
];
/// the twelve read tools on hosts <= 0.3.2 (without `get_transaction`)
const LEGACY_READ_TOOLS: [&str; 12] = [
    "ledger_info",
    "schema",
    "query",
    "accounts",
    "balances",
    "net_worth",
    "spending",
    "journal",
    "transactions",
    "payees",
    "errors",
    "prices",
];
const WRITE_TOOLS: [&str; 4] = ["preview_transaction", "add_transaction", "open_account", "add_price"];

// ---- the fixture ledger -----------------------------------------------------------------------------------------------

/// the script as it is in the repository
fn script() -> &'static Path {
    Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../plugins/mcp/mcp.lua"))
}

/// the SemVer `VERSION` declared at the top of `plugins/mcp/mcp.lua`
fn script_version() -> String {
    let source = std::fs::read_to_string(script()).expect("read plugins/mcp/mcp.lua");
    let prefix = r#"local NAME, VERSION = "zhang-mcp", ""#;
    source
        .lines()
        .find_map(|line| line.strip_prefix(prefix).and_then(|rest| rest.strip_suffix('"')))
        .expect("plugins/mcp/mcp.lua declares VERSION")
        .to_owned()
}

/// Known figures: net worth 7610 CNY (Assets 7750 CNY, Liabilities -20 USD at 7 CNY), Expenses:Food 250 CNY + 20 USD
/// and Expenses:Rent 3000 CNY from February to March, one failing balance assertion, one closed account.
const LEDGER: &str = r#"option "features.plugin" "true"
option "title" "Home"
option "operating_currency" "CNY"
option "timezone" "Asia/Shanghai"
plugin "{module}"
  timeout: "20s"
  allowed_origins: "https://ledger.example.com, http://localhost:5173"
  max_rows: "50"
{metas}
1970-01-01 commodity CNY
1970-01-01 commodity USD
1970-01-01 open Assets:Bank
1970-01-01 open Assets:Cash
1970-01-01 open Assets:Old
1970-01-01 open Equity:Opening
1970-01-01 open Liabilities:Card
1970-01-01 open Expenses:Food
1970-01-01 open Expenses:Rent
1970-01-01 open Income:Salary
2023-12-31 close Assets:Old

2024-01-01 * "Opening balance" "cash on hand"
  Assets:Cash 1000 CNY
  Equity:Opening -1000 CNY

2024-01-05 * "Employer" "salary"
  Assets:Bank 10000 CNY
  Income:Salary -10000 CNY

2024-02-01 * "Landlord" "rent" #housing
  Assets:Bank -3000 CNY
  Expenses:Rent 3000 CNY

2024-02-10 * "Cafe" "lunch" #food
  Assets:Cash -50 CNY
  Expenses:Food 50 CNY

2024-03-01 price USD 7 CNY

2024-03-05 * "Cafe" "dinner" #food
  Liabilities:Card -20 USD
  Expenses:Food 20 USD

2024-03-10 balance Assets:Bank 7000 CNY
2024-03-11 balance Assets:Cash 999 CNY

2024-03-12 * "Market" "groceries"
  Assets:Cash -200 CNY
  Expenses:Food 200 CNY
"#;

/// how the fixture ledger gets the plugin
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Install {
    /// a copy of the script under `plugins/`, declared by its path
    Copied,
    /// the copy built into zhang, declared as `plugin "zhang:mcp"`: no file in the ledger
    Bundled,
}

/// a ledger directory with the script under `plugins/` and the fixture as `main.zhang`, `metas` being extra meta
/// lines of the `plugin` directive (indented, newline-terminated)
fn ledger_dir(metas: &str) -> TempDir {
    ledger_dir_with(Install::Copied, metas)
}

/// [`ledger_dir`], with the plugin installed as `install` says
fn ledger_dir_with(install: Install, metas: &str) -> TempDir {
    let dir = tempfile::tempdir().unwrap();
    let module = match install {
        Install::Copied => {
            std::fs::create_dir_all(dir.path().join("plugins")).unwrap();
            let copied = dir.path().join("plugins").join("mcp.lua");
            std::fs::copy(script(), &copied).unwrap_or_else(|e| panic!("cannot copy {}: {e}", script().display()));
            // a local ledger resolves a module against the working directory, so declare it by absolute path
            let absolute = dir.path().canonicalize().unwrap().join("plugins").join("mcp.lua");
            absolute.display().to_string()
        }
        Install::Bundled => "zhang:mcp".to_owned(),
    };
    let ledger = LEDGER.replace("{module}", &module).replace("{metas}\n", metas);
    std::fs::write(dir.path().join("main.zhang"), ledger).unwrap();
    dir
}

/// a ledger directory declaring the bundled plugin, which holds no copy of the script
fn bundled_ledger_dir(metas: &str) -> TempDir {
    let dir = ledger_dir_with(Install::Bundled, metas);
    let files: Vec<_> = std::fs::read_dir(dir.path()).unwrap().map(|entry| entry.unwrap().file_name()).collect();
    assert_eq!(files, ["main.zhang"], "nothing but the main file");
    dir
}

/// the server's router over the fixture ledger, as `zhang serve` builds it
async fn server(dir: &TempDir, settings: &Settings) -> Router {
    let source = Arc::new(LocalFileSystemDataSource::new(ZhangDataType {}));
    zhang_testkit::http::router(&dir.path().canonicalize().unwrap(), "main.zhang", source, settings).await
}

// ---- JSON-RPC helpers -------------------------------------------------------------------------------------------------

async fn post(router: &Router, headers: &[(&str, &str)], body: &Value) -> Reply {
    call(router, Method::POST, ENDPOINT, headers, Some(body)).await
}

fn request(id: u64, method: &str, params: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params})
}

/// a legacy `tools/call`, answered `200` with a result
async fn tool(router: &Router, name: &str, arguments: Value) -> Value {
    let reply = post(
        router,
        &[("mcp-protocol-version", "2025-11-25")],
        &request(9, "tools/call", json!({"name": name, "arguments": arguments})),
    )
    .await;
    assert_eq!(reply.status, 200, "{name}: {}", reply.text());
    let body = reply.json();
    assert_eq!(body["id"], 9);
    assert!(body.get("error").is_none(), "{name}: {body}");
    body["result"].clone()
}

/// the `structuredContent` of a successful tool call, checked against its text block
async fn structured(router: &Router, name: &str, arguments: Value) -> Value {
    let result = tool(router, name, arguments).await;
    assert!(result.get("isError").is_none(), "{name}: {result}");
    let text: Value = serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(text, result["structuredContent"]);
    result["structuredContent"].clone()
}

/// the text of a tool execution error
async fn error_text(router: &Router, name: &str, arguments: Value) -> String {
    let result = tool(router, name, arguments).await;
    assert_eq!(result["isError"], true, "{name}: {result}");
    assert!(result.get("structuredContent").is_none(), "{name}: {result}");
    result["content"][0]["text"].as_str().unwrap().to_owned()
}

/// the names `tools/list` answers, legacy era
async fn tool_names(router: &Router) -> Vec<String> {
    let reply = post(router, &[("mcp-protocol-version", "2025-06-18")], &request(3, "tools/list", json!({}))).await;
    assert_eq!(reply.status, 200, "{}", reply.text());
    reply.json()["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["name"].as_str().unwrap().to_owned())
        .collect()
}

fn columns(rows: &Value) -> Vec<&str> {
    rows["columns"]
        .as_array()
        .unwrap()
        .iter()
        .map(|column| column["name"].as_str().unwrap())
        .collect()
}

/// the cell of `column` in `row`
fn cell<'a>(rows: &'a Value, row: usize, column: &str) -> &'a Value {
    let at = columns(rows)
        .iter()
        .position(|it| *it == column)
        .unwrap_or_else(|| panic!("no column {column} in {rows}"));
    &rows["rows"][row][at]
}

fn number(cell: &Value) -> f64 {
    cell.as_str().unwrap_or_else(|| panic!("not a decimal string: {cell}")).parse().unwrap()
}

/// an inventory cell as currency → units
fn inventory(cell: &Value) -> BTreeMap<String, f64> {
    cell["positions"]
        .as_array()
        .unwrap_or_else(|| panic!("not an inventory: {cell}"))
        .iter()
        .map(|position| (position["units"]["currency"].as_str().unwrap().to_owned(), number(&position["units"]["number"])))
        .collect()
}

// ---- sessions -------------------------------------------------------------------------------------------------------

#[tokio::test]
async fn a_legacy_session_initializes_lists_and_calls_every_tool() {
    legacy_session(ledger_dir("")).await;
}

/// the same session against `plugin "zhang:mcp"`: the bundled copy is the repository's script
#[tokio::test]
async fn a_legacy_session_against_the_bundled_plugin() {
    legacy_session(bundled_ledger_dir("")).await;
}

async fn legacy_session(dir: TempDir) {
    let router = server(&dir, &Settings::default()).await;

    // the plugin's own page
    let info = call(&router, Method::GET, "/api/plugins/zhang-mcp", &[], None).await;
    assert_eq!(info.status, 200, "{}", info.text());
    let info_json = info.json();
    assert_eq!(info_json["name"], "zhang-mcp");
    assert_eq!(info_json["version"], script_version());
    assert_eq!(info_json["minHostVersion"], "0.3.1");
    assert_eq!(info_json["apiVersion"], 1);
    assert_eq!(info_json["hostVersion"], env!("CARGO_PKG_VERSION"));
    assert_eq!(info_json["mcp_endpoint"], ENDPOINT);

    // initialize: the requested legacy version is echoed, no session is minted
    let reply = post(
        &router,
        &[],
        &request(
            1,
            "initialize",
            json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "test", "version": "0"}}),
        ),
    )
    .await;
    assert_eq!(reply.status, 200, "{}", reply.text());
    assert_eq!(reply.content_type(), "application/json");
    // the script's `no-store`, made `private` by the router as every plugin answer is
    assert_eq!(reply.header("cache-control").as_deref(), Some("private, no-store"));
    assert_eq!(reply.header("x-content-type-options").as_deref(), Some("nosniff"));
    assert!(reply.header("mcp-session-id").is_none());
    let result = &reply.json()["result"];
    assert_eq!(result["protocolVersion"], "2025-06-18");
    assert_eq!(result["capabilities"], json!({"tools": {}}));
    assert_eq!(result["serverInfo"]["name"], "zhang-mcp");
    assert!(result["instructions"]
        .as_str()
        .unwrap()
        .contains("\"Home\" (operating currency CNY, timezone Asia/Shanghai)"));
    assert!(result["instructions"].as_str().unwrap().starts_with("This server gives read-only access to"));

    let reply = post(&router, &[], &json!({"jsonrpc": "2.0", "method": "notifications/initialized"})).await;
    assert_eq!((reply.status.as_u16(), reply.text().as_str()), (202, ""));

    let reply = post(&router, &[("mcp-protocol-version", "2025-06-18")], &request(2, "ping", json!({}))).await;
    assert_eq!(reply.json(), json!({"jsonrpc": "2.0", "id": 2, "result": {}}));

    // tools/list: twelve tools with schemas
    let reply = post(&router, &[("mcp-protocol-version", "2025-06-18")], &request(3, "tools/list", json!({}))).await;
    let tools = reply.json()["result"]["tools"].clone();
    let names: Vec<&str> = tools.as_array().unwrap().iter().map(|tool| tool["name"].as_str().unwrap()).collect();
    assert_eq!(names, READ_TOOLS);
    for tool in tools.as_array().unwrap() {
        assert_eq!(tool["inputSchema"]["additionalProperties"], false);
        assert_eq!(tool["annotations"]["readOnlyHint"], true);
        assert!(tool["outputSchema"].is_object());
    }

    // ledger_info and schema read the host functions
    let info = structured(&router, "ledger_info", json!({})).await;
    assert_eq!(
        (&info["title"], &info["operating_currency"], &info["timezone"]),
        (&json!("Home"), &json!("CNY"), &json!("Asia/Shanghai"))
    );
    assert!(info["today"].as_str().unwrap().len() == 10 && info["now"].as_str().unwrap().contains('T'));
    let schema = structured(&router, "schema", json!({})).await;
    assert!(schema["tables"].as_array().unwrap().iter().any(|table| table["name"] == "transactions"));
    assert!(schema["functions"].as_array().unwrap().iter().any(|function| function["name"] == "convert"));
    assert!(!schema["columns"].as_array().unwrap().is_empty());

    // query: rows as the API encodes them, truncated at the limit
    let rows = structured(
        &router,
        "query",
        json!({"bql": "SELECT account, currency, sum(number) AS total WHERE under(account, 'Expenses') GROUP BY account, currency ORDER BY account, currency"}),
    )
    .await;
    assert_eq!(columns(&rows), ["account", "currency", "total"]);
    assert_eq!(
        rows["rows"],
        json!([
            ["Expenses:Food", "CNY", "250"],
            ["Expenses:Food", "USD", "20"],
            ["Expenses:Rent", "CNY", "3000"]
        ])
    );
    assert_eq!((rows["row_count"].as_u64(), rows["truncated"].as_bool()), (Some(3), Some(false)));
    let cut = structured(&router, "query", json!({"bql": "SELECT account GROUP BY account ORDER BY account", "limit": 2})).await;
    assert_eq!((cut["row_count"].as_u64(), cut["truncated"].as_bool()), (Some(2), Some(true)));
    // `limit` over the directive's `max_rows` is an error the model can correct
    let over = tool(&router, "query", json!({"bql": "SELECT account", "limit": 51})).await;
    assert_eq!(over["isError"], true);
    assert_eq!(over["content"][0]["text"], "the argument `limit` must be at most 50, this server's cap on rows");
    // an integral float is the integer it is; an empty query is refused before it reaches the host
    let float = structured(
        &router,
        "query",
        json!({"bql": "SELECT account GROUP BY account ORDER BY account", "limit": 2.0}),
    )
    .await;
    assert_eq!(float["row_count"], 2);
    assert_eq!(error_text(&router, "query", json!({"bql": "  "})).await, "the argument `bql` must not be empty");

    // accounts: open ones now, the closed one on request
    let accounts = structured(&router, "accounts", json!({})).await;
    let listed: Vec<&str> = (0..accounts["row_count"].as_u64().unwrap() as usize)
        .map(|row| cell(&accounts, row, "account").as_str().unwrap())
        .collect();
    assert_eq!(
        listed,
        [
            "Assets:Bank",
            "Assets:Cash",
            "Equity:Opening",
            "Expenses:Food",
            "Expenses:Rent",
            "Income:Salary",
            "Liabilities:Card"
        ]
    );
    let closed = structured(&router, "accounts", json!({"prefix": "Assets", "status": "closed"})).await;
    assert_eq!(closed["rows"].as_array().unwrap().len(), 1);
    assert_eq!(cell(&closed, 0, "account"), "Assets:Old");
    assert_eq!(cell(&closed, 0, "status"), "closed");
    let all = structured(&router, "accounts", json!({"prefix": "Assets", "status": "all"})).await;
    assert_eq!(all["row_count"], 3);

    // balances: per account and currency, valued in CNY
    let balances = structured(&router, "balances", json!({"account": "Assets"})).await;
    assert_eq!(columns(&balances), ["account", "currency", "units", "value", "first_date"]);
    assert_eq!(cell(&balances, 0, "account"), "Assets:Bank");
    assert_eq!(number(cell(&balances, 0, "units")), 7000.0);
    assert_eq!(cell(&balances, 1, "account"), "Assets:Cash");
    assert_eq!(number(cell(&balances, 1, "units")), 750.0);
    let every = structured(&router, "balances", json!({})).await;
    assert!(every["row_count"].as_u64().unwrap() >= 6);

    // net worth: the app's figure
    let worth = structured(&router, "net_worth", json!({})).await;
    assert_eq!(columns(&worth), ["balance", "units", "value"]);
    assert_eq!(
        inventory(cell(&worth, 0, "units")),
        BTreeMap::from([("CNY".to_owned(), 7750.0), ("USD".to_owned(), -20.0)])
    );
    // `value` is the inventory converted into CNY: one position when every commodity has a price
    assert_eq!(inventory(cell(&worth, 0, "value")), BTreeMap::from([("CNY".to_owned(), 7610.0)]));
    let earlier = structured(&router, "net_worth", json!({"date": "2024-01-31"})).await;
    assert_eq!(inventory(cell(&earlier, 0, "value")), BTreeMap::from([("CNY".to_owned(), 11000.0)]));
    let usd = structured(&router, "net_worth", json!({"currency": "USD"})).await;
    let in_usd = inventory(cell(&usd, 0, "value"));
    assert_eq!(in_usd.keys().collect::<Vec<_>>(), ["USD"]);
    assert!((in_usd["USD"] - (7750.0 / 7.0 - 20.0)).abs() < 0.01, "{in_usd:?}");

    // spending: by account (the app's report), by month, by currency
    let spending = structured(&router, "spending", json!({"from": "2024-02-01", "to": "2024-03-31"})).await;
    assert_eq!(columns(&spending), ["account", "units", "value"]);
    assert_eq!(cell(&spending, 0, "account"), "Expenses:Food");
    assert_eq!(
        inventory(cell(&spending, 0, "units")),
        BTreeMap::from([("CNY".to_owned(), 250.0), ("USD".to_owned(), 20.0)])
    );
    assert_eq!(inventory(cell(&spending, 0, "value")), BTreeMap::from([("CNY".to_owned(), 390.0)]));
    assert_eq!(cell(&spending, 1, "account"), "Expenses:Rent");
    assert_eq!(inventory(cell(&spending, 1, "value")), BTreeMap::from([("CNY".to_owned(), 3000.0)]));
    let monthly = structured(
        &router,
        "spending",
        json!({"account": "Expenses:Food", "from": "2024-01-01", "to": "2024-03-31", "group_by": "month"}),
    )
    .await;
    assert_eq!(columns(&monthly), ["month", "units", "value"]);
    assert_eq!(monthly["rows"].as_array().unwrap().len(), 2, "{monthly}");
    assert_eq!(cell(&monthly, 0, "month"), "2024-02-01");
    assert_eq!(inventory(cell(&monthly, 0, "value")), BTreeMap::from([("CNY".to_owned(), 50.0)]));
    assert_eq!(cell(&monthly, 1, "month"), "2024-03-01");
    assert_eq!(inventory(cell(&monthly, 1, "value")), BTreeMap::from([("CNY".to_owned(), 340.0)]));
    let backwards = tool(&router, "spending", json!({"from": "2024-03-31", "to": "2024-01-01"})).await;
    assert_eq!(backwards["isError"], true);
    assert!(backwards["content"][0]["text"]
        .as_str()
        .unwrap()
        .starts_with("the argument `from` (2024-03-31) is after `to` (2024-01-01)"));
    let by_currency = structured(&router, "spending", json!({"from": "2024-01-01", "to": "2024-03-31", "group_by": "currency"})).await;
    assert_eq!(columns(&by_currency), ["currency", "units", "value"]);
    assert_eq!(cell(&by_currency, 0, "currency"), "CNY");
    assert_eq!(number(cell(&by_currency, 0, "units")), 3250.0);
    assert_eq!(cell(&by_currency, 1, "currency"), "USD");
    assert_eq!(number(cell(&by_currency, 1, "units")), 20.0);

    // journal: paged, with the running balance
    let journal = structured(&router, "journal", json!({"account": "Assets:Cash"})).await;
    assert_eq!(journal["row_count"], 3);
    assert_eq!(cell(&journal, 2, "payee"), "Market");
    assert_eq!(inventory(cell(&journal, 2, "balance")), BTreeMap::from([("CNY".to_owned(), 750.0)]));
    let page = structured(&router, "journal", json!({"account": "Assets:Cash", "limit": 2, "offset": 1})).await;
    assert_eq!((page["row_count"].as_u64(), page["truncated"].as_bool()), (Some(2), Some(false)));
    assert_eq!(cell(&page, 0, "payee"), "Cafe");
    let first = structured(&router, "journal", json!({"account": "Assets:Cash", "limit": 1})).await;
    assert_eq!((first["row_count"].as_u64(), first["truncated"].as_bool()), (Some(1), Some(true)));

    // transactions: newest first, every filter optional (includes `version` on Zhang >= 0.3.3)
    let found = structured(&router, "transactions", json!({"keyword": "cafe"})).await;
    assert_eq!(
        columns(&found),
        ["date", "time", "id", "version", "flag", "payee", "narration", "tags", "links", "accounts"]
    );
    let version = cell(&found, 0, "version").as_str().expect("64-char hex version");
    assert!(
        version.len() == 64 && version.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')),
        "{version}"
    );
    assert_eq!(found["row_count"], 2);
    assert_eq!(
        (cell(&found, 0, "date"), cell(&found, 0, "narration")),
        (&json!("2024-03-05"), &json!("dinner"))
    );
    assert_eq!(cell(&found, 1, "date"), "2024-02-10");
    let tagged = structured(&router, "transactions", json!({"tags": ["housing"], "from": "2024-01-01", "to": "2024-12-31"})).await;
    assert_eq!(tagged["row_count"], 1);
    assert_eq!(cell(&tagged, 0, "payee"), "Landlord");
    let everything = structured(&router, "transactions", json!({})).await;
    assert_eq!(everything["row_count"], 6);
    let none = structured(&router, "transactions", json!({"payee": "Nobody"})).await;
    assert_eq!(none["row_count"], 0);
    // an empty tag list is no filter
    let untagged = structured(&router, "transactions", json!({"tags": []})).await;
    assert_eq!(untagged["row_count"], 6);

    // payees, errors, prices
    let payees = structured(&router, "payees", json!({})).await;
    assert_eq!(payees["rows"], json!([["Cafe"], ["Employer"], ["Landlord"], ["Market"], ["Opening balance"]]));
    let errors = structured(&router, "errors", json!({})).await;
    assert_eq!(errors["row_count"], 1);
    assert!(columns(&errors).contains(&"kind"));
    assert!(cell(&errors, 0, "source").as_str().unwrap().contains("balance Assets:Cash 999 CNY"));
    let prices = structured(&router, "prices", json!({})).await;
    assert_eq!(columns(&prices), ["currency", "date", "time", "rate"]);
    assert_eq!((cell(&prices, 0, "currency"), cell(&prices, 0, "date")), (&json!("USD"), &json!("2024-03-01")));
    assert_eq!(number(cell(&prices, 0, "rate")), 7.0);
    let usd = structured(&router, "prices", json!({"commodity": "USD"})).await;
    assert_eq!(usd["row_count"], 1);

    // a failing query is a tool execution error, without structured content
    let failed = tool(&router, "query", json!({"bql": "SELECT nope"})).await;
    assert_eq!(failed["isError"], true);
    assert!(failed.get("structuredContent").is_none());
    assert!(
        failed["content"][0]["text"].as_str().unwrap().starts_with("query error at line 1, column 8:"),
        "{failed}"
    );

    // arguments failing the tool's schema are tool execution errors naming the argument
    let wrong = tool(&router, "journal", json!({"account": 1})).await;
    assert_eq!(wrong["isError"], true);
    assert_eq!(wrong["content"][0]["text"], "the argument `account` must be a string");
    let missing = tool(&router, "journal", json!({})).await;
    assert_eq!(missing["content"][0]["text"], "the argument `account` is required");
    assert_eq!(
        error_text(&router, "payees", json!({"x": 1})).await,
        "unknown argument `x`; the arguments are none"
    );
    assert_eq!(
        error_text(&router, "spending", json!({"from": "2024-01-01", "to": "2024-01-31", "group_by": "week"})).await,
        "the argument `group_by` must be one of `account`, `month`, `currency`"
    );
    assert_eq!(
        error_text(&router, "net_worth", json!({"date": "2024-13-01"})).await,
        "the argument `date` must be a date written YYYY-MM-DD"
    );
    assert_eq!(
        error_text(&router, "journal", json!({"account": "Assets", "offset": -1})).await,
        "the argument `offset` must be an integer of at least 0"
    );
    assert_eq!(
        error_text(&router, "query", json!({"bql": "SELECT 1", "limit": "ten"})).await,
        "the argument `limit` must be an integer of at least 1"
    );

    // protocol errors: an unknown tool, a malformed call; the write tools are unknown without the grant
    let reply = post(&router, &[], &request(4, "tools/call", json!({"name": "nope"}))).await;
    assert_eq!(reply.status, 200);
    assert_eq!(reply.json()["error"]["code"], -32602);
    let reply = post(&router, &[], &request(5, "tools/call", json!({"arguments": {}}))).await;
    assert_eq!(reply.json()["error"]["code"], -32602);
    let reply = post(&router, &[], &request(5, "tools/call", json!({"name": "payees", "arguments": [1]}))).await;
    assert_eq!(reply.json()["error"]["code"], -32602);
    for name in WRITE_TOOLS {
        let reply = post(&router, &[], &request(5, "tools/call", json!({"name": name, "arguments": {}}))).await;
        assert_eq!(reply.json()["error"]["code"], -32602, "{name}");
        assert_eq!(reply.json()["error"]["message"], format!("Unknown tool: {name}"));
    }
    let reply = post(&router, &[], &request(6, "resources/list", json!({}))).await;
    assert_eq!((reply.status.as_u16(), reply.json()["error"]["code"].as_i64()), (200, Some(-32601)));
    let reply = post(&router, &[("mcp-protocol-version", "2024-11-05")], &request(7, "ping", json!({}))).await;
    assert_eq!((reply.status.as_u16(), reply.json()["error"]["code"].as_i64()), (400, Some(-32022)));

    // the transport
    let reply = call(&router, Method::GET, ENDPOINT, &[], None).await;
    assert_eq!((reply.status.as_u16(), reply.header("allow").as_deref()), (405, Some("POST")));
    let reply = call(&router, Method::DELETE, ENDPOINT, &[("mcp-session-id", "abc")], None).await;
    assert_eq!(reply.status, 405);
    let reply = post(&router, &[("origin", "https://evil.example")], &request(8, "ping", json!({}))).await;
    assert_eq!((reply.status.as_u16(), reply.json()["error"]["code"].as_i64()), (403, Some(-32600)));
    assert!(reply.json().get("id").is_none(), "a transport-level error has no id");
    // the request's own host counts only when it is this machine
    let reply = post(
        &router,
        &[("origin", "http://localhost:8000"), ("host", "localhost:8000")],
        &request(8, "ping", json!({})),
    )
    .await;
    assert_eq!(reply.status, 200, "{}", reply.text());
    let reply = post(
        &router,
        &[("origin", "http://ledger.lan:8000"), ("host", "ledger.lan:8000")],
        &request(8, "ping", json!({})),
    )
    .await;
    assert_eq!(reply.status, 403);
    let reply = post(&router, &[("origin", "https://ledger.example.com")], &request(8, "ping", json!({}))).await;
    assert_eq!(reply.status, 200, "an allowed origin");
    let reply = post(&router, &[], &json!([request(8, "ping", json!({}))])).await;
    assert_eq!((reply.status.as_u16(), reply.json()["error"]["code"].as_i64()), (400, Some(-32600)));
    assert!(reply.json().get("id").is_none());
    let reply = post(&router, &[], &json!({"jsonrpc": "2.0", "id": 1.5, "method": "ping"})).await;
    assert_eq!((reply.status.as_u16(), reply.json()["error"]["code"].as_i64()), (400, Some(-32600)));
    // params that are not an object: refused, with the id the request carried
    let reply = post(&router, &[], &json!({"jsonrpc": "2.0", "id": "p", "method": "ping", "params": []})).await;
    assert_eq!((reply.status.as_u16(), reply.json()["error"]["code"].as_i64()), (400, Some(-32600)));
    assert_eq!(reply.json()["id"], "p");
    let reply = post(&router, &[], &json!({"jsonrpc": "2.0", "id": 3, "result": {}})).await;
    assert_eq!(reply.status, 202);
    let reply = call(&router, Method::GET, "/api/plugins/zhang-mcp/nope", &[], None).await;
    assert_eq!(reply.status, 404);

    // #799's transport coverage, pinned: a body over 1 MiB, a body that is not JSON, `Origin: null`, the same loopback
    // host by address, a loopback origin against another loopback host, and an id beyond 64 bits
    let oversize = post(
        &router,
        &[],
        &json!({"jsonrpc": "2.0", "id": 1, "method": "ping", "params": {"pad": "x".repeat(1024 * 1024)}}),
    )
    .await;
    assert_eq!((oversize.status.as_u16(), oversize.json()["error"]["code"].as_i64()), (413, Some(-32600)));
    let not_json = Request::builder()
        .method(Method::POST)
        .uri(ENDPOINT)
        .header("content-type", "application/json")
        .body(Body::from("{nope"))
        .unwrap();
    let not_json = send(&router, not_json).await;
    assert_eq!((not_json.status.as_u16(), not_json.json()["error"]["code"].as_i64()), (400, Some(-32700)));
    assert!(not_json.json().get("id").is_none());
    let null_origin = post(&router, &[("origin", "null"), ("host", "localhost:8000")], &request(8, "ping", json!({}))).await;
    assert_eq!(null_origin.status, 403);
    let by_address = post(
        &router,
        &[("origin", "http://127.0.0.1:8000"), ("host", "127.0.0.1:8000")],
        &request(8, "ping", json!({})),
    )
    .await;
    assert_eq!(by_address.status, 200, "{}", by_address.text());
    let other_loopback = post(
        &router,
        &[("origin", "http://[::1]:8000"), ("host", "127.0.0.1:8000")],
        &request(8, "ping", json!({})),
    )
    .await;
    assert_eq!(other_loopback.status, 403);
    let huge_id = post(&router, &[], &json!({"jsonrpc": "2.0", "id": 9223372036854775808u64, "method": "ping"})).await;
    assert_eq!((huge_id.status.as_u16(), huge_id.json()["error"]["code"].as_i64()), (400, Some(-32600)));
}

#[tokio::test]
async fn a_modern_session_discovers_and_calls_with_headers_and_meta() {
    modern_session(ledger_dir("")).await;
}

/// the same session against `plugin "zhang:mcp"`
#[tokio::test]
async fn a_modern_session_against_the_bundled_plugin() {
    modern_session(bundled_ledger_dir("")).await;
}

async fn modern_session(dir: TempDir) {
    let router = server(&dir, &Settings::default()).await;
    let meta = json!({META_VERSION: "2026-07-28", META_CAPABILITIES: {}, "io.modelcontextprotocol/clientInfo": {"name": "test", "version": "0"}});

    let reply = post(
        &router,
        &[("mcp-protocol-version", "2026-07-28"), ("mcp-method", "server/discover")],
        &request(1, "server/discover", json!({"_meta": meta})),
    )
    .await;
    assert_eq!(reply.status, 200, "{}", reply.text());
    let result = &reply.json()["result"];
    assert_eq!(result["resultType"], "complete");
    assert_eq!(result["supportedVersions"], json!(["2026-07-28", "2025-11-25", "2025-06-18", "2025-03-26"]));
    assert_eq!(result["capabilities"], json!({"tools": {}}));
    assert_eq!(result["_meta"][META_SERVER_INFO]["name"], "zhang-mcp");
    assert_eq!((result["ttlMs"].as_u64(), result["cacheScope"].as_str()), (Some(3_600_000), Some("private")));
    assert!(reply.header("mcp-session-id").is_none());

    let reply = post(
        &router,
        &[("mcp-protocol-version", "2026-07-28"), ("mcp-method", "tools/list")],
        &request(2, "tools/list", json!({"_meta": meta})),
    )
    .await;
    let result = &reply.json()["result"];
    assert_eq!(result["tools"].as_array().unwrap().len(), READ_TOOLS.len());
    assert_eq!((result["resultType"].as_str(), result["ttlMs"].as_u64()), (Some("complete"), Some(3_600_000)));
    assert_eq!(result["cacheScope"], "public");

    let reply = post(
        &router,
        &[("mcp-protocol-version", "2026-07-28"), ("mcp-method", "tools/call"), ("mcp-name", "net_worth")],
        &request(3, "tools/call", json!({"name": "net_worth", "arguments": {}, "_meta": meta})),
    )
    .await;
    assert_eq!(reply.status, 200, "{}", reply.text());
    let result = &reply.json()["result"];
    assert_eq!(result["resultType"], "complete");
    assert_eq!(result["_meta"][META_SERVER_INFO]["name"], "zhang-mcp");
    assert!(result.get("ttlMs").is_none());
    assert_eq!(
        inventory(cell(&result["structuredContent"], 0, "value")),
        BTreeMap::from([("CNY".to_owned(), 7610.0)])
    );
    // the base64 sentinel
    let reply = post(
        &router,
        &[
            ("mcp-protocol-version", "2026-07-28"),
            ("mcp-method", "tools/call"),
            ("mcp-name", "=?base64?bmV0X3dvcnRo?="),
        ],
        &request(3, "tools/call", json!({"name": "net_worth", "_meta": meta})),
    )
    .await;
    assert_eq!(reply.status, 200);

    // a Mcp-Name that claims base64 but is not
    let bad_name = post(
        &router,
        &[
            ("mcp-protocol-version", "2026-07-28"),
            ("mcp-method", "tools/call"),
            ("mcp-name", "=?base64?***?="),
        ],
        &request(3, "tools/call", json!({"name": "net_worth", "_meta": meta})),
    )
    .await;
    assert_eq!((bad_name.status.as_u16(), bad_name.json()["error"]["code"].as_i64()), (400, Some(-32020)));

    // the error paths, each with the id of the request
    let mismatch = post(
        &router,
        &[("mcp-protocol-version", "2026-07-28"), ("mcp-method", "tools/call"), ("mcp-name", "balances")],
        &request(4, "tools/call", json!({"name": "net_worth", "_meta": meta})),
    )
    .await;
    assert_eq!((mismatch.status.as_u16(), mismatch.json()["error"]["code"].as_i64()), (400, Some(-32020)));
    assert_eq!(mismatch.json()["id"], 4);
    let no_header = post(&router, &[], &request(5, "tools/list", json!({"_meta": meta}))).await;
    assert_eq!((no_header.status.as_u16(), no_header.json()["error"]["code"].as_i64()), (400, Some(-32020)));
    let unsupported = post(
        &router,
        &[("mcp-protocol-version", "2027-01-01"), ("mcp-method", "tools/list")],
        &request(6, "tools/list", json!({"_meta": {META_VERSION: "2027-01-01", META_CAPABILITIES: {}}})),
    )
    .await;
    assert_eq!((unsupported.status.as_u16(), unsupported.json()["error"]["code"].as_i64()), (400, Some(-32022)));
    assert_eq!(unsupported.json()["error"]["data"]["supported"][0], "2026-07-28");
    let unknown = post(
        &router,
        &[("mcp-protocol-version", "2026-07-28"), ("mcp-method", "ping")],
        &request(7, "ping", json!({"_meta": meta})),
    )
    .await;
    assert_eq!((unknown.status.as_u16(), unknown.json()["error"]["code"].as_i64()), (404, Some(-32601)));
    let no_meta = post(
        &router,
        &[("mcp-protocol-version", "2026-07-28"), ("mcp-method", "tools/list")],
        &request(8, "tools/list", json!({})),
    )
    .await;
    assert_eq!((no_meta.status.as_u16(), no_meta.json()["error"]["code"].as_i64()), (400, Some(-32602)));
    let no_capabilities = post(
        &router,
        &[("mcp-protocol-version", "2026-07-28"), ("mcp-method", "tools/list")],
        &request(9, "tools/list", json!({"_meta": {META_VERSION: "2026-07-28"}})),
    )
    .await;
    assert_eq!(
        (no_capabilities.status.as_u16(), no_capabilities.json()["error"]["code"].as_i64()),
        (400, Some(-32602))
    );
    // clientCapabilities must be an object, not merely present
    let bad_capabilities = post(
        &router,
        &[("mcp-protocol-version", "2026-07-28"), ("mcp-method", "tools/list")],
        &request(9, "tools/list", json!({"_meta": {META_VERSION: "2026-07-28", META_CAPABILITIES: "yes"}})),
    )
    .await;
    assert_eq!(
        (bad_capabilities.status.as_u16(), bad_capabilities.json()["error"]["code"].as_i64()),
        (400, Some(-32602))
    );
    // a tool execution error keeps the modern envelope
    let failed = post(
        &router,
        &[("mcp-protocol-version", "2026-07-28"), ("mcp-method", "tools/call"), ("mcp-name", "query")],
        &request(10, "tools/call", json!({"name": "query", "arguments": {"bql": "SELECT nope"}, "_meta": meta})),
    )
    .await;
    let result = &failed.json()["result"];
    assert_eq!((result["isError"].as_bool(), result["resultType"].as_str()), (Some(true), Some("complete")));
    assert!(result.get("structuredContent").is_none());
}

/// The router hands a plugin only an allowlist of request headers and passes back only an allowlist of response
/// headers (#827): every header the script reads is on the first (`origin` and `host` for the origin check,
/// `mcp-method`, `mcp-name` and `mcp-protocol-version` for the 2026-07-28 transport) and every one it answers with
/// on the second. The sessions above drive each through the router; this names a header dropped from a list.
#[test]
fn the_router_forwards_every_header_the_script_reads_and_sets() {
    let source = std::fs::read_to_string(script()).unwrap();
    // `headers.name`, `headers["name"]` and `(http.headers or {})["name"]`
    let mut read = std::collections::BTreeSet::new();
    for (at, _) in source.match_indices("headers") {
        let rest = &source[at + "headers".len()..];
        let rest = rest.strip_prefix(" or {})").unwrap_or(rest);
        if let Some(rest) = rest.strip_prefix("[\"") {
            read.insert(rest[..rest.find('"').unwrap()].to_owned());
        } else if let Some(rest) = rest.strip_prefix('.') {
            read.insert(rest.chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '-').collect::<String>());
        }
    }
    for header in ["origin", "host", "mcp-method", "mcp-name", "mcp-protocol-version"] {
        assert!(read.contains(header), "the scan finds {header} in {read:?}");
    }
    for header in &read {
        assert!(FORWARDED_REQUEST_HEADERS.contains(&header.as_str()), "{header} does not reach a plugin");
    }
    for header in ["allow", "cache-control", "content-type"] {
        assert!(FORWARDED_RESPONSE_HEADERS.contains(&header), "{header} does not leave the server");
    }
}

#[tokio::test]
async fn the_endpoint_sits_behind_zhang_authentication() {
    let dir = ledger_dir("");
    let settings = Settings {
        auth_credential: Some("admin:secret".to_owned()),
        session_secret: Some("0123456789abcdef0123456789abcdef".to_owned()),
        ..Settings::default()
    };
    let router = server(&dir, &settings).await;
    let ping = request(1, "ping", json!({}));

    let reply = post(&router, &[], &ping).await;
    assert_eq!(reply.status, 401);
    assert_eq!(reply.json(), json!({"message": "unauthorized"}));
    // Basic admin:secret
    let reply = post(&router, &[("authorization", "Basic YWRtaW46c2VjcmV0")], &ping).await;
    assert_eq!(reply.status, 200, "{}", reply.text());
    assert_eq!(reply.json()["result"], json!({}));
    let reply = post(&router, &[("authorization", "Basic YWRtaW46d3Jvbmc=")], &ping).await;
    assert_eq!(reply.status, 401);
}

// ---- writes ---------------------------------------------------------------------------------------------------------

/// the directive lines of a ledger that lists the write tools and grants every write kind
const GRANTED: &str = "  allowed_writes: \"transaction\"\n  allowed_writes: \"open\"\n  allowed_writes: \"price\"\n";

/// a server started with `zhang serve --plugins write`, the one that lets plugins write
fn writable() -> Settings {
    Settings {
        plugins: PluginSettings {
            policy: PluginPolicy {
                level: PluginLevel::Write,
                ..PluginPolicy::default()
            },
            ..PluginSettings::default()
        },
        ..Settings::default()
    }
}

/// A run of whitespace inside an argument is trimmed in linear time (the pattern trim was quadratic: 20 KB of BQL held
/// the ledger's read lock for the whole timeout), and every text a tool reads has a cap its schema states: 16 KiB of
/// BQL, 1 KiB of account, 4 KiB of any other text. An Origin or Host header over 2 KiB is refused (#804 review)
#[tokio::test]
async fn long_arguments_are_capped_and_whitespace_is_trimmed_in_linear_time() {
    let dir = ledger_dir("");
    let router = server(&dir, &Settings::default()).await;
    let spaced = format!("SELECT{}account FROM #accounts", " ".repeat(16_000));

    let started = std::time::Instant::now();
    let rows = structured(&router, "query", json!({"bql": spaced, "limit": 1})).await;
    let elapsed = started.elapsed();

    assert_eq!(columns(&rows), vec!["account"]);
    assert!(elapsed < std::time::Duration::from_secs(2), "16 000 spaces took {elapsed:?}");
    let message = error_text(&router, "query", json!({"bql": "x".repeat(16 * 1024 + 1)})).await;
    assert_eq!(message, "the argument `bql` must be at most 16384 characters");
    let message = error_text(&router, "journal", json!({"account": "A".repeat(1025)})).await;
    assert_eq!(message, "the argument `account` must be at most 1024 characters");
    let message = error_text(&router, "transactions", json!({"keyword": "k".repeat(4097)})).await;
    assert_eq!(message, "the argument `keyword` must be at most 4096 characters");
    // characters, not bytes, as JSON Schema counts them
    structured(&router, "transactions", json!({"keyword": "账".repeat(4096)})).await;
    let reply = post(&router, &[("mcp-protocol-version", "2025-06-18")], &request(3, "tools/list", json!({}))).await;
    let listed = reply.json()["result"]["tools"].clone();
    let schema = |tool: &str, property: &str| -> Value {
        let found = listed.as_array().unwrap().iter().find(|it| it["name"] == tool).unwrap();
        found["inputSchema"]["properties"][property]["maxLength"].clone()
    };
    assert_eq!(
        (schema("query", "bql"), schema("journal", "account"), schema("transactions", "payee")),
        (json!(16384), json!(1024), json!(4096))
    );
    let origin = format!("https://{}.example.com", "a".repeat(3000));
    let reply = post(
        &router,
        &[("origin", &origin), ("mcp-protocol-version", "2025-06-18")],
        &request(4, "tools/list", json!({})),
    )
    .await;
    assert_eq!(reply.status, 403, "{}", reply.text());
}

/// The `query` tool asks the engine for no more rows than it returns: a SELECT without a LIMIT of its own gets one
/// appended (one row over the tool's `limit`, to tell `truncated`), after an ORDER BY and a trailing comment too. A
/// query with its own LIMIT runs as written and is cut, and an error is the query's own, at its own position, also
/// when the appended line is what the parser trips on (#804 review)
#[tokio::test]
async fn the_query_tool_pushes_its_limit_into_the_bql() {
    let dir = ledger_dir("");
    let router = server(&dir, &Settings::default()).await;
    let accounts = |rows: &Value| -> Vec<String> { rows["rows"].as_array().unwrap().iter().map(|row| row[0].as_str().unwrap().to_owned()).collect() };

    let first = structured(&router, "query", json!({"bql": "SELECT account FROM #accounts ORDER BY account", "limit": 2})).await;
    assert_eq!(accounts(&first), vec!["Assets:Bank", "Assets:Cash"]);
    assert_eq!((&first["row_count"], &first["truncated"]), (&json!(2), &json!(true)));
    let last = structured(
        &router,
        "query",
        json!({"bql": "SELECT account FROM #accounts ORDER BY account DESC -- newest first", "limit": 1}),
    )
    .await;
    assert_eq!(accounts(&last), vec!["Liabilities:Card"]);
    let all = structured(&router, "query", json!({"bql": "SELECT account FROM #accounts", "limit": 50})).await;
    assert_eq!((&all["row_count"], &all["truncated"]), (&json!(8), &json!(false)));
    let own = structured(
        &router,
        "query",
        json!({"bql": "SELECT account FROM #accounts ORDER BY account LIMIT 3", "limit": 2}),
    )
    .await;
    assert_eq!(accounts(&own), vec!["Assets:Bank", "Assets:Cash"]);
    assert_eq!(own["truncated"], true);

    let message = error_text(&router, "query", json!({"bql": "SELECT nope FROM #accounts"})).await;
    assert!(message.starts_with("query error at line 1, column 8: "), "{message}");
    // the parser trips on the appended line: the query runs as written, and its own error is told
    let message = error_text(&router, "query", json!({"bql": "SELECT account FROM #accounts WHERE"})).await;
    assert!(message.starts_with("query error at line 1, column "), "{message}");
}

/// Of several problems in a call, the first by name is told, the same on every call: the interpreter seeds its string
/// hash at random, so the order `pairs` visits the arguments in changes from one request to the next
#[tokio::test]
async fn the_problem_a_call_is_told_of_does_not_change_between_calls() {
    let dir = ledger_dir("");
    let router = server(&dir, &Settings::default()).await;
    let arguments = json!({"zeta": 1, "omega": 2, "beta": 3, "alpha": 4, "kappa": 5, "delta": 6});

    for _ in 0..6 {
        let message = error_text(&router, "payees", arguments.clone()).await;
        assert_eq!(message, "unknown argument `alpha`; the arguments are none");
    }
}

/// a coffee at a new account, as the write session records it
fn coffee(token: Option<&str>) -> Value {
    let mut arguments = json!({
        "date": "2024-03-20",
        "payee": "Blue Bottle",
        "narration": "coffee",
        "postings": [
            {"account": "Expenses:Food:Coffee", "amount": "4.50", "currency": "CNY"},
            {"account": "Assets:Cash"}
        ],
    });
    if let Some(token) = token {
        arguments["token"] = json!(token);
    }
    arguments
}

#[tokio::test]
async fn without_a_grant_the_write_tools_are_hidden_and_with_one_the_others_name_their_meta() {
    // read-only: no `allowed_writes` (the default) hides the tools, and the old `allow_writes` switch is gone, so it
    // lists nothing either
    for metas in ["", "  allow_writes: \"true\"\n"] {
        let dir = ledger_dir(metas);
        let router = server(&dir, &Settings::default()).await;
        assert_eq!(tool_names(&router).await, READ_TOOLS);
        let reply = post(
            &router,
            &[],
            &request(4, "tools/call", json!({"name": "add_transaction", "arguments": coffee(Some("x"))})),
        )
        .await;
        assert_eq!(reply.json()["error"]["code"], -32602);
    }

    // both granted, on a server run with the default `--plugins read`: the host grants nothing (`zhang.allowed_writes`
    // is `[]`), so the tools are hidden as well; the directive alone does not list them
    let dir = ledger_dir(GRANTED);
    let router = server(&dir, &Settings::default()).await;
    assert_eq!(tool_names(&router).await, READ_TOOLS);
    let reply = post(
        &router,
        &[],
        &request(5, "tools/call", json!({"name": "preview_transaction", "arguments": coffee(None)})),
    )
    .await;
    assert_eq!(reply.json()["error"]["code"], -32602);
    let reply = post(
        &router,
        &[],
        &request(
            6,
            "tools/call",
            json!({"name": "add_price", "arguments": {"date": "2024-03-15", "currency": "USD", "amount": "7.2"}}),
        ),
    )
    .await;
    assert_eq!(reply.json()["error"]["code"], -32602);
    assert_eq!(reply.json()["error"]["message"], "Unknown tool: add_price");
    let router = server(&dir, &writable()).await;
    let mut expected: Vec<&str> = READ_TOOLS.to_vec();
    expected.extend(WRITE_TOOLS);
    assert_eq!(tool_names(&router).await, expected);

    // only `open` granted: every write tool is listed, and the transaction tools name the missing line (the owner
    // turned writes on, so the model relays the missing grant instead of claiming it has no write tool)
    let dir = ledger_dir("  allowed_writes: \"open\"\n");
    let router = server(&dir, &writable()).await;
    let mut expected: Vec<&str> = READ_TOOLS.to_vec();
    expected.extend(WRITE_TOOLS);
    assert_eq!(tool_names(&router).await, expected);
    let denied = error_text(&router, "preview_transaction", coffee(None)).await;
    assert!(denied.contains("allowed_writes: \"transaction\""), "{denied}");
    assert!(denied.contains("Zhang >= 0.3.0"), "{denied}");
    // the directive named as the ledger writes it, the copy's path here (`zhang:mcp` for the bundled plugin)
    let module = dir.path().canonicalize().unwrap().join("plugins").join("mcp.lua");
    assert!(denied.contains(&format!("under the `plugin \"{}\"` directive", module.display())), "{denied}");
    let denied = error_text(&router, "add_transaction", coffee(Some("x"))).await;
    assert!(denied.contains("allowed_writes: \"transaction\""), "{denied}");
    assert!(denied.contains("Zhang >= 0.3.0"), "{denied}");
    let denied = error_text(&router, "add_price", json!({"date": "2024-03-15", "currency": "USD", "amount": "7.2"})).await;
    assert!(denied.contains("allowed_writes: \"price\""), "{denied}");
    assert!(denied.contains("Zhang >= 0.3.1"), "{denied}");
    assert!(denied.contains(&format!("under the `plugin \"{}\"` directive", module.display())), "{denied}");

    // bundled plugin without `price` grant names `plugin "zhang:mcp"` and minimum host version
    let bundled = bundled_ledger_dir("  allowed_writes: \"transaction\"\n  allowed_writes: \"open\"\n");
    let router = server(&bundled, &writable()).await;
    let denied = error_text(&router, "add_price", json!({"date": "2024-03-15", "currency": "USD", "amount": "7.2"})).await;
    assert!(denied.contains("allowed_writes: \"price\""), "{denied}");
    assert!(denied.contains("Zhang >= 0.3.1"), "{denied}");
    assert!(denied.contains("under the `plugin \"zhang:mcp\"` directive"), "{denied}");

    // missing `open` grant names `allowed_writes: "open"` and minimum host version
    let only_tx = bundled_ledger_dir("  allowed_writes: \"transaction\"\n");
    let router = server(&only_tx, &writable()).await;
    let denied = error_text(&router, "open_account", json!({"date": "2024-03-01", "account": "Expenses:Food:Coffee"})).await;
    assert!(denied.contains("allowed_writes: \"open\""), "{denied}");
    assert!(denied.contains("Zhang >= 0.3.0"), "{denied}");
    assert!(denied.contains("under the `plugin \"zhang:mcp\"` directive"), "{denied}");
}

#[tokio::test]
async fn the_write_tools_refuse_floats_and_malformed_postings_before_the_host() {
    let dir = ledger_dir(GRANTED);
    let router = server(&dir, &writable()).await;
    let mut float = coffee(None);
    float["postings"][0]["amount"] = json!(4.5);
    let text = error_text(&router, "preview_transaction", float).await;
    assert_eq!(
        text,
        "the argument `postings[1].amount` must be a decimal string such as \"4.50\", never a number: decimals stay exact"
    );
    let mut no_postings = coffee(None);
    no_postings["postings"] = json!([]);
    let text = error_text(&router, "preview_transaction", no_postings).await;
    assert!(text.starts_with("the argument `postings` must be a non-empty list"), "{text}");
    let text = error_text(
        &router,
        "preview_transaction",
        json!({"narration": "x", "postings": [{"account": "Assets:Cash"}]}),
    )
    .await;
    assert_eq!(text, "the argument `date` is required");
    let text = error_text(&router, "add_transaction", coffee(None)).await;
    assert!(text.starts_with("the argument `token` is required: call preview_transaction first"), "{text}");
    let text = error_text(
        &router,
        "open_account",
        json!({"date": "2024-03-20", "account": "Expenses:Food:Coffee", "commodities": "CNY"}),
    )
    .await;
    assert_eq!(text, "the argument `commodities` must be a list of strings");
    // a currency without an amount is not silently dropped: the inferred posting has no commodity
    let mut currency_only = coffee(None);
    currency_only["postings"][1]["currency"] = json!("CNY");
    let text = error_text(&router, "preview_transaction", currency_only).await;
    assert!(text.starts_with("the argument `postings[2].currency` needs an `amount`"), "{text}");
}

/// the server as `zhang serve` runs it: the full router plus the reload listener, so that the reload a commit asks
/// for lands, and a handle to wait for it
async fn serving(dir: &TempDir, settings: &Settings) -> (Router, Arc<ReloadSender>) {
    let source: Arc<dyn DataSource> = Arc::new(LocalFileSystemDataSource::new(ZhangDataType {}));
    let root = dir.path().canonicalize().unwrap();
    let policy = Arc::new(settings.plugins.policy.clone());
    let ledger = Ledger::load_with_policy(root.clone(), "main.zhang".to_owned(), source.clone(), Clock::System, policy)
        .unwrap_or_else(|error| panic!("ledger should load: {error}"));
    let ledger = Arc::new(RwLock::new(ledger));
    let (sender, receiver) = tokio::sync::mpsc::channel(8);
    let reload_sender = Arc::new(ReloadSender::new(sender));
    start_reload_listener(ledger.clone(), Broadcaster::create(), reload_sender.clone(), receiver);
    let app = create_server_app(
        serve_config(&root, "main.zhang", source, settings),
        ledger,
        Broadcaster::create(),
        reload_sender.clone(),
    );
    (router_of(app).await, reload_sender)
}

#[tokio::test]
async fn a_write_session_previews_opens_adds_and_refuses_a_replay() {
    write_session(ledger_dir(GRANTED)).await;
}

/// the same session against `plugin "zhang:mcp"` with the same grant: the reloads after each commit load the bundled
/// copy again, and the grant comes from the directive within the server's level, as for a file
#[tokio::test]
async fn a_write_session_against_the_bundled_plugin() {
    write_session(bundled_ledger_dir(GRANTED)).await;
}

async fn write_session(dir: TempDir) {
    let (router, reload) = serving(&dir, &writable()).await;

    // the instructions tell the model the write flow, and the catalogue has sixteen tools
    let reply = post(&router, &[], &request(1, "initialize", json!({"protocolVersion": "2025-11-25"}))).await;
    let instructions = reply.json()["result"]["instructions"].as_str().unwrap().to_owned();
    assert!(
        instructions.starts_with("This server gives access to the zhang ledger \"Home\""),
        "{instructions}"
    );
    assert!(
        instructions.contains("`preview_transaction` first") && instructions.contains("`open_account`") && instructions.contains("`add_price`"),
        "{instructions}"
    );
    let mut expected: Vec<&str> = READ_TOOLS.to_vec();
    expected.extend(WRITE_TOOLS);
    assert_eq!(tool_names(&router).await, expected);
    let reply = post(&router, &[("mcp-protocol-version", "2025-06-18")], &request(3, "tools/list", json!({}))).await;
    let tools = reply.json()["result"]["tools"].clone();
    let find_tool = |name: &str| tools.as_array().unwrap().iter().find(|tool| tool["name"] == name).unwrap().clone();
    let annotations = |name: &str| find_tool(name)["annotations"].clone();
    assert_eq!(
        annotations("preview_transaction"),
        json!({"readOnlyHint": true, "destructiveHint": false, "idempotentHint": true, "openWorldHint": false})
    );
    assert_eq!(
        annotations("add_transaction"),
        json!({"readOnlyHint": false, "destructiveHint": false, "idempotentHint": false, "openWorldHint": false})
    );
    assert_eq!(
        annotations("open_account"),
        json!({"readOnlyHint": false, "destructiveHint": false, "idempotentHint": true, "openWorldHint": false})
    );
    let add_price_tool = find_tool("add_price");
    assert_eq!(
        add_price_tool["annotations"],
        json!({"readOnlyHint": false, "destructiveHint": false, "idempotentHint": false, "openWorldHint": false})
    );
    assert_eq!(add_price_tool["inputSchema"]["additionalProperties"], false);
    assert_eq!(add_price_tool["inputSchema"]["required"], json!(["date", "currency", "amount"]));
    assert!(add_price_tool["inputSchema"]["properties"]["quote_currency"].is_object());
    assert!(add_price_tool["inputSchema"]["properties"]["metas"].is_object());
    assert!(add_price_tool["outputSchema"].is_object());

    // a preview against an account that does not exist: not an error of the tool, a finding for the model
    let preview = structured(&router, "preview_transaction", coffee(None)).await;
    assert_eq!(preview["ok"], false);
    assert!(preview["token"].is_null(), "{preview}");
    let kinds: Vec<&str> = preview["errors"]
        .as_array()
        .unwrap()
        .iter()
        .map(|it| it["error_type"].as_str().unwrap())
        .collect();
    assert_eq!(kinds, ["AccountDoesNotExist"]);
    assert_eq!(preview["errors"][0]["metas"]["account_name"], "Expenses:Food:Coffee");

    // a made-up token: refused before anything is written
    let refused = error_text(&router, "add_transaction", coffee(Some("made-up"))).await;
    assert!(refused.contains("preview_transaction"), "{refused}");

    // open the account explicitly, in one call
    let opened = structured(
        &router,
        "open_account",
        json!({"date": "2024-03-01", "account": "Expenses:Food:Coffee", "commodities": ["CNY"]}),
    )
    .await;
    assert_eq!((opened["recorded"].as_bool(), opened["already_open"].as_bool()), (Some(true), Some(false)));
    assert!(opened["text"].as_str().unwrap().contains("open Expenses:Food:Coffee CNY"), "{opened}");
    reload.reload_and_wait().await.unwrap();

    // the preview is clean now: the exact text, the file by the ledger's policy, a token
    let preview = structured(&router, "preview_transaction", coffee(None)).await;
    assert_eq!(preview["ok"], true, "{preview}");
    let text = preview["text"].as_str().unwrap().to_owned();
    assert!(text.contains("\"Blue Bottle\" \"coffee\" #mcp"), "{text}");
    assert!(text.contains("Expenses:Food:Coffee 4.50 CNY"), "{text}");
    assert_eq!(preview["file"], "data/2024/03.zhang");
    let token = preview["token"].as_str().expect("a token").to_owned();
    assert_eq!(preview["errors"], json!([]));

    // a model takes longer than a second between the preview and the commit, and a token embeds its expiry in
    // seconds: the token of the preview must still be the one the commit takes
    tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
    // the same token with other arguments: refused by the host (the plan differs), nothing written
    let mut pricier = coffee(Some(&token));
    pricier["postings"][0]["amount"] = json!("5.00");
    let changed = error_text(&router, "add_transaction", pricier).await;
    assert!(
        changed.contains("the arguments differ") && changed.contains("preview_transaction again"),
        "{changed}"
    );
    assert!(
        !std::fs::read_to_string(dir.path().join("data/2024/03.zhang")).unwrap().contains("Blue Bottle"),
        "nothing was written"
    );

    // the commit: the file holds exactly the previewed text, the main file includes it
    let added = structured(&router, "add_transaction", coffee(Some(&token))).await;
    assert_eq!((added["recorded"].as_bool(), added["text"].as_str()), (Some(true), Some(text.as_str())));
    assert_eq!(added["file"], "data/2024/03.zhang");
    let written = std::fs::read_to_string(dir.path().join("data/2024/03.zhang")).unwrap();
    assert!(written.contains(&text), "the file holds the previewed text:\n{written}");
    assert_eq!(written.matches("Blue Bottle").count(), 1);
    let main = std::fs::read_to_string(dir.path().join("main.zhang")).unwrap();
    assert!(main.contains("include \"data/2024/03.zhang\""), "{main}");

    // the same token again: the ledger moved on, so the model is told it changed and to preview again (before the
    // reload lands the host refuses the stale ledger; after it the token is simply not the current preview's)
    let replay = error_text(&router, "add_transaction", coffee(Some(&token))).await;
    assert!(
        replay.contains("the ledger changed") && replay.contains("preview_transaction again"),
        "{replay}"
    );
    reload.reload_and_wait().await.unwrap();
    let replay = error_text(&router, "add_transaction", coffee(Some(&token))).await;
    assert!(
        replay.contains("the ledger changed") && replay.contains("preview_transaction again"),
        "{replay}"
    );
    assert_eq!(
        std::fs::read_to_string(dir.path().join("data/2024/03.zhang")).unwrap(),
        written,
        "nothing else was written"
    );

    // the reloaded ledger shows the entry through the read tools, tagged
    let found = structured(&router, "transactions", json!({"keyword": "coffee"})).await;
    assert_eq!(found["row_count"], 1);
    assert_eq!(cell(&found, 0, "payee"), "Blue Bottle");
    assert_eq!(cell(&found, 0, "tags"), &json!(["mcp"]));
    let tagged = structured(&router, "transactions", json!({"tags": ["mcp"]})).await;
    assert_eq!(tagged["row_count"], 1);
    let journal = structured(&router, "journal", json!({"account": "Expenses:Food:Coffee"})).await;
    assert_eq!(journal["row_count"], 1);
    assert_eq!(number(cell(&journal, 0, "units")), 4.5);

    // opening an account that is open with the same commodities writes nothing
    let again = structured(
        &router,
        "open_account",
        json!({"date": "2024-03-01", "account": "Expenses:Food:Coffee", "commodities": ["CNY"]}),
    )
    .await;
    assert_eq!((again["recorded"].as_bool(), again["already_open"].as_bool()), (Some(false), Some(true)));
    assert_eq!(again["opened_on"], "2024-03-01");
    assert!(
        again["message"]
            .as_str()
            .unwrap()
            .starts_with("Expenses:Food:Coffee is already opened on 2024-03-01;"),
        "{again}"
    );
    assert_eq!(std::fs::read_to_string(dir.path().join("main.zhang")).unwrap(), main);
    // another commodity set for an opened account is refused by the host, naming the existing open
    let other = error_text(
        &router,
        "open_account",
        json!({"date": "2024-03-01", "account": "Expenses:Food:Coffee", "commodities": ["USD"]}),
    )
    .await;
    assert!(
        other.contains("Expenses:Food:Coffee has an open directive already (with CNY), not USD"),
        "{other}"
    );
    assert!(other.contains("cannot change an account's commodities"), "{other}");
    // a closed account is not reopened: the host's error names the close date for the user
    let closed = error_text(&router, "open_account", json!({"date": "2024-01-01", "account": "Assets:Old"})).await;
    assert!(
        closed.contains("Assets:Old was closed on 2023-12-31: a plugin does not reopen a closed account"),
        "{closed}"
    );
    assert_eq!(std::fs::read_to_string(dir.path().join("main.zhang")).unwrap(), main);
}

#[tokio::test]
async fn add_price_records_reads_back_and_rejects_invalid_or_undeclared_commodities() {
    for install in [Install::Copied, Install::Bundled] {
        let dir = ledger_dir_with(install, GRANTED);
        let main_path = dir.path().join("main.zhang");
        let existing = std::fs::read_to_string(&main_path).unwrap();
        std::fs::write(
            &main_path,
            existing.replace("1970-01-01 commodity USD\n", "1970-01-01 commodity USD\n1970-01-01 commodity JPY\n"),
        )
        .unwrap();
        let (router, reload) = serving(&dir, &writable()).await;

        // default quote_currency uses operating_currency (CNY) with high-precision decimal rate and metas
        let added = structured(
            &router,
            "add_price",
            json!({
                "date": "2024-03-15",
                "currency": "JPY",
                "amount": "0.047525",
                "metas": {"source": "reference"}
            }),
        )
        .await;
        assert_eq!(added["recorded"], true, "{added}");
        assert_eq!(added["file"], "data/2024/03.zhang");
        assert_eq!(added["text"], "2024-03-15 price JPY 0.047525 CNY\n  source: \"reference\"");
        reload.reload_and_wait().await.unwrap();

        // read back through the `prices` tool (direct and reverse)
        let jpy = structured(&router, "prices", json!({"commodity": "JPY"})).await;
        assert_eq!(jpy["row_count"], 1, "{jpy}");
        assert_eq!(cell(&jpy, 0, "currency"), "JPY");
        assert_eq!(cell(&jpy, 0, "date"), "2024-03-15");
        assert_eq!(cell(&jpy, 0, "rate"), "0.047525");
        let cny_in_jpy = structured(&router, "prices", json!({"commodity": "CNY", "currency": "JPY"})).await;
        assert_eq!(cny_in_jpy["row_count"], 1, "{cny_in_jpy}");
        assert!((number(cell(&cny_in_jpy, 0, "rate")) - 1.0 / 0.047525).abs() < 1e-6, "{cny_in_jpy}");

        // explicit quote_currency and time component
        let timed = structured(
            &router,
            "add_price",
            json!({
                "date": "2024-03-16 09:30:00",
                "currency": "JPY",
                "amount": "0.0067",
                "quote_currency": "USD"
            }),
        )
        .await;
        assert_eq!(timed["recorded"], true, "{timed}");
        assert_eq!(timed["text"], "2024-03-16 09:30:00 price JPY 0.0067 USD");
        reload.reload_and_wait().await.unwrap();
        let jpy_usd = structured(&router, "prices", json!({"commodity": "JPY", "currency": "USD"})).await;
        assert_eq!(jpy_usd["row_count"], 1, "{jpy_usd}");
        assert_eq!(cell(&jpy_usd, 0, "date"), "2024-03-16");
        assert_eq!(cell(&jpy_usd, 0, "rate"), "0.0067");

        // snapshot disk state before testing error cases: none of them may modify any file
        let main_before = std::fs::read_to_string(&main_path).unwrap();
        let data_before = std::fs::read_to_string(dir.path().join("data/2024/03.zhang")).unwrap();

        // undeclared currency and undeclared quote_currency are refused
        let missing_currency = error_text(&router, "add_price", json!({"date": "2024-03-17", "currency": "EUR", "amount": "7.80"})).await;
        assert!(
            missing_currency.contains("CommodityDoesNotDefine") && missing_currency.contains("EUR"),
            "{missing_currency}"
        );
        let missing_quote = error_text(
            &router,
            "add_price",
            json!({"date": "2024-03-17", "currency": "JPY", "amount": "0.006", "quote_currency": "GBP"}),
        )
        .await;
        assert!(
            missing_quote.contains("CommodityDoesNotDefine") && missing_quote.contains("GBP"),
            "{missing_quote}"
        );

        // currency == quote_currency, amount <= 0, float JSON number, invalid date
        let same = error_text(
            &router,
            "add_price",
            json!({"date": "2024-03-17", "currency": "CNY", "amount": "1", "quote_currency": "CNY"}),
        )
        .await;
        assert!(same.contains("must differ"), "{same}");
        for bad_amount in ["0", "-0.05"] {
            let err = error_text(&router, "add_price", json!({"date": "2024-03-17", "currency": "JPY", "amount": bad_amount})).await;
            assert!(err.contains("strictly greater than zero"), "{bad_amount}: {err}");
        }
        let float_err = error_text(&router, "add_price", json!({"date": "2024-03-17", "currency": "JPY", "amount": 0.047525})).await;
        assert!(float_err.contains("never a number"), "{float_err}");
        let bad_date = error_text(&router, "add_price", json!({"date": "2024-13-01", "currency": "JPY", "amount": "0.047525"})).await;
        assert!(bad_date.contains("the argument `date`"), "{bad_date}");

        assert_eq!(std::fs::read_to_string(&main_path).unwrap(), main_before, "main file unchanged");
        assert_eq!(
            std::fs::read_to_string(dir.path().join("data/2024/03.zhang")).unwrap(),
            data_before,
            "data file unchanged"
        );
    }
}

/// Loading `plugins/mcp/mcp.lua` via the relative ledger path `plugin "plugins/mcp.lua"` serves the exact same route,
/// info payload, read tools, and write tools as the bundled `plugin "zhang:mcp"`.
#[tokio::test]
async fn external_relative_mcp_lua_matches_bundled_route_reads_and_writes() {
    let external = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(external.path().join("plugins")).unwrap();
    std::fs::copy(script(), external.path().join("plugins/mcp.lua")).unwrap();
    let external_ledger = LEDGER.replace("{module}", "plugins/mcp.lua").replace("{metas}\n", GRANTED);
    std::fs::write(external.path().join("main.zhang"), external_ledger).unwrap();

    let bundled = bundled_ledger_dir(GRANTED);

    let (ext_router, ext_reload) = serving(&external, &writable()).await;
    let (bun_router, _) = serving(&bundled, &writable()).await;

    // Info endpoint and tool catalogue are identical
    let ext_info = call(&ext_router, Method::GET, "/api/plugins/zhang-mcp", &[], None).await;
    let bun_info = call(&bun_router, Method::GET, "/api/plugins/zhang-mcp", &[], None).await;
    assert_eq!(ext_info.status, 200, "{}", ext_info.text());
    assert_eq!(ext_info.json(), bun_info.json());
    assert_eq!(tool_names(&ext_router).await, tool_names(&bun_router).await);

    // Read tools produce identical results
    for (name, args) in [
        ("net_worth", json!({"date": "2024-03-15"})),
        ("balances", json!({})),
        ("prices", json!({})),
        ("spending", json!({"from": "2024-02-01", "to": "2024-03-31"})),
    ] {
        assert_eq!(
            structured(&ext_router, name, args.clone()).await,
            structured(&bun_router, name, args).await,
            "tool {name} should match between external plugins/mcp.lua and bundled zhang:mcp"
        );
    }

    // Authorized writes work on the external script at the exact same endpoint
    let opened = structured(
        &ext_router,
        "open_account",
        json!({"date": "2024-03-01", "account": "Expenses:Food:Coffee", "commodities": ["CNY"]}),
    )
    .await;
    assert_eq!(opened["recorded"], true, "{opened}");
    ext_reload.reload_and_wait().await.unwrap();

    let preview = structured(&ext_router, "preview_transaction", coffee(None)).await;
    assert_eq!(preview["ok"], true, "{preview}");
    let token = preview["token"].as_str().expect("preview token").to_owned();
    let added = structured(&ext_router, "add_transaction", coffee(Some(&token))).await;
    assert_eq!(added["recorded"], true, "{added}");
    ext_reload.reload_and_wait().await.unwrap();

    let priced = structured(&ext_router, "add_price", json!({"date": "2024-03-15", "currency": "USD", "amount": "7.25"})).await;
    assert_eq!(priced["recorded"], true, "{priced}");
}

/// Builds a temp ledger loading `plugins/mcp/mcp.lua` prefixed with a small Lua prelude that simulates older host
/// environments (missing or narrower `zhang.supported_writes` / `zhang.host_version`, or lower `zhang.api_version`).
fn shimmed_mcp_ledger(prelude: &str, metas: &str) -> TempDir {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("plugins")).unwrap();
    let script_source = std::fs::read_to_string(script()).unwrap();
    let wrapped = format!("{prelude}\n{script_source}");
    std::fs::write(dir.path().join("plugins/mcp.lua"), wrapped).unwrap();
    let ledger = LEDGER.replace("{module}", "plugins/mcp.lua").replace("{metas}\n", metas);
    std::fs::write(dir.path().join("main.zhang"), ledger).unwrap();
    dir
}

#[tokio::test]
async fn host_capability_injection_hides_unsupported_writes_and_falls_back_on_legacy_hosts() {
    // 1. Older host advertising only `transaction` and `open` in `zhang.supported_writes`:
    //    `add_price` is hidden from `tools/list`, rejected as unknown by `tools/call`, and omitted from `instructions`.
    let older_host_prelude = r#"
local _orig_config = zhang.config
function zhang.config(key)
  if key == "zhang.host_version" then return "0.3.0" end
  if key == "zhang.supported_writes" then return '["transaction","open"]' end
  return _orig_config(key)
end
"#;
    let dir = shimmed_mcp_ledger(older_host_prelude, "  allowed_writes: \"transaction\"\n  allowed_writes: \"open\"\n");
    let router = server(&dir, &writable()).await;

    let info = call(&router, Method::GET, "/api/plugins/zhang-mcp", &[], None).await;
    assert_eq!(info.status, 200, "{}", info.text());
    let info_json = info.json();
    assert_eq!(info_json["hostVersion"], "0.3.0");
    assert_eq!(info_json["minHostVersion"], "0.3.1");
    assert_eq!(info_json["apiVersion"], 1);

    let mut expected_older: Vec<&str> = LEGACY_READ_TOOLS.to_vec();
    expected_older.extend(["preview_transaction", "add_transaction", "open_account"]);
    assert_eq!(tool_names(&router).await, expected_older);

    let call_price = post(
        &router,
        &[("mcp-protocol-version", "2025-11-25")],
        &request(
            7,
            "tools/call",
            json!({"name": "add_price", "arguments": {"date": "2024-03-15", "currency": "USD", "amount": "7.2"}}),
        ),
    )
    .await;
    assert_eq!(call_price.json()["error"]["code"], -32602);
    assert_eq!(call_price.json()["error"]["message"], "Unknown tool: add_price");

    let init = post(&router, &[], &request(1, "initialize", json!({"protocolVersion": "2025-11-25"}))).await;
    let instructions = init.json()["result"]["instructions"].as_str().unwrap().to_owned();
    assert!(instructions.contains("`preview_transaction`"), "{instructions}");
    assert!(instructions.contains("`open_account`"), "{instructions}");
    assert!(!instructions.contains("`add_price`"), "{instructions}");

    // 2. Legacy v0.3.1 host that injects neither `zhang.supported_writes` nor `zhang.host_version`:
    //    fallback is tightened to `{transaction, open, price}`, so edit/delete/get_transaction stay hidden even if
    //    granted, while append tools work and `transactions` omits `version`.
    let legacy_v031_prelude = r#"
local _orig_config = zhang.config
function zhang.config(key)
  if key == "zhang.host_version" or key == "zhang.supported_writes" then return nil end
  return _orig_config(key)
end
"#;
    let all_grants = format!("{GRANTED}  allowed_writes: \"transaction_edit\"\n  allowed_writes: \"transaction_delete\"\n");
    let dir = shimmed_mcp_ledger(legacy_v031_prelude, &all_grants);
    let (router, _) = serving(&dir, &writable()).await;

    let info = call(&router, Method::GET, "/api/plugins/zhang-mcp", &[], None).await;
    assert_eq!(info.status, 200, "{}", info.text());
    let info_json = info.json();
    assert_eq!(info_json["version"], script_version());
    assert_eq!(info_json["minHostVersion"], "0.3.1");
    assert_eq!(info_json["apiVersion"], 1);
    assert!(info_json.get("hostVersion").is_none(), "{info_json}");

    let mut expected_legacy: Vec<&str> = LEGACY_READ_TOOLS.to_vec();
    expected_legacy.extend(WRITE_TOOLS);
    assert_eq!(tool_names(&router).await, expected_legacy);

    // transactions on <= 0.3.1 falls back to querying without `version`
    let txns = structured(&router, "transactions", json!({"keyword": "cafe"})).await;
    assert_eq!(
        columns(&txns),
        ["date", "time", "id", "flag", "payee", "narration", "tags", "links", "accounts"]
    );

    let priced = structured(&router, "add_price", json!({"date": "2024-03-15", "currency": "USD", "amount": "7.30"})).await;
    assert_eq!(priced["recorded"], true, "{priced}");

    // 3. Host with `zhang.api_version < MIN_API_VERSION`: fails cleanly with HTTP 501.
    let old_api_prelude = "zhang.api_version = 0";
    let dir = shimmed_mcp_ledger(old_api_prelude, "");
    let router = server(&dir, &Settings::default()).await;
    let reply = call(&router, Method::GET, "/api/plugins/zhang-mcp", &[], None).await;
    assert_eq!(reply.status, 501, "{}", reply.text());
    assert!(
        reply.json()["message"].as_str().unwrap().contains("Zhang >= 0.3.1") && reply.json()["message"].as_str().unwrap().contains("Lua API version 1"),
        "{}",
        reply.text()
    );
}

// ---- the latency of the Lua runtime's JSON path (#698's codec gate): a benchmark, not a test -------------------------

/// A router timing the `json` table on a query-result-shaped document of `mb` megabytes, built without the codec:
/// `op=encode` encodes the table `n` times, `op=decode` decodes the text `n` times. `n=0` times the building alone.
const BENCH_JSON: &str = r##"
local M = { name = "bench-json", version = "0.1.0" }
local ACCOUNTS = { "Expenses:Food:Groceries", "Expenses:Food:Dining", "Expenses:Transport:Metro", "Assets:Bank:Checking", "Liabilities:Card:Visa" }
local PAYEES = { "Market", "Cafe 小馆", 'Metro "Line 2"', "Landlord", "Bookshop / Café" }
local COLUMNS = '"columns":["date","account","amount","payee","id","cleared","note","share"]'

local function value(rows)
  local t = {}
  for i = 1, rows do
    t[i] = { string.format("2024-%02d-%02d", i % 12 + 1, i % 28 + 1), ACCOUNTS[i % 5 + 1],
      { number = string.format("%d.%02d", i % 1000, i % 100), currency = "CNY" }, PAYEES[i % 5 + 1], i, i % 2 == 0,
      json.null, (i % 8) / 4 }
  end
  return { columns = { "date", "account", "amount", "payee", "id", "cleared", "note", "share" }, rows = t }
end

local function text(rows)
  local parts = {}
  for i = 1, rows do
    parts[i] = string.format('["2024-%02d-%02d","%s",{"currency":"CNY","number":"%d.%02d"},"%s",%d,%s,null,%.2f]',
      i % 12 + 1, i % 28 + 1, ACCOUNTS[i % 5 + 1], i % 1000, i % 100, (PAYEES[i % 5 + 1]:gsub('"', '\\"')), i,
      tostring(i % 2 == 0), (i % 8) / 4)
  end
  return "{" .. COLUMNS .. ',"rows":[' .. table.concat(parts, ",") .. "]}"
end

function M.router(request)
  local op, mb, n = request.query.op[1], tonumber(request.query.mb[1]), math.tointeger(tonumber(request.query.n[1]))
  local rows = math.floor(mb * 1e6 / 100)
  local bytes = 0
  if op == "encode" then
    local doc = value(rows)
    for _ = 1, n do bytes = #json.encode(doc) end
  else
    local doc = text(rows)
    bytes = #doc
    for _ = 1, n do json.decode(doc) end
  end
  return { json = { rows = rows, bytes = bytes } }
end

return M
"##;

/// A router answering the postings a query returns, as they come from the host: decoded, then encoded as the response.
const BENCH_BIG: &str = r##"
local M = { name = "bench-big", version = "0.1.0" }

function M.router(request)
  return { json = zhang.query("SELECT date, account, payee, narration, position LIMIT " .. request.query.limit[1]) }
end

return M
"##;

const BENCH_ACCOUNTS: [&str; 6] = [
    "Assets:Bank",
    "Expenses:Food:Groceries",
    "Expenses:Food:Dining",
    "Expenses:Transport",
    "Expenses:Rent",
    "Expenses:Books",
];

/// a ledger of `transactions` two-posting transactions with `plugin "zhang:mcp"` and the two bench routers
fn bench_ledger(transactions: usize) -> TempDir {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    std::fs::write(root.join("bench_json.lua"), BENCH_JSON).unwrap();
    std::fs::write(root.join("bench_big.lua"), BENCH_BIG).unwrap();
    let mut text = String::from("option \"features.plugin\" \"true\"\noption \"operating_currency\" \"CNY\"\n");
    text += "plugin \"zhang:mcp\"\n  timeout: \"30s\"\n";
    for script in ["bench_json.lua", "bench_big.lua"] {
        text += &format!("plugin \"{}\"\n  timeout: \"30s\"\n", root.join(script).display());
    }
    text += "1970-01-01 commodity CNY\n";
    for account in BENCH_ACCOUNTS {
        text += &format!("1970-01-01 open {account}\n");
    }
    for i in 0..transactions {
        let date = format!("{}-{:02}-{:02}", 2000 + i * 26 / transactions.max(1), i % 12 + 1, i % 28 + 1);
        let expense = BENCH_ACCOUNTS[1 + i % 5];
        text += &format!(
            "\n{date} * \"Payee {}\" \"purchase {i}\"\n  {expense} {}.{:02} CNY\n  Assets:Bank\n",
            i % 50,
            1 + i % 500,
            i % 100
        );
    }
    std::fs::write(root.join("main.zhang"), text).unwrap();
    dir
}

/// the median of the wall times of `runs` calls of `f`, in milliseconds, and the last call's result
async fn median_ms<T, F: std::future::Future<Output = T>>(runs: usize, mut f: impl FnMut() -> F) -> (f64, T) {
    let mut times = Vec::new();
    let mut last = None;
    for _ in 0..runs {
        let start = std::time::Instant::now();
        last = Some(f().await);
        times.push(start.elapsed().as_secs_f64() * 1000.0);
    }
    times.sort_by(|a, b| a.partial_cmp(b).unwrap());
    (times[runs / 2], last.unwrap())
}

/// The numbers of #698's codec gate: `json` throughput inside the interpreter on 1 MB and 10 MB documents, the MCP
/// `query` tool on 10,000 and 100,000 transactions (a query the tool limits, and one that brings every posting back
/// to the script), and a Lua router answering a large query result. Not a test: run it in release,
/// `cargo test --release -p zhang-server --test mcp_plugin -- --ignored --nocapture lua_json_latency`.
#[tokio::test]
#[ignore]
async fn lua_json_latency() {
    for transactions in [10_000usize, 100_000] {
        let dir = bench_ledger(transactions);
        let start = std::time::Instant::now();
        let router = server(&dir, &Settings::default()).await;
        println!("{transactions} transactions: loaded in {:.0} ms", start.elapsed().as_secs_f64() * 1000.0);

        if transactions == 10_000 {
            for (mb, n) in [(1, 5), (10, 1)] {
                for op in ["decode", "encode"] {
                    let (building, timed) = (
                        format!("/api/plugins/bench-json/?op={op}&mb={mb}&n=0"),
                        format!("/api/plugins/bench-json/?op={op}&mb={mb}&n={n}"),
                    );
                    let (base, _) = median_ms(3, || call(&router, Method::GET, &building, &[], None)).await;
                    let (with, reply) = median_ms(3, || call(&router, Method::GET, &timed, &[], None)).await;
                    if reply.status != 200 {
                        println!("  json.{op} {mb} MB: failed, {} {}", reply.status, reply.text());
                        continue;
                    }
                    let bytes = reply.json()["bytes"].as_f64().unwrap();
                    let per_call = (with - base) / n as f64;
                    println!(
                        "  json.{op} {mb} MB ({bytes} bytes): {per_call:.1} ms, {:.1} MB/s",
                        bytes / 1e6 / (per_call / 1000.0)
                    );
                }
            }
        }

        for (label, bql) in [
            (
                "query tool, LIMIT appended by the tool (200 rows back)",
                "SELECT date, account, payee, position",
            ),
            ("query tool, every posting back to the script", "SELECT date, account, payee LIMIT 10000000"),
        ] {
            let call = request(9, "tools/call", json!({"name": "query", "arguments": {"bql": bql}}));
            let (ms, reply) = median_ms(5, || post(&router, &[("mcp-protocol-version", "2025-11-25")], &call)).await;
            let structured = &reply.body["result"]["structuredContent"];
            if reply.status == 200 && structured.is_object() {
                println!(
                    "  {label}: {ms:.1} ms ({} rows, truncated {})",
                    structured["row_count"], structured["truncated"]
                );
            } else {
                println!("  {label}: {} after {ms:.1} ms: {}", reply.status, reply.text());
            }
        }

        for limit in [10_000usize, 50_000, 100_000] {
            let uri = format!("/api/plugins/bench-big/?limit={limit}");
            let (ms, reply) = median_ms(3, || call(&router, Method::GET, &uri, &[], None)).await;
            if reply.status == 200 {
                let rows = reply.json()["rows"].as_array().map_or(0, Vec::len);
                println!("  router returning {rows} postings ({} bytes): {ms:.1} ms", reply.text().len());
            } else {
                println!("  router returning up to {limit} postings: {} after {ms:.1} ms", reply.status);
            }
        }
    }
}
