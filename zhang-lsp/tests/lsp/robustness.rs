//! No text, offset or snapshot makes a feature panic or answer with a range outside the document.

use zhang_lsp::{Dialect, Document, LedgerContext};

use crate::context;

/// Texts with everything the grammar has, finished and not, with characters of every width in UTF-8 and UTF-16.
const TEXTS: &[&str] = &[
    "",
    "\n",
    "\r\n\r",
    "\u{feff}",
    "\u{feff}2026-04-12 * \"😀\n",
    "2026-04-12 09:30 * \"星巴克 😀\" \"拿铁\" #旅行 ^发票\n  Expenses:餐饮:咖啡  35.00 CNY {30 # 5 USD, 2026-01-01, \"批\"} @@ 7 CNY ; 注释 👨\u{200d}👩\n    发票: \"é\"\n  ! Assets:A\n  \n",
    "2026-01-01 open Assets:银行 CNY, USD \"FIFO\"\n  alias: \"x\\\"y\"\n  budget: Food\n; a\n; b\n",
    "2026-01-01 balance Assets:A (1+2)*3 ~ 0.1 CNY with pad Equity:B\n2026-01-01 pad Assets:A Assets:B\n",
    "2026-01-01 custom \"budget-add\" \"Food\" 10 CNY\npushtag #a\npushmeta k: v\npopmeta k:\n* heading\n",
    "option \"title\" \"a\\\nb\"\ninclude \"*.zhang\"\nplugin \"m\" \"c\"\n  k: 1\n",
    "2026-04-12 * \"never closed\n  Assets:A 1 CNY\n2026-04-13 * \"a\" \"b\\",
    "2026-04-12 * \"\\uD83D\\u{110000}\\q\"\n\tAssets:A\t1\tCNY\u{3000}\n",
];

/// Every feature at every offset of `source`, checking that ranges are in the document and around the cursor.
fn check(source: &str, dialect: Dialect, context: &LedgerContext) {
    let document = Document::new(source, dialect);
    // the offsets that are character boundaries
    let mut boundaries = vec![0u32];
    boundaries.extend(source.chars().scan(0, |at, c| {
        *at += c.len_utf16() as u32;
        Some(*at)
    }));
    let end = *boundaries.last().expect("an end");
    let is_boundary = |at: u32| boundaries.binary_search(&at).is_ok();
    let check_range = |what: &str, start: u32, stop: u32| {
        let is_valid = start <= stop && is_boundary(start) && is_boundary(stop);
        assert!(is_valid, "{what} {start}..{stop} in {source:?}");
    };
    for offset in (0..=end + 2).chain([u32::MAX - 1, u32::MAX]) {
        if let Some(list) = document.complete(offset, context) {
            check_range("completion", list.from, list.to);
            assert!(!list.items.is_empty());
            // the cursor may be moved out of a surrogate pair, a line break or the byte order mark
            let is_plain = is_boundary(offset) && !matches!(source.encode_utf16().nth(offset as usize), Some(0x0a)) && !source.starts_with('\u{feff}');
            assert!(!is_plain || (list.from <= offset && offset <= list.to), "completion at {offset} in {source:?}");
        }
        if let Some(hover) = document.hover(offset, context) {
            check_range("hover", hover.start, hover.end);
        }
        if let Some(definition) = document.definition(offset, context) {
            check_range("definition", definition.start, definition.end);
        }
    }
    for range in document.folding_ranges() {
        check_range("fold", range.start, range.end);
        assert!(range.start_line < range.end_line);
    }
    for symbol in document.document_symbols() {
        check_range("symbol", symbol.start, symbol.end);
        check_range("header", symbol.start, symbol.header_end);
        assert!(!symbol.name.is_empty() && symbol.start_line <= symbol.end_line);
    }
}

#[test]
fn every_offset_of_every_text_is_answered() {
    for source in TEXTS {
        for dialect in [Dialect::Zhang, Dialect::Beancount] {
            check(source, dialect, &context());
            check(source, dialect, &LedgerContext::default());
        }
    }
}

/// Bytes that are not UTF-8 reach the document as the replacement characters a decoder puts for them.
#[test]
fn malformed_utf8_and_lone_surrogates_are_answered_as_their_replacement() {
    let bytes = b"2026-04-12 * \"\xff\xfe\xf0\x9f\x98\" \xc3\n  Assets:\xe9\x93 1 CNY\n";
    let units = [0x32, 0xd83d, 0x20, 0xde00, 0x22, 0xd83d, 0xde00, 0x0a, 0xdc00];
    for source in [String::from_utf8_lossy(bytes).into_owned(), String::from_utf16_lossy(&units)] {
        for dialect in [Dialect::Zhang, Dialect::Beancount] {
            check(&source, dialect, &context());
        }
    }
}

/// Texts cut, joined and overwritten at random, from a fixed seed.
#[test]
fn mangled_texts_are_answered() {
    const PIECES: &[&str] = &[
        "\"",
        "\\",
        "\n",
        "\r\n",
        "  ",
        ":",
        ";",
        "#",
        "^",
        "*",
        "{",
        "}",
        "(",
        "@",
        "😀",
        "中",
        "\u{feff}",
        "2026-04-12 ",
        "Assets:",
        "/",
        ",",
        "~",
        "9",
    ];
    let mut seed = 0x9e37_79b9_7f4a_7c15u64;
    let mut below = |bound: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed % bound.max(1) as u64) as usize
    };
    let context = context();
    for _ in 0..400 {
        let mut text = TEXTS[below(TEXTS.len())].chars().collect::<Vec<_>>();
        for _ in 0..1 + below(6) {
            let (from, len) = (below(text.len() + 1), below(4));
            let to = (from + len).min(text.len());
            text.splice(from..to, PIECES[below(PIECES.len())].chars());
        }
        let source = text.into_iter().collect::<String>();
        let dialect = if below(2) == 0 { Dialect::Zhang } else { Dialect::Beancount };
        check(&source, dialect, &context);
    }
}
