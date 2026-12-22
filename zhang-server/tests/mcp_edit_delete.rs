//! End-to-end MCP tests for `get_transaction`, `preview_edit_transaction`, `edit_transaction`,
//! `delete_transaction`, orthogonal authorization/visibility, `json.null` clearing vs preservation,
//! lossless `written_postings`, and `<= 0.3.2` host compatibility.

use std::path::Path;
use std::sync::Arc;

use axum::http::Method;
use axum::Router;
use serde_json::{json, Value};
use tempfile::TempDir;
use tokio::sync::RwLock;
use zhang_core::clock::Clock;
use zhang_core::data_source::{DataSource, LocalFileSystemDataSource};
use zhang_core::data_type::text::ZhangDataType;
use zhang_core::ledger::Ledger;
use zhang_core::plugin_policy::{PluginLevel, PluginPolicy};
use zhang_server::broadcast::Broadcaster;
use zhang_server::routes::plugin_router::PluginSettings;
use zhang_server::{create_server_app, start_reload_listener, ReloadSender};
use zhang_testkit::http::{call, router_of, serve_config, Reply, Settings};

const ENDPOINT: &str = "/api/plugins/zhang-mcp/mcp";

fn script() -> &'static Path {
    Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../plugins/mcp/mcp.lua"))
}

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

fn ledger_with(module: &str, metas: &str, body: &str) -> TempDir {
    let dir = tempfile::tempdir().unwrap();
    let content = format!(
        "option \"features.plugin\" \"true\"\noption \"title\" \"Home\"\noption \"operating_currency\" \"CNY\"\noption \"timezone\" \"Asia/Shanghai\"\n\
         plugin \"{module}\"\n  timeout: \"20s\"\n{metas}\n{body}"
    );
    std::fs::write(dir.path().join("main.zhang"), content).unwrap();
    dir
}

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

async fn post(router: &Router, body: &Value) -> Reply {
    call(router, Method::POST, ENDPOINT, &[("mcp-protocol-version", "2025-11-25")], Some(body)).await
}

fn rpc(id: u64, method: &str, params: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params})
}

async fn tools_list(router: &Router) -> Vec<Value> {
    let reply = post(router, &rpc(1, "tools/list", json!({}))).await;
    assert_eq!(reply.status, 200, "{}", reply.text());
    reply.json()["result"]["tools"].as_array().unwrap().clone()
}

async fn tool_names(router: &Router) -> Vec<String> {
    tools_list(router)
        .await
        .into_iter()
        .map(|tool| tool["name"].as_str().unwrap().to_owned())
        .collect()
}

async fn instructions(router: &Router) -> String {
    let reply = post(router, &rpc(1, "initialize", json!({"protocolVersion": "2025-11-25"}))).await;
    reply.json()["result"]["instructions"].as_str().unwrap().to_owned()
}

async fn structured(router: &Router, name: &str, arguments: Value) -> Value {
    let reply = post(router, &rpc(9, "tools/call", json!({"name": name, "arguments": arguments}))).await;
    assert_eq!(reply.status, 200, "{name}: {}", reply.text());
    let body = reply.json();
    assert!(body.get("error").is_none(), "{name}: {body}");
    let result = &body["result"];
    assert!(result.get("isError").is_none(), "{name}: {result}");
    let text: Value = serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(text, result["structuredContent"]);
    result["structuredContent"].clone()
}

async fn error_text(router: &Router, name: &str, arguments: Value) -> String {
    let reply = post(router, &rpc(9, "tools/call", json!({"name": name, "arguments": arguments}))).await;
    assert_eq!(reply.status, 200, "{name}: {}", reply.text());
    let result = &reply.json()["result"];
    assert_eq!(result["isError"], true, "{name}: {result}");
    result["content"][0]["text"].as_str().unwrap().to_owned()
}

