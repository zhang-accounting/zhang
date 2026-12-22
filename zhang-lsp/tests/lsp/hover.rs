//! What is shown about a symbol, and where it is defined.

use serde_json::{json, Value};
use zhang_lsp::{Dialect, Document, LedgerContext, ToJson};

use crate::{context, slice, split_cursor};

/// The text of the symbol at the `|` and what hovering it shows.
fn hover(marked: &str, dialect: Dialect) -> Option<(String, Value)> {
    let (source, offset) = split_cursor(marked);
    let hover = Document::new(&source, dialect).hover(offset, &context())?;
    let content = serde_json::from_str(&hover.content.to_json()).expect("JSON");
    Some((slice(&source, hover.start, hover.end), content))
}

/// The text of the symbol at the `|` and the place it is defined at.
fn definition(marked: &str) -> Option<(String, String, u32)> {
    let (source, offset) = split_cursor(marked);
    let definition = Document::new(&source, Dialect::Zhang).definition(offset, &context())?;
    Some((slice(&source, definition.start, definition.end), definition.file, definition.line))
}

#[test]
fn an_account_shows_its_state_and_exact_balances() {
    let expected = json!({
        "kind": "account", "name": "Assets:Bank:Checking", "status": "Open", "open_date": "2020-01-01", "close_date": null,
        "alias": "工资卡", "currencies": ["CNY", "USD"],
        "balances": [{"number": "1234.50", "commodity": "CNY"}, {"number": "-0.0000001", "commodity": "USD"}],
    });
    let lines = [
        "|Assets:Bank:Checking",
        "Assets|:Bank:Checking",
        "Assets:|Bank:Checking",
        "Assets:Bank:Che|cking",
        "Assets:Bank:Checking|",
    ];
    for line in lines {
        let found = hover(&format!("2026-04-12 * \"😀 咖啡\"\n  {line} 10 CNY\n"), Dialect::Zhang);
        assert_eq!(found, Some(("Assets:Bank:Checking".to_owned(), expected.clone())), "{line}");
    }
    let (_, closed) = hover("2026-01-01 pad Assets:A Assets:Bank:O|ld\n", Dialect::Beancount).expect("an account");
    assert_eq!((closed["status"].as_str(), closed["close_date"].as_str()), (Some("Close"), Some("2021-06-30")));
    // an unfinished line keeps it, and an account the ledger does not have shows nothing
    assert!(hover("2026-04-12 *\n  Assets:Bank:|Checking 10\n", Dialect::Zhang).is_some());
    assert_eq!(hover("2026-04-12 *\n  Assets:Un|known 10 CNY\n", Dialect::Zhang), None);
}

#[test]
fn a_commodity_shows_its_precision_and_latest_price() {
    let (text, content) = hover("2026-04-12 *\n  Assets:A 10 US|D\n", Dialect::Zhang).expect("a commodity");
    assert_eq!(text, "USD");
    let price = json!({"date": "2026-04-01", "number": "7.10", "commodity": "CNY"});
    assert_eq!(content, json!({"kind": "commodity", "name": "USD", "precision": 2, "latest_price": price}));
}

#[test]
fn keywords_and_options_show_what_they_mean() {
    let shown = |marked: &str, dialect| hover(marked, dialect).map(|(text, content)| (text, content["kind"].clone(), content["name"].clone()));
    let found = |text: &str, kind: &str, name: &str| Some((text.to_owned(), json!(kind), json!(name)));
    assert_eq!(
        shown("2026-04-12 budget-|add Food 1 CNY\n", Dialect::Zhang),
        found("budget-add", "directive", "budget-add")
    );
    assert_eq!(shown("2026-04-12 t|xn \"a\"\n  Assets:A\n", Dialect::Zhang), found("txn", "directive", "txn"));
    assert_eq!(shown("push|tag #a\n", Dialect::Beancount), found("pushtag", "directive", "pushtag"));
    assert_eq!(
        shown("2026-04-12 bal|ance Assets:A 1 CNY with pad Equity:A\n", Dialect::Zhang),
        found("balance", "directive", "balance")
    );
    assert_eq!(
        shown("2026-04-12 balance Assets:A 1 CNY with p|ad Equity:A\n", Dialect::Zhang),
        found("pad", "directive", "with pad")
    );
    assert_eq!(
        shown("option \"time|zone\" \"UTC\"\n", Dialect::Zhang),
        found("\"timezone\"", "option", "timezone")
    );
    // the value of an option, an option zhang does not know, and plain text are no symbols
    for marked in [
        "option \"title\" \"time|zone\"\n",
        "option \"my|own\" \"a\"\n",
        "2026-04-12 * \"op|en\"\n  Assets:A\n",
        "; op|en\n",
        "|",
        "\n|\n",
    ] {
        assert_eq!(hover(marked, Dialect::Zhang), None, "{marked}");
    }
}

#[test]
fn a_definition_is_a_file_of_the_ledger_and_a_line() {
    let found = |text: &str, file: &str, line| Some((text.to_owned(), file.to_owned(), line));
    let account = definition("2026-04-12 * \"咖啡 😀\"\n  Assets:Bank|:Checking 10 USD\n");
    assert_eq!(account, found("Assets:Bank:Checking", "data/accounts.zhang", 12));
    let commodity = definition("2026-04-12 * \"咖啡 😀\"\n  Assets:Bank:Checking 10 |USD\n");
    assert_eq!(commodity, found("USD", "data/commodities.zhang", 7));
    // the operating currency may have no directive, and a keyword has no definition
    assert_eq!(definition("2026-04-12 price USD 7 CN|Y\n"), None);
    assert_eq!(definition("2026-04-12 pri|ce USD 7 CNY\n"), None);
}

#[test]
fn without_a_snapshot_only_the_language_is_shown() {
    let document = Document::new("2026-04-12 open Assets:A CNY\n", Dialect::Zhang);
    let context = LedgerContext::default();
    assert!(document.hover(12, &context).is_some());
    assert_eq!(document.hover(18, &context), None);
    assert_eq!(document.definition(18, &context), None);
}
