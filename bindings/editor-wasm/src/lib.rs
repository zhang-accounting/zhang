//! Lightweight WebAssembly entrypoints for the browser editor Web Worker.
//!
//! Exports semantic highlighting (flat `Uint32Array` of `[start, end, kind]` in
//! UTF-16 code units), lossless formatting (full document and line range), and
//! line-level syntax diagnostics without pulling in `zhang-core`, `chrono-tz`,
//! `bigdecimal`, `regex`, or `serde`.

#![forbid(unsafe_code)]

use std::fmt::Write;

use wasm_bindgen::prelude::*;
use zhang_syntax::{
    analyze as syntax_analyze, diagnostics as syntax_diagnostics, format as syntax_format, format_range as syntax_format_range, Diagnostic, Dialect,
    FormatOptions, Token, TokenKind,
};

/// Combined output of a single-pass editor analysis.
///
/// JavaScript callers must call `.free()` once done reading `tokens()` and
/// `diagnostics_json()` to release the underlying WebAssembly allocation.
#[wasm_bindgen]
pub struct EditorAnalysis {
    tokens: Vec<u32>,
    diagnostics_json: String,
}

#[wasm_bindgen]
impl EditorAnalysis {
    /// Flat semantic token array `[start, end, kind, ...]` in UTF-16 code units.
    pub fn tokens(&self) -> Vec<u32> {
        self.tokens.clone()
    }

    /// JSON array of syntax diagnostics:
    /// `[{"start":0,"end":5,"line":1,"column":1,"severity":"error","message":"..."}]`.
    pub fn diagnostics_json(&self) -> String {
        self.diagnostics_json.clone()
    }
}

/// Ordered list of semantic token kind names indexed by their numeric `u32` ID.
#[wasm_bindgen]
pub fn token_kinds() -> Vec<String> {
    TokenKind::NAMES.iter().map(|&name| name.to_owned()).collect()
}

/// Perform single-pass analysis (semantic highlighting + syntax diagnostics).
#[wasm_bindgen]
pub fn analyze(source: &str, dialect: &str) -> EditorAnalysis {
    let parsed_dialect = parse_dialect(dialect);
    let result = syntax_analyze(source, parsed_dialect);
    EditorAnalysis {
        tokens: flatten_tokens(&result.tokens),
        diagnostics_json: encode_diagnostics_json(&result.diagnostics),
    }
}

/// Tokenize `source` into a flat `Uint32Array` of `[start, end, kind, ...]`
/// expressed in UTF-16 code unit offsets.
#[wasm_bindgen]
pub fn tokenize(source: &str, dialect: &str) -> Vec<u32> {
    let parsed_dialect = parse_dialect(dialect);
    let tokens = zhang_syntax::tokenize(source, parsed_dialect);
    flatten_tokens(&tokens)
}

/// Produce line-level syntax diagnostics serialized as a compact JSON array.
#[wasm_bindgen]
pub fn diagnostics(source: &str, dialect: &str) -> String {
    let parsed_dialect = parse_dialect(dialect);
    let items = syntax_diagnostics(source, parsed_dialect);
    encode_diagnostics_json(&items)
}

/// Losslessly format the entire `source` document.
///
/// Pass `amount_column` to override the default minimum commodity alignment column (`52`, clamped to `200`).
#[wasm_bindgen]
pub fn format(source: &str, dialect: &str, amount_column: Option<usize>) -> String {
    let parsed_dialect = parse_dialect(dialect);
    let options = build_options(amount_column);
    syntax_format(source, parsed_dialect, options)
}

/// Losslessly format blocks intersecting the 1-based inclusive line range `[start_line, end_line]`.
#[wasm_bindgen]
pub fn format_range(source: &str, dialect: &str, start_line: usize, end_line: usize, amount_column: Option<usize>) -> String {
    let parsed_dialect = parse_dialect(dialect);
    let options = build_options(amount_column);
    syntax_format_range(source, parsed_dialect, start_line, end_line, options)
}

fn parse_dialect(dialect: &str) -> Dialect {
    Dialect::parse(dialect).unwrap_or(Dialect::Zhang)
}

