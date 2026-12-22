//! The language features on whole documents, each position written as a `|` in the text.

mod completion;
mod hover;
mod robustness;
mod structure;

use zhang_lsp::{CompletionList, Dialect, Document, LedgerContext};

/// A snapshot as zhang-server sends it.
const CONTEXT: &str = r#"{
  "format": "zhang",
  "operating_currency": "CNY",
  "accounts": [
    {"name": "Assets:Bank:Checking", "status": "Open", "open_date": "2020-01-01", "close_date": null, "alias": "工资卡",
     "currencies": ["CNY", "USD"], "balances": [{"number": "1234.50", "commodity": "CNY"}, {"number": "-0.0000001", "commodity": "USD"}],
     "definition": {"file": "data/accounts.zhang", "line": 12}},
    {"name": "Assets:Bank:Old", "status": "Close", "open_date": "2019-01-01", "close_date": "2021-06-30", "alias": null,
     "currencies": [], "balances": [], "definition": {"file": "main.zhang", "line": 3}},
    {"name": "Assets:Later", "status": "Open", "open_date": "2030-01-01", "close_date": null, "alias": null,
     "currencies": [], "balances": [], "definition": {"file": "main.zhang", "line": 4}},
    {"name": "Expenses:餐饮:咖啡", "status": "Open", "open_date": "2020-01-01", "close_date": null, "alias": null,
     "currencies": [], "balances": [], "definition": {"file": "main.zhang", "line": 5}},
    {"name": "Income:Typo", "status": "Open", "open_date": null, "close_date": null, "alias": null,
     "currencies": [], "balances": [], "definition": null}
  ],
  "commodities": [
    {"name": "USD", "precision": 2, "latest_price": {"date": "2026-04-01", "number": "7.10", "commodity": "CNY"},
     "definition": {"file": "data/commodities.zhang", "line": 7}},
    {"name": "CNY", "precision": 2, "latest_price": null, "definition": null},
    {"name": "AAPL", "precision": null, "latest_price": null, "definition": null}
  ],
  "payees": ["星巴克", "Joe's \"Diner\"", "Back\\slash"],
  "tags": ["trip", "tokyo-2026"],
  "links": ["invoice-1"],
  "meta_keys": ["alias", "invoice", "two words"],
  "budgets": ["Food", "Fun"]
}"#;

fn context() -> LedgerContext {
    LedgerContext::from_json(CONTEXT).expect("a snapshot")
}

/// The text without its `|`, and the UTF-16 offset the `|` was at.
fn split_cursor(marked: &str) -> (String, u32) {
    let (before, after) = marked.split_once('|').expect("a cursor");
    (format!("{before}{after}"), before.encode_utf16().count() as u32)
}

/// The text of `source` between two UTF-16 offsets.
fn slice(source: &str, start: u32, end: u32) -> String {
    let units = source.encode_utf16().collect::<Vec<_>>();
    String::from_utf16(&units[start as usize..end as usize]).expect("offsets at character boundaries")
}

fn complete(marked: &str, dialect: Dialect) -> Option<CompletionList> {
    let (source, offset) = split_cursor(marked);
    Document::new(&source, dialect).complete(offset, &context())
}

fn zhang(marked: &str) -> Option<CompletionList> {
    complete(marked, Dialect::Zhang)
}

fn beancount(marked: &str) -> Option<CompletionList> {
    complete(marked, Dialect::Beancount)
}

fn labels(list: Option<CompletionList>) -> Vec<String> {
    list.map(|it| it.items.into_iter().map(|it| it.label).collect()).unwrap_or_default()
}

/// The document after taking the completion labelled `label`.
fn accept(marked: &str, dialect: Dialect, label: &str) -> String {
    let (source, _) = split_cursor(marked);
    let list = complete(marked, dialect).unwrap_or_else(|| panic!("completions at {marked:?}"));
    let item = list
        .items
        .iter()
        .find(|it| it.label == label)
        .unwrap_or_else(|| panic!("{label} at {marked:?}, not only {:?}", list.items));
    let end = source.encode_utf16().count() as u32;
    slice(&source, 0, list.from) + &item.insert_text + &slice(&source, list.to, end)
}
