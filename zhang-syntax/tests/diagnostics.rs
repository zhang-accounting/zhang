//! Line-level error recovery and UTF-16 syntax diagnostic tests.

use zhang_syntax::{analyze, diagnostics, Dialect, Severity};

#[test]
fn recovers_from_half_typed_line_without_cascading_errors() {
    let src = "\
2026-04-01 open Assets:Bank CNY
2026-04-02 * \"Coffee\"
  Expenses:Food 30
  Assets:Bank -30 CNY

2026-04-03 * \"Next valid txn\"
  Expenses:Food 20 CNY
  Assets:Bank -20 CNY
";
    let res = analyze(src, Dialect::Zhang);
    assert_eq!(res.diagnostics.len(), 1, "expected exactly 1 diagnostic, got {:?}", res.diagnostics);
    let diag = &res.diagnostics[0];
    assert_eq!(diag.line, 3);
    assert_eq!(diag.severity, Severity::Error);
    assert!(diag.message.contains("commodity"), "unexpected msg: {}", diag.message);
}

#[test]
fn reports_dialect_specific_syntax_errors() {
    // Timestamp in beancount.
    let d1 = diagnostics("2026-04-12 09:30 open Assets:Bank\n", Dialect::Beancount);
    assert_eq!(d1.len(), 1);
    assert!(d1[0].message.contains("timestamps are not supported in beancount"));

    // Leading `*` comment in zhang.
    let d2 = diagnostics("* Heading\n2026-04-12 open Assets:Bank\n", Dialect::Zhang);
    assert_eq!(d2.len(), 1);
    assert_eq!(d2[0].line, 1);

    // `with pad` in beancount.
    let d3 = diagnostics("2026-04-12 balance Assets:Bank 100 USD with pad Equity:Opening\n", Dialect::Beancount);
    assert_eq!(d3.len(), 1);
    assert!(d3[0].message.contains("with pad"));

    // `pushtag` in zhang.
    let d4 = diagnostics("pushtag #trip\n", Dialect::Zhang);
    assert_eq!(d4.len(), 1);
    assert!(d4[0].message.contains("beancount"));

    // Bare `budget` directive in beancount.
    let d5 = diagnostics("2026-04-12 budget Food CNY\n", Dialect::Beancount);
    assert_eq!(d5.len(), 1);
    assert!(d5[0].message.contains("custom"));
}

#[test]
fn reports_invalid_dates_escapes_div_zero_and_cost_errors() {
    let d_date = diagnostics("2026-02-30 open Assets:Bank\n", Dialect::Zhang);
    assert_eq!(d_date.len(), 1);
    assert!(d_date[0].message.contains("calendar date"));

    let d_esc = diagnostics("option \"title\" \"bad \\uZZZZ\"\n", Dialect::Zhang);
    assert_eq!(d_esc.len(), 1);
    assert!(d_esc[0].message.contains("unicode escape"));

    let d_div = diagnostics("2026-04-12 * \"Div\"\n  Expenses:Food (10 / 0) CNY\n", Dialect::Zhang);
    assert_eq!(d_div.len(), 1);
    assert!(d_div[0].message.contains("division by zero"));

    let d_cost = diagnostics("2026-04-12 * \"Cost\"\n  Assets:Broker 1 AAPL {{10 # 2 USD}}\n", Dialect::Zhang);
    assert_eq!(d_cost.len(), 1);
    assert!(d_cost[0].message.contains("compound cost"));
}

#[test]
fn diagnostic_utf16_columns_account_for_cjk_and_emoji() {
    // Line 1: `2026-04-12 * "中文😀"` -> valid header, missing body? Put invalid escape inside string after emoji!
    let src = "option \"中文😀\" \"bad \\uZZZZ\"\n";
    let diags = diagnostics(src, Dialect::Zhang);
    assert_eq!(diags.len(), 1, "{diags:?}");
    let d = &diags[0];
    assert_eq!(d.line, 1);
    // `option "` (8) + `中文` (2) + `😀` (2) + `" "bad ` (7) = 19 UTF-16 units -> column 20 (1-based).
    assert_eq!(d.start, 19);
    assert_eq!(d.column, 20);
}
