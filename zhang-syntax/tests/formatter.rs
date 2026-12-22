//! Lossless block-offset formatter tests: comment/blank/literal preservation,
//! CJK column alignment, bad-block recovery, range formatting, idempotency, and performance.

use std::time::Instant;

use unicode_width::UnicodeWidthStr;
use zhang_syntax::{analyze, format, format_range, Dialect, FormatOptions};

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

    for line in &lines[1..=3] {
        let idx = line.find("CNY").expect("CNY present");
        let display_col = UnicodeWidthStr::width(&line[..idx]);
        assert_eq!(display_col, 52, "line misaligned: {line:?}");
    }

    let col_a = UnicodeWidthStr::width(&lines[6][..lines[6].find("CNY").unwrap()]);
    let col_b = UnicodeWidthStr::width(&lines[7][..lines[7].find("CNY").unwrap()]);
    assert!(col_a > 52, "expected auto-expansion > 52, got {col_a}");
    assert_eq!(col_a, col_b, "postings in expanded transaction must still align");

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
    assert!(formatted.contains("2026-04-12 * \"Incomplete\n  Expenses:Food   10\n\n"));
    assert!(formatted.contains("2026-04-13 * \"Good\"\n"));
    assert_eq!(formatted, format(&formatted, Dialect::Zhang, FormatOptions::default()));
}

#[test]
fn preserves_multiline_strings_after_hash_flag_and_semicolon_account_and_quoted_time() {
    // `#` transaction flag before a multi-line narration containing blank spaces and an `open` line.
    let hash_multiline = "2026-04-12 # \"a\nb\n   \n2026-04-13   open   Assets:X\nc\"\n  Assets:Bank 1 CNY\n";
    let res_a = analyze(hash_multiline, Dialect::Zhang);
    assert!(res_a.diagnostics.is_empty(), "{:?}", res_a.diagnostics);
    let fmt_a = format(hash_multiline, Dialect::Zhang, FormatOptions::default());
    assert!(
        fmt_a.contains("\"a\nb\n   \n2026-04-13   open   Assets:X\nc\""),
        "multi-line string content was altered:\n{fmt_a}"
    );
    assert_eq!(fmt_a, format(&fmt_a, Dialect::Zhang, FormatOptions::default()));

    // Account name containing `;` before a multi-line string.
    let semi_acct = "2026-04-12   note   Assets:A;b   \"line1\n   \nline2\"\n";
    let res_b = analyze(semi_acct, Dialect::Zhang);
    assert!(res_b.diagnostics.is_empty(), "{:?}", res_b.diagnostics);
    let fmt_b = format(semi_acct, Dialect::Zhang, FormatOptions::default());
    assert_eq!(fmt_b, "2026-04-12 note Assets:A;b \"line1\n   \nline2\"\n");
    assert_eq!(fmt_b, format(&fmt_b, Dialect::Zhang, FormatOptions::default()));

    // Beancount trailing quoted `"time": "10:00"` at posting indent stays at 2 spaces.
    let quoted_time = "\
2026-04-12 * \"Coffee\"
  Expenses:Food 10 USD
  Assets:Cash -10 USD
  \"time\": \"10:00\"
";
    let res_c = analyze(quoted_time, Dialect::Beancount);
    assert!(res_c.diagnostics.is_empty(), "{:?}", res_c.diagnostics);
    let fmt_c = format(quoted_time, Dialect::Beancount, FormatOptions::default());
    assert!(
        fmt_c.contains("\n  \"time\": \"10:00\"\n"),
        "quoted trailing time key was wrongly indented:\n{fmt_c}"
    );
    assert_eq!(fmt_c, format(&fmt_c, Dialect::Beancount, FormatOptions::default()));

    // Beancount `#` posting flag with a multi-line lot label inside `{...}`.
    let bean_hash_lot = "2026-04-12 * \"Buy\"\n  # Assets:Broker 1 AAPL {\"lot\n   \n2026-04-13   open   Assets:X\nend\"}\n  Assets:Cash -100 USD\n";
    let res_d = analyze(bean_hash_lot, Dialect::Beancount);
    assert!(res_d.diagnostics.is_empty(), "{:?}", res_d.diagnostics);
    let fmt_d = format(bean_hash_lot, Dialect::Beancount, FormatOptions::default());
    assert!(
        fmt_d.contains("{\"lot\n   \n2026-04-13   open   Assets:X\nend\"}"),
        "beancount # flag multi-line lot label was altered:\n{fmt_d}"
    );
    assert_eq!(fmt_d, format(&fmt_d, Dialect::Beancount, FormatOptions::default()));

    // Multi-line string followed on its closing line by a `#word` comment containing an odd quote.
    let hash_word_comment = "option \"title\" \"line1\nline2\" #note with \"odd quote\n2026-04-12   open   Assets:Bank\n";
    let res_e = analyze(hash_word_comment, Dialect::Zhang);
    assert!(res_e.diagnostics.is_empty(), "{:?}", res_e.diagnostics);
    let fmt_e = format(hash_word_comment, Dialect::Zhang, FormatOptions::default());
    assert_eq!(
        fmt_e,
        "option \"title\" \"line1\nline2\"  #note with \"odd quote\n2026-04-12 open Assets:Bank\n"
    );
    assert_eq!(fmt_e, format(&fmt_e, Dialect::Zhang, FormatOptions::default()));
}

