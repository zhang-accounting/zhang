//! Semantic syntax highlighting and UTF-16 offset tests covering zhang and beancount dialects.

use zhang_syntax::{analyze, tokenize, Dialect, Token, TokenKind};

/// Extract the exact UTF-16 substring covered by `token` in `source`.
fn slice_utf16(source: &str, token: Token) -> String {
    let units: Vec<u16> = source.encode_utf16().collect();
    String::from_utf16(&units[token.start as usize..token.end as usize]).expect("token range must align to UTF-16 scalar boundaries")
}

fn pairs(source: &str, dialect: Dialect) -> Vec<(String, TokenKind)> {
    tokenize(source, dialect).into_iter().map(|tok| (slice_utf16(source, tok), tok.kind)).collect()
}

#[test]
fn highlights_payee_vs_narration_position_rules() {
    // 1) Flag + 2 strings -> Payee, Narration
    let two = "2026-04-12 * \"Cafe\" \"Latte\"\n  Expenses:Food 10 CNY\n";
    let p = pairs(two, Dialect::Zhang);
    assert!(p.contains(&("\"Cafe\"".to_string(), TokenKind::Payee)));
    assert!(p.contains(&("\"Latte\"".to_string(), TokenKind::Narration)));

    // 2) Flag + 1 string -> Narration
    let one_with_flag = "2026-04-12 ! \"Only narration\"\n  Expenses:Food 10 CNY\n";
    let p = pairs(one_with_flag, Dialect::Zhang);
    assert!(p.contains(&("\"Only narration\"".to_string(), TokenKind::Narration)));
    assert!(!p.iter().any(|(_, k)| *k == TokenKind::Payee));

    // 3) No flag + 1 string -> Payee
    let one_no_flag = "2026-04-12 \"Only payee\"\n  Expenses:Food 10 CNY\n";
    let p = pairs(one_no_flag, Dialect::Zhang);
    assert!(p.contains(&("\"Only payee\"".to_string(), TokenKind::Payee)));
    assert!(!p.iter().any(|(_, k)| *k == TokenKind::Narration));
}

#[test]
fn highlights_all_five_account_roots_and_segments() {
    let src = "\
2026-01-01 open Assets:Bank:Checking
2026-01-01 open Liabilities:Card:Visa
2026-01-01 open Equity:Opening-Balances
2026-01-01 open Income:Salary:Bonus
2026-01-01 open Expenses:餐饮:咖啡
";
    let res = analyze(src, Dialect::Zhang);
    assert!(res.diagnostics.is_empty(), "{:?}", res.diagnostics);
    let p = pairs(src, Dialect::Zhang);
    for root in ["Assets", "Liabilities", "Equity", "Income", "Expenses"] {
        assert!(p.contains(&(root.to_string(), TokenKind::AccountRoot)), "missing root {root}");
    }
    for seg in ["Bank", "Checking", "Card", "Visa", "Opening-Balances", "Salary", "Bonus", "餐饮", "咖啡"] {
        assert!(p.contains(&(seg.to_string(), TokenKind::AccountSegment)), "missing segment {seg}");
    }
}

