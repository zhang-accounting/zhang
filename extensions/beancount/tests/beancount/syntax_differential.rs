//! Differential tests asserting that every `.bean`/`.beancount` ledger fixture
//! accepted by `beancount::parser::parse` yields 0 diagnostics in `zhang-syntax`,
//! and that formatting preserves backend AST semantics identically.

use std::fs;
use std::path::{Path, PathBuf};

use beancount::directives::BeancountDirective;
use beancount::parser::parse;
use zhang_syntax::{diagnostics, format, Dialect, FormatOptions};

fn collect_beancount_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_beancount_files(&path, out);
        } else if matches!(path.extension().and_then(|e| e.to_str()), Some("bean" | "beancount")) {
            out.push(path);
        }
    }
}

#[test]
fn every_valid_beancount_fixture_has_zero_syntax_diagnostics_and_preserves_ast_after_format() {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let root = manifest_dir.parent().and_then(Path::parent).expect("workspace root");

    let mut files = Vec::new();
    collect_beancount_files(&manifest_dir.join("tests"), &mut files);
    collect_beancount_files(&root.join("examples"), &mut files);
    collect_beancount_files(&root.join("integration-tests"), &mut files);
    files.sort();
    assert!(!files.is_empty(), "expected .bean/.beancount fixtures");

    let mut checked = 0usize;
    for path in files {
        let Ok(content) = fs::read_to_string(&path) else {
            continue;
        };
        let Ok(parsed_before) = parse(&content, None) else {
            continue;
        };

        let diags = diagnostics(&content, Dialect::Beancount);
        assert!(
            diags.is_empty(),
            "zhang-syntax reported diagnostics on backend-valid beancount fixture {}: {diags:?}",
            path.display()
        );

        let formatted = format(&content, Dialect::Beancount, FormatOptions::default());
        assert_eq!(
            formatted,
            format(&formatted, Dialect::Beancount, FormatOptions::default()),
            "formatter not idempotent on {}",
            path.display()
        );

        let before: Vec<BeancountDirective> = parsed_before.into_iter().map(|s| s.data).collect();
        let after: Vec<BeancountDirective> = parse(&formatted, None)
            .unwrap_or_else(|e| panic!("formatted {} failed to parse: {e}", path.display()))
            .into_iter()
            .map(|s| s.data)
            .collect();
        assert_eq!(before, after, "formatted AST diverged on {}", path.display());
        checked += 1;
    }

    let valid_edge_cases = [
        "2026-01-01 custom \"fava-option\" \"language\" \"zh\"; note: 界面语言\n",
        "plugin \"beancount.plugins.auto\"; see: docs\n",
        "plugin \"beancount.plugins.auto\"* see: docs\n",
        "2026-01-01 custom \"fava-option\" \"language\" \"zh\";中文\n",
        "2026-01-01 custom \"budget\" \"Food\" \"CNY\" ; monthly\n",
        "2026-04-01 * \"京东\" \"显示器\"\n  Expenses:数码 1000 CNY;屏27\"\n  Expenses:大件 2000 CNY;屏32\"\n  Assets:现金\n",
        "2026-04-01 * \"京东\" \"显示器\"\n  Expenses:数码 1000 CNY*屏27\"\n  Expenses:大件 2000 CNY * 屏32\"\n  Assets:券商 10 * 2 USD {\"lot\n2\"}\n  Assets:股票 1.*2 X {1 USD, \"l1\n  l2\"}\n  Assets:现金\n",
        "2026-04-01 !^link\n  Assets:Cash 10 USD\n",
        "2026-01-01 open Assets:Cash\n  入住: 2026-01-01 * 2\n  备注: 2026-01-01 * comment\n  复核: 2026-01-01 * 2 * comment\n",
    ];
    for input in valid_edge_cases {
        let before: Vec<BeancountDirective> = parse(input, None).expect("beancount parses").into_iter().map(|s| s.data).collect();
        let diags = diagnostics(input, Dialect::Beancount);
        assert!(
            diags.is_empty(),
            "zhang-syntax reported diagnostics on valid beancount input {input:?}: {diags:?}"
        );
        let formatted = format(input, Dialect::Beancount, FormatOptions::default());
        assert_eq!(
            formatted,
            format(&formatted, Dialect::Beancount, FormatOptions::default()),
            "not idempotent on {input:?}"
        );
        let after: Vec<BeancountDirective> = parse(&formatted, None)
            .unwrap_or_else(|e| panic!("formatted {input:?} failed to parse: {e}\nformatted:\n{formatted}"))
            .into_iter()
            .map(|s| s.data)
            .collect();
        assert_eq!(before, after, "formatted AST diverged on {input:?}\nformatted:\n{formatted}");
    }

    assert!(checked >= 20, "expected to verify >= 20 real beancount fixtures, only checked {checked}");
}

