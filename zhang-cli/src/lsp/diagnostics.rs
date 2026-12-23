//! Two-stage diagnostics: immediate `zhang-syntax` diagnostics merged with background `zhang` semantic errors.
//!
//! Semantic diagnostics reuse the exact file contents captured during ledger loading
//! (never re-reading disk or following out-of-root symlinks), adjust post-BOM byte spans
//! by `+3` bytes for UTF-8 BOM files, and stably deduplicate per URI while preserving
//! distinct account details via `related_information`.

use std::collections::{HashMap, HashSet};
use std::convert::TryFrom;
use std::sync::Arc;

use lsp_types::{Diagnostic, DiagnosticRelatedInformation, DiagnosticSeverity, Location, NumberOrString, Position, Range};
use url::Url;
use zhang_core::domains::schemas::ErrorDomain;
use zhang_core::ledger::Ledger;
use zhang_query::table::render_message;
use zhang_syntax::{Dialect, Severity};

use crate::lsp::document::{bom_byte_len, normalize_bare_cr, LspLineMap, OpenDocument};
use crate::lsp::workspace::LedgerTarget;

/// Diagnostic source label for fast syntax checks (`zhang-syntax`).
pub(crate) const SYNTAX_SOURCE: &str = "zhang-syntax";

/// Diagnostic source label for full ledger semantic checks (`zhang-core`).
pub(crate) const SEMANTIC_SOURCE: &str = "zhang";

/// Semantic diagnostics grouped by canonical ledger-relative `slashed` file path.
pub(crate) type SemanticFileDiagnostics = HashMap<String, Vec<Diagnostic>>;

/// Compute immediate syntax diagnostics for an open document.
pub(crate) fn syntax_diagnostics(doc: &OpenDocument) -> Vec<Diagnostic> {
    syntax_diagnostics_for_text(&doc.text, doc.dialect, &doc.line_map)
}

/// Compute syntax diagnostics for arbitrary raw text with a precomputed [`LspLineMap`].
pub(crate) fn syntax_diagnostics_for_text(text: &str, dialect: Dialect, line_map: &LspLineMap) -> Vec<Diagnostic> {
    let analysis = normalize_bare_cr(text);
    zhang_syntax::diagnostics(&analysis, dialect)
        .into_iter()
        .map(|diag| Diagnostic {
            range: line_map.utf16_range_to_lsp(text, diag.start, diag.end),
            severity: Some(match diag.severity {
                Severity::Error => DiagnosticSeverity::ERROR,
                Severity::Warning => DiagnosticSeverity::WARNING,
            }),
            code: None,
            code_description: None,
            source: Some(SYNTAX_SOURCE.to_owned()),
            message: diag.message,
            ..Diagnostic::default()
        })
        .collect()
}

/// Collector mapping `ledger.errors` against the exact file texts captured during one load.
pub(crate) struct SemanticCollector<'a> {
    ledger: &'a Ledger,
    target: &'a LedgerTarget,
    loaded_texts: &'a HashMap<String, Arc<str>>,
    line_maps: HashMap<String, LspLineMap>,
}

impl<'a> SemanticCollector<'a> {
    pub(crate) fn new(ledger: &'a Ledger, target: &'a LedgerTarget, loaded_texts: &'a HashMap<String, Arc<str>>) -> Self {
        Self {
            ledger,
            target,
            loaded_texts,
            line_maps: HashMap::new(),
        }
    }

    /// Convert all `ledger.errors` into LSP diagnostics keyed by canonical ledger-relative path.
    pub(crate) fn collect(mut self) -> SemanticFileDiagnostics {
        let mut result: SemanticFileDiagnostics = HashMap::new();
        for error in &self.ledger.errors {
            let Some(rel_path) = self.resolve_error_file(error) else {
                continue;
            };
            let range = self.error_range(error, &rel_path);
            let message = render_message(&error.error_type, &error.metas);
            let related_information = self.account_related_info(error, &rel_path, range, &message);

            result.entry(rel_path).or_default().push(Diagnostic {
                range,
                severity: Some(DiagnosticSeverity::ERROR),
                code: Some(NumberOrString::String(error.error_type.to_string())),
                code_description: None,
                source: Some(SEMANTIC_SOURCE.to_owned()),
                message,
                related_information,
                ..Diagnostic::default()
            });
        }
        result
    }

    fn resolve_error_file(&self, error: &ErrorDomain) -> Option<String> {
        if let Some(filename) = error.span.as_ref().and_then(|span| span.filename.as_deref()) {
            let path_str = filename.to_string_lossy();
            if let Some((canon_key, _)) = self.target.resolve_within_root(&path_str) {
                return Some(canon_key);
            }
            if let Some(canon_key) = self.target.canonical_relative_key(filename) {
                return Some(canon_key);
            }
            // Reject paths outside the ledger root rather than attributing them to an unrelated file.
            return None;
        }
        Some(self.target.canonical_entry_key())
    }

