//! The language features end to end in Node.js: strings in, JSON out, as the editor's Web Worker calls them.
//! Run with `wasm-pack test --node`; with `--release` the latency test holds the budget of the shipped module.

#![cfg(target_arch = "wasm32")]

use serde_json::{json, Value};
use wasm_bindgen::prelude::*;
use wasm_bindgen_test::{console_log, wasm_bindgen_test};
use zhang_editor_wasm::analyze;
use zhang_editor_wasm::lsp::{complete, definition, document_symbols, folding_ranges, hover, set_context};

const CONTEXT: &str = r#"{
  "format": "zhang", "operating_currency": "CNY",
  "accounts": [{"name": "Assets:招商银行", "status": "Open", "open_date": "2020-01-01", "close_date": null, "alias": "工资卡",
    "currencies": ["CNY"], "balances": [{"number": "1234.50", "commodity": "CNY"}],
    "definition": {"file": "data/accounts.zhang", "line": 12}}],
  "commodities": [{"name": "USD", "precision": 2, "latest_price": {"date": "2026-04-01", "number": "7.10", "commodity": "CNY"},
    "definition": {"file": "main.zhang", "line": 7}}, {"name": "CNY", "precision": 2, "latest_price": null, "definition": null}],
  "payees": ["Joe's \"Diner\" 😀"], "tags": ["旅行"], "links": ["a-1"], "meta_keys": ["invoice"], "budgets": ["Food"]
}"#;

const SOURCE: &str = "2026-04-12 * \"😀\" #旅行\n  Assets:招商银行 10 USD\n    invoice: \"1\"\n";

#[wasm_bindgen]
extern "C" {
    /// `performance.now()`, in milliseconds
    #[wasm_bindgen(js_namespace = performance)]
    fn now() -> f64;
}

fn read(json: &str) -> Value {
    serde_json::from_str(json).expect("JSON")
}

/// The UTF-16 offset behind the first `text` in `source`.
fn behind(source: &str, text: &str) -> u32 {
    let at = source.find(text).expect("the text") + text.len();
    source[..at].encode_utf16().count() as u32
}

fn labels(list: &Value) -> Vec<&str> {
    let items = list["items"].as_array().expect("items");
    items.iter().map(|it| it["label"].as_str().expect("a label")).collect()
}

fn with_context() {
    assert!(set_context(CONTEXT).is_ok());
}

#[wasm_bindgen_test]
fn a_completion_is_a_utf16_range_and_the_text_to_write() {
    with_context();
    let source = "2026-04-12 * \"joe\" \"😀\"\n  Assets:招 10 CNY\n";
    let payee = read(&complete(source, "zhang", behind(source, "joe")));
    let item = json!({"label": "Joe's \"Diner\" 😀", "kind": "payee", "detail": null, "insert_text": "Joe's \\\"Diner\\\" 😀"});
    assert_eq!(payee, json!({"from": 14, "to": 17, "items": [item], "is_incomplete": false}));

    let account = read(&complete(source, "zhang", behind(source, "Assets:招")));
    let start = behind(source, "\n  ");
    assert_eq!(
        (account["from"].as_u64(), account["to"].as_u64()),
        (Some(start.into()), Some((start + 8).into()))
    );
    assert_eq!(
        (labels(&account), &account["items"][0]["detail"]),
        (vec!["Assets:招商银行"], &json!("工资卡 · CNY"))
    );
}

#[wasm_bindgen_test]
fn completions_depend_on_the_dialect() {
    let of = |dialect: &str, source: &str| read(&complete(source, dialect, source.len() as u32));
    assert!(labels(&of("zhang", "2026-04-12 ")).contains(&"budget-add"));
    assert!(!labels(&of("beancount", "2026-04-12 ")).contains(&"budget-add"));
    assert!(labels(&of("beancount", "")).contains(&"pushtag"));
    assert!(!labels(&of("zhang", "")).contains(&"pushtag"));
    // nothing to complete is null
    assert_eq!(of("zhang", "; a comment"), Value::Null);
}

#[wasm_bindgen_test]
fn hover_and_definition_describe_the_symbol() {
    with_context();
    let account = behind(SOURCE, "Assets:招");
    let (start, end) = (behind(SOURCE, "\n  "), behind(SOURCE, "Assets:招商银行"));
    let shown = read(&hover(SOURCE, "zhang", account));
    assert_eq!((shown["start"].as_u64(), shown["end"].as_u64()), (Some(start.into()), Some(end.into())));
    assert_eq!(shown["content"]["kind"], "account");
    assert_eq!(shown["content"]["status"], "Open");
    assert_eq!(shown["content"]["balances"], json!([{"number": "1234.50", "commodity": "CNY"}]));
    let commodity = read(&hover(SOURCE, "zhang", behind(SOURCE, "10 U")));
    assert_eq!(commodity["content"]["latest_price"]["number"], "7.10");

    let place = json!({"start": start, "end": end, "file": "data/accounts.zhang", "line": 12});
    assert_eq!(read(&definition(SOURCE, "zhang", account)), place);
    assert_eq!(read(&definition(SOURCE, "zhang", 0)), Value::Null);
}

