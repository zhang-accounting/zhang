//! Lossless block-offset formatter tests: comment/blank/literal preservation,
//! CJK column alignment, bad-block recovery, range formatting, idempotency, and performance.

use std::time::Instant;

use unicode_width::UnicodeWidthStr;
use zhang_syntax::{format, format_range, Dialect, FormatOptions};

#[test]
fn preserves_all_comments_blank_lines_and_raw_literals() {
    let input = "\
; top semicolon comment with \"unclosed quote
# top hash comment
// top slash comment

option   \"operating_currency\"   \"CNY\"   ; inline option comment

2026-04-12 09:30   *   \"星巴克\"   \"拿铁\"   #coffee   ^rec-1   ; txn header comment
  ; intra-transaction comment
  note:   \"hello \\n world\"   # meta comment
  Expenses:餐饮:咖啡   (30 + 5) CNY   ; coffee expr
    receipt:   \"a.jpg\"   // posting meta comment
  Assets:招商银行   -1,000.50 CNY {100.00 CNY, 2026-04-01} @ 1.0 CNY ; inline
  Assets:零钱   1e-3 CNY
";
    let formatted = format(input, Dialect::Zhang, FormatOptions::default());

    // 100% lossless retention of comments & prefixes, blank lines, raw expressions & group separators.
    assert!(formatted.contains("; top semicolon comment with \"unclosed quote\n"));
    assert!(formatted.contains("# top hash comment\n"));
    assert!(formatted.contains("// top slash comment\n\n"));
    assert!(formatted.contains("option \"operating_currency\" \"CNY\"  ; inline option comment\n"));
    assert!(formatted.contains("; txn header comment\n"));
    assert!(formatted.contains("  ; intra-transaction comment\n"));
    assert!(formatted.contains("  note: \"hello \\n world\"  # meta comment\n"));
    assert!(formatted.contains("    receipt: \"a.jpg\"  // posting meta comment\n"));
    assert!(formatted.contains("(30 + 5)"));
    assert!(formatted.contains("-1,000.50"));
    assert!(formatted.contains("1e-3"));
    assert!(formatted.contains("{100.00 CNY, 2026-04-01} @ 1.0 CNY  ; inline"));

    // Strict idempotency.
    let twice = format(&formatted, Dialect::Zhang, FormatOptions::default());
    assert_eq!(formatted, twice);
}

#[test]
fn aligns_cjk_postings_to_column_52_and_expands_for_long_accounts() {
    let input = "\
2026-04-12 * \"星巴克\"
  Expenses:餐饮:咖啡 35.00 CNY
  Expenses:税费 3.5 CNY
  Assets:招商银行:储蓄卡 -38.50 CNY

2026-04-13 * \"超长账户测试\"
  Expenses:这是一个非常非常非常长的中文分类账户名称用于测试自动外扩 123.45 CNY
  Assets:银行 -123.45 CNY
";
    let formatted = format(input, Dialect::Zhang, FormatOptions::default());
    let lines: Vec<&str> = formatted.lines().collect();

    // First transaction: every `CNY` aligns at display column 52.
    for line in &lines[1..=3] {
        let idx = line.find("CNY").expect("CNY present");
        let display_col = UnicodeWidthStr::width(&line[..idx]);
        assert_eq!(display_col, 52, "line misaligned: {line:?}");
    }

    // Second transaction: auto-expanded beyond 52, and BOTH postings share the exact same commodity column.
    let col_a = UnicodeWidthStr::width(&lines[6][..lines[6].find("CNY").unwrap()]);
    let col_b = UnicodeWidthStr::width(&lines[7][..lines[7].find("CNY").unwrap()]);
    assert!(col_a > 52, "expected auto-expansion > 52, got {col_a}");
    assert_eq!(col_a, col_b, "postings in expanded transaction must still align");

    // Idempotent.
    assert_eq!(formatted, format(&formatted, Dialect::Zhang, FormatOptions::default()));
}

