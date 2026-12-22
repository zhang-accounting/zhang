//! Single-pass lexical/syntactic analyzer producing semantic highlight tokens,
//! line-level error-recovery diagnostics, and parsed block spans for lossless
//! formatting.

pub(crate) mod directives;
mod transaction;

use nom::character::complete::{char, space0};

use crate::blocks::{slice_blocks, starts_with_dated_keyword, strip_date_shape_prefix, Block, BlockKind, LogicalLine};
use crate::lex::{
    account_name_raw, date_hour_raw, date_only_raw, date_raw, datetime_raw, is_valid_date_str, offset, tag_or_link_raw, unquote_string_raw, Dialect, BOM,
};
use crate::string::{invalid_escape_at, quoted_string_raw};
use crate::tokens::{Analysis, Diagnostic, Severity, Token, TokenKind};
use crate::utf16::{LineIndex, Utf16Cursor};

/// Marker error indicating that a diagnostic has already been recorded on [`Analyzer`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Reported;

/// Snapshot of analyzer state for zero-cost speculative backtracking without
/// rewinding [`Utf16Cursor`] back to byte 0.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Checkpoint<'a> {
    tokens: usize,
    diagnostics: usize,
    cursor: Utf16Cursor<'a>,
}

/// Parsed representation of a valid formatted directive or transaction block,
/// holding slices directly referencing the original source text (zero copy).
#[derive(Debug, Clone)]
pub(crate) enum ParsedBlock<'a> {
    /// Blank line (keep EOL, drop trailing spaces).
    Blank(&'a str),
    /// Standalone comment line kept verbatim.
    Comment,
    /// Single-line or metable directive with normalized head segments + meta lines.
    Directive(ParsedDirective<'a>),
    /// Transaction with normalized header + posting/meta/comment body lines.
    Transaction(ParsedTransaction<'a>),
    /// Broken block: formatter must emit `&source[block.start..block.end]` verbatim.
    Invalid,
}

#[derive(Debug, Clone)]
pub(crate) struct ParsedDirective<'a> {
    pub(crate) head_tokens: Vec<DirectivePart<'a>>,
    pub(crate) head_comment: Option<&'a str>,
    /// True for variadic directives (`plugin`, generic `custom`) where inserting
    /// whitespace before `head_comment` would cause the backend parser to read
    /// the comment prefix as additional bare arguments.
    pub(crate) flush_head_comment: bool,
    pub(crate) head_eol: &'a str,
    pub(crate) metas: Vec<ParsedMetaLine<'a>>,
}

/// Piece of a single-line directive head joined cleanly by the formatter.
#[derive(Debug, Clone, Copy)]
pub(crate) enum DirectivePart<'a> {
    /// Ordinary space-separated token slice.
    Word(&'a str),
    /// Comma-separated list of tokens (formatted as `"a, b, c"`).
    CommaItem(&'a str),
    /// Colon-joined key/value (for `pushmeta key: value` / `popmeta key:`).
    ColonAfter(&'a str),
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct ParsedMetaLine<'a> {
    pub(crate) indent_cols: usize,
    pub(crate) key: &'a str,
    pub(crate) value: &'a str,
    pub(crate) comment: Option<&'a str>,
    pub(crate) eol: &'a str,
}

#[derive(Debug, Clone)]
pub(crate) struct ParsedTransaction<'a> {
    pub(crate) date: &'a str,
    pub(crate) flag: Option<&'a str>,
    pub(crate) strings: [&'a str; 2],
    pub(crate) strings_len: usize,
    pub(crate) tags_links: Vec<&'a str>,
    pub(crate) head_comment: Option<&'a str>,
    pub(crate) head_eol: &'a str,
    pub(crate) body: Vec<ParsedTxnLine<'a>>,
}

#[derive(Debug, Clone)]
pub(crate) enum ParsedTxnLine<'a> {
    Posting(ParsedPosting<'a>),
    Meta(ParsedMetaLine<'a>),
    Comment { indent_cols: usize, comment: &'a str, eol: &'a str },
    Blank { eol: &'a str },
}

#[derive(Debug, Clone)]
pub(crate) struct ParsedPosting<'a> {
    pub(crate) indent_cols: usize,
    pub(crate) flag: Option<&'a str>,
    pub(crate) account: &'a str,
    pub(crate) amount: Option<(&'a str, &'a str)>,
    pub(crate) cost: Option<ParsedCost<'a>>,
    pub(crate) price: Option<(&'a str, &'a str, &'a str)>,
    pub(crate) comment: Option<&'a str>,
    pub(crate) eol: &'a str,
}

#[derive(Debug, Clone)]
pub(crate) struct ParsedCost<'a> {
    pub(crate) total: bool,
    pub(crate) leading_comma: bool,
    pub(crate) components: Vec<ParsedCostComponent<'a>>,
}

#[derive(Debug, Clone, Copy)]
pub(crate) enum ParsedCostComponent<'a> {
    Raw(&'a str),
    Amount(&'a str, &'a str),
    Compound(&'a str, &'a str, &'a str),
}

/// Output of full block analysis, used by both `analyze()` and `Formatter`.
pub(crate) struct AnalyzedDocument<'a> {
    pub(crate) base_offset: usize,
    pub(crate) blocks: Vec<(Block, ParsedBlock<'a>)>,
    pub(crate) analysis: Analysis,
}

/// Stateful single-pass analyzer for a ledger source string.
pub(crate) struct Analyzer<'a> {
    source: &'a str,
    dialect: Dialect,
    collect_tokens: bool,
    cursor: Utf16Cursor<'a>,
    line_index: Option<LineIndex<'a>>,
    tokens: Vec<Token>,
    diagnostics: Vec<Diagnostic>,
}

impl<'a> Analyzer<'a> {
    /// Analyze `source` in `dialect`, producing semantic tokens and diagnostics.
    pub(crate) fn run(source: &'a str, dialect: Dialect) -> AnalyzedDocument<'a> {
        Self::run_with_options(source, dialect, true, false)
    }

    /// Analyze `source` for formatting without allocating or encoding highlight tokens.
    pub(crate) fn run_for_format(source: &'a str, dialect: Dialect) -> AnalyzedDocument<'a> {
        Self::run_with_options(source, dialect, false, true)
    }

    /// Collect syntax diagnostics for `source` without allocating highlight tokens or block ASTs.
    pub(crate) fn run_diagnostics(source: &'a str, dialect: Dialect) -> Vec<Diagnostic> {
        Self::run_with_options(source, dialect, false, false).analysis.diagnostics
    }

    fn run_with_options(source: &'a str, dialect: Dialect, collect_tokens: bool, collect_blocks: bool) -> AnalyzedDocument<'a> {
        let base_offset = if source.starts_with(BOM) { BOM.len_utf8() } else { 0 };
        let (all_lines, blocks) = slice_blocks(source, base_offset, dialect);
        let token_cap = if collect_tokens { blocks.len() * 6 } else { 0 };
        let mut analyzer = Self {
            source,
            dialect,
            collect_tokens,
            cursor: Utf16Cursor::new(source),
            line_index: None,
            tokens: Vec::with_capacity(token_cap),
            diagnostics: Vec::new(),
        };

        let mut parsed_blocks = if collect_blocks { Vec::with_capacity(blocks.len()) } else { Vec::new() };
        for block in blocks {
            let block_lines = &all_lines[block.line_start..block.line_end];
            let parsed = analyzer.analyze_block(block.kind, block_lines);
            if collect_blocks {
                parsed_blocks.push((block, parsed));
            }
        }

        AnalyzedDocument {
            base_offset,
            blocks: parsed_blocks,
            analysis: Analysis {
                tokens: analyzer.tokens,
                diagnostics: analyzer.diagnostics,
            },
        }
    }

    fn analyze_block(&mut self, kind: BlockKind, lines: &[LogicalLine<'a>]) -> ParsedBlock<'a> {
        match kind {
            BlockKind::Blank => ParsedBlock::Blank(lines[0].eol),
            BlockKind::Comment => {
                let line = lines[0];
                let trimmed = line.text.trim_start_matches([' ', '\t']);
                self.emit_slice(trimmed, TokenKind::Comment);
                ParsedBlock::Comment
            }
            BlockKind::Entry => self.analyze_entry(lines),
        }
    }

    fn analyze_entry(&mut self, lines: &[LogicalLine<'a>]) -> ParsedBlock<'a> {
        let head = lines[0];
        let text = head.text;

        if head.is_indented() {
            self.push_error_slice(text.trim_start_matches([' ', '\t']), "unexpected indented line");
            return ParsedBlock::Invalid;
        }

        if let Some(parsed) = self.try_undated_directive(lines) {
            return parsed;
        }

        if self.dialect == Dialect::Zhang && text.starts_with('*') {
            self.push_error_slice(text, "`*` comments are only supported in beancount format");
            return ParsedBlock::Invalid;
        }

        if let Some(parsed) = self.try_dated_entry(lines) {
            return parsed;
        }

        self.diagnose_invalid_head(lines);
        ParsedBlock::Invalid
    }

    fn try_dated_entry(&mut self, lines: &[LogicalLine<'a>]) -> Option<ParsedBlock<'a>> {
        let head = lines[0];
        let text = head.text;

        if self.dialect == Dialect::Beancount {
            if let Ok((after_dt, dt)) = nom::branch::alt((datetime_raw, date_hour_raw))(text) {
                if after_dt.is_empty() || after_dt.starts_with([' ', '\t']) {
                    if let Ok((_, d)) = date_only_raw(dt) {
                        self.emit_slice(d, TokenKind::Date);
                        let time_slice = dt[d.len()..].trim_start();
                        self.push_error_slice(time_slice, "timestamps are not supported in beancount format");
                    } else {
                        self.push_error_slice(dt, "timestamps are not supported in beancount format");
                    }
                    self.recover_attached_body(lines, after_dt.trim_start_matches([' ', '\t']));
                    return Some(ParsedBlock::Invalid);
                }
            }
        }

        if date_raw(self.dialect, text).is_err() {
            let raw_candidate = match self.dialect {
                Dialect::Zhang => nom::branch::alt((datetime_raw, date_hour_raw, date_only_raw))(text),
                Dialect::Beancount => date_only_raw(text),
            };
            if let Ok((after_raw, raw_date)) = raw_candidate {
                if !is_valid_date_str(raw_date) {
                    self.push_error_slice(raw_date, "invalid calendar date or time");
                    self.recover_attached_body(lines, after_raw.trim_start_matches([' ', '\t']));
                    return Some(ParsedBlock::Invalid);
                }
            }
            return None;
        }

        let (after_date, date_slice) = date_raw(self.dialect, text).ok()?;
        self.emit_slice(date_slice, TokenKind::Date);

        if after_date.is_empty() {
            self.push_error_slice(date_slice, "incomplete directive or transaction after date");
            self.recover_attached_body(lines, "");
            return Some(ParsedBlock::Invalid);
        }

        let after_ws = after_date.trim_start_matches([' ', '\t']);
        if after_ws.len() == after_date.len() {
            self.push_error_slice(after_date, "expected whitespace after date");
            self.recover_attached_body(lines, "");
            return Some(ParsedBlock::Invalid);
        }

        if let Some(parsed) = self.try_dated_directive(lines, date_slice, after_ws) {
            return Some(parsed);
        }

        Some(self.parse_transaction(lines, date_slice, after_ws))
    }

    fn diagnose_invalid_head(&mut self, lines: &[LogicalLine<'a>]) {
        let head = lines[0];
        let text = head.text;
        if let Some(after_prefix) = strip_date_shape_prefix(text) {
            let bad_date = &text[..text.len() - after_prefix.len()];
            self.push_error_slice(bad_date, "invalid date");
            self.recover_attached_body(lines, after_prefix.trim_start_matches([' ', '\t']));
            return;
        }

        let word = unquote_string_raw(text).map(|(_, w)| w).unwrap_or(text);
        if matches!(word, "pushtag" | "poptag" | "pushmeta" | "popmeta") && self.dialect == Dialect::Zhang {
            self.push_error_slice(word, format!("`{word}` is only supported in beancount format"));
        } else {
            self.push_error_slice(text, "expected a date, directive, or comment");
        }
    }

    /// Analyze indented body lines attached to an entry whose header failed to parse,
    /// keeping postings/metadata highlighted without cascading `unexpected indented line`
    /// errors while the user edits a header date.
    fn recover_attached_body(&mut self, lines: &[LogicalLine<'a>], after_date_ws: &'a str) {
        if lines.len() < 2 {
            return;
        }
        if !after_date_ws.is_empty() && starts_with_dated_keyword(after_date_ws, self.dialect) {
            self.analyze_directive_metas(&lines[1..]);
        } else {
            self.analyze_transaction_body(&lines[1..]);
        }
    }

    /// Snapshot tokens, diagnostics, and UTF-16 cursor for O(1) backtracking.
    pub(crate) fn checkpoint(&self) -> Checkpoint<'a> {
        Checkpoint {
            tokens: self.tokens.len(),
            diagnostics: self.diagnostics.len(),
            cursor: self.cursor,
        }
    }

    /// Restore tokens, diagnostics, and UTF-16 cursor to `cp`.
    pub(crate) fn restore(&mut self, cp: Checkpoint<'a>) {
        self.tokens.truncate(cp.tokens);
        self.diagnostics.truncate(cp.diagnostics);
        self.cursor = cp.cursor;
    }

    /// Emit a single semantic token covering `slice` (which must be a sub-slice of `self.source`).
    pub(crate) fn emit_slice(&mut self, slice: &'a str, kind: TokenKind) {
        if !self.collect_tokens || slice.is_empty() {
            return;
        }
        let start_byte = offset(self.source, slice);
        let end_byte = start_byte + slice.len();
        let start = self.cursor.utf16_offset(start_byte);
        let end = self.cursor.utf16_offset(end_byte);
        self.tokens.push(Token { start, end, kind });
    }

    /// Record a diagnostic spanning `slice`.
    pub(crate) fn push_error_slice(&mut self, slice: &'a str, message: impl Into<String>) {
        let start_byte = offset(self.source, slice);
        let end_byte = (start_byte + slice.len()).min(self.source.len());
        self.push_error_range(start_byte, end_byte, message);
    }

    /// Record a diagnostic spanning `[start_byte, end_byte)`.
    pub(crate) fn push_error_range(&mut self, start_byte: usize, end_byte: usize, message: impl Into<String>) {
        let line_index = self.line_index.get_or_insert_with(|| LineIndex::new(self.source));
        let (start, line, column) = line_index.position(start_byte);
        let end = line_index.utf16_offset(end_byte.max(start_byte));
        self.diagnostics.push(Diagnostic {
            start,
            end,
            line,
            column,
            severity: Severity::Error,
            message: message.into(),
        });
    }

    /// Emit `AccountRoot`, `:`, and `AccountSegment` tokens for a valid account slice.
    pub(crate) fn emit_account(&mut self, account: &'a str) {
        if !self.collect_tokens {
            return;
        }
        let mut parts = account.split(':');
        if let Some(root) = parts.next() {
            self.emit_slice(root, TokenKind::AccountRoot);
            let mut cursor = root.len();
            for segment in parts {
                let colon = &account[cursor..cursor + 1];
                self.emit_slice(colon, TokenKind::Punctuation);
                cursor += 1;
                self.emit_slice(segment, TokenKind::AccountSegment);
                cursor += segment.len();
            }
        }
    }

    /// Parse and emit an account name at `i`, returning the remaining slice and raw account.
    pub(crate) fn parse_account(&mut self, i: &'a str) -> Option<(&'a str, &'a str)> {
        let (rest, acct) = account_name_raw(i).ok()?;
        self.emit_account(acct);
        Some((rest, acct))
    }

    /// Parse a double-quoted string at `i`, reporting invalid escapes or unterminated quotes.
    pub(crate) fn parse_quoted(&mut self, i: &'a str, kind: TokenKind) -> Result<(&'a str, &'a str), Reported> {
        match quoted_string_raw(i) {
            Ok((rest, raw)) => {
                self.emit_slice(raw, kind);
                Ok((rest, raw))
            }
            Err(err) => {
                if let Some(escape) = invalid_escape_at(&err) {
                    let char_cap = escape.char_indices().nth(6).map_or(escape.len(), |(idx, _)| idx);
                    let stop = escape.find(['"', '\n', '\r']).unwrap_or(escape.len());
                    let end = stop.min(char_cap);
                    let end = if end == 0 { escape.chars().next().map_or(0, char::len_utf8) } else { end };
                    self.push_error_slice(&escape[..end], "invalid unicode escape sequence");
                } else if i.starts_with('"') {
                    self.push_error_slice(i, "unterminated string literal");
                } else {
                    self.push_error_slice(i, "expected quoted string");
                }
                Err(Reported)
            }
        }
    }

    /// Parse a `string` (bare unquoted word or quoted string) at `i`.
    pub(crate) fn parse_string(&mut self, i: &'a str, kind: TokenKind) -> Result<(&'a str, &'a str), Reported> {
        if i.starts_with('"') {
            self.parse_quoted(i, kind)
        } else if let Ok((rest, word)) = unquote_string_raw(i) {
            self.emit_slice(word, kind);
            Ok((rest, word))
        } else {
            self.push_error_slice(i, "expected string");
            Err(Reported)
        }
    }

    /// Parse zero or more `#tag` / `^link` tokens, emitting tokens and collecting raw slices.
    pub(crate) fn parse_tags_and_links(&mut self, mut i: &'a str) -> (&'a str, Vec<&'a str>) {
        let mut items = Vec::new();
        while let Ok((after_ws, _)) = space0::<&str, nom::error::Error<&str>>(i) {
            if let Ok((next, (is_tag, raw))) = tag_or_link_raw(after_ws) {
                self.emit_slice(raw, if is_tag { TokenKind::Tag } else { TokenKind::Link });
                items.push(raw);
                i = next;
            } else {
                break;
            }
        }
        (i, items)
    }

    /// Parse optional trailing whitespace and inline comment on a line, ensuring nothing
    /// unexpected remains.
    pub(crate) fn parse_line_tail(&mut self, i: &'a str) -> Result<Option<&'a str>, Reported> {
        let rest = i.trim_start_matches([' ', '\t']);
        if rest.is_empty() {
            return Ok(None);
        }
        if self.dialect.comment_prefix(rest).is_ok() {
            let comment = rest.trim_end_matches([' ', '\t']);
            self.emit_slice(comment, TokenKind::Comment);
            return Ok(Some(comment));
        }
        self.push_error_slice(rest, "unexpected trailing tokens");
        Err(Reported)
    }

    /// Parse an optional inline comment when `i` may start with spaces; does not error on non-comment.
    pub(crate) fn try_inline_comment(&mut self, i: &'a str) -> Option<&'a str> {
        let rest = i.trim_start_matches([' ', '\t']);
        if rest.is_empty() {
            return None;
        }
        if self.dialect.comment_prefix(rest).is_ok() {
            let comment = rest.trim_end_matches([' ', '\t']);
            self.emit_slice(comment, TokenKind::Comment);
            return Some(comment);
        }
        None
    }

    /// Require at least one horizontal space/tab, returning the trimmed remainder.
    pub(crate) fn require_space(&mut self, i: &'a str, expected: &str) -> Result<&'a str, Reported> {
        let trimmed = i.trim_start_matches([' ', '\t']);
        if trimmed.len() == i.len() {
            self.push_error_slice(i, expected);
            return Err(Reported);
        }
        Ok(trimmed)
    }

    /// Parse a single `:` punctuation token with optional surrounding spaces.
    pub(crate) fn parse_colon(&mut self, i: &'a str) -> Result<&'a str, Reported> {
        let trimmed = i.trim_start_matches([' ', '\t']);
        let Ok((after, _)) = char::<&str, nom::error::Error<&str>>(':')(trimmed) else {
            self.push_error_slice(trimmed, "expected `:`");
            return Err(Reported);
        };
        self.emit_slice(&trimmed[..1], TokenKind::Punctuation);
        Ok(after)
    }
}
