//! Unit tests for `SHA256SUMS` parsing and target filename matching.

use zhang_core::plugin::remote::Sha256Digest;

use super::{lookup_sha256sum, url_filename};
use crate::plugin::PluginCliError;

#[test]
fn url_filename_extracts_last_path_segment_without_query_or_fragment() {
    assert_eq!(
        url_filename("https://github.com/zhang-accounting/zhang/releases/download/mcp-v0.4.0/zhang-mcp-0.4.0.lua?sig=abc#top"),
        Some("zhang-mcp-0.4.0.lua")
    );
    assert_eq!(url_filename("https://example.com/plugin.wasm"), Some("plugin.wasm"));
    assert_eq!(url_filename("https://example.com/"), None);
}

#[test]
fn lookup_sha256sum_parses_gnu_binary_bsd_bom_crlf_and_comments() {
    let sha_a = Sha256Digest::from_bytes(b"plugin-a");
    let sha_b = Sha256Digest::from_bytes(b"plugin-b");
    let sha_c = Sha256Digest::from_bytes(b"plugin-c");

    let doc = format!(
        "\u{feff}# release checksums\r\n\r\n{}  zhang-mcp-0.4.0.lua\r\n{} *./other.wasm\r\nSHA256 (bsd-plugin.lua) = {}\r\n",
        sha_a.to_hex().to_uppercase(),
        sha_b.to_hex(),
        sha_c.to_hex()
    );

    assert_eq!(lookup_sha256sum(&doc, "zhang-mcp-0.4.0.lua", "https://example.com/SHA256SUMS").unwrap(), sha_a);
    assert_eq!(lookup_sha256sum(&doc, "other.wasm", "https://example.com/SHA256SUMS").unwrap(), sha_b);
    assert_eq!(lookup_sha256sum(&doc, "bsd-plugin.lua", "https://example.com/SHA256SUMS").unwrap(), sha_c);
}

#[test]
fn lookup_sha256sum_rejects_missing_ambiguous_and_malformed_entries() {
    let sha_a = Sha256Digest::from_bytes(b"a").to_hex();
    let sha_b = Sha256Digest::from_bytes(b"b").to_hex();

    let missing = lookup_sha256sum(&format!("{}  other.lua\n", sha_a), "wanted.lua", "https://example.com/SHA256SUMS").unwrap_err();
    assert!(matches!(missing, PluginCliError::ChecksumNotFound { .. }), "{}", missing);

    let duplicate = format!("{}  demo.lua\n{}  ./demo.lua\n", sha_a, sha_b);
    let ambiguous = lookup_sha256sum(&duplicate, "demo.lua", "https://example.com/SHA256SUMS").unwrap_err();
    assert!(matches!(ambiguous, PluginCliError::AmbiguousChecksum { count: 2, .. }), "{}", ambiguous);

    let bad_hex = lookup_sha256sum("not-a-hash  demo.lua\n", "demo.lua", "https://example.com/SHA256SUMS").unwrap_err();
    assert!(matches!(bad_hex, PluginCliError::InvalidChecksums { .. }), "{}", bad_hex);

    let no_sep = lookup_sha256sum(&format!("{}\n", sha_a), "demo.lua", "https://example.com/SHA256SUMS").unwrap_err();
    assert!(matches!(no_sep, PluginCliError::InvalidChecksums { .. }), "{}", no_sep);
}