#[test]
fn format_range_tracks_line_numbers_across_escaped_newlines_in_strings() {
    // Line 1..2: option with `\<newline>` inside the quoted string.
    // Line 3: first open (must stay unformatted).
    // Line 4: second open (target of format_range(4, 4)).
    let input = "option \"title\" \"a\\\nb\"\n2026-01-01   open   Assets:A\n2026-01-02   open   Assets:B\n";
    let formatted = format_range(input, Dialect::Zhang, 4, 4, FormatOptions::default());
    assert_eq!(
        formatted,
        "option \"title\" \"a\\\nb\"\n2026-01-01   open   Assets:A\n2026-01-02 open Assets:B\n"
    );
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
fn supports_range_formatting_crlf_bom_and_clamped_amount_column() {
    let input = "\u{feff}2026-01-01   open   Assets:A\r\n\r\n2026-01-02   open   Assets:B\r\n";
    let formatted = format_range(input, Dialect::Zhang, 3, 3, FormatOptions::default());
    assert_eq!(formatted, "\u{feff}2026-01-01   open   Assets:A\r\n\r\n2026-01-02 open Assets:B\r\n");
    assert_eq!(formatted, format_range(&formatted, Dialect::Zhang, 3, 3, FormatOptions::default()));

    // Extreme amount_column is clamped safely.
    let opts = FormatOptions::default().with_amount_column(usize::MAX);
    assert_eq!(opts.amount_column, zhang_syntax::format::MAX_AMOUNT_COLUMN);
}

#[test]
fn formats_2000_lines_with_bare_numeric_and_date_meta_under_5ms_in_release() {
    let mut ledger = String::with_capacity(140_000);
    // 400 transactions * 5 lines = 2,000 lines, each carrying bare numeric and date metadata.
    for i in 0..400 {
        let day = (i % 28) + 1;
        ledger.push_str(&format!(
            "2026-04-{day:02} * \"星巴克 #{i}\" \"拿铁\"\n  precision: 2\n  date: 2026-04-{day:02}\n  Expenses:餐饮:咖啡 35.00 CNY ; note\n  Assets:招商银行 -35.00 CNY\n"
        ));
    }
    assert_eq!(ledger.lines().count(), 2000);

    let t0 = Instant::now();
    let out = format(&ledger, Dialect::Zhang, FormatOptions::default());
    let fmt_elapsed = t0.elapsed();

    let t1 = Instant::now();
    let out2 = format(&out, Dialect::Zhang, FormatOptions::default());
    let refmt_elapsed = t1.elapsed();

    let t2 = Instant::now();
    let analysis = analyze(&ledger, Dialect::Zhang);
    let ana_elapsed = t2.elapsed();

    assert!(analysis.diagnostics.is_empty(), "{:?}", analysis.diagnostics);
    assert_eq!(out, out2);
    let limit_ms = if cfg!(debug_assertions) { 250 } else { 5 };
    assert!(
        fmt_elapsed.as_millis() < limit_ms,
        "formatting 2,000 lines with bare meta took {:?} (budget < {} ms)",
        fmt_elapsed,
        limit_ms
    );
    assert!(
        refmt_elapsed.as_millis() < limit_ms,
        "re-formatting 2,000 lines with bare meta took {:?} (budget < {} ms)",
        refmt_elapsed,
        limit_ms
    );
    assert!(
        ana_elapsed.as_millis() < limit_ms,
        "analyzing 2,000 lines with bare meta took {:?} (budget < {} ms)",
        ana_elapsed,
        limit_ms
    );
}

#[test]
fn keeps_flush_comments_on_custom_and_plugin_without_inserting_spaces() {
    for dialect in [Dialect::Zhang, Dialect::Beancount] {
        for prefix in [";", "#", "//"] {
            let custom_colon = format!("2026-01-01   custom   \"fava-option\"   \"language\"   \"zh\"{prefix} note: 界面语言\n");
            assert!(analyze(&custom_colon, dialect).diagnostics.is_empty());
            let fmt = format(&custom_colon, dialect, FormatOptions::default());
            assert_eq!(fmt, format!("2026-01-01 custom \"fava-option\" \"language\" \"zh\"{prefix} note: 界面语言\n"));
            assert_eq!(fmt, format(&fmt, dialect, FormatOptions::default()));

            let plugin_colon = format!("plugin   \"beancount.plugins.auto\"{prefix} see: docs\n");
            assert!(analyze(&plugin_colon, dialect).diagnostics.is_empty());
            let fmt = format(&plugin_colon, dialect, FormatOptions::default());
            assert_eq!(fmt, format!("plugin \"beancount.plugins.auto\"{prefix} see: docs\n"));
            assert_eq!(fmt, format(&fmt, dialect, FormatOptions::default()));

            let custom_cjk = format!("2026-01-01 custom \"fava-option\" \"language\" \"zh\"{prefix}中文\n");
            assert!(analyze(&custom_cjk, dialect).diagnostics.is_empty());
            let fmt = format(&custom_cjk, dialect, FormatOptions::default());
            assert_eq!(fmt, custom_cjk);
            assert_eq!(fmt, format(&fmt, dialect, FormatOptions::default()));
        }
    }

    // Beancount `*` flush comments on `custom`/`plugin` also stay flush.
    let bean_star = "plugin \"beancount.plugins.auto\"* see: docs\n2026-01-01 custom \"fava\" \"zh\"* note: x\n";
    assert!(analyze(bean_star, Dialect::Beancount).diagnostics.is_empty());
    let fmt = format(bean_star, Dialect::Beancount, FormatOptions::default());
    assert_eq!(fmt, bean_star);
    assert_eq!(fmt, format(&fmt, Dialect::Beancount, FormatOptions::default()));

    // Beancount fixed-arity `custom "budget"` still formats spaced comments normally.
    let bean_budget = "2026-01-01 custom \"budget\" \"Food\" \"CNY\" ; monthly\n";
    assert!(analyze(bean_budget, Dialect::Beancount).diagnostics.is_empty());
    let fmt = format(bean_budget, Dialect::Beancount, FormatOptions::default());
    assert_eq!(fmt, "2026-01-01 custom \"budget\" \"Food\" \"CNY\"  ; monthly\n");
    assert_eq!(fmt, format(&fmt, Dialect::Beancount, FormatOptions::default()));
}

#[test]
fn flush_inline_comments_with_odd_quotes_stay_single_line_and_idempotent() {
    for dialect in [Dialect::Zhang, Dialect::Beancount] {
        for prefix in [";", "#", "//"] {
            let txn =
                format!("2026-04-01 * \"京东\" \"显示器\"\n  Expenses:数码 1000 CNY{prefix}屏27\"\n  Expenses:大件 2000 CNY{prefix}屏32\"\n  Assets:现金\n");
            let res = analyze(&txn, dialect);
            assert!(res.diagnostics.is_empty(), "{dialect:?} {prefix}: {:?}", res.diagnostics);
            let comment_tokens: Vec<_> = res.tokens.iter().filter(|t| t.kind == zhang_syntax::TokenKind::Comment).collect();
            assert_eq!(comment_tokens.len(), 2, "expected 2 separate comments for {dialect:?} {prefix}");
            let units: Vec<u16> = txn.encode_utf16().collect();
            for tok in comment_tokens {
                let text = String::from_utf16(&units[tok.start as usize..tok.end as usize]).unwrap();
                assert!(!text.contains('\n'), "comment token crossed newline: {text:?}");
            }
            let once = format(&txn, dialect, FormatOptions::default());
            let twice = format(&once, dialect, FormatOptions::default());
            assert_eq!(once, twice, "not idempotent for {dialect:?} {prefix}:\n{once}");
        }
    }

    // Beancount `*` inline comments (flush and spaced) with odd quotes, plus multiplication
    // (including trailing-dot `1.*2` and scientific `1e2*3`) before a multi-line lot label.
    let bean_star = "\
2026-04-01 * \"京东\" \"显示器\"
  Expenses:数码 1000 CNY*屏27\"
  Expenses:大件 2000 CNY * 屏32\"
  Assets:券商 10 * 2 USD {\"lot
2\"}
  Assets:股票 1.*2 X {1 USD, \"l1
  l2\"}
  Assets:现金
";
    let res = analyze(bean_star, Dialect::Beancount);
    assert!(res.diagnostics.is_empty(), "{:?}", res.diagnostics);
    let once = format(bean_star, Dialect::Beancount, FormatOptions::default());
    assert!(once.contains("{\"lot\n2\"}"), "multi-line lot label corrupted:\n{once}");
    assert!(once.contains("{1 USD, \"l1\n  l2\"}"), "trailing-dot mul lot label corrupted:\n{once}");
    assert_eq!(once, format(&once, Dialect::Beancount, FormatOptions::default()));

    // Adjacent `open` and bare numeric meta lines with flush `;` comments carrying odd quotes.
    let adjacent = "\
2026-01-01 open Assets:A CNY;屏27\"
2026-01-02 open Assets:B CNY;屏32\"
  k1: 100;屏27\"
  k2: 200;屏32\"
";
    assert!(analyze(adjacent, Dialect::Zhang).diagnostics.is_empty());
    let once = format(adjacent, Dialect::Zhang, FormatOptions::default());
    assert_eq!(once, format(&once, Dialect::Zhang, FormatOptions::default()));

    // Beancount date-shaped bare metadata followed by `* 2` is arithmetic in the backend and
    // must keep its single space rather than being split as a `*` inline comment.
    let bean_date_mul = "2026-01-01 open Assets:Cash\n  入住: 2026-01-01 * 2\n  备注: 2026-01-01 * comment\n";
    assert!(analyze(bean_date_mul, Dialect::Beancount).diagnostics.is_empty());
    let formatted = format(bean_date_mul, Dialect::Beancount, FormatOptions::default());
    assert_eq!(
        formatted,
        "2026-01-01 open Assets:Cash\n  入住: 2026-01-01 * 2\n  备注: 2026-01-01  * comment\n"
    );
    assert_eq!(formatted, format(&formatted, Dialect::Beancount, FormatOptions::default()));
}

#[test]
fn repeated_unterminated_escaped_quotes_scale_linearly() {
    let mut eof_case = String::with_capacity(24_000);
    for _ in 0..8_000 {
        eof_case.push_str("\\\"\n");
    }
    let mut word_case = eof_case.clone();
    word_case.push_str("\"word\"\n");

    let limit_ms = if cfg!(debug_assertions) { 500 } else { 50 };
    for input in [&eof_case, &word_case] {
        let t0 = Instant::now();
        let res = analyze(input, Dialect::Zhang);
        let elapsed = t0.elapsed();
        assert!(!res.diagnostics.is_empty());
        assert!(elapsed.as_millis() < limit_ms, "escaped quote lines took {:?}", elapsed);
    }
}
