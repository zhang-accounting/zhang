//! Span-preserving remote `plugin` directive formatting, matching, and idempotent in-place editing.

use zhang_ast::{Directive, Spanned};
use zhang_core::data_source::{slashed, FileText};
use zhang_core::data_type::Dialect;
use zhang_core::plugin::remote::{is_remote_module, redact_raw_url, Sha256Digest, Url, SHA256_META_KEY};
use zhang_core::utils::string_::{quote_as, QuoteStyle};

use crate::plugin::checksums::url_filename;
use crate::plugin::PluginCliError;

/// A remote `plugin` directive located in a loaded ledger file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MatchedPluginDirective {
    pub file: String,
    pub module: String,
}

/// Result of editing a ledger entry file for `zhang plugin install`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EditOutcome {
    /// No matching remote plugin directive existed; a new directive was appended at the end of the file.
    Appended,
    /// Exactly one matching remote plugin directive existed and was updated in place.
    Updated { previous_url: String },
}

/// Format a standalone `plugin` directive snippet ready to paste into a Zhang or Beancount ledger.
pub fn format_plugin_directive(url: &str, sha256: &Sha256Digest, dialect: Dialect) -> String {
    let style = quote_style(dialect);
    format!("plugin {}\n  {}: {}", quote_as(url, style), SHA256_META_KEY, quote_as(&sha256.to_hex(), style))
}

/// Extract the canonical lower-case `(plugin_stem, extension)` of a remote plugin URL for version-upgrade matching.
///
/// Strips an optional trailing semver (`-0.4.0`, `-v1.2.3-rc.1`, `_1.0`) or major-version (`-v2`) suffix
/// so `zhang-mcp-0.4.0.lua` and `zhang-mcp-0.4.1.lua` resolve to `("zhang-mcp", "lua")`.
pub fn canonical_plugin_stem(raw_url: &str) -> Option<(String, String)> {
    let filename = url_filename(raw_url)?;
    let (raw_stem, raw_ext) = filename.rsplit_once('.')?;
    let ext = raw_ext.to_ascii_lowercase();
    if !matches!(ext.as_str(), "lua" | "wasm") || raw_stem.is_empty() {
        return None;
    }
    let stem = strip_version_suffix(raw_stem).to_ascii_lowercase();
    Some((stem, ext))
}

/// Whether an existing remote plugin URL matches `target_url` for safe in-place upgrades.
///
/// Exact URLs always match. Otherwise, both URLs must share the same scheme, host, port, and path depth,
/// every non-final path segment must either match verbatim or be a version-like segment with the same prefix
/// (such as `v0.4.0` -> `v0.4.1` or `mcp-v0.4.0` -> `mcp-v0.4.1`), and the final filename must resolve to
/// the same canonical `(plugin_stem, extension)`. This prevents cross-host or cross-repository plugins from
/// overwriting an existing directive and inheriting its granted capabilities.
pub fn matches_remote_plugin(existing_url: &str, target_url: &str) -> bool {
    if existing_url == target_url {
        return true;
    }
    let (Ok(existing), Ok(target)) = (Url::parse(existing_url), Url::parse(target_url)) else {
        return false;
    };
    if !existing.scheme().eq_ignore_ascii_case(target.scheme()) {
        return false;
    }
    let (Some(existing_host), Some(target_host)) = (existing.host_str(), target.host_str()) else {
        return false;
    };
    if !existing_host.eq_ignore_ascii_case(target_host) {
        return false;
    }
    if existing.port_or_known_default() != target.port_or_known_default() {
        return false;
    }
    let existing_segs: Vec<&str> = existing.path().trim_matches('/').split('/').filter(|s| !s.is_empty()).collect();
    let target_segs: Vec<&str> = target.path().trim_matches('/').split('/').filter(|s| !s.is_empty()).collect();
    if existing_segs.is_empty() || existing_segs.len() != target_segs.len() {
        return false;
    }
    let parent_count = existing_segs.len() - 1;
    if !existing_segs[..parent_count]
        .iter()
        .zip(&target_segs[..parent_count])
        .all(|(a, b)| path_segments_match(a, b))
    {
        return false;
    }
    match (canonical_plugin_stem(existing_url), canonical_plugin_stem(target_url)) {
        (Some(existing_key), Some(target_key)) => existing_key == target_key,
        _ => false,
    }
}

