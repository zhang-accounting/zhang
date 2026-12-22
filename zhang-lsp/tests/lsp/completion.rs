//! What is offered where, in which order, and what accepting it writes.

use zhang_lsp::{CompletionKind, Dialect, Document, LedgerContext};
use zhang_syntax::diagnostics;

use crate::{accept, beancount, complete, labels, slice, split_cursor, zhang};

const DATED: [&str; 11] = [
    "open",
    "close",
    "balance",
    "pad",
    "note",
    "document",
    "commodity",
    "price",
    "event",
    "query",
    "custom",
];

#[test]
fn keywords_after_a_date_depend_on_the_dialect() {
    let budgets = ["budget", "budget-add", "budget-transfer", "budget-close"];
    let expected = DATED.iter().chain(&budgets).chain(&["txn"]).copied().collect::<Vec<_>>();
    assert_eq!(labels(zhang("2026-04-12 |")), expected);
    assert_eq!(labels(zhang("2026-04-12 09:30 |")), expected);
    assert_eq!(labels(beancount("2026-04-12 |")), DATED.iter().chain(&["txn"]).copied().collect::<Vec<_>>());

    assert_eq!(labels(zhang("2026-04-12 budget-a|")), ["budget-add"]);
    assert_eq!(accept("2026-04-12 op|en Assets:A\n", Dialect::Zhang, "open"), "2026-04-12 open Assets:A\n");
    // the date itself, and what follows it without a space, is no keyword
    for marked in ["2026-04-1|", "2026-04-12|", "2026-13-12 |", "|2026-04-12 open Assets:A"] {
        assert_eq!(zhang(marked), None, "{marked}");
    }
}

#[test]
fn keywords_at_the_start_of_a_line_depend_on_the_dialect() {
    let zhang_keywords = ["option", "include", "plugin"];
    assert_eq!(labels(zhang("|")), zhang_keywords);
    assert_eq!(labels(zhang("option \"title\" \"x\"\n|")), zhang_keywords);
    assert_eq!(
        labels(beancount("|")),
        ["option", "include", "plugin", "pushtag", "poptag", "pushmeta", "popmeta"]
    );
    assert_eq!(labels(beancount("2026-01-01 open Assets:A\npusht|")), ["pushtag"]);
    assert_eq!(labels(zhang("push|")), Vec::<String>::new());
}

/// Every keyword offered is one the analyzer accepts in that position.
#[test]
fn offered_keywords_are_valid_where_they_are_offered() {
    for dialect in [Dialect::Zhang, Dialect::Beancount] {
        for head in ["", "2026-04-12 "] {
            for keyword in labels(complete(&format!("{head}|"), dialect)) {
                let messages = diagnostics(&format!("{head}{keyword}\n"), dialect);
                let is_misplaced = |it: &zhang_syntax::Diagnostic| {
                    it.message.contains("only supported") || it.message.contains("expected a date") || it.message.contains("expected directive")
                };
                assert!(!messages.iter().any(is_misplaced), "{head}{keyword} in {dialect:?}: {messages:?}");
            }
        }
    }
}

#[test]
fn accounts_open_on_the_day_of_the_directive_come_first() {
    let accounts = |marked: &str| labels(zhang(marked));
    let on_2026 = ["Assets:Bank:Checking", "Expenses:餐饮:咖啡", "Assets:Bank:Old", "Assets:Later", "Income:Typo"];
    for head in ["close", "note", "document", "balance", "pad", "open", "pad Assets:A"] {
        assert_eq!(accounts(&format!("2026-04-12 {head} |")), on_2026, "{head}");
    }
    // the closed account is open on the day it was closed on, however the date is written
    assert_eq!(accounts("2021-6-30 close Assets:Bank:|"), ["Assets:Bank:Checking", "Assets:Bank:Old"]);
    assert_eq!(accounts("2019-05-01 close Assets:Bank:|"), ["Assets:Bank:Old", "Assets:Bank:Checking"]);
    assert_eq!(accounts("2026-04-12 balance Assets:Bank:Checking 10 CNY with pad exp|"), ["Expenses:餐饮:咖啡"]);

    let items = zhang("2026-04-12 close |").expect("accounts").items;
    let detail = |name: &str| items.iter().find(|it| it.label == name).and_then(|it| it.detail.clone());
    assert_eq!(detail("Assets:Bank:Checking").as_deref(), Some("工资卡 · CNY, USD"));
    assert_eq!(detail("Assets:Bank:Old").as_deref(), Some("closed 2021-06-30"));
    assert_eq!(detail("Assets:Later").as_deref(), Some("opens 2030-01-01"));
    assert_eq!(detail("Income:Typo").as_deref(), Some("not opened"));
    assert_eq!(detail("Expenses:餐饮:咖啡"), None);
}

