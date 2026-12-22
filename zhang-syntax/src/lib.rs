//! Zero-IO lexical grammar, semantic syntax highlighting, lossless block-offset
//! formatting, and line-level error-recovery diagnostics for zhang and
//! beancount ledgers.
//!
//! This crate is the shared lexical foundation imported by `zhang-core`,
//! `extensions/beancount`, the editor language features (`zhang-lsp`), and the
//! lightweight WebAssembly editor binding (`bindings/editor-wasm`).

#![forbid(unsafe_code)]

mod analyze;
mod blocks;
pub mod format;
pub mod keywords;
pub mod lex;
pub mod string;
pub mod tokens;
mod utf16;

use crate::analyze::Analyzer;
pub use crate::blocks::{slice_blocks, Block, BlockKind, LogicalLine};
pub use crate::format::{FormatOptions, Formatter};
pub use crate::lex::Dialect;
pub use crate::tokens::{Analysis, Diagnostic, Severity, Token, TokenKind};
pub use crate::utf16::LineIndex;

/// Perform single-pass analysis of `source` in `dialect`, producing both
/// semantic highlight tokens and error-recovery syntax diagnostics with UTF-16
/// code unit offsets.
pub fn analyze(source: &str, dialect: Dialect) -> Analysis {
    Analyzer::run(source, dialect).analysis
}

/// Tokenize `source` in `dialect` into semantic highlight tokens with UTF-16
/// code unit offsets.
pub fn tokenize(source: &str, dialect: Dialect) -> Vec<Token> {
    analyze(source, dialect).tokens
}

/// Produce line-level error-recovery syntax diagnostics for `source` in `dialect`.
pub fn diagnostics(source: &str, dialect: Dialect) -> Vec<Diagnostic> {
    Analyzer::run_diagnostics(source, dialect)
}

/// Losslessly format the entire `source` document in `dialect`.
pub fn format(source: &str, dialect: Dialect, options: FormatOptions) -> String {
    Formatter::new(dialect, options).format(source)
}

/// Losslessly format blocks intersecting the 1-based inclusive line range
/// `[start_line, end_line]` in `dialect`.
pub fn format_range(source: &str, dialect: Dialect, start_line: usize, end_line: usize, options: FormatOptions) -> String {
    Formatter::new(dialect, options).format_range(source, start_line, end_line)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_send_sync<T: Send + Sync>() {}

    #[test]
    fn public_types_are_send_and_sync() {
        assert_send_sync::<Dialect>();
        assert_send_sync::<TokenKind>();
        assert_send_sync::<Token>();
        assert_send_sync::<Severity>();
        assert_send_sync::<Diagnostic>();
        assert_send_sync::<Analysis>();
        assert_send_sync::<FormatOptions>();
        assert_send_sync::<Formatter>();
    }
}
