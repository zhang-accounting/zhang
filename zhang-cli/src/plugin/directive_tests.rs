//! Unit tests for remote plugin identity matching and span-preserving directive editing.

use beancount::Beancount;
use zhang_core::data_source::FileText;
use zhang_core::data_type::text::ZhangDataType;
use zhang_core::data_type::{DataType, Dialect};
use zhang_core::plugin::remote::Sha256Digest;

use super::{apply_plugin_install, canonical_plugin_stem, format_plugin_directive, matches_remote_plugin, EditOutcome};
use crate::plugin::PluginCliError;

fn parse_zhang(text: &str) -> Vec<zhang_ast::Spanned<zhang_ast::Directive>> {
    ZhangDataType {}.transform(text.to_owned(), Some("main.zhang".to_owned())).expect("parse zhang")
}

fn parse_beancount(text: &str) -> Vec<zhang_ast::Spanned<zhang_ast::Directive>> {
    Beancount {}.transform(text.to_owned(), Some("main.bean".to_owned())).expect("parse beancount")
}

#[test]
fn canonical_stem_matches_versioned_plugin_releases_without_false_positives() {
    assert_eq!(
        canonical_plugin_stem("https://github.com/zhang-accounting/zhang/releases/download/mcp-v0.4.0/zhang-mcp-0.4.0.lua"),
        Some(("zhang-mcp".to_owned(), "lua".to_owned()))
    );
    assert_eq!(
        canonical_plugin_stem("https://github.com/zhang-accounting/zhang/releases/download/mcp-v0.4.1/zhang-mcp-0.4.1-rc.1.lua?sig=1"),
        Some(("zhang-mcp".to_owned(), "lua".to_owned()))
    );
    assert_eq!(
        canonical_plugin_stem("https://example.com/zhang-mcp_v0.5.0.LUA"),
        Some(("zhang-mcp".to_owned(), "lua".to_owned()))
    );
    assert_eq!(
        canonical_plugin_stem("https://example.com/report-v2.wasm"),
        Some(("report".to_owned(), "wasm".to_owned()))
    );

    assert!(matches_remote_plugin(
        "https://github.com/zhang-accounting/zhang/releases/download/mcp-v0.4.0/zhang-mcp-0.4.0.lua",
        "https://github.com/zhang-accounting/zhang/releases/download/mcp-v0.4.1/zhang-mcp-0.4.1.lua"
    ));
    assert!(matches_remote_plugin("https://example.com/v1/mcp.lua", "https://example.com/v2/mcp.lua"));
    assert!(!matches_remote_plugin(
        "https://example.com/zhang-mcp-0.4.0.lua",
        "https://example.com/zhang-mcp-0.4.0.wasm"
    ));
    assert!(!matches_remote_plugin(
        "https://example.com/my-plugin-1.lua",
        "https://example.com/my-plugin-2.lua"
    ));
    assert!(!matches_remote_plugin(
        "https://example.com/fx-rate-1.0.0.wasm",
        "https://example.com/budget-1.0.0.wasm"
    ));
}

#[test]
fn first_install_appends_cleanly_in_zhang_and_beancount_dialects() {
    let sha = Sha256Digest::from_bytes(b"return {}");
    let url = "https://example.com/zhang-mcp-0.4.0.lua";

    assert_eq!(
        format_plugin_directive(url, &sha, Dialect::Zhang),
        format!("plugin \"{}\"\n  sha256: \"{}\"", url, sha.to_hex())
    );

    // Append to existing Zhang file with local and bundled plugins untouched
    let existing = "option \"features.plugin\" \"true\"\n; keep comment\nplugin \"zhang:mcp\"\n";
    let file_text = FileText::new(existing.to_owned());
    let directives = parse_zhang(&file_text.text);
    let (updated, outcome) = apply_plugin_install(&file_text, &directives, "main.zhang", url, &sha, Dialect::Zhang).unwrap();
    assert_eq!(outcome, EditOutcome::Appended);
    assert_eq!(
        updated.text,
        format!(
            "option \"features.plugin\" \"true\"\n; keep comment\nplugin \"zhang:mcp\"\n\nplugin \"{}\"\n  sha256: \"{}\"\n",
            url,
            sha.to_hex()
        )
    );
    parse_zhang(&updated.text);

    // Append to Beancount file
    let bean_existing = "option \"features.plugin\" \"true\"\n1970-01-01 open Assets:Cash CNY\n";
    let bean_text = FileText::new(bean_existing.to_owned());
    let bean_directives = parse_beancount(&bean_text.text);
    let (bean_updated, bean_outcome) = apply_plugin_install(&bean_text, &bean_directives, "main.bean", url, &sha, Dialect::Beancount).unwrap();
    assert_eq!(bean_outcome, EditOutcome::Appended);
    assert!(bean_updated
        .text
        .ends_with(&format!("\n\nplugin \"{}\"\n  sha256: \"{}\"\n", url, sha.to_hex())));
    parse_beancount(&bean_updated.text);
}