#[wasm_bindgen_test]
fn the_structure_of_a_document_is_listed() {
    let end = SOURCE.trim_end().encode_utf16().count();
    let header_end = behind(SOURCE, "#旅行");
    let transaction = json!({"start": header_end, "end": end, "start_line": 1, "end_line": 3, "kind": "transaction"});
    let metadata = json!({"start": behind(SOURCE, "10 USD"), "end": end, "start_line": 2, "end_line": 3, "kind": "metadata"});
    assert_eq!(read(&folding_ranges(SOURCE, "zhang")), json!([transaction, metadata]));
    let symbol = json!({
        "kind": "transaction", "name": "😀", "detail": null, "date": "2026-04-12",
        "start": 0, "end": end, "header_end": header_end, "start_line": 1, "end_line": 3,
    });
    assert_eq!(read(&document_symbols(SOURCE, "zhang")), json!([symbol]));
}

#[wasm_bindgen_test]
fn a_malformed_snapshot_is_refused_and_the_last_one_kept() {
    with_context();
    for malformed in ["", "[", "{\"accounts\": 1}"] {
        assert!(set_context(malformed).is_err(), "{malformed}");
    }
    assert_ne!(read(&definition(SOURCE, "zhang", behind(SOURCE, "Assets"))), Value::Null);
    // an empty one forgets the ledger
    assert!(set_context("{}").is_ok());
    assert_eq!(read(&definition(SOURCE, "zhang", behind(SOURCE, "Assets"))), Value::Null);
}

#[wasm_bindgen_test]
fn no_offset_or_text_panics() {
    with_context();
    let sources = [
        "",
        "\n",
        "\u{feff}2026-04-12 * \"😀",
        SOURCE,
        "2026-04-12 * \"\u{fffd}\\uD83D\n  Assets:\u{fffd} 1",
        "option \"😀",
    ];
    for source in sources {
        for dialect in ["zhang", "beancount", "unknown"] {
            let end = source.encode_utf16().count() as u32;
            for offset in (0..=end + 2).chain([u32::MAX]) {
                read(&complete(source, dialect, offset));
                read(&hover(source, dialect, offset));
                read(&definition(source, dialect, offset));
            }
            read(&folding_ranges(source, dialect));
            read(&document_symbols(source, dialect));
        }
    }
}

/// A document of 2,000 lines and a ledger of 2,000 accounts, 5,000 payees and 1,000 tags: a completion anywhere takes
/// less than 10 ms in an optimized build.
#[wasm_bindgen_test]
fn a_completion_in_2000_lines_takes_less_than_10_ms() {
    let accounts = (0..2000).map(|it| json!({"name": format!("Assets:银行:Account{it}"), "status": "Open", "open_date": "2020-01-01"}));
    let context = json!({
        "operating_currency": "CNY",
        "accounts": accounts.collect::<Vec<_>>(),
        "commodities": [{"name": "CNY"}, {"name": "USD"}],
        "payees": (0..5000).map(|it| format!("商户 {it}")).collect::<Vec<_>>(),
        "tags": (0..1000).map(|it| format!("tag-{it}")).collect::<Vec<_>>(),
    });
    assert!(set_context(&context.to_string()).is_ok());
    let entry =
        "2026-04-12 * \"商户 1\" \"拿铁 😀\" #tag-1\n  Expenses:餐饮:咖啡  35.00 CNY ; 午餐\n    invoice: \"1\"\n  Assets:银行:Account1  -35.00 CNY\n\n";
    let document = entry.repeat(400);
    assert_eq!(document.lines().count(), 2000);

    let budget = if cfg!(debug_assertions) { 200.0 } else { 10.0 };
    // at the end of the document, where the whole text is in front of the cursor
    let typed_texts = [
        "2026-04-13 ",
        "2026-04-13 * \"",
        "2026-04-13 * \"商户 4",
        "2026-04-13 * \"a\" #",
        "2026-04-13 * \"a\"\n  Assets:",
        "2026-04-13 * \"a\"\n  a",
        "2026-04-13 * \"a\"\n  Assets:银行:Account1 1 ",
    ];
    for typed in typed_texts {
        let source = format!("{document}{typed}");
        let offset = source.encode_utf16().count() as u32;
        let mut times = (0..20)
            .map(|_| {
                let start = now();
                assert_ne!(complete(&source, "zhang", offset), "null", "{typed:?}");
                now() - start
            })
            .collect::<Vec<_>>();
        times.sort_by(f64::total_cmp);
        let (median, slowest) = (times[times.len() / 2], times[times.len() - 1]);
        console_log!("complete {typed:?} in 2000 lines: median {median:.2} ms, slowest {slowest:.2} ms");
        assert!(median < budget, "{typed:?}: {median} ms");
    }
    let start = now();
    drop(analyze(&document, "zhang"));
    console_log!("analyze 2000 lines: {:.2} ms", now() - start);
}
