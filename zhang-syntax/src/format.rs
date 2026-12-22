//! Lossless block-offset formatter for zhang and beancount ledgers.
//!
//! Formatting operates over top-level blocks sliced from the original source:
//! - Valid directives and transactions are normalized using exact source slices
//!   so numeric group separators, arithmetic expressions, quoted escapes,
//!   comments, blank lines, and line endings are preserved 100% losslessly.
//! - Any block containing a syntax error is passed through verbatim.
//! - Posting amounts and commodities align to a configurable minimum column
//!   (default 52) using [`unicode_width`] display columns so CJK accounts align
//!   accurately, auto-expanding per transaction when an account exceeds the base
//!   column.

use std::borrow::Cow;

use unicode_width::UnicodeWidthStr;

use crate::analyze::{
    Analyzer, DirectivePart, ParsedBlock, ParsedCost, ParsedCostComponent, ParsedDirective, ParsedMetaLine, ParsedPosting, ParsedTransaction, ParsedTxnLine,
};
use crate::lex::Dialect;
use crate::string::quoted_string;

/// Upper bound on `FormatOptions::amount_column` to guard against pathological
/// allocations from untrusted callers (e.g. JS passing negative numbers).
pub const MAX_AMOUNT_COLUMN: usize = 200;

/// Configuration for the lossless ledger formatter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FormatOptions {
    /// Minimum 0-based display column at which posting commodities start
    /// (default: `52`, clamped to [`MAX_AMOUNT_COLUMN`]). Transactions with
    /// longer accounts automatically expand beyond this column while keeping
    /// at least 2 spaces between account and amount.
    pub amount_column: usize,
}

impl Default for FormatOptions {
    fn default() -> Self {
        Self { amount_column: 52 }
    }
}

impl FormatOptions {
    /// Override the minimum posting commodity alignment column (clamped to [`MAX_AMOUNT_COLUMN`]).
    pub const fn with_amount_column(mut self, amount_column: usize) -> Self {
        self.amount_column = if amount_column > MAX_AMOUNT_COLUMN {
            MAX_AMOUNT_COLUMN
        } else {
            amount_column
        };
        self
    }
}

/// Lossless formatter wrapping [`FormatOptions`] and target [`Dialect`].
#[derive(Debug, Clone, Copy)]
pub struct Formatter {
    dialect: Dialect,
    options: FormatOptions,
}

impl Formatter {
    /// Create a formatter for `dialect` using `options`.
    pub const fn new(dialect: Dialect, options: FormatOptions) -> Self {
        Self { dialect, options }
    }

    /// Format the entire document losslessly.
    pub fn format(&self, source: &str) -> String {
        self.format_inner(source, None)
    }

    /// Format only blocks intersecting the 1-based inclusive line range `[start_line, end_line]`.
    pub fn format_range(&self, source: &str, start_line: usize, end_line: usize) -> String {
        let (lo, hi) = if start_line <= end_line {
            (start_line.max(1), end_line.max(1))
        } else {
            (end_line.max(1), start_line.max(1))
        };
        self.format_inner(source, Some((lo, hi)))
    }

    fn format_inner(&self, source: &str, range: Option<(usize, usize)>) -> String {
        let doc = Analyzer::run_for_format(source, self.dialect);
        let mut out = String::with_capacity(source.len() + 64);

        if doc.base_offset > 0 {
            out.push_str(&source[..doc.base_offset]);
        }

        for (block, parsed) in &doc.blocks {
            if let Some((lo, hi)) = range {
                if block.end_line() < lo || block.start_line() > hi {
                    out.push_str(&source[block.start..block.end]);
                    continue;
                }
            }

            match parsed {
                ParsedBlock::Blank(eol) => out.push_str(eol),
                ParsedBlock::Comment | ParsedBlock::Invalid => {
                    out.push_str(&source[block.start..block.end]);
                }
                ParsedBlock::Directive(dir) => self.write_directive(&mut out, dir),
                ParsedBlock::Transaction(txn) => self.write_transaction(&mut out, txn),
            }
        }

        out
    }

