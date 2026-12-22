//! Line-level error recovery, UTF-16 syntax diagnostic, and no-panic fuzz tests.

use zhang_syntax::{analyze, diagnostics, format, format_range, tokenize, Dialect, FormatOptions, Severity, TokenKind};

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
    let d1 = diagnostics("2026-04-12 09:30 open Assets:Bank\n", Dialect::Beancount);
    assert_eq!(d1.len(), 1);
    assert!(d1[0].message.contains("timestamps are not supported in beancount"));

    let d2 = diagnostics("* Heading\n2026-04-12 open Assets:Bank\n", Dialect::Zhang);
    assert_eq!(d2.len(), 1);
    assert_eq!(d2[0].line, 1);

    let d3 = diagnostics("2026-04-12 balance Assets:Bank 100 USD with pad Equity:Opening\n", Dialect::Beancount);
    assert_eq!(d3.len(), 1);
    assert!(d3[0].message.contains("with pad"));

    let d4 = diagnostics("pushtag #trip\n", Dialect::Zhang);
    assert_eq!(d4.len(), 1);
    assert!(d4[0].message.contains("beancount"));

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

    // `{,}` with no component after leading comma is invalid.
    let d_empty_comma = diagnostics("2026-04-12 * \"Cost\"\n  Assets:Broker 1 AAPL {,}\n", Dialect::Zhang);
    assert_eq!(d_empty_comma.len(), 1);
    assert!(d_empty_comma[0].message.contains("cost component"));

    // Bare metadata `1/0` reports division by zero.
    let d_meta_div = diagnostics("2026-04-12 open Assets:Bank\n  ratio: 1/0\n", Dialect::Zhang);
    assert_eq!(d_meta_div.len(), 1, "{d_meta_div:?}");
    assert!(d_meta_div[0].message.contains("division by zero"));

    // Bare datetime metadata (`2026-04-12 09:30`) is rejected by the backend because space ends a bare value.
    let d_meta_dt = diagnostics("2026-04-12 open Assets:Bank\n  at: 2026-04-12 09:30\n", Dialect::Zhang);
    assert_eq!(d_meta_dt.len(), 1, "{d_meta_dt:?}");
    assert_eq!(d_meta_dt[0].line, 2);
}

#[test]
fn diagnostic_utf16_columns_account_for_cjk_and_emoji() {
    let src = "option \"中文😀\" \"bad \\uZZZZ\"\n";
    let diags = diagnostics(src, Dialect::Zhang);
    assert_eq!(diags.len(), 1, "{diags:?}");
    let d = &diags[0];
    assert_eq!(d.line, 1);
    assert_eq!(d.start, 19);
    assert_eq!(d.column, 20);
}

#[test]
fn invalid_unicode_escape_before_multibyte_chars_never_panics() {
    let cases = [
        "option \"title\" \"\\u中文\"\n",
        "option \"title\" \"\\u12中\"\n",
        "option \"title\" \"\\u😀😀\"\n",
        "option \"title\" \"\\u",
        "2026-04-12 * \"\\u用户目录\"\n  Expenses:Food 10 CNY\n",
    ];
    for input in cases {
        for dialect in [Dialect::Zhang, Dialect::Beancount] {
            let res = analyze(input, dialect);
            assert!(!res.diagnostics.is_empty(), "expected diagnostic for {input:?}");
            let _ = format(input, dialect, FormatOptions::default());
        }
    }
}

#[test]
fn editing_transaction_header_date_does_not_cascade_errors_or_drop_posting_tokens() {
    for head in ["2026-04- * \"Coffee\"", "2026-02-30 * \"Coffee\"", "2026-04-12"] {
        let src = format!("{head}\n  Expenses:Food 30.00 CNY\n  Assets:Bank -30.00 CNY\n");
        let res = analyze(&src, Dialect::Zhang);
        assert_eq!(res.diagnostics.len(), 1, "head={head:?}, diags={:?}", res.diagnostics);
        assert_eq!(res.diagnostics[0].line, 1, "head={head:?}");
        assert!(
            res.tokens.iter().any(|t| t.kind == TokenKind::AccountRoot),
            "postings lost highlighting for {head:?}"
        );
        assert!(
            res.tokens.iter().any(|t| t.kind == TokenKind::Commodity),
            "postings lost commodity token for {head:?}"
        );
    }
}