/// Find all remote `plugin` directives across `directives` (entry and included files) matching `target_url`.
pub fn find_matching_plugins(directives: &[Spanned<Directive>], default_file: &str, target_url: &str) -> Vec<MatchedPluginDirective> {
    directives
        .iter()
        .filter_map(|spanned| match &spanned.data {
            Directive::Plugin(plugin) => {
                let module = plugin.module.as_str();
                if is_remote_module(module) && matches_remote_plugin(module, target_url) {
                    let file = spanned
                        .span
                        .filename
                        .as_ref()
                        .map(|path| slashed(path))
                        .unwrap_or_else(|| default_file.to_owned());
                    Some(MatchedPluginDirective {
                        file,
                        module: module.to_owned(),
                    })
                } else {
                    None
                }
            }
            _ => None,
        })
        .collect()
}

/// Update an existing unique matching remote `plugin` directive in place (preserving comments, indentation,
/// positional arguments, and all other metadata) or append a new directive at the end of `file_text`.
///
/// Refuses without editing if more than one remote `plugin` directive matches `new_url`.
pub fn apply_plugin_install(
    file_text: &FileText, directives: &[Spanned<Directive>], endpoint: &str, new_url: &str, new_sha256: &Sha256Digest, dialect: Dialect,
) -> Result<(FileText, EditOutcome), PluginCliError> {
    let matched: Vec<(&Spanned<Directive>, &str)> = directives
        .iter()
        .filter_map(|spanned| match &spanned.data {
            Directive::Plugin(plugin) => {
                let module = plugin.module.as_str();
                (is_remote_module(module) && matches_remote_plugin(module, new_url)).then_some((spanned, module))
            }
            _ => None,
        })
        .collect();

    let eol = detect_eol(&file_text.text);
    match matched.as_slice() {
        [] => {
            let directive_text = format_plugin_directive(new_url, new_sha256, dialect).replace('\n', eol);
            let updated_text = append_directive_text(&file_text.text, &directive_text, eol);
            Ok((
                FileText {
                    bom: file_text.bom,
                    text: updated_text,
                },
                EditOutcome::Appended,
            ))
        }
        [(single, previous_url)] => {
            let start = single.span.start;
            let end = single.span.end;
            let span_slice = file_text.text.get(start..end).ok_or_else(|| PluginCliError::DirectiveEditFailed {
                endpoint: endpoint.to_owned(),
                detail: format!("directive span {}..{} is out of bounds", start, end),
            })?;
            let rewritten = rewrite_plugin_span(span_slice, endpoint, new_url, new_sha256, dialect, eol)?;
            let mut updated_text = String::with_capacity(file_text.text.len() + rewritten.len());
            updated_text.push_str(&file_text.text[..start]);
            updated_text.push_str(&rewritten);
            updated_text.push_str(&file_text.text[end..]);
            Ok((
                FileText {
                    bom: file_text.bom,
                    text: updated_text,
                },
                EditOutcome::Updated {
                    previous_url: (*previous_url).to_owned(),
                },
            ))
        }
        many => {
            let urls = many
                .iter()
                .map(|(_, url)| format!("{}: {}", endpoint, redact_raw_url(url)))
                .collect::<Vec<_>>()
                .join(", ");
            Err(PluginCliError::AmbiguousPluginDirective {
                count: many.len(),
                matches: urls,
            })
        }
    }
}

fn quote_style(dialect: Dialect) -> QuoteStyle {
    match dialect {
        Dialect::Zhang => QuoteStyle::Zhang,
        Dialect::Beancount => QuoteStyle::Beancount,
    }
}

fn detect_eol(text: &str) -> &'static str {
    if text.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    }
}