    fn write_directive(&self, out: &mut String, dir: &ParsedDirective<'_>) {
        for (idx, part) in dir.head_tokens.iter().enumerate() {
            match part {
                DirectivePart::Word(w) => {
                    if idx > 0 {
                        out.push(' ');
                    }
                    out.push_str(w);
                }
                DirectivePart::CommaItem(w) => {
                    out.push_str(", ");
                    out.push_str(w);
                }
                DirectivePart::ColonAfter(w) => {
                    if idx > 0 {
                        out.push(' ');
                    }
                    out.push_str(w);
                    out.push(':');
                }
            }
        }
        if let Some(comment) = dir.head_comment {
            if !dir.flush_head_comment {
                out.push_str("  ");
            }
            out.push_str(comment);
        }
        out.push_str(dir.head_eol);

        for meta in &dir.metas {
            write_meta_line(out, "  ", meta);
        }
    }

    fn write_transaction(&self, out: &mut String, txn: &ParsedTransaction<'_>) {
        out.push_str(txn.date);
        if let Some(flag) = txn.flag {
            out.push(' ');
            out.push_str(flag);
        }
        for s in &txn.strings[..txn.strings_len] {
            out.push(' ');
            out.push_str(s);
        }
        for tl in &txn.tags_links {
            out.push(' ');
            out.push_str(tl);
        }
        if let Some(comment) = txn.head_comment {
            out.push_str("  ");
            out.push_str(comment);
        }
        out.push_str(txn.head_eol);

        let effective_col = self.options.amount_column.min(MAX_AMOUNT_COLUMN);
        let alignment = compute_posting_alignment(&txn.body, effective_col);
        let last_posting_idx = txn.body.iter().rposition(|line| matches!(line, ParsedTxnLine::Posting(_)));
        let mut last_posting_orig_indent: Option<usize> = None;

        for (idx, line) in txn.body.iter().enumerate() {
            match line {
                ParsedTxnLine::Posting(posting) => {
                    last_posting_orig_indent = Some(posting.indent_cols);
                    write_posting_line(out, posting, alignment);
                }
                ParsedTxnLine::Meta(meta) => {
                    let is_posting_meta = match self.dialect {
                        Dialect::Zhang => last_posting_orig_indent.is_some_and(|pi| meta.indent_cols > pi),
                        Dialect::Beancount => {
                            if let Some(pi) = last_posting_orig_indent {
                                // Preserve beancount's trailing transaction `time:` convention
                                // (for both bare `time:` and quoted `"time":`) when written at
                                // posting indentation after the final posting.
                                let is_trailing_txn_time =
                                    decode_meta_key(meta.key) == "time" && meta.indent_cols <= pi && last_posting_idx.is_some_and(|lp| idx > lp);
                                !is_trailing_txn_time
                            } else {
                                false
                            }
                        }
                    };
                    let indent = if is_posting_meta { "    " } else { "  " };
                    write_meta_line(out, indent, meta);
                }
                ParsedTxnLine::Comment { indent_cols, comment, eol } => {
                    let indent = if last_posting_orig_indent.is_some_and(|pi| *indent_cols > pi) {
                        "    "
                    } else {
                        "  "
                    };
                    out.push_str(indent);
                    out.push_str(comment);
                    out.push_str(eol);
                }
                ParsedTxnLine::Blank { eol } => {
                    // Keep indented blank line indented inside the transaction so re-parsing
                    // and re-formatting stay strictly idempotent.
                    out.push_str("  ");
                    out.push_str(eol);
                }
            }
        }
    }
}

fn decode_meta_key(raw: &str) -> Cow<'_, str> {
    if raw.starts_with('"') {
        if let Ok(("", decoded)) = quoted_string(raw) {
            return Cow::Owned(decoded);
        }
    }
    Cow::Borrowed(raw)
}

#[derive(Debug, Clone, Copy)]
struct PostingAlignment {
    dot_col: usize,
    max_frac: usize,
}

#[inline]
fn display_width(s: &str) -> usize {
    if s.is_ascii() {
        s.len()
    } else {
        UnicodeWidthStr::width(s)
    }
}

fn posting_prefix_width(posting: &ParsedPosting<'_>) -> usize {
    let flag_width = posting.flag.map_or(0, |f| display_width(f) + 1);
    2 + flag_width + display_width(posting.account)
}

/// Split a raw number expression into `(anchor_width, frac_width)` for decimal-point
/// and commodity-column alignment.
fn number_alignment_widths(raw: &str) -> (usize, usize) {
    if is_plain_decimal(raw) {
        if let Some(dot_idx) = raw.find('.') {
            return (dot_idx, raw.len() - dot_idx);
        }
    }
    (display_width(raw), 0)
}

