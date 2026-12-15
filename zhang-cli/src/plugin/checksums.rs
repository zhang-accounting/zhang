//! Parsing and matching of standard `SHA256SUMS` files for `zhang plugin install --checksums`.

use zhang_core::plugin::remote::Sha256Digest;

use crate::plugin::PluginCliError;

/// Maximum permitted size of a downloaded `SHA256SUMS` file (1 MiB).
pub const MAX_CHECKSUMS_BYTES: u64 = 1024 * 1024;

/// Extract the non-empty filename segment from a remote URL (ignoring `?query` and `#fragment`).
pub fn url_filename(raw_url: &str) -> Option<&str> {
    let without_query = raw_url.split(['?', '#']).next().unwrap_or(raw_url);
    let segment = without_query.rsplit('/').next().unwrap_or("");
    if segment.is_empty() {
        None
    } else {
        Some(segment)
    }
}

/// Parse a `SHA256SUMS` document and return the unique SHA-256 digest matching `target_filename`.
///
/// Accepts GNU `sha256sum` / `shasum -a 256` lines (`<hex>  <name>`, `<hex> *<name>`, `<hex> <name>`) and
/// BSD-style `SHA256 (<name>) = <hex>` lines, ignoring blank lines and `#` comments.
pub fn lookup_sha256sum(content: &str, target_filename: &str, checksums_url_label: &str) -> Result<Sha256Digest, PluginCliError> {
    let content = content.strip_prefix('\u{feff}').unwrap_or(content);
    let normalized_target = normalize_entry_name(target_filename);
    let mut matches = Vec::new();

    for (idx, raw_line) in content.lines().enumerate() {
        let line = raw_line.trim_end_matches('\r').trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (name, digest) = parse_checksum_line(line, idx + 1, checksums_url_label)?;
        if normalize_entry_name(name) == normalized_target {
            matches.push(digest);
        }
    }

    match matches.as_slice() {
        [] => Err(PluginCliError::ChecksumNotFound {
            url: checksums_url_label.to_owned(),
            filename: target_filename.to_owned(),
        }),
        [single] => Ok(*single),
        many => Err(PluginCliError::AmbiguousChecksum {
            url: checksums_url_label.to_owned(),
            filename: target_filename.to_owned(),
            count: many.len(),
        }),
    }
}

fn normalize_entry_name(name: &str) -> &str {
    name.trim().trim_start_matches("./")
}

fn parse_checksum_line<'a>(line: &'a str, line_no: usize, url_label: &str) -> Result<(&'a str, Sha256Digest), PluginCliError> {
    if let Some(parsed) = parse_bsd_line(line, line_no, url_label)? {
        return Ok(parsed);
    }

    let split_idx = line.find([' ', '\t']).ok_or_else(|| PluginCliError::InvalidChecksums {
        url: url_label.to_owned(),
        detail: format!("line {} is missing a filename separator", line_no),
    })?;

    let raw_hex = &line[..split_idx];
    let rest = line[split_idx..].trim_start_matches([' ', '\t']);
    let name = rest.strip_prefix('*').unwrap_or(rest).trim();
    if name.is_empty() {
        return Err(PluginCliError::InvalidChecksums {
            url: url_label.to_owned(),
            detail: format!("line {} has an empty filename", line_no),
        });
    }

    let digest = Sha256Digest::parse(raw_hex).map_err(|_| PluginCliError::InvalidChecksums {
        url: url_label.to_owned(),
        detail: format!("line {} has an invalid SHA-256 digest", line_no),
    })?;
    Ok((name, digest))
}

fn parse_bsd_line<'a>(line: &'a str, line_no: usize, url_label: &str) -> Result<Option<(&'a str, Sha256Digest)>, PluginCliError> {
    let prefix = match line.get(..6) {
        Some(head) if head.eq_ignore_ascii_case("SHA256") => &line[6..],
        _ => return Ok(None),
    };
    let rest = prefix.trim_start();
    let Some(after_open) = rest.strip_prefix('(') else {
        return Ok(None);
    };
    let (name, after_close) = after_open.rsplit_once(")").ok_or_else(|| PluginCliError::InvalidChecksums {
        url: url_label.to_owned(),
        detail: format!("line {} has an unclosed `SHA256 (...)` entry", line_no),
    })?;
    let raw_hex = after_close
        .trim_start()
        .strip_prefix('=')
        .map(str::trim)
        .ok_or_else(|| PluginCliError::InvalidChecksums {
            url: url_label.to_owned(),
            detail: format!("line {} is missing `=` in BSD checksum entry", line_no),
        })?;
    let name = name.trim();
    if name.is_empty() {
        return Err(PluginCliError::InvalidChecksums {
            url: url_label.to_owned(),
            detail: format!("line {} has an empty filename", line_no),
        });
    }
    let digest = Sha256Digest::parse(raw_hex).map_err(|_| PluginCliError::InvalidChecksums {
        url: url_label.to_owned(),
        detail: format!("line {} has an invalid SHA-256 digest", line_no),
    })?;
    Ok(Some((name, digest)))
}

#[cfg(test)]
#[path = "checksums_tests.rs"]
mod tests;