fn build_options(amount_column: Option<usize>) -> FormatOptions {
    match amount_column {
        Some(col) => FormatOptions::default().with_amount_column(col),
        None => FormatOptions::default(),
    }
}

fn flatten_tokens(tokens: &[Token]) -> Vec<u32> {
    let mut flat = Vec::with_capacity(tokens.len() * 3);
    for token in tokens {
        flat.push(token.start);
        flat.push(token.end);
        flat.push(token.kind as u32);
    }
    flat
}

fn encode_diagnostics_json(items: &[Diagnostic]) -> String {
    let mut out = String::with_capacity(2 + items.len() * 72);
    out.push('[');
    for (idx, item) in items.iter().enumerate() {
        if idx > 0 {
            out.push(',');
        }
        let _ = write!(
            out,
            "{{\"start\":{},\"end\":{},\"line\":{},\"column\":{},\"severity\":\"{}\",\"message\":\"",
            item.start,
            item.end,
            item.line,
            item.column,
            item.severity.as_str()
        );
        write_json_escaped(&mut out, &item.message);
        out.push_str("\"}");
    }
    out.push(']');
    out
}

fn write_json_escaped(out: &mut String, text: &str) {
    for ch in text.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE_ZHANG: &str = "2026-04-12 09:30 * \"星巴克\" \"拿铁 😀\"\n  Expenses:餐饮:咖啡   35.00 CNY\n  Assets:招商银行   -35.00 CNY ; lunch\n";

    #[cfg_attr(target_arch = "wasm32", wasm_bindgen_test::wasm_bindgen_test)]
    #[cfg_attr(not(target_arch = "wasm32"), test)]
    fn tokenize_and_analyze_work_end_to_end() {
        let flat = tokenize(SAMPLE_ZHANG, "zhang");
        assert!(!flat.is_empty());
        assert_eq!(flat.len() % 3, 0);

        let result = analyze(SAMPLE_ZHANG, "zhang");
        assert_eq!(result.tokens(), flat);
        assert_eq!(result.diagnostics_json(), "[]");
        assert_eq!(token_kinds()[0], "comment");
    }

    #[cfg_attr(target_arch = "wasm32", wasm_bindgen_test::wasm_bindgen_test)]
    #[cfg_attr(not(target_arch = "wasm32"), test)]
    fn format_is_lossless_and_idempotent() {
        let once = format(SAMPLE_ZHANG, "zhang", None);
        let twice = format(&once, "zhang", None);
        assert_eq!(once, twice);
        assert!(once.contains("; lunch"));
        assert!(once.contains("拿铁 😀"));
    }

    #[cfg_attr(target_arch = "wasm32", wasm_bindgen_test::wasm_bindgen_test)]
    #[cfg_attr(not(target_arch = "wasm32"), test)]
    fn format_clamps_extreme_amount_column() {
        let formatted = format(SAMPLE_ZHANG, "zhang", Some(usize::MAX));
        assert!(formatted.contains("35.00 CNY"));
        assert_eq!(formatted, format(&formatted, "zhang", Some(usize::MAX)));
    }

    #[cfg_attr(target_arch = "wasm32", wasm_bindgen_test::wasm_bindgen_test)]
    #[cfg_attr(not(target_arch = "wasm32"), test)]
    fn diagnostics_reports_valid_json() {
        let json = diagnostics("2026-04-12 09:30 open Assets:Bank\n", "beancount");
        assert!(json.starts_with('['));
        assert!(json.ends_with(']'));
        assert!(json.contains("\"severity\":\"error\""));
        assert!(json.contains("timestamps are not supported in beancount format"));
    }

    #[cfg_attr(target_arch = "wasm32", wasm_bindgen_test::wasm_bindgen_test)]
    #[cfg_attr(not(target_arch = "wasm32"), test)]
    fn format_range_leaves_other_blocks_untouched() {
        let src = "2026-01-01   open   Assets:A\n\n2026-01-02   open   Assets:B\n";
        let formatted = format_range(src, "zhang", 3, 3, None);
        assert!(formatted.starts_with("2026-01-01   open   Assets:A\n\n"));
        assert!(formatted.ends_with("2026-01-02 open Assets:B\n"));
    }
}