#[test]
fn in_place_upgrade_preserves_comments_indentation_args_bom_crlf_and_other_meta() {
    let old_sha = Sha256Digest::from_bytes(b"old");
    let new_sha = Sha256Digest::from_bytes(b"new");
    let old_url = "https://example.com/releases/v0.4.0/zhang-mcp-0.4.0.lua";
    let new_url = "https://example.com/releases/v0.4.1/zhang-mcp-0.4.1.lua";

    let raw = format!(
        "\u{feff}; top comment\r\noption \"features.plugin\" \"true\"\r\n\r\n\
         plugin \"{}\" \"arg1\" ; MCP server\r\n\
         \x20\x20\x20\x20timeout: \"20s\" ; keep timeout\r\n\
         \x20\x20\x20\x20sha256: \"SHA256:{}\" ; pinned digest\r\n\
         \x20\x20\x20\x20allowed_origins: \"https://ledger.example.com\"\r\n\
         \x20\x20\x20\x20allowed_writes: \"transaction\"\r\n\
         \x20\x20\x20\x20allowed_writes: \"open\"\r\n\r\n\
         ; trailing comment\r\n\
         1970-01-01 open Assets:Cash CNY\r\n",
        old_url,
        old_sha.to_hex().to_uppercase()
    );
    let file_text = FileText::new(raw);
    assert!(file_text.bom);
    let directives = parse_zhang(&file_text.text);

    let (updated, outcome) = apply_plugin_install(&file_text, &directives, "main.zhang", new_url, &new_sha, Dialect::Zhang).unwrap();
    assert_eq!(
        outcome,
        EditOutcome::Updated {
            previous_url: old_url.to_owned()
        }
    );
    assert!(updated.bom);

    let expected = format!(
        "; top comment\r\noption \"features.plugin\" \"true\"\r\n\r\n\
         plugin \"{}\" \"arg1\" ; MCP server\r\n\
         \x20\x20\x20\x20timeout: \"20s\" ; keep timeout\r\n\
         \x20\x20\x20\x20sha256: \"{}\" ; pinned digest\r\n\
         \x20\x20\x20\x20allowed_origins: \"https://ledger.example.com\"\r\n\
         \x20\x20\x20\x20allowed_writes: \"transaction\"\r\n\
         \x20\x20\x20\x20allowed_writes: \"open\"\r\n\r\n\
         ; trailing comment\r\n\
         1970-01-01 open Assets:Cash CNY\r\n",
        new_url,
        new_sha.to_hex()
    );
    assert_eq!(updated.text, expected);
    parse_zhang(&updated.text);
}

#[test]
fn in_place_upgrade_inserts_missing_sha256_and_deduplicates_duplicate_sha256() {
    let sha = Sha256Digest::from_bytes(b"pinned");
    let url = "https://example.com/demo-1.0.0.lua";

    // Single-line directive with no sha256 meta yet
    let single = format!("plugin \"{}\"\n1970-01-01 open Assets:Cash\n", url);
    let ft = FileText::new(single);
    let directives = parse_zhang(&ft.text);
    let (updated, outcome) = apply_plugin_install(&ft, &directives, "main.zhang", url, &sha, Dialect::Zhang).unwrap();
    assert!(matches!(outcome, EditOutcome::Updated { .. }));
    assert_eq!(
        updated.text,
        format!("plugin \"{}\"\n  sha256: \"{}\"\n1970-01-01 open Assets:Cash\n", url, sha.to_hex())
    );
    parse_zhang(&updated.text);

    // Directive with other meta + missing sha256
    let with_meta = format!("plugin \"{}\"\n    timeout: \"10s\"\n", url);
    let ft2 = FileText::new(with_meta);
    let d2 = parse_zhang(&ft2.text);
    let (u2, _) = apply_plugin_install(&ft2, &d2, "main.zhang", url, &sha, Dialect::Zhang).unwrap();
    assert_eq!(u2.text, format!("plugin \"{}\"\n    sha256: \"{}\"\n    timeout: \"10s\"\n", url, sha.to_hex()));
    parse_zhang(&u2.text);

    // Directive with duplicate sha256 lines collapses to one
    let dup = format!(
        "plugin \"{}\"\n  sha256: \"{}\"\n  timeout: \"10s\"\n  sha256: \"{}\"\n",
        url,
        "a".repeat(64),
        "b".repeat(64)
    );
    let ft3 = FileText::new(dup);
    let d3 = parse_zhang(&ft3.text);
    let (u3, _) = apply_plugin_install(&ft3, &d3, "main.zhang", url, &sha, Dialect::Zhang).unwrap();
    assert_eq!(u3.text, format!("plugin \"{}\"\n  sha256: \"{}\"\n  timeout: \"10s\"\n", url, sha.to_hex()));
    parse_zhang(&u3.text);
}