#[test]
fn unclosed_quote_recovers_before_later_strings_containing_slashes_or_semicolons() {
    let src = "\
2026-04-12 * \"unclosed
  Expenses:Food 10 CNY
  Assets:Bank -10 CNY

2026-04-13 * \"next\"
  receipt: \"https://example.com;v=1\"
  Expenses:Food 20 CNY
  Assets:Bank -20 CNY
";
    let res = analyze(src, Dialect::Zhang);
    assert_eq!(res.diagnostics.len(), 1, "expected only unclosed quote diagnostic, got {:?}", res.diagnostics);
    assert_eq!(res.diagnostics[0].line, 1);

    // Formatting leaves the broken first block untouched while still formatting the second transaction.
    let formatted = format(src, Dialect::Zhang, FormatOptions::default());
    assert!(formatted.contains("2026-04-12 * \"unclosed\n  Expenses:Food 10 CNY\n  Assets:Bank -10 CNY\n\n"));
    assert!(formatted.contains("  receipt: \"https://example.com;v=1\"\n"));
}

#[test]
fn accepts_beancount_comments_starting_with_account_root_and_root_named_meta_keys() {
    let bean = "\
2026-04-12 * \"Lunch\"
  # Expenses for lunch
  * Income tax refund
  Income: 5
  Expenses:Food 20 USD
  Assets:Bank -20 USD
";
    let res = analyze(bean, Dialect::Beancount);
    assert!(res.diagnostics.is_empty(), "unexpected beancount diagnostics: {:?}", res.diagnostics);
    let comment_count = res.tokens.iter().filter(|t| t.kind == TokenKind::Comment).count();
    assert_eq!(comment_count, 2, "both comment lines must highlight as Comment");
    assert!(res.tokens.iter().any(|t| t.kind == TokenKind::MetaKey));

    // `Income: 5` is also valid metadata in zhang.
    let zhang = "\
2026-04-12 * \"Lunch\"
  Income: 5
  date: 2026-04-12
  Expenses:Food 20 CNY
  Assets:Bank -20 CNY
";
    let zres = analyze(zhang, Dialect::Zhang);
    assert!(zres.diagnostics.is_empty(), "unexpected zhang diagnostics: {:?}", zres.diagnostics);
    // `date: 2026-04-12` highlights bare date as TokenKind::Date (2 Date tokens: header + meta).
    let date_count = zres.tokens.iter().filter(|t| t.kind == TokenKind::Date).count();
    assert_eq!(date_count, 2);
}

#[test]
fn deeply_nested_arithmetic_parentheses_report_error_without_stack_overflow() {
    let open = "(".repeat(100);
    let close = ")".repeat(100);
    let src = format!("2026-04-12 * \"Deep\"\n  Expenses:Food {open}1{close} CNY\n");
    let diags = diagnostics(&src, Dialect::Zhang);
    assert!(!diags.is_empty());
    assert!(diags[0].message.contains("nesting limit"));
}

#[test]
fn flush_comment_with_odd_quote_does_not_swallow_next_line_error() {
    let src = "\
2026-04-01 * \"京东\" \"显示器\"
  Expenses:数码 1000 CNY;屏27\"
  Expenses:大件 2000;屏32\"
  Assets:现金
";
    for dialect in [Dialect::Zhang, Dialect::Beancount] {
        let diags = diagnostics(src, dialect);
        assert_eq!(diags.len(), 1, "{dialect:?}: {diags:?}");
        assert_eq!(diags[0].line, 3, "{dialect:?}: {diags:?}");
        assert!(diags[0].message.contains("commodity"), "{dialect:?}: {diags:?}");
    }
}