fn append_directive_text(existing: &str, directive_text: &str, eol: &str) -> String {
    if existing.trim().is_empty() {
        return format!("{}{}", directive_text, eol);
    }
    let mut out = existing.to_owned();
    if existing.ends_with("\r\n\r\n") || existing.ends_with("\n\n") {
        // already separated by a blank line
    } else if existing.ends_with("\r\n") || existing.ends_with('\n') {
        out.push_str(eol);
    } else {
        out.push_str(eol);
        out.push_str(eol);
    }
    out.push_str(directive_text);
    out.push_str(eol);
    out
}

fn path_segments_match(a: &str, b: &str) -> bool {
    if a == b {
        return true;
    }
    if is_version_suffix(a) && is_version_suffix(b) {
        return true;
    }
    match (split_versioned_segment(a), split_versioned_segment(b)) {
        (Some(prefix_a), Some(prefix_b)) => prefix_a.eq_ignore_ascii_case(prefix_b),
        _ => false,
    }
}

fn split_versioned_segment(segment: &str) -> Option<&str> {
    for (idx, byte) in segment.bytes().enumerate() {
        if idx > 0 && matches!(byte, b'-' | b'_') && is_version_suffix(&segment[idx + 1..]) {
            return Some(&segment[..idx]);
        }
    }
    None
}

fn strip_version_suffix(stem: &str) -> &str {
    split_versioned_segment(stem).unwrap_or(stem)
}

fn is_version_suffix(suffix: &str) -> bool {
    if suffix.is_empty() {
        return false;
    }
    if let Some(rest) = suffix.strip_prefix(['v', 'V']) {
        if !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()) {
            return true;
        }
        return is_dotted_version(rest);
    }
    is_dotted_version(suffix)
}

fn is_dotted_version(text: &str) -> bool {
    let bytes = text.as_bytes();
    let mut i = 0;
    let major_start = i;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        i += 1;
    }
    if i == major_start || i >= bytes.len() || bytes[i] != b'.' {
        return false;
    }
    i += 1;
    let minor_start = i;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        i += 1;
    }
    if i == minor_start {
        return false;
    }
    if i < bytes.len() && bytes[i] == b'.' {
        i += 1;
        let patch_start = i;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
        }
        if i == patch_start {
            return false;
        }
    }
    if i == bytes.len() {
        return true;
    }
    matches!(bytes[i], b'-' | b'+')
        && i + 1 < bytes.len()
        && bytes[i + 1..]
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'+' | b'_'))
}

fn rewrite_plugin_span(
    span_text: &str, endpoint: &str, new_url: &str, new_sha256: &Sha256Digest, dialect: Dialect, eol: &str,
) -> Result<String, PluginCliError> {
    let style = quote_style(dialect);
    let orig_ends_with_newline = span_text.ends_with('\n');
    let lines: Vec<&str> = span_text.split_inclusive('\n').collect();
    let Some((header, meta_lines)) = lines.split_first() else {
        return Err(PluginCliError::DirectiveEditFailed {
            endpoint: endpoint.to_owned(),
            detail: "matched plugin directive span is empty".to_owned(),
        });
    };

    let mut out_lines = Vec::with_capacity(lines.len() + 1);
    out_lines.push(replace_header_module(header, endpoint, new_url, style)?);

    let indent = meta_lines.first().map(|line| leading_indent(line)).unwrap_or("  ");
    let sha_hex = new_sha256.to_hex();
    let mut replaced_sha = false;

    for line in meta_lines {
        if let Some((key, colon_idx)) = parse_meta_line_key(line) {
            if key == SHA256_META_KEY {
                if !replaced_sha {
                    out_lines.push(replace_meta_value(line, colon_idx, &sha_hex, style));
                    replaced_sha = true;
                }
                continue;
            }
        }
        out_lines.push((*line).to_owned());
    }

    if !replaced_sha {
        if !out_lines[0].ends_with('\n') {
            out_lines[0].push_str(eol);
        }
        let trailing = if out_lines.len() > 1 { eol } else { "" };
        let inserted = format!("{}{}: {}{}", indent, SHA256_META_KEY, quote_as(&sha_hex, style), trailing);
        out_lines.insert(1, inserted);
    }

    let mut result = out_lines.concat();
    if !orig_ends_with_newline {
        if let Some(stripped) = result.strip_suffix("\r\n") {
            result.truncate(stripped.len());
        } else if let Some(stripped) = result.strip_suffix('\n') {
            result.truncate(stripped.len());
        }
    }
    Ok(result)
}