#[test]
fn backend_rejected_beancount_inputs_produce_syntax_diagnostics() {
    let invalid_cases = [
        "plugin \"beancount.plugins.auto\" ; see: docs\n",
        "2026-01-01 custom \"fava-option\" \"language\" \"zh\" ; note: 界面语言\n",
        "2026-04-01 * \"京东\" \"显示器\"\n  Expenses:数码 1000 CNY;屏27\"\n  Expenses:大件 2000;屏32\"\n  Assets:现金\n",
        "2026-01-01 open Assets:Cash\n  入住: 2026-01-01 * 2 个晚上\n",
        "2026-01-01 open Assets:Cash\n  入住: 2026-01-01 * -2 个晚上\n",
        "2026-01-01 open Assets:Cash\n  入住: 2026-01-01 * (1 + 2) 个晚上\n",
        "2026-01-01 open Assets:Cash\n  括号: (1 + 2) * comment\n",
        "2026-04-12 open Assets:Bank\n  备注:\u{3000}中文\n",
        "2026-04-12 open Assets:Bank\n  备注:\u{00a0}中文\n",
        "2026-04-12 09:30 open Assets:Bank\n",
        "2026-04-12 open Assets:Bank\n  at: 2026-04-12 09:30\n",
        "2026-02-30 open Assets:Bank\n",
        "2026-04-12 balance Assets:Bank 100 USD with pad Equity:Opening\n",
        "2026-04-12 budget Food USD\n",
        "2026-04-12 open Assets:Broker AAPL \"UNKNOWN\"\n",
        "option \"title\" \"\\uZZZZ\"\n",
        "option \"title\" \"\\u中文\"\n",
        "option \"title\" \"unterminated\n",
        "2026-04-12 * \"Empty txn\"\n",
        "2026-04-12 * \"Missing comm\"\n  Expenses:Food 10\n",
        "2026-04-12 * \"Bad cost\"\n  Assets:Broker 1 AAPL {,}\n",
        "2026-04-12 * \"Compound total\"\n  Assets:Broker 1 AAPL {{10 # 2 USD}}\n",
        "2026-04-12 * \"Div zero\"\n  Expenses:Food (10 / 0) USD\n",
        "2026-04-12 open Assets:Bank\n  ratio: 1/0\n",
    ];

    for input in invalid_cases {
        assert!(parse(input, None).is_err(), "expected beancount backend to reject: {input:?}");
        let diags = diagnostics(input, Dialect::Beancount);
        assert!(!diags.is_empty(), "zhang-syntax missed error on backend-rejected beancount input: {input:?}");
    }

    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let root = manifest_dir.parent().and_then(Path::parent).expect("workspace root");
    let mut files = Vec::new();
    collect_beancount_files(&manifest_dir.join("tests"), &mut files);
    collect_beancount_files(&root.join("examples"), &mut files);
    collect_beancount_files(&root.join("integration-tests"), &mut files);
    for path in files {
        let Ok(content) = fs::read_to_string(&path) else {
            continue;
        };
        if let Err(err) = parse(&content, None) {
            if err.message.contains("number out of range") {
                continue;
            }
            let diags = diagnostics(&content, Dialect::Beancount);
            assert!(
                !diags.is_empty(),
                "zhang-syntax missed diagnostic on malformed beancount fixture {} (backend: {err})",
                path.display()
            );
        }
    }
}