fn cell<'a>(rows: &'a Value, row: usize, column: &str) -> &'a Value {
    let at = rows["columns"]
        .as_array()
        .unwrap()
        .iter()
        .position(|c| c["name"] == column)
        .unwrap_or_else(|| panic!("no column {column} in {rows}"));
    &rows["rows"][row][at]
}

const SAMPLE_BODY: &str = r#"1970-01-01 commodity CNY
1970-01-01 commodity USD
1970-01-01 commodity AAPL
1970-01-01 open Assets:Cash
1970-01-01 open Assets:Broker
1970-01-01 open Expenses:Food
1970-01-01 open Income:CapGains

2024-01-01 * "Broker" "buy lot 1"
  Assets:Broker 10 AAPL {100 USD}
  Assets:Cash -1000 USD

2024-01-02 * "Broker" "buy lot 2"
  Assets:Broker 10 AAPL {120 USD}
  Assets:Cash -1200 USD

2024-02-01 09:30:00 * "Broker" "sell across two lots" #trades ^ord-1 ; header remark
  source: "broker-csv"
  ! Assets:Broker -15 AAPL {} @@ 2250 USD ; sold across lots
    lot_note: "fifo"
  Assets:Cash 2250 USD
  Income:CapGains

2024-02-05 * #no-narr
  Expenses:Food 30 CNY
  Assets:Cash

2024-02-06 * "EmptyNarration" ""
  Expenses:Food 40 CNY
  Assets:Cash
"#;

#[tokio::test]
async fn get_transaction_returns_lossless_written_postings_narration_null_vs_empty_and_edit_drops_text() {
    let dir = ledger_with("zhang:mcp", "", SAMPLE_BODY);
    let (router, _) = serving(&dir, &Settings::default()).await;

    let txns = structured(&router, "transactions", json!({"payee": "Broker"})).await;
    let sell_id = cell(&txns, 0, "id").as_str().unwrap().to_owned();
    let sell_ver = cell(&txns, 0, "version").as_str().unwrap().to_owned();

    let detail = structured(&router, "get_transaction", json!({"id": sell_id})).await;
    assert_eq!(detail["id"], sell_id);
    assert_eq!(detail["version"], sell_ver);
    assert_eq!(detail["file"], "main.zhang");
    assert_eq!(detail["date"], "2024-02-01T09:30:00");
    assert_eq!(detail["has_time"], true);
    assert_eq!(detail["flag"], "*");
    assert_eq!(detail["payee"], "Broker");
    assert_eq!(detail["narration"], "sell across two lots");
    assert_eq!(detail["tags"], json!(["trades"]));
    assert_eq!(detail["links"], json!(["ord-1"]));
    assert_eq!(detail["metas"], json!([{"key": "source", "value": "broker-csv"}]));
    assert_eq!(detail["edit_drops_text"], true);
    assert!(detail["raw_text"].as_str().unwrap().contains("header remark"));

    // Unsplit written_postings: 3 written postings (NOT 4 booked lot legs!), preserving `{}`, `@@`, `; comment`, `!`, metas
    let postings = detail["written_postings"].as_array().unwrap();
    assert_eq!(postings.len(), 3, "{postings:?}");
    assert_eq!(postings[0]["account"], "Assets:Broker");
    assert_eq!(postings[0]["amount"], "-15");
    assert_eq!(postings[0]["currency"], "AAPL");
    assert_eq!(postings[0]["cost"], "{ }");
    assert_eq!(postings[0]["price"], "@@ 2250 USD");
    assert_eq!(postings[0]["comment"], "sold across lots");
    assert_eq!(postings[0]["flag"], "!");
    assert_eq!(postings[0]["metas"], json!([{"key": "lot_note", "value": "fifo"}]));
    // Inferred posting has null amount & currency
    assert_eq!(postings[2]["account"], "Income:CapGains");
    assert!(postings[2]["amount"].is_null());
    assert!(postings[2]["currency"].is_null());

    // Distinguish narration: null vs narration: "" and has_time: false
    let no_narr = structured(&router, "transactions", json!({"tags": ["no-narr"]})).await;
    let no_narr_detail = structured(&router, "get_transaction", json!({"id": cell(&no_narr, 0, "id")})).await;
    assert_eq!(no_narr_detail["date"], "2024-02-05");
    assert_eq!(no_narr_detail["has_time"], false);
    assert!(no_narr_detail["narration"].is_null(), "{no_narr_detail}");

    let empty_narr = structured(&router, "transactions", json!({"payee": "EmptyNarration"})).await;
    let empty_narr_detail = structured(&router, "get_transaction", json!({"id": cell(&empty_narr, 0, "id")})).await;
    assert_eq!(empty_narr_detail["narration"], "");

    // Unknown UUID returns a clean tool error
    let missing = error_text(&router, "get_transaction", json!({"id": "00000000-0000-0000-0000-000000000000"})).await;
    assert!(missing.contains("no transaction found"), "{missing}");
}