#[test]
fn highlights_cost_price_expressions_tags_links_and_meta() {
    let src = "\
2026-04-12 10:15:30 txn \"Broker\" \"Buy\" #invest ^ord-1 ; header note
  doc: \"receipt.pdf\"
  Assets:Broker (5 + 5) AAPL {100 # 5 USD, 2026-04-12, \"lot-a\"} @ 101.50 USD ; buy
    lot_note: Assets:Cash
  Assets:Broker 2 AAPL {{200 USD}} @@ 205 USD
  Assets:Broker 1 AAPL {*}
  Assets:Cash -1,210.00 USD
";
    let res = analyze(src, Dialect::Zhang);
    assert!(res.diagnostics.is_empty(), "{:?}", res.diagnostics);
    let p = pairs(src, Dialect::Zhang);
    assert!(p.contains(&("2026-04-12 10:15:30".to_string(), TokenKind::Date)));
    assert!(p.contains(&("txn".to_string(), TokenKind::Flag)));
    assert!(p.contains(&("#invest".to_string(), TokenKind::Tag)));
    assert!(p.contains(&("^ord-1".to_string(), TokenKind::Link)));
    assert!(p.contains(&("; header note".to_string(), TokenKind::Comment)));
    assert!(p.contains(&("doc".to_string(), TokenKind::MetaKey)));
    assert!(p.contains(&("lot_note".to_string(), TokenKind::MetaKey)));
    assert!(p.contains(&("#".to_string(), TokenKind::Operator)));
    assert!(p.contains(&("@".to_string(), TokenKind::Operator)));
    assert!(p.contains(&("@@".to_string(), TokenKind::Operator)));
    assert!(p.contains(&("{{".to_string(), TokenKind::Punctuation)));
    assert!(p.contains(&("}}".to_string(), TokenKind::Punctuation)));
    assert!(p.contains(&("*".to_string(), TokenKind::Operator)));
    assert!(p.contains(&("1,210.00".to_string(), TokenKind::Number)));
    assert!(p.contains(&("AAPL".to_string(), TokenKind::Commodity)));
}

#[test]
fn distinguishes_dialect_comment_and_posting_flag_ambiguity() {
    // Zhang: indented `#` is a comment, never a posting flag.
    let zhang_src = "\
; semicolon comment
# hash comment
// slash comment
2026-04-12 * \"Test\"
  # Assets:Cash -10 CNY
  * Assets:Cash -10 CNY
  Expenses:Food 10 CNY
";
    let zres = analyze(zhang_src, Dialect::Zhang);
    assert!(zres.diagnostics.is_empty(), "{:?}", zres.diagnostics);
    let zp = pairs(zhang_src, Dialect::Zhang);
    assert!(zp.contains(&("# Assets:Cash -10 CNY".to_string(), TokenKind::Comment)));
    assert!(zp.contains(&("*".to_string(), TokenKind::Flag)));

    // Beancount: top-level `*` is an org heading comment; indented `# Assets:...` is a flagged posting!
    let bean_src = "\
* Banking Section
; semicolon comment
# hash comment
// slash comment
2026-04-12 * \"Test\"
  # Assets:Cash -10 USD
  #not-a-posting comment
  Expenses:Food 10 USD
";
    let bres = analyze(bean_src, Dialect::Beancount);
    assert!(bres.diagnostics.is_empty(), "{:?}", bres.diagnostics);
    let bp = pairs(bean_src, Dialect::Beancount);
    assert!(bp.contains(&("* Banking Section".to_string(), TokenKind::Comment)));
    assert!(bp.contains(&("#".to_string(), TokenKind::Flag)));
    assert!(bp.contains(&("#not-a-posting comment".to_string(), TokenKind::Comment)));
}

#[test]
fn highlights_all_zhang_and_beancount_directives() {
    let zhang_all = "\
option \"operating_currency\" \"CNY\"
plugin \"zhang:budget\" \"strict\"
include \"2026/04.zhang\"
2026-01-01 08:00 commodity CNY
2026-01-01 open Assets:Bank CNY, USD
2026-01-02 close Assets:Old
2026-01-03 balance Assets:Bank 100.00 ~ 0.01 CNY
2026-01-04 balance Assets:Bank 200 CNY with pad Equity:Opening
2026-01-05 pad Assets:Bank Equity:Opening
2026-01-06 note Assets:Bank \"Opened\" #tag1 ^link1
2026-01-07 document Assets:Bank \"stmt.pdf\" #doc
2026-01-08 price USD 7.25 CNY
2026-01-09 event \"location\" \"Tokyo\"
2026-01-10 query \"food\" \"SELECT sum(number)\"
2026-01-11 custom \"my-ext\" Assets:Bank \"ok\"
2026-01-12 budget Food CNY
2026-01-13 budget-add Food 1000 CNY
2026-01-14 budget-transfer Food Travel 200 CNY
2026-01-15 budget-close Travel
";
    let zres = analyze(zhang_all, Dialect::Zhang);
    assert!(zres.diagnostics.is_empty(), "{:?}", zres.diagnostics);
    let zp = pairs(zhang_all, Dialect::Zhang);
    for kw in [
        "option",
        "plugin",
        "include",
        "commodity",
        "open",
        "close",
        "balance",
        "with",
        "pad",
        "note",
        "document",
        "price",
        "event",
        "query",
        "custom",
        "budget",
        "budget-add",
        "budget-transfer",
        "budget-close",
    ] {
        assert!(zp.contains(&(kw.to_string(), TokenKind::Directive)), "missing directive {kw}");
    }

    let bean_all = "\
pushtag #trip
pushmeta location: \"Tokyo\"
2026-01-01 open Assets:Broker AAPL \"FIFO\"
2026-01-02 custom \"budget\" \"Food\" \"CNY\"
2026-01-03 custom \"budget-add\" \"Food\" 500 CNY
2026-01-04 custom \"budget-transfer\" \"Food\" \"Coffee\" 100 CNY
2026-01-05 custom \"budget-close\" \"Coffee\"
popmeta location:
poptag #trip
";
    let bres = analyze(bean_all, Dialect::Beancount);
    assert!(bres.diagnostics.is_empty(), "{:?}", bres.diagnostics);
    let bp = pairs(bean_all, Dialect::Beancount);
    for kw in ["pushtag", "poptag", "pushmeta", "popmeta", "open", "custom"] {
        assert!(bp.contains(&(kw.to_string(), TokenKind::Directive)), "missing beancount directive {kw}");
    }
}

#[test]
fn utf16_offsets_handle_cjk_and_emoji_surrogate_pairs() {
    // 😀 is U+1F600 (4 UTF-8 bytes, 2 UTF-16 code units); 中文 is 2 chars (6 UTF-8 bytes, 2 UTF-16 code units).
    let src = "2026-04-12 * \"中文😀店\" \"咖啡☕🎉\"\n  Expenses:餐饮:😀咖啡 35.00 CNY\n";
    let res = analyze(src, Dialect::Zhang);
    assert!(res.diagnostics.is_empty(), "{:?}", res.diagnostics);

    // Every token must slice back to the exact expected UTF-16 substring and be strictly non-overlapping & sorted.
    let mut prev_end = 0u32;
    for tok in &res.tokens {
        assert!(tok.start >= prev_end, "tokens out of order: prev_end={prev_end}, tok={tok:?}");
        assert!(tok.end > tok.start, "empty token: {tok:?}");
        let text = slice_utf16(src, *tok);
        assert!(!text.is_empty());
        prev_end = tok.end;
    }

    let p = pairs(src, Dialect::Zhang);
    assert!(p.contains(&("\"中文😀店\"".to_string(), TokenKind::Payee)));
    assert!(p.contains(&("\"咖啡☕🎉\"".to_string(), TokenKind::Narration)));
    assert!(p.contains(&("😀咖啡".to_string(), TokenKind::AccountSegment)));
    assert!(p.contains(&("35.00".to_string(), TokenKind::Number)));
    assert!(p.contains(&("CNY".to_string(), TokenKind::Commodity)));

    // Verify exact numeric UTF-16 offset of `"咖啡☕🎉"`:
    // `2026-04-12 * ` = 13 units, `"中文😀店"` = 1 + 2 + 2 + 1 + 1 = 7 units, ` ` = 1 unit -> starts at 21!
    let narration_tok = res.tokens.iter().find(|t| t.kind == TokenKind::Narration).expect("narration");
    assert_eq!(narration_tok.start, 21);
    // `"咖啡☕🎉"` = 1 + 2 + 1 + 2 + 1 = 7 UTF-16 code units -> ends at 28.
    assert_eq!(narration_tok.end, 28);
}
