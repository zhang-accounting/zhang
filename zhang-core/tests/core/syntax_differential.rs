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

    assert!(checked >= 20, "expected to verify >= 20 real .zhang fixtures, only checked {checked}");
}