#[tokio::test]
async fn edit_and_delete_tools_are_orthogonally_gated_and_hidden_from_tools_list_and_instructions() {
    // 1. Append-only grant: neither edit nor delete is listed or mentioned in instructions
    let append_only = ledger_with("zhang:mcp", "  allowed_writes: \"transaction\"\n", SAMPLE_BODY);
    let (router, _) = serving(&append_only, &writable()).await;
    let names = tool_names(&router).await;
    assert!(!names.contains(&"preview_edit_transaction".to_owned()), "{names:?}");
    assert!(!names.contains(&"edit_transaction".to_owned()), "{names:?}");
    assert!(!names.contains(&"delete_transaction".to_owned()), "{names:?}");
    let inst = instructions(&router).await;
    assert!(!inst.contains("edit_transaction") && !inst.contains("delete_transaction"), "{inst}");

    // Calling hidden tools returns JSON-RPC -32602 Unknown tool
    for hidden in ["preview_edit_transaction", "edit_transaction", "delete_transaction"] {
        let reply = post(&router, &rpc(2, "tools/call", json!({"name": hidden, "arguments": {}}))).await;
        assert_eq!(reply.json()["error"]["code"], -32602, "{hidden}");
    }

    // 2. Edit granted, delete NOT granted: edit tools listed with proper annotations; delete strictly hidden
    let edit_only = ledger_with("zhang:mcp", "  allowed_writes: \"transaction_edit\"\n", SAMPLE_BODY);
    let (router, _) = serving(&edit_only, &writable()).await;
    let list = tools_list(&router).await;
    let find = |name: &str| list.iter().find(|t| t["name"] == name).cloned();
    let prev_edit = find("preview_edit_transaction").expect("preview_edit_transaction listed");
    let commit_edit = find("edit_transaction").expect("edit_transaction listed");
    assert!(find("delete_transaction").is_none(), "delete_transaction must stay hidden");
    assert_eq!(
        prev_edit["annotations"],
        json!({"readOnlyHint": true, "destructiveHint": false, "idempotentHint": true, "openWorldHint": false})
    );
    assert_eq!(
        commit_edit["annotations"],
        json!({"readOnlyHint": false, "destructiveHint": true, "idempotentHint": false, "openWorldHint": false})
    );
    let inst = instructions(&router).await;
    assert!(inst.contains("preview_edit_transaction") && inst.contains("edit_transaction"), "{inst}");
    assert!(!inst.contains("delete_transaction"), "delete must not appear in instructions: {inst}");

    // 3. Delete granted too: delete_transaction listed with destructiveHint: true and described in instructions
    let both = ledger_with(
        "zhang:mcp",
        "  allowed_writes: \"transaction_edit\"\n  allowed_writes: \"transaction_delete\"\n",
        SAMPLE_BODY,
    );
    let (router, _) = serving(&both, &writable()).await;
    let list = tools_list(&router).await;
    let delete_tool = list.iter().find(|t| t["name"] == "delete_transaction").expect("delete listed");
    assert_eq!(
        delete_tool["annotations"],
        json!({"readOnlyHint": false, "destructiveHint": true, "idempotentHint": false, "openWorldHint": false})
    );
    let inst = instructions(&router).await;
    assert!(inst.contains("delete_transaction") && inst.contains("get_transaction"), "{inst}");
}

