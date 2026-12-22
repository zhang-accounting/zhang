//! Host-level integration tests for in-place `transaction_edit` and `transaction_delete` plugin
//! writes, `#transactions.version` / `#entries.version`, and the `journals.transaction` builtin.

use std::path::Path;
use std::str::FromStr;
use std::sync::Arc;

use axum::http::Method;
use axum::routing::{any, get, post};
use axum::Router;
use bigdecimal::BigDecimal;
use chrono::NaiveDate;
use serde_json::{json, Value};
use tokio::sync::RwLock;
use zhang_ast::amount::Amount;
use zhang_ast::{Account, Date, Directive, Flag, Posting, SpanInfo, Spanned, Transaction, ZhangString};
use zhang_core::clock::Clock;
use zhang_core::ledger::Ledger;
use zhang_core::plugin_policy::{PluginLevel, PluginPolicy};
use zhang_core::utils::string_::escape_with_quote;
use zhang_server::broadcast::Broadcaster;
use zhang_server::routes::plugin_router::{route_to_plugin, PluginRouteState, ROUTE};
use zhang_server::routes::query::run_query;
use zhang_server::routes::transaction::{create_new_transaction, get_journals};
use zhang_server::state::SharedLedger;
use zhang_server::{start_reload_listener, ReloadSender};
use zhang_testkit::fixtures::data_source_for;
use zhang_testkit::http::{json_request, send};
use zhang_testkit::ledger::Scratch;

const WAT_FIXTURE: &str = include_str!("../../../zhang-core/tests/plugins/router_write.wat");
const APPEND_DIRECTIVE: &str = include_str!("../fixtures/plugins/append_directive.wat");

fn ledger_with(main: &str, declared: &str, granted: &[&str], body: &str) -> Scratch {
    let scratch = Scratch::with_main(main, "");
    std::fs::write(scratch.dir().join("router_write.wat"), WAT_FIXTURE).unwrap();
    let mut content = format!(
        "option \"features.plugin\" \"true\"\noption \"operating_currency\" \"USD\"\nplugin \"{}\"\n  writes: \"{}\"\n  timeout: \"20s\"\n",
        scratch.dir().join("router_write.wat").display(),
        declared.replace('"', "\\\"")
    );
    for grant in granted {
        content.push_str(&format!("  allowed_writes: \"{grant}\"\n"));
    }
    content.push_str(body);
    scratch.write(main, &content);
    scratch
}

async fn server(scratch: &Scratch, reloads: bool) -> (Router, Arc<RwLock<Ledger>>, Arc<ReloadSender>) {
    let policy = PluginPolicy {
        level: PluginLevel::Write,
        ..PluginPolicy::default()
    };
    let source = data_source_for(scratch.main());
    let ledger = Ledger::load_with_policy(scratch.dir().to_path_buf(), scratch.main().to_owned(), source, Clock::System, Arc::new(policy))
        .unwrap_or_else(|error| panic!("ledger should load: {error}"));
    let ledger = Arc::new(RwLock::new(ledger));
    let (sender, receiver) = tokio::sync::mpsc::channel(8);
    let reload_sender = Arc::new(ReloadSender::new(sender));
    if reloads {
        start_reload_listener(ledger.clone(), Broadcaster::create(), reload_sender.clone(), receiver);
    } else {
        std::mem::forget(receiver);
    }
    let router = Router::new()
        .route(ROUTE, any(route_to_plugin))
        .route("/api/transactions", post(create_new_transaction))
        .route("/api/journals", get(get_journals))
        .route("/api/query", post(run_query))
        .with_state(PluginRouteState::new(SharedLedger(ledger.clone()), reload_sender.clone()));
    (router, ledger, reload_sender)
}

async fn preview(router: &Router, directives: Value) -> Value {
    let reply = send(
        router,
        json_request(Method::POST, "/api/plugins/router-write/preview", &[], Some(&json!({"directives": directives}))),
    )
    .await;
    assert_eq!(reply.status, 200, "{}", reply.text());
    reply.json()
}

async fn commit(router: &Router, directives: Value, token: &Value) -> Value {
    let body = json!({"directives": directives, "token": token});
    let reply = send(router, json_request(Method::POST, "/api/plugins/router-write/commit", &[], Some(&body))).await;
    assert_eq!(reply.status, 200, "{}", reply.text());
    reply.json()
}