fn is_plain_decimal(s: &str) -> bool {
    let body = s.strip_prefix('-').unwrap_or(s);
    if body.is_empty() {
        return false;
    }
    let mut seen_dot = false;
    let mut seen_digit = false;
    for b in body.bytes() {
        match b {
            b'0'..=b'9' => seen_digit = true,
            b',' | b'_' if !seen_dot => {}
            b'.' if !seen_dot => seen_dot = true,
            _ => return false,
        }
    }
    seen_digit
}

fn compute_posting_alignment(lines: &[ParsedTxnLine<'_>], min_amount_column: usize) -> PostingAlignment {
    let mut max_frac = 0usize;
    let mut min_dot_col = 0usize;

    for line in lines {
        if let ParsedTxnLine::Posting(posting) = line {
            if let Some((num_raw, _)) = posting.amount {
                let prefix_w = posting_prefix_width(posting);
                let (int_w, frac_w) = number_alignment_widths(num_raw);
                max_frac = max_frac.max(frac_w);
                min_dot_col = min_dot_col.max(prefix_w + 2 + int_w);
            }
        }
    }

    let default_dot_col = min_amount_column.saturating_sub(max_frac + 1);
    PostingAlignment {
        dot_col: min_dot_col.max(default_dot_col),
        max_frac,
    }
}

fn write_posting_line(out: &mut String, posting: &ParsedPosting<'_>, alignment: PostingAlignment) {
    out.push_str("  ");
    if let Some(flag) = posting.flag {
        out.push_str(flag);
        out.push(' ');
    }
    out.push_str(posting.account);

    if let Some((num_raw, comm_raw)) = posting.amount {
        let prefix_w = posting_prefix_width(posting);
        let (int_w, frac_w) = number_alignment_widths(num_raw);
        let gap = alignment.dot_col.saturating_sub(prefix_w + int_w).max(2);
        push_spaces(out, gap);
        out.push_str(num_raw);
        push_spaces(out, (alignment.max_frac - frac_w) + 1);
        out.push_str(comm_raw);
    }

    if let Some(cost) = &posting.cost {
        out.push(' ');
        write_cost(out, cost);
    }

    if let Some((op, num_raw, comm_raw)) = posting.price {
        out.push(' ');
        out.push_str(op);
        out.push(' ');
        out.push_str(num_raw);
        out.push(' ');
        out.push_str(comm_raw);
    }

    if let Some(comment) = posting.comment {
        out.push_str("  ");
        out.push_str(comment);
    }

    out.push_str(posting.eol);
}

fn write_cost(out: &mut String, cost: &ParsedCost<'_>) {
    out.push_str(if cost.total { "{{" } else { "{" });
    if cost.leading_comma {
        out.push(',');
        if !cost.components.is_empty() {
            out.push(' ');
        }
    }
    for (idx, comp) in cost.components.iter().enumerate() {
        if idx > 0 {
            out.push_str(", ");
        }
        match comp {
            ParsedCostComponent::Raw(s) => out.push_str(s),
            ParsedCostComponent::Amount(num, comm) => {
                out.push_str(num);
                out.push(' ');
                out.push_str(comm);
            }
            ParsedCostComponent::Compound(num, total_num, comm) => {
                out.push_str(num);
                out.push_str(" # ");
                out.push_str(total_num);
                out.push(' ');
                out.push_str(comm);
            }
        }
    }
    out.push_str(if cost.total { "}}" } else { "}" });
}

fn write_meta_line(out: &mut String, indent: &str, meta: &ParsedMetaLine<'_>) {
    out.push_str(indent);
    out.push_str(meta.key);
    out.push_str(": ");
    out.push_str(meta.value);
    if let Some(comment) = meta.comment {
        out.push_str("  ");
        out.push_str(comment);
    }
    out.push_str(meta.eol);
}

fn push_spaces(out: &mut String, count: usize) {
    const SPACES: &str = "                                                                ";
    let mut rem = count;
    while rem > 0 {
        let chunk = rem.min(SPACES.len());
        out.push_str(&SPACES[..chunk]);
        rem -= chunk;
    }
}