fn replace_header_module(header: &str, endpoint: &str, new_url: &str, style: QuoteStyle) -> Result<String, PluginCliError> {
    let Some(after_kw) = header.strip_prefix("plugin") else {
        return Err(PluginCliError::DirectiveEditFailed {
            endpoint: endpoint.to_owned(),
            detail: "matched span does not start with `plugin`".to_owned(),
        });
    };
    let ws_len = after_kw.bytes().take_while(|b| matches!(b, b' ' | b'\t')).count();
    if ws_len == 0 {
        return Err(PluginCliError::DirectiveEditFailed {
            endpoint: endpoint.to_owned(),
            detail: "missing whitespace after `plugin` keyword".to_owned(),
        });
    }
    let token_start = "plugin".len() + ws_len;
    let token_len = parse_string_token_len(&header[token_start..]).ok_or_else(|| PluginCliError::DirectiveEditFailed {
        endpoint: endpoint.to_owned(),
        detail: "cannot locate module string in `plugin` directive".to_owned(),
    })?;
    let mut updated = String::with_capacity(header.len() + new_url.len());
    updated.push_str(&header[..token_start]);
    updated.push_str(&quote_as(new_url, style));
    updated.push_str(&header[token_start + token_len..]);
    Ok(updated)
}

fn leading_indent(line: &str) -> &str {
    let len = line.bytes().take_while(|b| matches!(b, b' ' | b'\t')).count();
    if len == 0 {
        "  "
    } else {
        &line[..len]
    }
}

fn parse_meta_line_key(line: &str) -> Option<(String, usize)> {
    let indent_len = line.bytes().take_while(|b| matches!(b, b' ' | b'\t')).count();
    let rest = &line[indent_len..];
    if rest.starts_with('"') {
        let token_len = parse_quoted_len(rest)?;
        let inner = &rest[1..token_len - 1];
        let after_key = &rest[token_len..];
        let ws = after_key.bytes().take_while(|b| matches!(b, b' ' | b'\t')).count();
        if after_key.as_bytes().get(ws) == Some(&b':') {
            return Some((inner.to_owned(), indent_len + token_len + ws));
        }
        return None;
    }
    let colon_rel = rest.find(':')?;
    let key = rest[..colon_rel].trim_end_matches([' ', '\t']);
    if key.is_empty() || key.contains([' ', '\t', ';', '\r', '\n']) {
        return None;
    }
    Some((key.to_owned(), indent_len + colon_rel))
}

fn replace_meta_value(line: &str, colon_idx: usize, new_value: &str, style: QuoteStyle) -> String {
    let after_colon = &line[colon_idx + 1..];
    let ws = after_colon.bytes().take_while(|b| matches!(b, b' ' | b'\t')).count();
    let val_start = colon_idx + 1 + ws;
    let remainder = &line[val_start..];

    let val_len = if remainder.starts_with('"') {
        parse_quoted_len(remainder).unwrap_or(0)
    } else {
        let stop = remainder.find([';', '\r', '\n']).unwrap_or(remainder.len());
        remainder[..stop].trim_end_matches([' ', '\t']).len()
    };

    let mut updated = String::with_capacity(line.len() + new_value.len());
    updated.push_str(&line[..val_start]);
    updated.push_str(&quote_as(new_value, style));
    updated.push_str(&line[val_start + val_len..]);
    updated
}

fn parse_string_token_len(input: &str) -> Option<usize> {
    if input.starts_with('"') {
        parse_quoted_len(input)
    } else {
        let len = input.find([' ', '\t', ';', '\r', '\n']).unwrap_or(input.len());
        (len > 0).then_some(len)
    }
}

fn parse_quoted_len(input: &str) -> Option<usize> {
    let bytes = input.as_bytes();
    if bytes.first() != Some(&b'"') {
        return None;
    }
    let mut i = 1;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => {
                i += 2;
            }
            b'"' => return Some(i + 1),
            _ => i += 1,
        }
    }
    None
}

#[cfg(test)]
#[path = "directive_tests.rs"]
mod tests;
