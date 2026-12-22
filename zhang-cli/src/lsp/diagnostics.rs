//! Two-stage diagnostics: immediate `zhang-syntax` diagnostics merged with background `zhang` semantic errors.

use std::collections::HashMap;
use std::convert::TryFrom;
use std::path::Path;

use lsp_types::{Diagnostic, DiagnosticSeverity, NumberOrString, Position, Range};
use zhang_core::data_source::slashed;
use zhang_core::domains::schemas::ErrorDomain;
use zhang_core::ledger::Ledger;
use zhang_query::table::errors::render_message;
use zhang_syntax::Severity;

use crate::lsp::document::{bom_byte_len, LspLineMap, OpenDocument};

/// Diagnostic source label for fast syntax checks (`zhang-syntax`).
pub(crate) const SYNTAX_SOURCE: &str = "zhang-syntax";

/// Diagnostic source label for full ledger semantic checks (`zhang-core`).
pub(crate) const SEMANTIC_SOURCE: &str = "zhang";

/// Semantic diagnostics grouped by ledger-relative `slashed` file path.
pub(crate) type SemanticFileDiagnostics = HashMap<String, Vec<Diagnostic>>;

/// Compute immediate syntax diagnostics for an open document.
pub(crate) fn syntax_diagnostics(doc: &OpenDocument) -> Vec<Diagnostic> {
    zhang_syntax::diagnostics(&doc.text, doc.dialect)
        .into_iter()
        .map(|diag| Diagnostic {
            range: doc.line_map.utf16_range_to_lsp(diag.start, diag.end),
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

/// Convert `ledger.errors` into LSP diagnostics grouped by ledger-relative `slashed` path.
///
/// `SpanInfo` stores post-BOM UTF-8 byte offsets; this adjusts for a leading UTF-8 BOM
/// (`3` bytes) before converting to LSP UTF-16 positions.
pub(crate) fn collect_semantic_diagnostics(ledger: &Ledger, root: &Path, entry: &str, overlays: &HashMap<String, Vec<u8>>) -> SemanticFileDiagnostics {
    let mut result: SemanticFileDiagnostics = HashMap::new();
    let mut text_cache: HashMap<String, Option<(String, LspLineMap)>> = HashMap::new();

    for error in &ledger.errors {
        let rel_path = resolve_error_file(ledger, error, entry);
        let file_entry = text_cache.entry(rel_path.clone()).or_insert_with(|| load_file_text(root, &rel_path, overlays));
        let range = error_range(error, file_entry.as_ref());
        let message = render_message(&error.error_type, &error.metas);

        result.entry(rel_path).or_default().push(Diagnostic {
            range,
            severity: Some(DiagnosticSeverity::ERROR),
            code: Some(NumberOrString::String(error.error_type.to_string())),
            code_description: None,
            source: Some(SEMANTIC_SOURCE.to_owned()),
            message,
            ..Diagnostic::default()
        });
    }

    result
}

/// Merge syntax diagnostics and semantic diagnostics for one document.
pub(crate) fn merge_diagnostics(syntax: Vec<Diagnostic>, semantic: Option<&[Diagnostic]>) -> Vec<Diagnostic> {
    let mut merged = syntax;
    if let Some(semantic) = semantic {
        merged.extend(semantic.iter().cloned());
    }
    merged
}

fn resolve_error_file(ledger: &Ledger, error: &ErrorDomain, fallback_entry: &str) -> String {
    error
        .span
        .as_ref()
        .and_then(|span| span.filename.as_deref())
        .and_then(|path| ledger.path_in_ledger(path))
        .filter(|rel| !rel.as_os_str().is_empty())
        .map(|rel| slashed(&rel))
        .unwrap_or_else(|| fallback_entry.to_owned())
}

fn load_file_text(root: &Path, rel_path: &str, overlays: &HashMap<String, Vec<u8>>) -> Option<(String, LspLineMap)> {
    let bytes = match overlays.get(rel_path) {
        Some(bytes) => bytes.clone(),
        None => std::fs::read(root.join(rel_path)).ok()?,
    };
    let text = String::from_utf8(bytes).ok()?;
    let line_map = LspLineMap::new(&text);
    Some((text, line_map))
}

fn error_range(error: &ErrorDomain, file: Option<&(String, LspLineMap)>) -> Range {
    let Some(span) = error.span.as_ref() else {
        return Range::new(Position::new(0, 0), Position::new(0, 0));
    };

    if let Some((text, line_map)) = file {
        if span.start < span.end {
            let bom = bom_byte_len(text);
            let start = span.start.saturating_add(bom);
            let end = span.end.saturating_add(bom);
            return line_map.byte_range_to_lsp(text, start, end);
        }
    }

    // Fallback to 1-based line/column when span has no byte range or file text could not be decoded.
    let line = span.line.and_then(|l| u32::try_from(l.saturating_sub(1)).ok()).unwrap_or(0);
    let col = span.column.and_then(|c| u32::try_from(c.saturating_sub(1)).ok()).unwrap_or(0);
    let pos = Position::new(line, col);
    Range::new(pos, pos)
}