#[tokio::test]
async fn mcp_edit_flow_does_not_add_write_tag_distinguishes_null_vs_omitted_and_deletes_cleanly() {
    let dir = ledger_with(
        "zhang:mcp",
        "  allowed_writes: \"transaction_edit\"\n  allowed_writes: \"transaction_delete\"\n",
        SAMPLE_BODY,
    );
    let (router, reload) = serving(&dir, &writable()).await;

    let txns = structured(&router, "transactions", json!({"payee": "Broker"})).await;
    let sell_id = cell(&txns, 0, "id").as_str().unwrap().to_owned();
    let sell_detail = structured(&router, "get_transaction", json!({"id": sell_id})).await;
    let sell_ver = sell_detail["version"].as_str().unwrap().to_owned();

    // Preview edit: keep `tags` explicit without #mcp (must NOT auto-add #mcp!), clear posting comment & narration via null,
    // keep posting cost/price/flag/metas by omitting them!
    let edit_args = json!({
        "id": sell_id,
        "version": sell_ver,
        "date": "2024-02-01 09:30:00",
        "payee": "Broker",
        "narration": null,
        "tags": ["reviewed"],
        "postings": [
            {"account": "Assets:Broker", "amount": "-15", "currency": "AAPL", "comment": null},
            {"account": "Assets:Cash", "amount": "2250", "currency": "USD"},
            {"account": "Income:CapGains", "amount": null}
        ]
    });
    let prev = structured(&router, "preview_edit_transaction", edit_args.clone()).await;
    assert_eq!(prev["ok"], true, "{prev}");
    assert_eq!(prev["edit_drops_text"], true);
    assert!(prev["original_text"].as_str().unwrap().contains("sold across lots"));
    let new_text = prev["text"].as_str().unwrap().to_owned();
    assert!(!new_text.contains("#mcp"), "edits must never auto-add write_tag: {new_text}");
    assert!(new_text.contains("#reviewed"), "{new_text}");
    assert!(!new_text.contains("sell across two lots"), "null cleared narration: {new_text}");
    assert!(!new_text.contains("sold across lots"), "null cleared posting comment: {new_text}");
    assert!(
        new_text.contains("! Assets:Broker -15 AAPL { } @@ 2250 USD"),
        "omitted posting fields kept: {new_text}"
    );
    assert!(new_text.contains("lot_note: \"fifo\""), "omitted posting metas kept: {new_text}");
    assert!(new_text.contains("source: \"broker-csv\""), "omitted txn metas kept: {new_text}");

    let token = prev["token"].as_str().unwrap().to_owned();
    let mut commit_args = edit_args;
    commit_args["token"] = json!(token);
    let edited = structured(&router, "edit_transaction", commit_args).await;
    assert_eq!(edited["updated"], true, "{edited}");
    assert_eq!(edited["id"], sell_id);
    assert!(edited["version"].as_str().is_some_and(|v| v.len() == 64 && v != sell_ver));
    assert!(edited["notice"].as_str().unwrap().contains("shifts byte offsets"));
    reload.reload_and_wait().await.unwrap();

    // Now delete the `#no-narr` transaction in one step
    let no_narr = structured(&router, "transactions", json!({"tags": ["no-narr"]})).await;
    let del_id = cell(&no_narr, 0, "id").as_str().unwrap().to_owned();
    let del_ver = cell(&no_narr, 0, "version").as_str().unwrap().to_owned();
    let deleted = structured(&router, "delete_transaction", json!({"id": del_id, "version": del_ver})).await;
    assert_eq!(deleted["deleted"], true, "{deleted}");
    assert_eq!(deleted["id"], del_id);
    assert_eq!(deleted["file"], "main.zhang");
    assert!(deleted["deleted_text"].as_str().unwrap().contains("#no-narr"));
    assert!(deleted["notice"].as_str().unwrap().contains("shifts byte offsets"));
    reload.reload_and_wait().await.unwrap();

    let after_del = structured(&router, "transactions", json!({"tags": ["no-narr"]})).await;
    assert_eq!(after_del["row_count"], 0);
}

