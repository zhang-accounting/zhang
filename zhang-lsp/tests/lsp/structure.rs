//! Folding ranges and the outline.

use serde_json::{json, Value};
use zhang_lsp::{Dialect, Document, FoldingKind, ToJson};

use crate::slice;

const LEDGER: &str = "\
; accounts 😀
; of the ledger

option \"title\" \"我的 账本\"
2026-01-01 open Assets:A CNY, USD ; main
  alias: \"A\"
  note: \"x\"
2026-01-01 open Assets:B

2026-04-12 09:30 * \"星巴克\" \"拿铁\" #trip
  Assets:A 10 CNY
    invoice: \"1\"
\x20
    receipt: \"2\"
  ; comment
  Assets:B
  \n
; single
2026-04-13 ! \"only
narration\"
2026-04-14 \"payee\"
  Assets:A 10
2026-04-15 *
  Assets:A
2026-04-16 price USD 7.1 CNY
garbage
2026-04-17 op
";

/// Each range as its first line, its last line, its kind and the text it hides.
fn folds(source: &str, dialect: Dialect) -> Vec<(u32, u32, FoldingKind, String)> {
    let ranges = Document::new(source, dialect).folding_ranges();
    ranges
        .into_iter()
        .map(|it| (it.start_line, it.end_line, it.kind, slice(source, it.start, it.end)))
        .collect()
}

#[test]
fn transactions_metadata_and_comments_fold() {
    let folds = folds(LEDGER, Dialect::Zhang);
    let lines = folds.iter().map(|(start, end, kind, _)| (*start, *end, *kind)).collect::<Vec<_>>();
    assert_eq!(
        lines,
        [
            (1, 2, FoldingKind::Comment),
            (5, 7, FoldingKind::Metadata),
            (10, 16, FoldingKind::Transaction),
            (11, 14, FoldingKind::Metadata),
            (20, 21, FoldingKind::Transaction),
            (22, 23, FoldingKind::Transaction),
            (24, 25, FoldingKind::Transaction),
        ]
    );
    // from the end of the first line to the end of the last, without the blank lines behind it
    assert_eq!(folds[0].3, "\n; of the ledger");
    assert_eq!(folds[1].3, "\n  alias: \"A\"\n  note: \"x\"");
    assert!(folds[2].3.starts_with("\n  Assets:A 10 CNY") && folds[2].3.ends_with("\n  Assets:B"));
    assert_eq!(folds[3].3, "\n    invoice: \"1\"\n \n    receipt: \"2\"");
    assert_eq!(folds[4].3, "\nnarration\"");
}

#[test]
fn line_endings_and_the_end_of_the_document_do_not_change_the_lines() {
    let crlf = LEDGER.replace('\n', "\r\n");
    let lines = |source: &str| folds(source, Dialect::Zhang).into_iter().map(|it| (it.0, it.1)).collect::<Vec<_>>();
    assert_eq!(lines(&crlf), lines(LEDGER));
    assert!(folds(&crlf, Dialect::Zhang).iter().all(|it| it.3.starts_with("\r\n") && !it.3.ends_with('\r')));
    assert_eq!(folds("2026-04-12 *\n  Assets:A", Dialect::Zhang)[0].3, "\n  Assets:A");
    assert_eq!(folds("* Heading\n* Next\n", Dialect::Beancount)[0].2, FoldingKind::Comment);
}

#[test]
fn the_outline_names_every_entry() {
    let symbols = Document::new(LEDGER, Dialect::Zhang).document_symbols();
    let rows = symbols
        .iter()
        .map(|it| json!([it.kind.as_str(), it.name, it.detail, it.date, it.start_line, it.end_line]))
        .collect::<Vec<Value>>();
    assert_eq!(
        rows,
        [
            json!(["option", "title", "我的 账本", null, 4, 4]),
            json!(["open", "Assets:A", "CNY, USD", "2026-01-01", 5, 7]),
            json!(["open", "Assets:B", null, "2026-01-01", 8, 8]),
            json!(["transaction", "星巴克", "拿铁", "2026-04-12 09:30", 10, 16]),
            json!(["transaction", "only narration", null, "2026-04-13", 20, 21]),
            json!(["transaction", "payee", null, "2026-04-14", 22, 23]),
            json!(["transaction", "2026-04-15", null, "2026-04-15", 24, 25]),
            json!(["price", "USD", "7.1 CNY", "2026-04-16", 26, 26]),
            json!(["transaction", "2026-04-17", null, "2026-04-17", 28, 28]),
        ]
    );
    let coffee = &symbols[3];
    assert_eq!(slice(LEDGER, coffee.start, coffee.header_end), "2026-04-12 09:30 * \"星巴克\" \"拿铁\" #trip");
    assert!(slice(LEDGER, coffee.start, coffee.end).ends_with("  Assets:B"));
    assert_eq!(serde_json::from_str::<Value>(&coffee.to_json()).expect("JSON")["kind"], "transaction");
}
