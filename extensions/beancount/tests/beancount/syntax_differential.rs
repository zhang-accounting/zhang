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

    assert!(checked >= 20, "expected to verify >= 20 real beancount fixtures, only checked {checked}");
}