#[tokio::test]
async fn host_v032_without_edit_delete_hides_get_transaction_and_edit_delete_tools() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("plugins")).unwrap();
    let prelude = r#"
local _orig_config = zhang.config
function zhang.config(key)
  if key == "zhang.host_version" then return "0.3.2" end
  if key == "zhang.supported_writes" then return '["transaction","open","price"]' end
  return _orig_config(key)
end
"#;
    let wrapped = format!("{prelude}\n{}", std::fs::read_to_string(script()).unwrap());
    std::fs::write(dir.path().join("plugins/mcp.lua"), wrapped).unwrap();
    let ledger = format!(
        "option \"features.plugin\" \"true\"\noption \"operating_currency\" \"CNY\"\n\
         plugin \"plugins/mcp.lua\"\n  allowed_writes: \"transaction\"\n  allowed_writes: \"transaction_edit\"\n  allowed_writes: \"transaction_delete\"\n\
         {SAMPLE_BODY}"
    );
    std::fs::write(dir.path().join("main.zhang"), ledger).unwrap();

    let (router, _) = serving(&dir, &writable()).await;
    let names = tool_names(&router).await;
    assert!(!names.contains(&"get_transaction".to_owned()), "{names:?}");
    assert!(!names.contains(&"preview_edit_transaction".to_owned()), "{names:?}");
    assert!(!names.contains(&"edit_transaction".to_owned()), "{names:?}");
    assert!(!names.contains(&"delete_transaction".to_owned()), "{names:?}");
    // `transactions` still works on 0.3.2 without selecting `version`
    let txns = structured(&router, "transactions", json!({"payee": "Broker"})).await;
    assert_eq!(txns["row_count"], 3);
    let col_names: Vec<&str> = txns["columns"].as_array().unwrap().iter().map(|c| c["name"].as_str().unwrap()).collect();
    assert!(!col_names.contains(&"version"), "{col_names:?}");
}