#[test]
fn a_posting_completes_its_account() {
    let posting = |line: &str| format!("2026-04-12 * \"a\"\n  Assets:A 1 CNY\n{line}\n");
    assert_eq!(labels(zhang(&posting("  Assets:Ban|")))[0], "Assets:Bank:Checking");
    // by its alias, by a part of its name, in lower case, and behind a posting flag
    assert_eq!(labels(zhang(&posting("  工资|"))), ["Assets:Bank:Checking"]);
    assert_eq!(labels(zhang(&posting("  咖啡|"))), ["Expenses:餐饮:咖啡"]);
    assert_eq!(labels(zhang(&posting("  assets:bank:c|"))), ["Assets:Bank:Checking"]);
    assert_eq!(labels(zhang(&posting("  as:ch|"))), ["Assets:Bank:Checking"]);
    assert_eq!(labels(zhang(&posting("  Assets:Bank:|"))), ["Assets:Bank:Checking", "Assets:Bank:Old"]);
    assert_eq!(labels(zhang(&posting("  ! Exp|"))), ["Expenses:餐饮:咖啡"]);
    assert_eq!(labels(beancount(&posting("  # Exp|"))), ["Expenses:餐饮:咖啡"]);

    // the whole word is replaced, on both sides of the cursor
    let marked = "2026-04-12 * \"😀\"\n  Assets:餐|饮:x 10 CNY\n  Exp|";
    assert_eq!(zhang(&marked.replacen("  Exp|", "", 1)), None);
    assert_eq!(
        accept("2026-04-12 * \"😀\"\n  Assets:B|ank:Che 10 CNY\n", Dialect::Zhang, "Assets:Bank:Checking"),
        "2026-04-12 * \"😀\"\n  Assets:Bank:Checking 10 CNY\n"
    );
    // CRLF line endings stay as they are
    assert_eq!(
        accept("2026-04-12 *\r\n  Assets:B|\r\n", Dialect::Zhang, "Assets:Bank:Checking"),
        "2026-04-12 *\r\n  Assets:Bank:Checking\r\n"
    );
}

#[test]
fn an_indented_line_of_a_transaction_offers_accounts_and_metadata_keys() {
    let list = zhang("2026-04-12 * \"a\"\n  |").expect("completions");
    let kinds = list.items.iter().map(|it| it.kind).collect::<Vec<_>>();
    assert_eq!(kinds[..2], [CompletionKind::Account; 2]);
    assert!(kinds.contains(&CompletionKind::MetaKey));
    // accounts that cannot be posted to come last
    assert_eq!(list.items.last().map(|it| it.label.as_str()), Some("Income:Typo"));

    // below a posting, deeper than it, is its metadata
    let nested = zhang("2026-04-12 * \"a\"\n  Assets:A 1 CNY\n    |").expect("completions");
    assert_eq!(nested.items[0].kind, CompletionKind::MetaKey);
    let sibling = zhang("2026-04-12 * \"a\"\n  Assets:A 1 CNY\n  |").expect("completions");
    assert_eq!(sibling.items[0].kind, CompletionKind::Account);
    // the date being edited does not take the postings' completions away
    assert_eq!(labels(zhang("2026-13-12 * \"a\"\n  Exp|\n")), ["Expenses:餐饮:咖啡"]);
}

#[test]
fn a_directive_offers_metadata_keys_only() {
    let keys = labels(zhang("2026-04-12 open Assets:A\n  |"));
    for key in ["alias", "budget", "document", "precision", "booking_method", "invoice", "two words"] {
        assert!(keys.iter().any(|it| it == key), "{key} in {keys:?}");
    }
    assert_eq!(keys.iter().filter(|it| *it == "alias").count(), 1);

    let open = |line: &str| format!("2026-04-12 open Assets:A\n{line}\n");
    assert_eq!(
        accept(&open("  al|"), Dialect::Zhang, "alias"),
        open("  alias: ").trim_end_matches('\n').to_owned() + "\n"
    );
    assert_eq!(accept(&open("  al|i: \"x\""), Dialect::Zhang, "alias"), open("  alias: \"x\""));
    // a key that is no bare word is written as a string
    assert_eq!(accept(&open("  tw|"), Dialect::Zhang, "two words"), open("  \"two words\": "));
    assert_eq!(labels(beancount("pushmeta inv|")), ["invoice"]);

    // the value of `budget` is one of the budgets, and any other value is free text
    assert_eq!(labels(zhang(&open("  budget: F|"))), ["Food", "Fun"]);
    assert_eq!(accept(&open("  budget: |"), Dialect::Beancount, "Food"), open("  budget: \"Food\""));
    assert_eq!(zhang(&open("  alias: F|")), None);
    // an indented line that belongs to nothing
    for marked in ["  |", "option \"a\" \"b\"\n  al|", "; note\n  al|", "2026-04-12 open Assets:A\n\n  al|"] {
        assert_eq!(zhang(marked), None, "{marked:?}");
    }
}