#[test]
fn matches_remote_plugin_requires_same_origin_and_non_version_path_segments() {
    // Positive: same host (case-insensitive / default :443), matching path segments with versioned release segment
    assert!(matches_remote_plugin(
        "https://github.com/zhang-accounting/zhang/releases/download/mcp-v0.4.0/zhang-mcp-0.4.0.lua",
        "https://GITHUB.COM:443/zhang-accounting/zhang/releases/download/mcp-v0.4.1/zhang-mcp-0.4.1.lua"
    ));
    assert!(matches_remote_plugin(
        "https://example.com/releases/0.4.0/zhang-mcp-0.4.0.lua",
        "https://example.com/releases/0.4.1/zhang-mcp-0.4.1.lua"
    ));
    assert!(matches_remote_plugin("https://example.com/v1/mcp.lua", "https://example.com/v2/mcp.lua"));

    // Negative: different host must never upgrade in place
    assert!(!matches_remote_plugin(
        "https://github.com/zhang-accounting/zhang/releases/download/mcp-v0.4.0/zhang-mcp-0.4.0.lua",
        "https://evil.example.com/zhang-accounting/zhang/releases/download/mcp-v0.4.1/zhang-mcp-0.4.1.lua"
    ));
    // Negative: different port must never upgrade in place
    assert!(!matches_remote_plugin("https://example.com/v1/mcp.lua", "https://example.com:8443/v2/mcp.lua"));
    // Negative: same host, different owner
    assert!(!matches_remote_plugin(
        "https://github.com/zhang-accounting/zhang/releases/download/mcp-v0.4.0/zhang-mcp-0.4.0.lua",
        "https://github.com/other-org/zhang/releases/download/mcp-v0.4.1/zhang-mcp-0.4.1.lua"
    ));
    // Negative: same host and owner, different repository
    assert!(!matches_remote_plugin(
        "https://github.com/zhang-accounting/zhang/releases/download/mcp-v0.4.0/zhang-mcp-0.4.0.lua",
        "https://github.com/zhang-accounting/other-repo/releases/download/mcp-v0.4.1/zhang-mcp-0.4.1.lua"
    ));
    // Negative: different non-version prefix on versioned path segment
    assert!(!matches_remote_plugin(
        "https://github.com/zhang-accounting/zhang/releases/download/mcp-v0.4.0/zhang-mcp-0.4.0.lua",
        "https://github.com/zhang-accounting/zhang/releases/download/other-v0.4.1/zhang-mcp-0.4.1.lua"
    ));
    // Negative: different path depth
    assert!(!matches_remote_plugin(
        "https://example.com/v0.4.0/zhang-mcp-0.4.0.lua",
        "https://example.com/releases/v0.4.1/zhang-mcp-0.4.1.lua"
    ));
}

#[test]
fn in_place_upgrade_works_in_beancount_dialect_preserving_comments_and_meta() {
    let old_sha = Sha256Digest::from_bytes(b"bean-old");
    let new_sha = Sha256Digest::from_bytes(b"bean-new");
    let old_url = "https://example.com/releases/v0.4.0/zhang-mcp-0.4.0.lua";
    let new_url = "https://example.com/releases/v0.4.1/zhang-mcp-0.4.1.lua";

    let raw = format!(
        "; beancount ledger\noption \"features.plugin\" \"true\"\n\n\
         plugin \"{}\" ; remote mcp\n\
         \x20\x20timeout: \"15s\"\n\
         \x20\x20sha256: \"{}\"\n\
         \x20\x20allowed_writes: \"transaction\"\n\n\
         1970-01-01 open Assets:Cash CNY\n",
        old_url, old_sha
    );
    let ft = FileText::new(raw);
    let directives = parse_beancount(&ft.text);
    let (updated, outcome) = apply_plugin_install(&ft, &directives, "main.bean", new_url, &new_sha, Dialect::Beancount).unwrap();
    assert_eq!(
        outcome,
        EditOutcome::Updated {
            previous_url: old_url.to_owned()
        }
    );
    assert_eq!(
        updated.text,
        format!(
            "; beancount ledger\noption \"features.plugin\" \"true\"\n\n\
             plugin \"{}\" ; remote mcp\n\
             \x20\x20timeout: \"15s\"\n\
             \x20\x20sha256: \"{}\"\n\
             \x20\x20allowed_writes: \"transaction\"\n\n\
             1970-01-01 open Assets:Cash CNY\n",
            new_url, new_sha
        )
    );
    parse_beancount(&updated.text);
}

#[test]
fn ambiguous_matching_directives_are_rejected_without_editing() {
    let sha = Sha256Digest::from_bytes(b"v2");
    let content = format!(
        "plugin \"https://example.com/zhang-mcp-0.4.0.lua\"\n  sha256: \"{}\"\n\n\
         plugin \"https://example.com/zhang-mcp-0.4.1.lua\"\n  sha256: \"{}\"\n",
        "a".repeat(64),
        "b".repeat(64)
    );
    let ft = FileText::new(content);
    let directives = parse_zhang(&ft.text);
    let err = apply_plugin_install(&ft, &directives, "main.zhang", "https://example.com/zhang-mcp-0.4.2.lua", &sha, Dialect::Zhang).unwrap_err();
    assert!(matches!(err, PluginCliError::AmbiguousPluginDirective { count: 2, .. }), "{}", err);
}