#[tokio::test]
async fn mcp_edit_requires_explicit_currency_and_amount_and_handles_account_rename() {
    let body = r#"1970-01-01 commodity CNY
1970-01-01 commodity USD
1970-01-01 open Assets:Cash
1970-01-01 open Expenses:Food
1970-01-01 open Expenses:Dining

2024-03-01 * "Cafe" "usd coffee"
  ! Expenses:Food 10 USD ; keep me
    receipt: "r-42"
  Assets:Cash -10 USD
"#;
    // Operating currency is CNY while the transaction is in USD.
    let dir = ledger_with("zhang:mcp", "  allowed_writes: \"transaction_edit\"\n", body);
    let (router, _) = serving(&dir, &writable()).await;

    let txns = structured(&router, "transactions", json!({"payee": "Cafe"})).await;
    let id = cell(&txns, 0, "id").as_str().unwrap().to_owned();
    let version = cell(&txns, 0, "version").as_str().unwrap().to_owned();

    // 1. Omitting `currency` on a posting with `amount` MUST fail instead of silently defaulting to CNY!
    let missing_currency = error_text(
        &router,
        "preview_edit_transaction",
        json!({
            "id": id,
            "version": version,
            "date": "2024-03-01",
            "payee": "Cafe",
            "narration": "updated",
            "postings": [
                {"account": "Expenses:Food", "amount": "10"},
                {"account": "Assets:Cash", "amount": "-10"}
            ]
        }),
    )
    .await;
    assert!(
        missing_currency.contains("currency") && missing_currency.contains("required"),
        "{missing_currency}"
    );

    // 2. Omitting `amount` (not explicit null) MUST fail instead of silently turning it into an inferred posting!
    let missing_amount = error_text(
        &router,
        "preview_edit_transaction",
        json!({
            "id": id,
            "version": version,
            "date": "2024-03-01",
            "payee": "Cafe",
            "narration": "updated",
            "postings": [
                {"account": "Expenses:Food", "amount": "10", "currency": "USD"},
                {"account": "Assets:Cash"}
            ]
        }),
    )
    .await;
    assert!(missing_amount.contains("amount") && missing_amount.contains("required"), "{missing_amount}");

    // 3. Explicit `amount: null` IS accepted for the inferred posting.
    let inferred = structured(
        &router,
        "preview_edit_transaction",
        json!({
            "id": id,
            "version": version,
            "date": "2024-03-01",
            "payee": "Cafe",
            "narration": "updated",
            "postings": [
                {"account": "Expenses:Food", "amount": "10", "currency": "USD"},
                {"account": "Assets:Cash", "amount": null}
            ]
        }),
    )
    .await;
    assert_eq!(inferred["ok"], true, "{inferred}");
    assert!(inferred["text"].as_str().unwrap().contains("Expenses:Food 10 USD"), "{inferred}");

    // 4. Renaming `account` with full fields from `get_transaction` preserves flag/comment/metas;
    //    renaming without them does not match the old account (documented behavior).
    let renamed_full = structured(
        &router,
        "preview_edit_transaction",
        json!({
            "id": id,
            "version": version,
            "date": "2024-03-01",
            "payee": "Cafe",
            "narration": "reclassified",
            "postings": [
                {
                    "account": "Expenses:Dining",
                    "amount": "10",
                    "currency": "USD",
                    "flag": "!",
                    "comment": "keep me",
                    "metas": [{"key": "receipt", "value": "r-42"}]
                },
                {"account": "Assets:Cash", "amount": "-10", "currency": "USD"}
            ]
        }),
    )
    .await;
    assert_eq!(renamed_full["ok"], true, "{renamed_full}");
    let full_text = renamed_full["text"].as_str().unwrap();
    assert!(full_text.contains("! Expenses:Dining 10 USD ; keep me"), "{full_text}");
    assert!(full_text.contains("receipt: \"r-42\""), "{full_text}");
}

