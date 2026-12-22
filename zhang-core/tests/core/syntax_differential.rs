//! Differential tests asserting that every `.zhang` ledger fixture accepted by
//! `zhang-core`'s backend parser yields 0 diagnostics in `zhang-syntax`, and
//! that formatting preserves backend AST semantics identically.

use std::fs;
use std::path::{Path, PathBuf};

use zhang_ast::account::is_account_component_char as ast_account_char;
use zhang_ast::Directive;
use zhang_core::data_type::text::parser::parse;
use zhang_syntax::lex::is_account_component_char as syntax_account_char;
use zhang_syntax::{diagnostics, format, Dialect, FormatOptions};

fn collect_files(dir: &Path, ext: &str, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_files(&path, ext, out);
        } else if path.extension().and_then(|e| e.to_str()) == Some(ext) {
            out.push(path);
        }
    }
}

fn directives_only(input: &str) -> Vec<Directive> {
    parse(input, None).expect("ledger parses").into_iter().map(|spanned| spanned.data).collect()
}

#[test]
fn account_component_char_predicate_matches_zhang_ast() {
    for code in 0u32..=0x7F {
        if let Some(ch) = char::from_u32(code) {
            assert_eq!(syntax_account_char(ch), ast_account_char(ch), "mismatch for ASCII {ch:?}");
        }
    }
    for ch in ['中', '文', '😀', '\u{a0}', '\u{3000}', 'é', ';', '#', '*', '/'] {
        assert_eq!(syntax_account_char(ch), ast_account_char(ch), "mismatch for Unicode {ch:?}");
    }
}

#[test]
fn every_valid_zhang_fixture_has_zero_syntax_diagnostics_and_preserves_ast_after_format() {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let root = manifest_dir.parent().expect("workspace root");

    let mut files = Vec::new();
    collect_files(&root.join("examples"), "zhang", &mut files);
    collect_files(&root.join("integration-tests"), "zhang", &mut files);
    files.sort();
    assert!(!files.is_empty(), "expected .zhang fixtures in examples/ and integration-tests/");

    let mut checked = 0usize;
    for path in files {
        let Ok(content) = fs::read_to_string(&path) else {
            continue;
        };
        let Ok(parsed_before) = parse(&content, None) else {
            // Skip intentionally malformed syntax-error fixtures.
            continue;
        };

        let diags = diagnostics(&content, Dialect::Zhang);
        assert!(
            diags.is_empty(),
            "zhang-syntax reported diagnostics on backend-valid fixture {}: {diags:?}",
            path.display()
        );

        let formatted = format(&content, Dialect::Zhang, FormatOptions::default());
        assert_eq!(
            formatted,
            format(&formatted, Dialect::Zhang, FormatOptions::default()),
            "formatter not idempotent on {}",
            path.display()
        );

        let before: Vec<Directive> = parsed_before.into_iter().map(|s| s.data).collect();
        let after = directives_only(&formatted);
        assert_eq!(before, after, "formatted AST diverged on {}", path.display());
        checked += 1;
    }

    let valid_edge_cases = [
        "2026-01-01 custom \"fava-option\" \"language\" \"zh\"; note: 界面语言\n",
        "plugin \"beancount.plugins.auto\"; see: docs\n",
        "2026-01-01 custom \"fava-option\" \"language\" \"zh\";中文\n",
        "2026-04-01 * \"京东\" \"显示器\"\n  Expenses:数码 1000 CNY;屏27\"\n  Expenses:大件 2000 CNY;屏32\"\n  Assets:现金\n",
        "2026-04-01 !^link\n  Assets:Cash 10 CNY\n",
        "2026-04-01 open Assets:Cash\n  k: 2026-01-01 CNY\n",
    ];
    for input in valid_edge_cases {
        let before = directives_only(input);
        let diags = diagnostics(input, Dialect::Zhang);
        assert!(diags.is_empty(), "zhang-syntax reported diagnostics on valid input {input:?}: {diags:?}");
        let formatted = format(input, Dialect::Zhang, FormatOptions::default());
        assert_eq!(
            formatted,
            format(&formatted, Dialect::Zhang, FormatOptions::default()),
            "not idempotent on {input:?}"
        );
        let after = directives_only(&formatted);
        assert_eq!(before, after, "formatted AST diverged on {input:?}\nformatted:\n{formatted}");
    }

    assert!(checked >= 20, "expected to verify >= 20 real .zhang fixtures, only checked {checked}");
}

#[test]
fn backend_rejected_zhang_inputs_produce_syntax_diagnostics() {
    let invalid_cases = [
        "plugin \"beancount.plugins.auto\" ; see: docs\n",
        "2026-01-01 custom \"fava-option\" \"language\" \"zh\" ; note: 界面语言\n",
        "2026-04-01 * \"京东\" \"显示器\"\n  Expenses:数码 1000 CNY;屏27\"\n  Expenses:大件 2000;屏32\"\n  Assets:现金\n",
        "2026-04-12 open Assets:Bank\n  备注:\u{3000}中文\n",
        "2026-04-12 open Assets:Bank\n  备注:\u{00a0}中文\n",
        "2026-04-12 open Assets:Bank\n  at: 2026-04-12 09:30\n",
        "2026-02-30 open Assets:Bank\n",
        "* heading comment is invalid in zhang\n",
        "pushtag #trip\n",
        "poptag #trip\n",
        "pushmeta k: \"v\"\n",
        "popmeta k:\n",
        "2026-04-12 open Assets:Broker AAPL \"FIFO\"\n",
        "option \"title\" \"\\uZZZZ\"\n",
        "option \"title\" \"\\u中文\"\n",
        "option \"title\" \"unterminated\n",
        "2026-04-12 * \"Empty txn\"\n",
        "2026-04-12 * \"Missing comm\"\n  Expenses:Food 10\n",
        "2026-04-12 * \"Bad account\"\n  Assets 10 CNY\n",
        "2026-04-12 * \"Bad cost\"\n  Assets:Broker 1 AAPL {,}\n",
        "2026-04-12 * \"Compound total\"\n  Assets:Broker 1 AAPL {{10 # 2 USD}}\n",
        "2026-04-12 * \"Dup cost\"\n  Assets:Broker 1 AAPL {10 USD, 20 USD}\n",
        "2026-04-12 * \"Div zero\"\n  Expenses:Food (10 / 0) CNY\n",
        "2026-04-12 open Assets:Bank\n  ratio: 1/0\n",
    ];

    for input in invalid_cases {
        assert!(parse(input, None).is_err(), "expected backend to reject: {input:?}");
        let diags = diagnostics(input, Dialect::Zhang);
        assert!(!diags.is_empty(), "zhang-syntax missed error on backend-rejected input: {input:?}");
    }

    // Any malformed `.zhang` fixture in the repository rejected by the backend must also
    // produce at least one diagnostic (excluding out-of-range decimal overflow handled by server).
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let root = manifest_dir.parent().expect("workspace root");
    let mut files = Vec::new();
    collect_files(&root.join("examples"), "zhang", &mut files);
    collect_files(&root.join("integration-tests"), "zhang", &mut files);
    for path in files {
        let Ok(content) = fs::read_to_string(&path) else {
            continue;
        };
        if let Err(err) = parse(&content, None) {
            if err.message.contains("number out of range") {
                continue;
            }
            let diags = diagnostics(&content, Dialect::Zhang);
            assert!(
                !diags.is_empty(),
                "zhang-syntax missed diagnostic on malformed fixture {} (backend: {err})",
                path.display()
            );
        }
    }
}