#[test]
fn a_payee_is_quoted_and_escaped() {
    let payees = ["星巴克", "Joe's \"Diner\"", "Back\\slash"];
    assert_eq!(labels(zhang("2026-04-12 * |")), payees);
    assert_eq!(labels(zhang("2026-04-12 txn \"|")), payees);
    assert_eq!(labels(zhang("2026-04-12 \"星|\"")), ["星巴克"]);

    let accept = |marked: &str, label: &str| accept(marked, Dialect::Zhang, label);
    let diner = "2026-04-12 * \"Joe's \\\"Diner\\\"\"";
    // without a quote, with an open one, and between the two an editor inserts
    assert_eq!(accept("2026-04-12 * |", "Joe's \"Diner\""), diner);
    assert_eq!(accept("2026-04-12 * joe|", "Joe's \"Diner\""), diner);
    assert_eq!(accept("2026-04-12 * \"joe|", "Joe's \"Diner\""), diner);
    assert_eq!(accept("2026-04-12 * \"joe|\"", "Joe's \"Diner\""), diner);
    assert_eq!(accept("2026-04-12 * \"|Star\" \"a\"", "Back\\slash"), "2026-04-12 * \"Back\\\\slash\" \"a\"");
    // a quote that opens the narration does not close the payee
    assert_eq!(accept("2026-04-12 * \"星| \"拿铁\"\n", "星巴克"), "2026-04-12 * \"星巴克\" \"拿铁\"\n");
    // the escaped quote typed so far matches the payee's own
    assert_eq!(accept("2026-04-12 * \"Joe's \\\"D|", "Joe's \"Diner\""), diner);
    // the text to match starts at `from`, behind the quote
    let (source, offset) = split_cursor("2026-04-12 * \"星|\"");
    let list = zhang("2026-04-12 * \"星|\"").expect("payees");
    assert_eq!(slice(&source, list.from, offset), "星");

    for marked in [
        "2026-04-12 *|",
        "2026-04-12 * \"a\" \"星|\"",
        "2026-04-12 * \"a\"|",
        "2026-04-12 * \"a\" |",
        "2026-04-12 星|",
    ] {
        assert_eq!(zhang(marked), None, "{marked}");
    }
}

#[test]
fn commodities_follow_an_amount() {
    let all = ["CNY", "USD", "AAPL"];
    let posting = |tail: &str| format!("2026-04-12 * \"a\"\n  Assets:A {tail}\n");
    for tail in [
        "10 |",
        "-(1 + 2) / 3 |",
        "1,000.00 |",
        "10 USD @ 7.1 |",
        "10 USD @@ 71 |",
        "10 AAPL {180 |",
        "10 AAPL {180 # 5 |",
        "10 USD {2026-01-01, 7 |}",
        "10 USD {2026-01-01,7 |}",
        "10 AAPL {\"lot1\",180 |}",
        "1e5 |",
        "-1.5e-9 |",
        "1,000e+2 |",
    ] {
        assert_eq!(labels(zhang(&posting(tail))), all, "{tail}");
        assert_eq!(labels(beancount(&posting(tail))), all, "{tail}");
    }
    assert_eq!(accept(&posting("10 U|S @ 7 CNY"), Dialect::Zhang, "USD"), posting("10 USD @ 7 CNY"));
    assert_eq!(accept(&posting("10C|"), Dialect::Zhang, "CNY"), posting("10CNY"));
    for tail in [
        "|",
        "1|",
        "-|",
        "10 USD |",
        "10 USD {|",
        "10 USD {2026-01-01 |",
        "10 USD {7 CNY,2026-01-01 |",
        // a commodity may end in digits
        "10 SP500 |",
        "10 V2030 |",
        "10 HK00700 |",
        "10SP500 |",
        "10 E5 |",
        "10 USD @ 7 SP500 |",
        "10 USD {2026-01-01 09:30 |",
        "10 USD {1 USD, \"5 |",
        "10 ; 5 |",
        "10 USD // 5 |",
        "10 USD # 5 |",
    ] {
        assert_eq!(labels(zhang(&posting(tail))), Vec::<String>::new(), "{tail}");
    }
    // `*` multiplies or starts a comment in beancount
    assert_eq!(labels(beancount(&posting("10 * 2 |"))), all);
    assert_eq!(labels(beancount(&posting("10 USD * 2 |"))), Vec::<String>::new());

    let zhang_heads = [
        "open Assets:A |",
        "open Assets:A CNY, |",
        "price |",
        "price USD 7 |",
        "balance Assets:A 10 |",
        "balance Assets:A 10 ~ 0.1 |",
        "budget Food |",
        "budget-add Food 10 |",
        "budget-transfer Food Fun 1 |",
        "commodity |",
    ];
    for head in zhang_heads {
        assert_eq!(labels(zhang(&format!("2026-04-12 {head}"))), all, "{head}");
    }
    assert_eq!(
        accept("2026-04-12 open Assets:A CNY,U|\n", Dialect::Zhang, "USD"),
        "2026-04-12 open Assets:A CNY,USD\n"
    );
    for head in ["open Assets:A CNY |", "price USD |", "balance Assets:A |", "event \"a\" |"] {
        assert_eq!(zhang(&format!("2026-04-12 {head}")), None, "{head}");
    }

    let items = zhang("2026-04-12 price |").expect("commodities").items;
    let details = items.iter().map(|it| it.detail.as_deref()).collect::<Vec<_>>();
    assert_eq!(details, [Some("operating currency"), Some("7.10 CNY"), None]);
}