fn ok(answer: &Value) -> &Value {
    assert!(answer["Ok"].is_object(), "{answer}");
    &answer["Ok"]
}

fn err(answer: &Value) -> (String, String) {
    assert!(answer["Err"].is_object(), "{answer}");
    (
        answer["Err"]["kind"].as_str().unwrap().to_owned(),
        answer["Err"]["message"].as_str().unwrap().to_owned(),
    )
}

async fn bql(router: &Router, query: &str) -> Value {
    let reply = send(router, json_request(Method::POST, "/api/query", &[], Some(&json!({"query": query})))).await;
    assert_eq!(reply.status, 200, "{}", reply.text());
    reply.json()["data"].clone()
}

fn read(dir: &Path, relative: &str) -> String {
    std::fs::read_to_string(dir.join(relative)).unwrap_or_else(|error| panic!("{relative}: {error}"))
}

#[tokio::test]
async fn version_column_is_populated_on_transactions_and_entries_and_null_for_non_transactions() {
    let body = r#"1970-01-01 open Assets:Cash
1970-01-01 open Expenses:Food USD
2026-01-05 * "Cafe" "latte"
  Expenses:Food 5 USD
  Assets:Cash
"#;
    let scratch = ledger_with("main.zhang", r#"["transaction_edit"]"#, &["transaction_edit"], body);
    let (router, _, _) = server(&scratch, false).await;

    let txns = bql(&router, "SELECT id, version, payee FROM #transactions").await;
    assert_eq!(txns["rows"].as_array().unwrap().len(), 1);
    let id = txns["rows"][0][0].as_str().unwrap();
    let version = txns["rows"][0][1].as_str().unwrap();
    assert_eq!(version.len(), 64);

    // Matches /api/journals version identically
    let journals = send(&router, json_request(Method::GET, "/api/journals", &[], None)).await.json();
    assert_eq!(journals["data"]["records"][0]["id"], id);
    assert_eq!(journals["data"]["records"][0]["version"], version);

    // #entries has version for transactions and NULL for open directives
    let entries = bql(&router, "SELECT type, version FROM #entries ORDER BY seq").await;
    for row in entries["rows"].as_array().unwrap() {
        if row[0] == "transaction" {
            assert_eq!(row[1], version);
        } else {
            assert!(row[1].is_null(), "non-transaction should have NULL version: {row}");
        }
    }
}

#[tokio::test]
async fn edit_preserves_omitted_fields_clears_explicit_nulls_and_detects_dropped_comments() {
    let body = r#"1970-01-01 open Assets:Cash
1970-01-01 open Expenses:Food USD
2026-02-10 * "Cafe" "lunch" #food ^inv-1 ; header note
  note: "team"
  ; standalone comment
  ! Expenses:Food 10 USD ; tasty
    rating: "5"
  Assets:Cash -10 USD
"#;
    let scratch = ledger_with("main.zhang", r#"["transaction_edit"]"#, &["transaction_edit"], body);
    let (router, _, reload_sender) = server(&scratch, true).await;

    let txns = bql(&router, "SELECT id, version FROM #transactions").await;
    let id = txns["rows"][0][0].as_str().unwrap().to_owned();
    let version = txns["rows"][0][1].as_str().unwrap().to_owned();

    // 1. Edit omitting narration, tags, links, metas, and posting flag/comment/metas: all preserved!
    //    Also confirms edit_drops_text == true because of the header + standalone comments.
    let edit_keep = json!([{
        "kind": "transaction_edit",
        "id": id,
        "version": version,
        "datetime": "2026-02-10",
        "payee": "Blue Bottle",
        "postings": [
            {"account": "Expenses:Food", "unit": {"number": "10", "commodity": "USD"}},
            {"account": "Assets:Cash", "unit": {"number": "-10", "commodity": "USD"}}
        ]
    }]);
    let prev = ok(&preview(&router, edit_keep.clone()).await).clone();
    assert_eq!(prev["ok"], true, "{prev}");
    let entry = &prev["entries"][0];
    assert_eq!(entry["id"], id);
    assert_eq!(entry["edit_drops_text"], true);
    assert!(entry["original_text"].as_str().unwrap().contains("header note"), "{entry}");
    let text = entry["text"].as_str().unwrap();
    assert!(text.contains("\"Blue Bottle\" \"lunch\" #food ^inv-1"), "{text}");
    assert!(text.contains("note: \"team\""), "{text}");
    assert!(text.contains("! Expenses:Food 10 USD ; tasty"), "{text}");
    assert!(text.contains("rating: \"5\""), "{text}");

    // 2. Edit explicitly passing null for narration, tags, links, metas, posting comment/flag/metas: all cleared!
    let edit_clear = json!([{
        "kind": "transaction_edit",
        "id": id,
        "version": version,
        "datetime": "2026-02-10",
        "payee": "Blue Bottle",
        "narration": null,
        "tags": null,
        "links": null,
        "metas": null,
        "postings": [
            {
                "account": "Expenses:Food",
                "unit": {"number": "12", "commodity": "USD"},
                "comment": null,
                "flag": null,
                "metas": null
            },
            {"account": "Assets:Cash", "unit": {"number": "-12", "commodity": "USD"}}
        ]
    }]);
    let prev_clear = ok(&preview(&router, edit_clear.clone()).await).clone();
    assert_eq!(prev_clear["ok"], true, "{prev_clear}");
    let cleared_text = prev_clear["entries"][0]["text"].as_str().unwrap();
    assert_eq!(cleared_text, "2026-02-10 * \"Blue Bottle\" \"\"\n  Expenses:Food 12 USD\n  Assets:Cash -12 USD");

    let committed = ok(&commit(&router, edit_clear, &prev_clear["token"]).await).clone();
    assert_eq!(committed["id"], id);
    let new_version = committed["version"].as_str().unwrap().to_owned();
    assert_ne!(new_version, version);
    reload_sender.reload_and_wait().await.unwrap();

    let after = bql(&router, "SELECT id, version FROM #transactions").await;
    assert_eq!(after["rows"][0][0], id);
    assert_eq!(after["rows"][0][1], new_version);
    assert!(read(scratch.dir(), "main.zhang").contains("Expenses:Food 12 USD"));
}

#[tokio::test]
async fn edit_a_to_b_to_a_clears_new_version_tombstone_preventing_false_conflict() {
    let body = r#"1970-01-01 open Assets:Cash
1970-01-01 open Expenses:Food USD
2026-02-10 * "Cafe" "A"
  Expenses:Food 10 USD
  Assets:Cash -10 USD
"#;
    let scratch = ledger_with("main.zhang", r#"["transaction_edit"]"#, &["transaction_edit"], body);
    let (router, _, reload_sender) = server(&scratch, true).await;

    let edit_narration = |id: &str, version: &str, narration: &str| {
        json!([{
            "kind": "transaction_edit",
            "id": id,
            "version": version,
            "datetime": "2026-02-10",
            "payee": "Cafe",
            "narration": narration,
            "postings": [
                {"account": "Expenses:Food", "unit": {"number": "10", "commodity": "USD"}},
                {"account": "Assets:Cash", "unit": {"number": "-10", "commodity": "USD"}}
            ]
        }])
    };

    let txns = bql(&router, "SELECT id, version FROM #transactions").await;
    let id = txns["rows"][0][0].as_str().unwrap().to_owned();
    let v_a = txns["rows"][0][1].as_str().unwrap().to_owned();

    // A -> B
    let b_batch = edit_narration(&id, &v_a, "B");
    let prev_b = ok(&preview(&router, b_batch.clone()).await).clone();
    let comm_b = ok(&commit(&router, b_batch, &prev_b["token"]).await).clone();
    let v_b = comm_b["version"].as_str().unwrap().to_owned();
    reload_sender.reload_and_wait().await.unwrap();

    // B -> A (back to original text & version v_a)
    let a_batch = edit_narration(&id, &v_b, "A");
    let prev_a = ok(&preview(&router, a_batch.clone()).await).clone();
    let comm_a = ok(&commit(&router, a_batch, &prev_a["token"]).await).clone();
    assert_eq!(comm_a["version"], v_a);
    reload_sender.reload_and_wait().await.unwrap();

    // A -> C MUST succeed (tombstone for (id, v_a) was removed immediately when B -> A committed)
    let c_batch = edit_narration(&id, &v_a, "C");
    let prev_c = ok(&preview(&router, c_batch.clone()).await).clone();
    assert_eq!(prev_c["ok"], true, "{prev_c}");
    ok(&commit(&router, c_batch, &prev_c["token"]).await);
    reload_sender.reload_and_wait().await.unwrap();
    assert!(read(scratch.dir(), "main.zhang").contains("\"Cafe\" \"C\""));
}

#[tokio::test]
async fn delete_twin_records_tombstone_and_blocks_duplicate_delete_of_shifted_twin() {
    let body = r#"1970-01-01 open Assets:Cash
1970-01-01 open Expenses:Food USD

2026-02-10 * "Cafe" "coffee"
  Expenses:Food 5 USD
  Assets:Cash -5 USD

2026-02-10 * "Cafe" "coffee"
  Expenses:Food 5 USD
  Assets:Cash -5 USD
"#;
    let scratch = ledger_with("main.zhang", r#"["transaction_delete"]"#, &["transaction_delete"], body);
    let (router, _, reload_sender) = server(&scratch, true).await;

    let txns = bql(&router, "SELECT id, version FROM #transactions ORDER BY seq").await;
    assert_eq!(txns["rows"].as_array().unwrap().len(), 2);
    let first_id = txns["rows"][0][0].as_str().unwrap().to_owned();
    let version = txns["rows"][0][1].as_str().unwrap().to_owned();
    assert_eq!(txns["rows"][1][1], version, "twins share the same content version");

    let delete_first = json!([{"kind": "transaction_delete", "id": first_id, "version": version}]);
    let prev = ok(&preview(&router, delete_first.clone()).await).clone();
    assert_eq!(prev["entries"][0]["id"], first_id);
    assert!(prev["entries"][0]["original_text"].as_str().unwrap().contains("coffee"));
    let comm = ok(&commit(&router, delete_first.clone(), &prev["token"]).await).clone();
    assert_eq!(comm["id"], first_id);
    assert!(comm.get("version").is_none());
    reload_sender.reload_and_wait().await.unwrap();

    // The second twin shifted into the exact same span.start and now has `first_id` and `version`!
    let remaining = bql(&router, "SELECT id, version FROM #transactions").await;
    assert_eq!(remaining["rows"].as_array().unwrap().len(), 1);
    assert_eq!(remaining["rows"][0][0], first_id);
    assert_eq!(remaining["rows"][0][1], version);

    // Retrying the delete with the tombstoned (first_id, version) MUST conflict with a non-retryable plugin tombstone message
    let (kind, message) = err(&preview(&router, delete_first).await);
    assert_eq!(kind, "conflict");
    assert!(message.starts_with("tombstone:"), "{message}");
    assert!(message.contains("deleted or replaced lately"), "{message}");
    assert!(message.contains("edit it in the web UI, or delete it directly in the ledger file"), "{message}");
    assert!(
        !message.contains("If-Match"),
        "plugin error should not suggest REST If-Match workaround: {message}"
    );
    assert_eq!(read(scratch.dir(), "main.zhang").matches("\"coffee\"").count(), 1);
}

#[tokio::test]
async fn edit_and_delete_reject_external_file_change_pad_plugin_txn_and_idempotency_tampering() {
    let body = r#"1970-01-01 open Assets:Cash
1970-01-01 open Expenses:Food USD
1970-01-01 open Equity:Opening

2026-01-02 balance Assets:Cash 100 USD with pad Equity:Opening

2026-02-10 * "Cafe" "api-created"
  idempotency-key: "req-123"
  Expenses:Food 5 USD
  Assets:Cash -5 USD
"#;
    let scratch = ledger_with(
        "main.zhang",
        r#"["transaction_edit","transaction_delete"]"#,
        &["transaction_edit", "transaction_delete"],
        body,
    );
    let (router, _, reload_sender) = server(&scratch, true).await;

    let txns = bql(&router, "SELECT id, version, flag, payee FROM #transactions ORDER BY seq").await;
    let rows = txns["rows"].as_array().unwrap();
    let pad_row = rows.iter().find(|r| r[2] == "P").expect("padding transaction");
    let api_row = rows.iter().find(|r| r[3] == "Cafe").expect("normal transaction");
    let pad_id = pad_row[0].as_str().unwrap().to_owned();
    let pad_ver = pad_row[1].as_str().unwrap().to_owned();
    let api_id = api_row[0].as_str().unwrap().to_owned();
    let api_ver = api_row[1].as_str().unwrap().to_owned();

    // 1. Padding transaction from `balance ... with pad` is refused for both edit and delete
    let (kind, msg) = err(&preview(&router, json!([{"kind": "transaction_delete", "id": pad_id, "version": pad_ver}])).await);
    assert_eq!(kind, "invalid");
    assert!(msg.contains("padding booked"), "{msg}");

    // 2. Tampering with or removing idempotency-key is refused; preserving it verbatim succeeds
    let base_edit = |metas: Value| {
        json!([{
            "kind": "transaction_edit",
            "id": api_id,
            "version": api_ver,
            "datetime": "2026-02-10",
            "payee": "Cafe",
            "narration": "edited",
            "metas": metas,
            "postings": [
                {"account": "Expenses:Food", "unit": {"number": "5", "commodity": "USD"}},
                {"account": "Assets:Cash", "unit": {"number": "-5", "commodity": "USD"}}
            ]
        }])
    };
    let (kind, msg) = err(&preview(&router, base_edit(json!([{"key": "idempotency-key", "value": "tampered"}]))).await);
    assert_eq!(kind, "invalid");
    assert!(msg.contains("idempotency-key"), "{msg}");
    let (kind, msg) = err(&preview(&router, base_edit(json!([]))).await);
    assert_eq!(kind, "invalid");
    assert!(msg.contains("idempotency-key"), "{msg}");
    let kept = base_edit(json!([{"key": "idempotency-key", "value": "req-123"}]));
    let prev = ok(&preview(&router, kept.clone()).await).clone();
    assert_eq!(prev["ok"], true, "{prev}");

    // 3. External file modification before commit maps get_unchanged to HostErrorKind::Conflict
    let main_path = scratch.dir().join("main.zhang");
    let disk_before = std::fs::read_to_string(&main_path).unwrap();
    std::fs::write(&main_path, disk_before.replace("api-created", "edited-on-disk")).unwrap();
    let (kind, msg) = err(&commit(&router, kept, &prev["token"]).await);
    assert_eq!(kind, "conflict");
    assert!(msg.contains("changed since the ledger was loaded"), "{msg}");
    // Restore original disk content and verify commit works cleanly after reload
    std::fs::write(&main_path, &disk_before).unwrap();
    reload_sender.reload_and_wait().await.unwrap();

    // 4. Stale version is refused with conflict
    let (kind, msg) = err(&preview(&router, json!([{"kind": "transaction_delete", "id": api_id, "version": "0".repeat(64)}])).await);
    assert_eq!(kind, "conflict");
    assert!(msg.contains("not the version"), "{msg}");

    // 5. Plugin-synthesized transaction is refused with invalid
    let synth_scratch = Scratch::with_main("main.zhang", "");
    std::fs::write(synth_scratch.dir().join("router_write.wat"), WAT_FIXTURE).unwrap();
    std::fs::write(synth_scratch.dir().join("append_directive.wat"), APPEND_DIRECTIVE).unwrap();
    let plugin_txn = Spanned::new(
        Directive::Transaction(Transaction {
            date: Date::Date(NaiveDate::from_ymd_opt(2026, 2, 11).unwrap()),
            flag: Some(Flag::Okay),
            payee: Some(ZhangString::quote("Synthetic")),
            narration: Some(ZhangString::quote("from plugin")),
            tags: Default::default(),
            links: Default::default(),
            postings: vec![
                Posting {
                    flag: None,
                    account: Account::from_str("Expenses:Food").unwrap(),
                    units: Some(Amount::new(BigDecimal::from(7), "USD")),
                    cost: None,
                    price: None,
                    comment: None,
                    meta: Default::default(),
                    written: None,
                },
                Posting {
                    flag: None,
                    account: Account::from_str("Assets:Cash").unwrap(),
                    units: Some(Amount::new(BigDecimal::from(-7), "USD")),
                    cost: None,
                    price: None,
                    comment: None,
                    meta: Default::default(),
                    written: None,
                },
            ],
            meta: Default::default(),
        }),
        SpanInfo::default(),
    );
    let directive_json = serde_json::to_string(&plugin_txn).unwrap();
    synth_scratch.write(
        "main.zhang",
        &format!(
            "option \"features.plugin\" \"true\"\noption \"operating_currency\" \"USD\"\n\
             plugin \"{}\"\n  directive: {}\n\
             plugin \"{}\"\n  writes: \"[\\\"transaction_edit\\\",\\\"transaction_delete\\\"]\"\n  allowed_writes: \"transaction_edit\"\n  allowed_writes: \"transaction_delete\"\n\
             1970-01-01 open Assets:Cash\n1970-01-01 open Expenses:Food\n",
            synth_scratch.dir().join("append_directive.wat").display(),
            escape_with_quote(&directive_json),
            synth_scratch.dir().join("router_write.wat").display()
        ),
    );
    let (synth_router, _, _) = server(&synth_scratch, false).await;
    let synth_txns = bql(&synth_router, "SELECT id, version FROM #transactions").await;
    assert_eq!(synth_txns["rows"].as_array().unwrap().len(), 1);
    let synth_id = synth_txns["rows"][0][0].as_str().unwrap().to_owned();
    assert!(synth_txns["rows"][0][1].is_null(), "plugin-synthesized transaction has NULL version");
    let (kind, msg) = err(&preview(
        &synth_router,
        json!([{"kind": "transaction_delete", "id": synth_id, "version": "a".repeat(64)}]),
    )
    .await);
    assert_eq!(kind, "invalid");
    assert!(msg.contains("plugin") || msg.contains("file"), "{msg}");
}

#[tokio::test]
async fn beancount_edit_preserves_bare_meta_and_time_position() {
    let body = r#"1970-01-01 open Assets:Cash
1970-01-01 open Expenses:Food USD

2026-02-10 * "Cafe" "morning"
  time: "08:30:00"
  count: 42
  Expenses:Food 5 USD
  Assets:Cash -5 USD
"#;
    let scratch = ledger_with("main.bean", r#"["transaction_edit"]"#, &["transaction_edit"], body);
    let (router, _, _) = server(&scratch, false).await;

    let txns = bql(&router, "SELECT id, version FROM #transactions").await;
    let id = txns["rows"][0][0].as_str().unwrap().to_owned();
    let version = txns["rows"][0][1].as_str().unwrap().to_owned();

    let edit = json!([{
        "kind": "transaction_edit",
        "id": id,
        "version": version,
        "datetime": "2026-02-10T08:30:00",
        "payee": "Cafe",
        "narration": "afternoon",
        "metas": [{"key": "count", "value": "42"}],
        "postings": [
            {"account": "Expenses:Food", "unit": {"number": "5", "commodity": "USD"}},
            {"account": "Assets:Cash", "unit": {"number": "-5", "commodity": "USD"}}
        ]
    }]);
    let prev = ok(&preview(&router, edit).await).clone();
    let text = prev["entries"][0]["text"].as_str().unwrap();
    // `time` stays in its original position before `count`, and bare `42` stays unquoted!
    assert_eq!(
        text,
        "2026-02-10 * \"Cafe\" \"afternoon\"\n  time: \"08:30:00\"\n  count: 42\n  Expenses:Food 5 USD\n  Assets:Cash -5 USD"
    );
}

#[tokio::test]
async fn external_file_change_on_edit_and_delete_commit_triggers_reload_without_manual_reload() {
    let body = r#"1970-01-01 open Assets:Cash
1970-01-01 open Expenses:Food USD

2026-02-10 * "Cafe" "original-one"
  Expenses:Food 5 USD
  Assets:Cash -5 USD

2026-02-11 * "Cafe" "original-two"
  Expenses:Food 6 USD
  Assets:Cash -6 USD
"#;
    let scratch = ledger_with(
        "main.zhang",
        r#"["transaction_edit","transaction_delete"]"#,
        &["transaction_edit", "transaction_delete"],
        body,
    );
    let policy = PluginPolicy {
        level: PluginLevel::Write,
        ..PluginPolicy::default()
    };
    let source = data_source_for(scratch.main());
    let ledger = Ledger::load_with_policy(scratch.dir().to_path_buf(), scratch.main().to_owned(), source, Clock::System, Arc::new(policy)).unwrap();
    let ledger = Arc::new(RwLock::new(ledger));
    let (sender, receiver) = tokio::sync::mpsc::channel(8);
    let reload_sender = Arc::new(ReloadSender::new(sender));
    let router = Router::new()
        .route(ROUTE, any(route_to_plugin))
        .route("/api/query", post(run_query))
        .with_state(PluginRouteState::new(SharedLedger(ledger.clone()), reload_sender.clone()));

    let txns = bql(&router, "SELECT id, version FROM #transactions ORDER BY seq").await;
    let first_id = txns["rows"][0][0].as_str().unwrap().to_owned();
    let first_ver = txns["rows"][0][1].as_str().unwrap().to_owned();

    // 1. Preview edit, externally modify the file, commit -> Conflict MUST mark write_pending + queue reload
    let edit_batch = json!([{
        "kind": "transaction_edit",
        "id": first_id,
        "version": first_ver,
        "datetime": "2026-02-10",
        "payee": "Cafe",
        "narration": "plugin-edit",
        "postings": [
            {"account": "Expenses:Food", "unit": {"number": "5", "commodity": "USD"}},
            {"account": "Assets:Cash", "unit": {"number": "-5", "commodity": "USD"}}
        ]
    }]);
    let prev = ok(&preview(&router, edit_batch.clone()).await).clone();
    let main_path = scratch.dir().join("main.zhang");
    let on_disk = std::fs::read_to_string(&main_path).unwrap();
    std::fs::write(&main_path, on_disk.replace("original-one", "external-one")).unwrap();

    let gen_before = reload_sender.generation();
    let (kind, msg) = err(&commit(&router, edit_batch, &prev["token"]).await);
    assert_eq!(kind, "conflict");
    assert!(msg.contains("changed since the ledger was loaded"), "{msg}");
    assert!(reload_sender.write_pending(), "failed edit commit must mark write_pending");
    assert!(reload_sender.generation() > gen_before, "failed edit commit must void prior tokens");

    // Start the reload listener WITHOUT calling reload_and_wait(): the queued signal from commit alone must reload!
    start_reload_listener(ledger.clone(), Broadcaster::create(), reload_sender.clone(), receiver);
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while reload_sender.write_pending() {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("queued reload signal should clear write_pending automatically");

    // Re-querying sees the external edit and a fresh edit succeeds
    let refreshed = bql(&router, "SELECT id, version, narration FROM #transactions ORDER BY seq").await;
    assert_eq!(refreshed["rows"][0][2], "external-one");
    let fresh_id = refreshed["rows"][0][0].as_str().unwrap().to_owned();
    let fresh_ver = refreshed["rows"][0][1].as_str().unwrap().to_owned();
    let retry_edit = json!([{
        "kind": "transaction_edit",
        "id": fresh_id,
        "version": fresh_ver,
        "datetime": "2026-02-10",
        "payee": "Cafe",
        "narration": "retried-edit",
        "postings": [
            {"account": "Expenses:Food", "unit": {"number": "5", "commodity": "USD"}},
            {"account": "Assets:Cash", "unit": {"number": "-5", "commodity": "USD"}}
        ]
    }]);
    let retry_prev = ok(&preview(&router, retry_edit.clone()).await).clone();
    ok(&commit(&router, retry_edit, &retry_prev["token"]).await);
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while reload_sender.write_pending() {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("commit reload should complete");

    // 2. Same check for delete commit hitting FileChanged: must queue reload automatically
    let after = bql(&router, "SELECT id, version FROM #transactions ORDER BY seq").await;
    let second_id = after["rows"][1][0].as_str().unwrap().to_owned();
    let second_ver = after["rows"][1][1].as_str().unwrap().to_owned();
    let del_batch = json!([{"kind": "transaction_delete", "id": second_id, "version": second_ver}]);
    let del_prev = ok(&preview(&router, del_batch.clone()).await).clone();
    let on_disk = std::fs::read_to_string(&main_path).unwrap();
    std::fs::write(&main_path, on_disk.replace("original-two", "external-two")).unwrap();

    let (kind, msg) = err(&commit(&router, del_batch, &del_prev["token"]).await);
    assert_eq!(kind, "conflict");
    assert!(msg.contains("changed since the ledger was loaded"), "{msg}");
    // Listener automatically reloads from the queued signal (no manual reload_and_wait!)
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            let rows = bql(&router, "SELECT narration FROM #transactions ORDER BY seq").await;
            if rows["rows"][1][0] == "external-two" && !reload_sender.write_pending() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("failed delete commit must trigger automatic reload");
}