#[tokio::test]
async fn mcp_delete_and_readd_same_transaction_clears_tombstone_and_twin_error_forbids_retry() {
    let body = r#"1970-01-01 commodity CNY
1970-01-01 open Assets:Cash
1970-01-01 open Expenses:Food

2024-03-01 * "TwinShop" "same"
  Expenses:Food 12 CNY
  Assets:Cash -12 CNY

2024-03-01 * "TwinShop" "same"
  Expenses:Food 12 CNY
  Assets:Cash -12 CNY
"#;
    let dir = ledger_with(
        "zhang:mcp",
        "  allowed_writes: \"transaction\"\n  allowed_writes: \"transaction_edit\"\n  allowed_writes: \"transaction_delete\"\n",
        body,
    );
    let (router, reload) = serving(&dir, &writable()).await;

    // Part A (M3 trigger a): add a transaction at EOF, delete it, re-add the exact same transaction,
    // then edit it -> MUST succeed (append clears the matching tombstone for the newly written entry).
    let add_args = json!({
        "date": "2024-03-05",
        "payee": "RestoredShop",
        "narration": "lunch",
        "postings": [
            {"account": "Expenses:Food", "amount": "25", "currency": "CNY"},
            {"account": "Assets:Cash", "amount": "-25", "currency": "CNY"}
        ]
    });
    let prev_add = structured(&router, "preview_transaction", add_args.clone()).await;
    let mut commit_add = add_args.clone();
    commit_add["token"] = prev_add["token"].clone();
    structured(&router, "add_transaction", commit_add).await;
    reload.reload_and_wait().await.unwrap();

    let added = structured(&router, "transactions", json!({"payee": "RestoredShop"})).await;
    let added_id = cell(&added, 0, "id").as_str().unwrap().to_owned();
    let added_ver = cell(&added, 0, "version").as_str().unwrap().to_owned();

    // Delete the EOF transaction (records tombstone for (added_id, added_ver))
    let deleted = structured(&router, "delete_transaction", json!({"id": added_id, "version": added_ver})).await;
    assert_eq!(deleted["deleted"], true);
    reload.reload_and_wait().await.unwrap();

    // Re-add the EXACT same transaction at EOF (lands at the same offset -> same id & same version!)
    let prev_readd = structured(&router, "preview_transaction", add_args.clone()).await;
    let mut commit_readd = add_args;
    commit_readd["token"] = prev_readd["token"].clone();
    structured(&router, "add_transaction", commit_readd).await;
    reload.reload_and_wait().await.unwrap();

    let readded = structured(&router, "transactions", json!({"payee": "RestoredShop"})).await;
    let readded_id = cell(&readded, 0, "id").as_str().unwrap().to_owned();
    let readded_ver = cell(&readded, 0, "version").as_str().unwrap().to_owned();
    assert_eq!(readded_id, added_id, "re-added EOF transaction lands at the same offset/id");
    assert_eq!(readded_ver, added_ver, "re-added transaction has the same content/version");

    // Editing the re-added transaction MUST succeed (not blocked by its own earlier tombstone!)
    let edit_readded = json!({
        "id": readded_id,
        "version": readded_ver,
        "date": "2024-03-05",
        "payee": "RestoredShop",
        "narration": "lunch updated",
        "postings": [
            {"account": "Expenses:Food", "amount": "25", "currency": "CNY"},
            {"account": "Assets:Cash", "amount": "-25", "currency": "CNY"}
        ]
    });
    let prev_edit = structured(&router, "preview_edit_transaction", edit_readded.clone()).await;
    assert_eq!(prev_edit["ok"], true, "{prev_edit}");
    let mut commit_edit = edit_readded;
    commit_edit["token"] = prev_edit["token"].clone();
    let edited = structured(&router, "edit_transaction", commit_edit).await;
    assert_eq!(edited["updated"], true, "{edited}");
    reload.reload_and_wait().await.unwrap();

    // Part B (M3 trigger b): delete one of two adjacent identical twins; attempting to delete the shifted
    // twin via MCP MUST return a tombstone error that forbids retrying (no misleading retry hint!).
    let twins = structured(&router, "transactions", json!({"payee": "TwinShop"})).await;
    assert_eq!(twins["row_count"], 2);
    // `transactions` orders newest/highest seq first; pick the first in file (row 1) so row 0 shifts into its offset
    let first_twin_id = cell(&twins, 1, "id").as_str().unwrap().to_owned();
    let twin_ver = cell(&twins, 1, "version").as_str().unwrap().to_owned();
    let del_first = structured(&router, "delete_transaction", json!({"id": first_twin_id, "version": twin_ver})).await;
    assert_eq!(del_first["deleted"], true);
    reload.reload_and_wait().await.unwrap();

    let shifted = structured(&router, "transactions", json!({"payee": "TwinShop"})).await;
    assert_eq!(shifted["row_count"], 1);
    assert_eq!(cell(&shifted, 0, "id").as_str().unwrap(), first_twin_id);
    let err_msg = error_text(&router, "delete_transaction", json!({"id": first_twin_id, "version": twin_ver})).await;
    assert!(err_msg.contains("tombstone"), "{err_msg}");
    assert!(err_msg.contains("Do not retry"), "{err_msg}");
    assert!(
        err_msg.contains("edit this twin transaction in the web UI, or delete it directly in the ledger file"),
        "{err_msg}"
    );
    assert!(!err_msg.contains("wait briefly"), "must not tell model to retry: {err_msg}");
}