#[test]
fn tags_and_links_follow_their_mark() {
    assert_eq!(labels(zhang("2026-04-12 * \"a\" #|")), ["#trip", "#tokyo-2026"]);
    assert_eq!(labels(zhang("2026-04-12 * \"a\" \"b\" ^inv|")), ["^invoice-1"]);
    assert_eq!(labels(zhang("2026-04-12 note Assets:A \"b\" #to|")), ["#tokyo-2026", "#trip"][..1]);
    assert_eq!(labels(beancount("pushtag |")), ["#trip", "#tokyo-2026"]);
    assert_eq!(
        accept("2026-04-12 * \"a\" #t|okyo ^b\n", Dialect::Zhang, "#tokyo-2026"),
        "2026-04-12 * \"a\" #tokyo-2026 ^b\n"
    );
    assert_eq!(accept("poptag #tr|\n", Dialect::Beancount, "#trip"), "poptag #trip\n");
    // a comment is none
    for marked in [
        "2026-04-12 * \"a\" # tr|",
        "2026-04-12 * \"a\" ; #tr|",
        "# tr|",
        "; ^inv|",
        "2026-04-12 * \"a\"\n  # al|",
        "2026-04-12 * \"a\"\n  Assets:A 1 CNY #tr|",
    ] {
        assert_eq!(zhang(marked), None, "{marked}");
    }
}

#[test]
fn options_are_offered_as_strings() {
    let names = labels(zhang("option |"));
    assert_eq!(names[..2], ["title", "operating_currency"]);
    assert_eq!(accept("option |", Dialect::Zhang, "timezone"), "option \"timezone\"");
    assert_eq!(accept("option \"time|\" \"UTC\"", Dialect::Zhang, "timezone"), "option \"timezone\" \"UTC\"");
    assert_eq!(zhang("option \"timezone\" \"U|"), None);
}

#[test]
fn budgets_are_words_in_zhang_and_strings_in_beancount() {
    assert_eq!(labels(zhang("2026-04-12 budget-add |")), ["Food", "Fun"]);
    assert_eq!(labels(zhang("2026-04-12 budget-transfer Food fu|")), ["Fun"]);
    assert_eq!(zhang("2026-04-12 budget-close \"F|"), None);
    let custom = "2026-04-12 custom \"budget-transfer\" \"Food\" |";
    assert_eq!(
        accept(custom, Dialect::Beancount, "Fun"),
        "2026-04-12 custom \"budget-transfer\" \"Food\" \"Fun\""
    );
    assert_eq!(labels(beancount("2026-04-12 custom \"budget\" \"Food\" \"C|\"")), ["CNY"]);
    assert_eq!(labels(beancount("2026-04-12 custom \"budget-add\" \"Food\" 10 |")), ["CNY", "USD", "AAPL"]);
    // any other custom directive may name an account
    assert_eq!(labels(zhang("2026-04-12 custom \"autopay\" Exp|")), ["Expenses:餐饮:咖啡"]);
    assert_eq!(zhang("2026-04-12 custom \"autopay\" foo|"), None);
}