#[test]
fn spaced_comment_with_colon_on_plugin_and_custom_reports_error() {
    let cases = [
        "plugin \"beancount.plugins.auto\" ; see: docs\n",
        "2026-01-01 custom \"fava-option\" \"language\" \"zh\" ; note: 界面语言\n",
    ];
    for input in cases {
        for dialect in [Dialect::Zhang, Dialect::Beancount] {
            let diags = diagnostics(input, dialect);
            assert!(!diags.is_empty(), "expected diagnostic for {dialect:?} {input:?}");
        }
    }

    // Non-ASCII whitespace (full-width space U+3000, NBSP U+00A0) after `:` is rejected by backend.
    for ws in ['\u{3000}', '\u{00a0}'] {
        let src = format!("2026-04-01 open Assets:Cash\n  备注:{ws}中文\n");
        for dialect in [Dialect::Zhang, Dialect::Beancount] {
            let diags = diagnostics(&src, dialect);
            assert_eq!(diags.len(), 1, "{dialect:?} ws={ws:?}: {diags:?}");
            assert_eq!(diags[0].line, 2);
        }
    }

    // Beancount date-shaped bare meta followed by `* 2 trailing` is parsed as arithmetic + trailing junk by backend.
    for expr in ["2026-01-01 * 2 个晚上", "2026-01-01 * -2 个晚上", "2026-01-01 * (1 + 2) 个晚上"] {
        let src = format!("2026-04-01 open Assets:Cash\n  入住: {expr}\n");
        let diags = diagnostics(&src, Dialect::Beancount);
        assert_eq!(diags.len(), 1, "expr={expr:?}: {diags:?}");
        assert_eq!(diags[0].line, 2);
    }

    // Flush `!^link` and arithmetic-like date+commodity bare meta (`2026-01-01 CNY`) are valid in backend.
    assert!(diagnostics("2026-04-01 !^link\n  Assets:Cash 10 CNY\n", Dialect::Zhang).is_empty());
    assert!(diagnostics("2026-04-01 open Assets:Cash\n  k: 2026-01-01 CNY\n", Dialect::Zhang).is_empty());
}

#[test]
fn random_utf8_inputs_never_panic_across_all_entrypoints() {
    const TOKENS: &[&str] = &[
        "2026-04-12",
        "2026-04-",
        "2026-02-30",
        "09:30",
        " ",
        "  ",
        "\t",
        "\n",
        "\r\n",
        "\"",
        "\\u",
        "\\u中文",
        "\\u{1F600}",
        "\\\"",
        "\\\\",
        "*",
        "#",
        ";",
        "//",
        ":",
        ",",
        "{",
        "}",
        "{{",
        "}}",
        "(",
        ")",
        "@",
        "@@",
        "~",
        "/",
        "0",
        "1,000.50",
        "Assets:餐饮:😀",
        "Expenses",
        "Income:",
        "CNY",
        "open",
        "option",
        "pushtag",
        "中文",
        "😀",
        "\u{feff}",
    ];
    let mut state: u64 = 0x9e37_79b9_7f4a_7c15;
    let mut next = || -> usize {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state as usize
    };

    for _ in 0..1_500 {
        let len = next() % 18;
        let mut s = String::new();
        for _ in 0..len {
            s.push_str(TOKENS[next() % TOKENS.len()]);
        }
        for dialect in [Dialect::Zhang, Dialect::Beancount] {
            let _ = analyze(&s, dialect);
            let _ = tokenize(&s, dialect);
            let _ = diagnostics(&s, dialect);
            let formatted = format(&s, dialect, FormatOptions::default());
            assert_eq!(formatted, format(&formatted, dialect, FormatOptions::default()));
            let _ = format_range(&s, dialect, 1, 2, FormatOptions::default());
        }
    }
}