#[test]
fn passes_broken_blocks_through_verbatim_while_formatting_valid_neighbors() {
    let input = "\
2026-01-01   open   Assets:Bank

2026-04-12 * \"Incomplete
  Expenses:Food   10

2026-04-13   *   \"Good\"
  Expenses:Food 10.00 CNY
  Assets:Bank -10.00 CNY
";
    let formatted = format(input, Dialect::Zhang, FormatOptions::default());
    assert!(formatted.starts_with("2026-01-01 open Assets:Bank\n\n"));
    // Broken block preserved byte-for-byte.
    assert!(formatted.contains("2026-04-12 * \"Incomplete\n  Expenses:Food   10\n\n"));
    // Following valid transaction formatted cleanly.
    assert!(formatted.contains("2026-04-13 * \"Good\"\n"));
    assert_eq!(formatted, format(&formatted, Dialect::Zhang, FormatOptions::default()));
}

#[test]
fn preserves_beancount_pushtag_poptag_pushmeta_popmeta_and_org_comments() {
    let input = "\
* Section Heading
pushtag   #vacation
pushmeta   trip:   \"japan\"
2026-04-01   open   Assets:Broker   AAPL ,  USD   \"FIFO\"
2026-04-02 * \"Ticket\"
  # Assets:Cash   -500.00 USD
    note:   \"paid\"
  Expenses:Travel   500.00 USD
popmeta   trip :
poptag   #vacation
";
    let formatted = format(input, Dialect::Beancount, FormatOptions::default());
    assert!(formatted.starts_with("* Section Heading\n"));
    assert!(formatted.contains("pushtag #vacation\n"));
    assert!(formatted.contains("pushmeta trip: \"japan\"\n"));
    assert!(formatted.contains("2026-04-01 open Assets:Broker AAPL, USD \"FIFO\"\n"));
    assert!(formatted.contains("  # Assets:Cash"));
    assert!(formatted.contains("    note: \"paid\"\n"));
    assert!(formatted.contains("popmeta trip:\n"));
    assert!(formatted.contains("poptag #vacation\n"));
    assert_eq!(formatted, format(&formatted, Dialect::Beancount, FormatOptions::default()));
}

#[test]
fn supports_range_formatting_crlf_and_bom() {
    let input = "\u{feff}2026-01-01   open   Assets:A\r\n\r\n2026-01-02   open   Assets:B\r\n";
    let formatted = format_range(input, Dialect::Zhang, 3, 3, FormatOptions::default());
    assert_eq!(formatted, "\u{feff}2026-01-01   open   Assets:A\r\n\r\n2026-01-02 open Assets:B\r\n");
    assert_eq!(formatted, format_range(&formatted, Dialect::Zhang, 3, 3, FormatOptions::default()));
}

#[test]
fn formats_2000_lines_well_under_5ms_in_release() {
    let mut ledger = String::with_capacity(120_000);
    // 500 transactions * 4 lines = 2,000 lines.
    for i in 0..500 {
        ledger.push_str(&format!(
            "2026-04-{:02} * \"星巴克 #{i}\" \"拿铁\"\n  Expenses:餐饮:咖啡 35.00 CNY ; note\n  Assets:招商银行 -35.00 CNY\n\n",
            (i % 28) + 1
        ));
    }
    assert_eq!(ledger.lines().count(), 2000);

    let start = Instant::now();
    let out = format(&ledger, Dialect::Zhang, FormatOptions::default());
    let elapsed = start.elapsed();

    assert!(!out.is_empty());
    assert_eq!(out, format(&out, Dialect::Zhang, FormatOptions::default()));
    // In release mode this must stay well below 5 ms; keep a generous cap under unoptimized debug builds.
    let limit_ms = if cfg!(debug_assertions) { 250 } else { 5 };
    assert!(
        elapsed.as_millis() < limit_ms,
        "formatting 2,000 lines took {:?} (budget < {} ms)",
        elapsed,
        limit_ms
    );
}