/// Text written against the word at the cursor stays, as the user may have meant it as a comment or the next mark.
#[test]
fn what_follows_a_word_without_a_space_is_kept() {
    let header = |tail: &str| format!("2026-04-12 * \"a\" {tail}\n");
    for (marked, label, expected) in [
        ("#tr|;note", "#trip", "#trip;note"),
        ("#to|kyo;note", "#tokyo-2026", "#tokyo-2026;note"),
        ("#tr|#tokyo-2026", "#trip", "#trip#tokyo-2026"),
        ("#tr|^invoice-1", "#trip", "#trip^invoice-1"),
        ("^inv|;note", "^invoice-1", "^invoice-1;note"),
        ("^inv|#trip", "^invoice-1", "^invoice-1#trip"),
        ("^inv|^b", "^invoice-1", "^invoice-1^b"),
    ] {
        assert_eq!(accept(&header(marked), Dialect::Zhang, label), header(expected), "{marked}");
    }
    for (marked, label, expected) in [
        ("2026-04-12 open Assets:A\n  al|i;note", "alias", "2026-04-12 open Assets:A\n  alias: ;note"),
        ("2026-04-12 * \"a\"\n  inv|;note", "invoice", "2026-04-12 * \"a\"\n  invoice: ;note"),
        ("2026-04-12 budget-close Foo|;note", "Food", "2026-04-12 budget-close Food;note"),
        ("2026-04-12 * 星|;note", "星巴克", "2026-04-12 * \"星巴克\";note"),
        ("option ti|;note", "title", "option \"title\";note"),
        // an account may hold a `;`
        ("2026-04-12 close Assets:B|ank;x", "Assets:Bank:Old", "2026-04-12 close Assets:Bank:Old"),
    ] {
        assert_eq!(accept(marked, Dialect::Zhang, label), expected, "{marked}");
    }
}

#[test]
fn a_long_list_is_cut_and_says_so() {
    let payees = (0..500).map(|it| format!("Payee {it}")).collect::<Vec<_>>();
    let context = LedgerContext {
        payees,
        ..LedgerContext::default()
    };
    let complete = |source: &str| Document::new(source, Dialect::Zhang).complete(source.len() as u32, &context).expect("payees");
    let all = complete("2026-04-12 * \"");
    assert!(all.is_incomplete);
    assert_eq!((all.items.len(), all.items[0].label.as_str()), (200, "Payee 0"));
    let few = complete("2026-04-12 * \"payee 49");
    assert!(!few.is_incomplete);
    assert_eq!(few.items[0].label, "Payee 49");
}

#[test]
fn without_a_snapshot_the_language_itself_is_completed() {
    let complete = |marked: &str| {
        let (source, offset) = split_cursor(marked);
        labels(Document::new(&source, Dialect::Zhang).complete(offset, &LedgerContext::default()))
    };
    assert_eq!(complete("2026-04-12 ope|"), ["open"]);
    assert_eq!(complete("option \"titl|"), ["title"]);
    assert_eq!(complete("2026-04-12 open Assets:A\n  prec|"), ["precision"]);
    assert_eq!(complete("2026-04-12 close |"), Vec::<String>::new());
}

#[test]
fn exact_matches_rank_before_prefixes_and_operating_currency() {
    let snapshot = r#"{
        "operating_currency": "USDT",
        "commodities": [{"name": "USDT"}, {"name": "USD"}],
        "tags": ["trip-2026-tokyo", "trip"],
        "links": ["inv-22", "inv-2"]
    }"#;
    let ctx = LedgerContext::from_json(snapshot).expect("snapshot");
    let complete = |marked: &str| {
        let (source, offset) = split_cursor(marked);
        labels(Document::new(&source, Dialect::Zhang).complete(offset, &ctx))
    };

    // Empty prefix keeps operating currency first.
    assert_eq!(complete("2026-04-12 *\n  Expenses:Food 10 |"), ["USDT", "USD"]);
    // Exact match ranks ahead of a prefix-matching operating currency.
    assert_eq!(complete("2026-04-12 *\n  Expenses:Food 10 USD|"), ["USD", "USDT"]);
    // Exact tag and link matches rank ahead of more-recent prefix matches.
    assert_eq!(complete("2026-04-12 * \"a\" #trip|"), ["#trip", "#trip-2026-tokyo"]);
    assert_eq!(complete("2026-04-12 * \"a\" ^inv-2|"), ["^inv-2", "^inv-22"]);
}