    fn error_range(&mut self, error: &ErrorDomain, rel_path: &str) -> Range {
        let Some(span) = error.span.as_ref() else {
            return Range::new(Position::new(0, 0), Position::new(0, 0));
        };

        if let Some(text) = self.loaded_texts.get(rel_path) {
            if span.start < span.end {
                let line_map = self.line_maps.entry(rel_path.to_owned()).or_insert_with(|| LspLineMap::new(text));
                let bom = bom_byte_len(text);
                let start = span.start.saturating_add(bom);
                let end = span.end.saturating_add(bom);
                return line_map.byte_range_to_lsp(text, start, end);
            }
        }

        // Fallback to 1-based line/column when span has no byte range or text was unavailable.
        let line = span.line.and_then(|l| u32::try_from(l.saturating_sub(1)).ok()).unwrap_or(0);
        let col = span.column.and_then(|c| u32::try_from(c.saturating_sub(1)).ok()).unwrap_or(0);
        let pos = Position::new(line, col);
        Range::new(pos, pos)
    }

    /// Attach account identity as related information when an error references a specific account
    /// not already named in the rendered message (e.g. multiple unopened accounts in one transaction).
    fn account_related_info(&self, error: &ErrorDomain, rel_path: &str, range: Range, message: &str) -> Option<Vec<DiagnosticRelatedInformation>> {
        let account = error.metas.get("account_name").filter(|name| !name.is_empty())?;
        if message.contains(account.as_str()) {
            return None;
        }
        let uri = self.target.resolve_file_to_uri(rel_path)?;
        Some(vec![DiagnosticRelatedInformation {
            location: Location::new(uri, range),
            message: format!("Account: {account}"),
        }])
    }
}

/// Adapt semantic diagnostics for clients that do not declare `publishDiagnostics.relatedInformation`
/// by folding related context (such as distinct account names) into the visible diagnostic message.
pub(crate) fn adapt_for_client(diagnostics: &mut [Diagnostic], has_related_info: bool) {
    if has_related_info {
        return;
    }
    for diag in diagnostics {
        let Some(related) = diag.related_information.take() else {
            continue;
        };
        for info in related {
            if !info.message.is_empty() && !diag.message.contains(info.message.as_str()) {
                diag.message.push_str(&format!(" ({})", info.message));
            }
        }
    }
}

/// Merge syntax diagnostics and semantic diagnostics for one URI and stably deduplicate.
pub(crate) fn merge_and_dedup(syntax: Vec<Diagnostic>, semantic: Option<&[Diagnostic]>) -> Vec<Diagnostic> {
    let mut merged = syntax;
    if let Some(semantic) = semantic {
        merged.extend(semantic.iter().cloned());
    }
    dedup_diagnostics(&mut merged);
    merged
}

/// Stably remove duplicate diagnostics sharing the same range, source, severity, code,
/// message, and related-information messages.
pub(crate) fn dedup_diagnostics(diagnostics: &mut Vec<Diagnostic>) {
    let mut seen = HashSet::with_capacity(diagnostics.len());
    diagnostics.retain(|diag| seen.insert(diagnostic_dedup_key(diag)));
}

/// Rewrite `related_information` URIs matching `canonical_uri` to `client_uri` so client aliases stay consistent.
pub(crate) fn remap_related_uris(diagnostics: &mut [Diagnostic], canonical_uri: &Url, client_uri: &Url) {
    if canonical_uri == client_uri {
        return;
    }
    for diag in diagnostics {
        if let Some(related) = &mut diag.related_information {
            for info in related {
                if &info.location.uri == canonical_uri {
                    info.location.uri = client_uri.clone();
                }
            }
        }
    }
}

#[derive(Hash, PartialEq, Eq)]
struct DiagnosticKey {
    start_line: u32,
    start_char: u32,
    end_line: u32,
    end_char: u32,
    source: Option<String>,
    severity: Option<i32>,
    code: Option<String>,
    message: String,
    related: Vec<String>,
}

fn diagnostic_dedup_key(diag: &Diagnostic) -> DiagnosticKey {
    let code = diag.code.as_ref().map(|code| match code {
        NumberOrString::Number(n) => n.to_string(),
        NumberOrString::String(s) => s.clone(),
    });
    let severity = diag.severity.map(|sev| match sev {
        DiagnosticSeverity::ERROR => 1,
        DiagnosticSeverity::WARNING => 2,
        DiagnosticSeverity::INFORMATION => 3,
        DiagnosticSeverity::HINT => 4,
        _ => 0,
    });
    let related = diag
        .related_information
        .as_ref()
        .map(|infos| infos.iter().map(|info| info.message.clone()).collect())
        .unwrap_or_default();

    DiagnosticKey {
        start_line: diag.range.start.line,
        start_char: diag.range.start.character,
        end_line: diag.range.end.line,
        end_char: diag.range.end.character,
        source: diag.source.clone(),
        severity,
        code,
        message: diag.message.clone(),
        related,
    }
}
