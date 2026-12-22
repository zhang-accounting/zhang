//! Lossless line and top-level block slicing over ledger source text.
//!
//! Splitting input into logical lines (keeping valid multi-line quoted strings
//! intact while respecting dialect comment positions, transaction/posting `#`
//! flags, account names containing `;`, and unterminated-quote recovery) and
//! grouping indented continuations into top-level blocks lets the analyzer
//! recover cleanly from syntax errors and lets the formatter pass broken blocks,
//! comments, and blank lines through verbatim.

use crate::analyze::directives::DatedKeyword;
use crate::lex::{account_name_raw, date_hour_raw, date_only_raw, datetime_raw, transaction_flag_raw, Dialect};

/// A single logical line slice in the source text, preserving exact byte ranges
/// and original line-ending style (`"\n"`, `"\r\n"`, or `""` at EOF).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LogicalLine<'a> {
    /// 1-based line number of the first physical line in this slice.
    pub line_number: usize,
    /// 1-based line number of the last physical line in this slice (differs from
    /// `line_number` only when a quoted string spans multiple lines).
    pub end_line_number: usize,
    /// Inclusive byte start in the original source.
    pub start: usize,
    /// Exclusive byte end of line content (excluding trailing `\r\n` or `\n`).
    pub content_end: usize,
    /// Exclusive byte end including trailing line ending.
    pub end: usize,
    /// Line text without its trailing line ending.
    pub text: &'a str,
    /// Exact original line ending (`"\n"`, `"\r\n"`, or `""`).
    pub eol: &'a str,
}

impl<'a> LogicalLine<'a> {
    /// Leading horizontal whitespace (`' '` / `'\t'`) of this line.
    pub fn indent(&self) -> &'a str {
        let len = self.text.bytes().take_while(|b| matches!(b, b' ' | b'\t')).count();
        &self.text[..len]
    }

    /// Whether this line contains only horizontal whitespace.
    pub fn is_blank(&self) -> bool {
        self.text.bytes().all(|b| matches!(b, b' ' | b'\t'))
    }

    /// Whether this line begins with at least one space or tab.
    pub fn is_indented(&self) -> bool {
        self.text.starts_with([' ', '\t'])
    }
}

/// Top-level block grouping of logical lines.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlockKind {
    /// A blank (whitespace-only) line outside a transaction.
    Blank,
    /// A standalone top-level comment line (possibly with leading whitespace).
    Comment,
    /// A top-level directive or transaction header plus any indented body lines.
    Entry,
}

/// A top-level block sliced from the source text, referencing a contiguous
/// slice of the flat logical-line table with zero per-block heap allocation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Block {
    /// Kind of block.
    pub kind: BlockKind,
    /// Inclusive index into the logical-line slice returned by [`slice_blocks`].
    pub line_start: usize,
    /// Exclusive index into the logical-line slice returned by [`slice_blocks`].
    pub line_end: usize,
    /// 1-based starting physical line number of this block.
    pub start_line: usize,
    /// 1-based ending physical line number of this block.
    pub end_line: usize,
    /// Inclusive byte start in the original source.
    pub start: usize,
    /// Exclusive byte end in the original source (including the last line's EOL).
    pub end: usize,
}

impl Block {
    /// 1-based starting line number of this block.
    pub fn start_line(&self) -> usize {
        self.start_line
    }

    /// 1-based ending line number of this block.
    pub fn end_line(&self) -> usize {
        self.end_line
    }
}

/// Stateful lossless logical-line splitter with O(n) unterminated-quote recovery.
struct LineSplitter<'a> {
    source: &'a str,
    base_offset: usize,
    dialect: Dialect,
    /// Byte span `(from, before)` in which an earlier quote scan already proved
    /// that any quote opened inside `[from, before)` runs through escaped quotes
    /// and fails at `before` (either EOF or a later line's opening `"word"`).
    /// Reusing this span keeps repeated `\"` lines strictly O(n).
    unterminated_span: Option<(usize, usize)>,
}

impl<'a> LineSplitter<'a> {
    fn new(source: &'a str, base_offset: usize, dialect: Dialect) -> Self {
        Self {
            source,
            base_offset,
            dialect,
            unterminated_span: None,
        }
    }

    fn split_all(&mut self) -> Vec<LogicalLine<'a>> {
        let mut result = Vec::with_capacity((self.source.len() / 24).max(8));
        let bytes = self.source.as_bytes();
        let mut pos = 0usize;
        let mut line_no = 1usize;

        while pos < bytes.len() {
            let (line, next_pos, next_line_no) = self.scan_one_line(pos, line_no);
            result.push(line);
            pos = next_pos;
            line_no = next_line_no;
        }
        result
    }

    fn scan_one_line(&mut self, line_start: usize, start_line_no: usize) -> (LogicalLine<'a>, usize, usize) {
        let bytes = self.source.as_bytes();
        let first_non_space = line_start + bytes[line_start..].iter().take_while(|b| matches!(b, b' ' | b'\t')).count();

        if self.is_whole_line_comment(line_start, first_non_space) {
            return self.physical_line(line_start, start_line_no);
        }

        // Skip leading date + transaction flag (`#`/`*`) or indented posting flag + account
        // so `#`/`*` flags before multi-line strings are never treated as comments.
        let mut i = self.skip_leading_flag_prefix(line_start, first_non_space);
        let policy = self.classify_line_policy(line_start, first_non_space, i);
        let mut line_no = start_line_no;
        let mut in_quote = false;
        let mut quote_open_pos = 0usize;
        let mut escaped = false;
        let mut in_comment = false;
        let mut brace_depth = 0usize;
        let mut seen_colon = false;
        let mut cur_phys_line_start = line_start;

        while i < bytes.len() {
            let b = bytes[i];
            if in_comment {
                if b == b'\n' {
                    return self.finish_line(line_start, start_line_no, i, line_no + 1);
                }
                i += 1;
                continue;
            }

            if in_quote {
                if escaped {
                    escaped = false;
                    if b == b'\n' {
                        line_no += 1;
                        cur_phys_line_start = i + 1;
                    }
                    i += 1;
                } else if b == b'\\' {
                    escaped = true;
                    i += 1;
                } else if b == b'"' {
                    if line_no > start_line_no && !is_valid_after_closing_quote(bytes, i + 1) {
                        self.record_unterminated_span(quote_open_pos + 1, cur_phys_line_start);
                        return self.physical_line(line_start, start_line_no);
                    }
                    in_quote = false;
                    i += 1;
                } else {
                    if b == b'\n' {
                        line_no += 1;
                        cur_phys_line_start = i + 1;
                    }
                    i += 1;
                }
                continue;
            }

            // Fast-skip contiguous horizontal whitespace (especially alignment padding).
            if matches!(b, b' ' | b'\t') {
                while i < bytes.len() && matches!(bytes[i], b' ' | b'\t') {
                    i += 1;
                }
                continue;
            }

            // Skip intact account names (e.g. `Assets:A;b`) so `;`, `#`, `//`, or `*`
            // inside an account component never starts an inline comment.
            if matches!(b, b'A' | b'L' | b'E' | b'I') && self.at_token_start(line_start, i) {
                if let Ok((_, acct)) = account_name_raw(&self.source[i..]) {
                    i += acct.len();
                    continue;
                }
            }

            match b {
                b':' if policy == LineCommentPolicy::MetaLine && !seen_colon => {
                    seen_colon = true;
                    i += 1;
                    while i < bytes.len() && matches!(bytes[i], b' ' | b'\t') {
                        i += 1;
                    }
                    // A bare metadata value cannot start a quoted string later on the line,
                    // so ignore any quotes in trailing comments (e.g. `k: 100;屏27"`).
                    if bytes.get(i) != Some(&b'"') {
                        in_comment = true;
                    }
                }
                b'"' => {
                    if !is_valid_before_opening_quote(bytes, line_start, i) {
                        i += 1;
                        continue;
                    }
                    if self.is_known_unterminated(i) {
                        return self.physical_line(line_start, start_line_no);
                    }
                    in_quote = true;
                    quote_open_pos = i;
                    i += 1;
                }
                b'{' => {
                    brace_depth += 1;
                    i += 1;
                }
                b'}' => {
                    brace_depth = brace_depth.saturating_sub(1);
                    i += 1;
                }
                b'\n' => return self.finish_line(line_start, start_line_no, i, line_no + 1),
                _ if self.starts_inline_comment(line_start, i, brace_depth, policy, seen_colon) => {
                    in_comment = true;
                    i += 1;
                }
                _ => i += 1,
            }
        }

        if in_quote {
            self.record_unterminated_span(quote_open_pos + 1, bytes.len());
            return self.physical_line(line_start, start_line_no);
        }

        let line = LogicalLine {
            line_number: start_line_no,
            end_line_number: line_no,
            start: self.base_offset + line_start,
            content_end: self.base_offset + bytes.len(),
            end: self.base_offset + bytes.len(),
            text: &self.source[line_start..],
            eol: "",
        };
        (line, bytes.len(), line_no)
    }

    fn is_known_unterminated(&self, quote_pos: usize) -> bool {
        self.unterminated_span.is_some_and(|(from, before)| quote_pos >= from && quote_pos < before)
    }

    fn record_unterminated_span(&mut self, from: usize, before: usize) {
        if from < before {
            self.unterminated_span = Some((from, before));
        }
    }

    fn is_whole_line_comment(&self, line_start: usize, first_non_space: usize) -> bool {
        if first_non_space >= self.source.len() {
            return false;
        }
        let rest = &self.source[first_non_space..];
        if self.dialect.comment_prefix(rest).is_err() {
            return false;
        }
        if first_non_space == line_start {
            return true;
        }
        self.indented_posting_after_flag(first_non_space).is_none()
    }

    fn skip_leading_flag_prefix(&self, line_start: usize, first_non_space: usize) -> usize {
        if first_non_space > line_start {
            if let Some(after_posting_acct) = self.indented_posting_after_flag(first_non_space) {
                return after_posting_acct;
            }
            return line_start;
        }
        let line = &self.source[line_start..];
        let date_res = match self.dialect {
            Dialect::Zhang => nom::branch::alt((datetime_raw, date_hour_raw, date_only_raw))(line),
            Dialect::Beancount => date_only_raw(line),
        };
        let Ok((after_date, date_slice)) = date_res else {
            return line_start;
        };
        let ws_len = after_date.bytes().take_while(|b| matches!(b, b' ' | b'\t')).count();
        if ws_len == 0 {
            return line_start;
        }
        let after_ws = &after_date[ws_len..];
        let after_date_pos = line_start + date_slice.len() + ws_len;
        if let Ok((after_flag, flag_slice)) = transaction_flag_raw(after_ws) {
            if after_flag.is_empty() || after_flag.starts_with([' ', '\t', '\r', '\n']) {
                return after_date_pos + flag_slice.len();
            }
        }
        after_date_pos
    }

    /// If an indented line starts with a dialect-valid posting flag (`*` in both
    /// dialects, `#` in beancount) followed by whitespace and a valid account name,
    /// return the byte offset right after that account name.
    fn indented_posting_after_flag(&self, first_non_space: usize) -> Option<usize> {
        let rest = self.source.get(first_non_space..)?;
        let mut chars = rest.chars();
        let first = chars.next()?;
        if !self.dialect.is_posting_flag_char(first) {
            return None;
        }
        let after_flag = chars.as_str();
        let ws_len = after_flag.bytes().take_while(|b| matches!(b, b' ' | b'\t')).count();
        if ws_len == 0 {
            return None;
        }
        let acct_start = &after_flag[ws_len..];
        let (_, acct) = account_name_raw(acct_start).ok()?;
        Some(first_non_space + first.len_utf8() + ws_len + acct.len())
    }

    fn at_token_start(&self, line_start: usize, pos: usize) -> bool {
        pos == line_start || matches!(self.source.as_bytes()[pos - 1], b' ' | b'\t')
    }

    fn classify_line_policy(&self, line_start: usize, first_non_space: usize, after_prefix: usize) -> LineCommentPolicy {
        let trimmed = &self.source[first_non_space..];
        if first_non_space > line_start {
            // Indented line: valid posting (with or without flag) uses `Standard`;
            // anything else is metadata (or broken line).
            if after_prefix > line_start || account_name_raw(trimmed).is_ok() {
                return LineCommentPolicy::Standard;
            }
            return LineCommentPolicy::MetaLine;
        }
        if starts_with_word(trimmed, "pushmeta") || starts_with_word(trimmed, "popmeta") {
            return LineCommentPolicy::MetaLine;
        }
        if starts_with_word(trimmed, "plugin") {
            return LineCommentPolicy::VariadicDirective;
        }
        if starts_with_word(trimmed, "option") {
            return LineCommentPolicy::UnquotedFirstArg;
        }
        if let Some(after_date) = strip_date_shape_prefix(trimmed) {
            let rest = after_date.trim_start_matches([' ', '\t']);
            if starts_with_word(rest, "custom") {
                if self.dialect == Dialect::Beancount && is_beancount_custom_budget_args(&rest[6..]) {
                    return LineCommentPolicy::Standard;
                }
                return LineCommentPolicy::VariadicDirective;
            }
            if starts_with_word(rest, "event") || starts_with_word(rest, "query") {
                return LineCommentPolicy::UnquotedFirstArg;
            }
        }
        LineCommentPolicy::Standard
    }

    fn starts_inline_comment(&self, line_start: usize, pos: usize, brace_depth: usize, policy: LineCommentPolicy, seen_colon: bool) -> bool {
        let bytes = self.source.as_bytes();
        let b = bytes[pos];
        let is_comment_char = match b {
            b';' => true,
            b'/' => bytes.get(pos + 1) == Some(&b'/'),
            b'#' => brace_depth == 0,
            b'*' if self.dialect == Dialect::Beancount && brace_depth == 0 => !is_mul_operator(bytes, line_start, pos),
            _ => false,
        };
        if !is_comment_char {
            return false;
        }
        match policy {
            LineCommentPolicy::VariadicDirective => pos > line_start && bytes[pos - 1] == b'"',
            LineCommentPolicy::UnquotedFirstArg => pos == line_start || matches!(bytes[pos - 1], b' ' | b'\t' | b'"'),
            LineCommentPolicy::MetaLine => seen_colon,
            LineCommentPolicy::Standard => true,
        }
    }

    fn physical_line(&self, line_start: usize, line_no: usize) -> (LogicalLine<'a>, usize, usize) {
        let bytes = self.source.as_bytes();
        let mut j = line_start;
        while j < bytes.len() {
            if bytes[j] == b'\n' {
                return self.finish_line(line_start, line_no, j, line_no + 1);
            }
            j += 1;
        }
        let line = LogicalLine {
            line_number: line_no,
            end_line_number: line_no,
            start: self.base_offset + line_start,
            content_end: self.base_offset + bytes.len(),
            end: self.base_offset + bytes.len(),
            text: &self.source[line_start..],
            eol: "",
        };
        (line, bytes.len(), line_no)
    }

    fn finish_line(&self, line_start: usize, start_line_no: usize, nl_pos: usize, next_line_no: usize) -> (LogicalLine<'a>, usize, usize) {
        let bytes = self.source.as_bytes();
        let content_end = if nl_pos > line_start && bytes[nl_pos - 1] == b'\r' {
            nl_pos - 1
        } else {
            nl_pos
        };
        let next_pos = nl_pos + 1;
        let line = LogicalLine {
            line_number: start_line_no,
            end_line_number: next_line_no - 1,
            start: self.base_offset + line_start,
            content_end: self.base_offset + content_end,
            end: self.base_offset + next_pos,
            text: &self.source[line_start..content_end],
            eol: &self.source[content_end..next_pos],
        };
        (line, next_pos, next_line_no)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LineCommentPolicy {
    /// Postings, dated non-variadic directives, and transaction headers:
    /// `;`, `//`, `#` (outside `{...}`), and beancount `*` (outside multiplication)
    /// always begin inline comments even when flush against commodities or numbers.
    Standard,
    /// `plugin` and generic `custom`: space-separated tokens are parsed as bare
    /// arguments, so an inline comment only starts flush after a closing `"`.
    VariadicDirective,
    /// `option`, `event`, `query`: an unquoted first argument may contain `;`/`#`/`//`/`*`
    /// mid-word before a second quoted string, so comments require whitespace or `"`.
    UnquotedFirstArg,
    /// Indented metadata lines and `pushmeta`/`popmeta`: comment characters may appear
    /// mid-word in `meta_key` before `:`, whereas after `:` comments end the line.
    MetaLine,
}

fn starts_with_word(s: &str, word: &str) -> bool {
    s.strip_prefix(word).is_some_and(|rest| rest.starts_with([' ', '\t']))
}

fn is_beancount_custom_budget_args(after_custom: &str) -> bool {
    let rest = after_custom.trim_start_matches([' ', '\t']);
    for kw in [
        "\"budget\"",
        "\"budget-add\"",
        "\"budget-transfer\"",
        "\"budget-close\"",
        "budget",
        "budget-add",
        "budget-transfer",
        "budget-close",
    ] {
        if starts_with_word(rest, kw) {
            return true;
        }
    }
    false
}

/// Whether `*` at `pos` looks like a binary multiplication operator in a `number_expr`
/// (`<number|)> space* '*' space* <digit|-|(>`) rather than a beancount inline comment.
fn is_mul_operator(bytes: &[u8], line_start: usize, pos: usize) -> bool {
    let mut prev = pos;
    while prev > line_start && matches!(bytes[prev - 1], b' ' | b'\t') {
        prev -= 1;
    }
    if !prev_ends_number_expr(bytes, line_start, prev) {
        return false;
    }
    let mut next = pos + 1;
    while next < bytes.len() && matches!(bytes[next], b' ' | b'\t') {
        next += 1;
    }
    matches!(bytes.get(next), Some(b'0'..=b'9' | b'-' | b'('))
}

fn prev_ends_number_expr(bytes: &[u8], line_start: usize, prev: usize) -> bool {
    if prev == line_start {
        return false;
    }
    if bytes[prev - 1] == b')' {
        return true;
    }
    let mut k = prev;
    let mut saw_digit = false;
    while k > line_start && matches!(bytes[k - 1], b'0'..=b'9' | b'.' | b',' | b'_') {
        if bytes[k - 1].is_ascii_digit() {
            saw_digit = true;
        }
        k -= 1;
    }
    if saw_digit && k > line_start && matches!(bytes[k - 1], b'+' | b'-') && k >= line_start + 2 && matches!(bytes[k - 2], b'e' | b'E') {
        k -= 2;
        while k > line_start && matches!(bytes[k - 1], b'0'..=b'9' | b'.' | b',' | b'_') {
            k -= 1;
        }
    } else if saw_digit && k > line_start && matches!(bytes[k - 1], b'e' | b'E') {
        k -= 1;
        while k > line_start && matches!(bytes[k - 1], b'0'..=b'9' | b'.' | b',' | b'_') {
            k -= 1;
        }
    }
    saw_digit && (k == line_start || !bytes[k - 1].is_ascii_alphabetic())
}

/// Characters that may legally precede an opening `"` of a double-quoted string
/// in any valid zhang or beancount construct.
fn is_valid_before_opening_quote(bytes: &[u8], line_start: usize, pos: usize) -> bool {
    pos == line_start || matches!(bytes[pos - 1], b' ' | b'\t' | b':' | b'{' | b',')
}

/// Characters that may legally appear immediately after a closing `"` in any
/// valid zhang or beancount construct.
fn is_valid_after_closing_quote(bytes: &[u8], next_pos: usize) -> bool {
    match bytes.get(next_pos) {
        None => true,
        Some(b' ' | b'\t' | b'\r' | b'\n' | b',' | b'}' | b':' | b';' | b'#' | b'^' | b'*') => true,
        Some(b'/') => bytes.get(next_pos + 1) == Some(&b'/'),
        Some(_) => false,
    }
}

/// Split `source` (starting at byte offset `base_offset`, usually 0 or 3 after BOM)
/// into logical lines without breaking inside valid double-quoted strings.
pub fn split_logical_lines(source: &str, base_offset: usize, dialect: Dialect) -> Vec<LogicalLine<'_>> {
    LineSplitter::new(source, base_offset, dialect).split_all()
}

/// Group logical lines into lossless top-level blocks.
///
/// The concatenation of `&source[block.start..block.end]` across all returned
/// blocks equals `&source[base_offset..]` byte-for-byte.
pub fn slice_blocks<'a>(source: &'a str, base_offset: usize, dialect: Dialect) -> (Vec<LogicalLine<'a>>, Vec<Block>) {
    let lines = split_logical_lines(&source[base_offset..], base_offset, dialect);
    let mut blocks = Vec::with_capacity((lines.len() / 3).max(8));
    let mut idx = 0usize;

    while idx < lines.len() {
        let line = lines[idx];
        if line.is_blank() {
            blocks.push(Block {
                kind: BlockKind::Blank,
                line_start: idx,
                line_end: idx + 1,
                start_line: line.line_number,
                end_line: line.end_line_number,
                start: line.start,
                end: line.end,
            });
            idx += 1;
            continue;
        }

        let trimmed = line.text.trim_start_matches([' ', '\t']);
        if dialect.comment_prefix(trimmed).is_ok() {
            blocks.push(Block {
                kind: BlockKind::Comment,
                line_start: idx,
                line_end: idx + 1,
                start_line: line.line_number,
                end_line: line.end_line_number,
                start: line.start,
                end: line.end,
            });
            idx += 1;
            continue;
        }

        let group_start = idx;
        let body_mode = top_level_body_mode(line.text, dialect);
        idx += 1;

        while idx < lines.len() {
            let next = lines[idx];
            if !next.is_indented() {
                break;
            }
            match body_mode {
                BodyMode::Transaction => {
                    idx += 1;
                }
                BodyMode::Metable => {
                    let next_trimmed = next.text.trim_start_matches([' ', '\t']);
                    if next.is_blank() || dialect.comment_prefix(next_trimmed).is_ok() {
                        break;
                    }
                    idx += 1;
                }
                BodyMode::None => break,
            }
        }

        let last = lines[idx - 1];
        blocks.push(Block {
            kind: BlockKind::Entry,
            line_start: group_start,
            line_end: idx,
            start_line: line.line_number,
            end_line: last.end_line_number,
            start: line.start,
            end: last.end,
        });
    }

    (lines, blocks)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BodyMode {
    Transaction,
    Metable,
    None,
}

/// Decide how indented lines following a top-level header attach to its block.
fn top_level_body_mode(line: &str, dialect: Dialect) -> BodyMode {
    if line.starts_with("plugin") && line[6..].starts_with([' ', '\t']) {
        return BodyMode::Metable;
    }
    let Some(after_date) = strip_date_shape_prefix(line) else {
        return BodyMode::None;
    };
    let rest = after_date.trim_start_matches([' ', '\t']);
    if !rest.is_empty() && starts_with_dated_keyword(rest, dialect) {
        BodyMode::Metable
    } else {
        BodyMode::Transaction
    }
}

/// Whether `line` begins with a valid date or an in-progress date-like prefix
/// (`YYYY-` followed by digits/dashes, plus optional time component). Returns the
/// slice following the date-shaped prefix.
pub(crate) fn strip_date_shape_prefix(line: &str) -> Option<&str> {
    if let Ok((rest, _)) = nom::branch::alt((datetime_raw, date_hour_raw, date_only_raw))(line) {
        return Some(rest);
    }
    let bytes = line.as_bytes();
    if bytes.len() >= 5 && bytes[..4].iter().all(u8::is_ascii_digit) && bytes[4] == b'-' {
        let len = bytes.iter().take_while(|b| b.is_ascii_digit() || **b == b'-').count();
        return Some(&line[len..]);
    }
    None
}

pub(crate) fn starts_with_dated_keyword(rest: &str, dialect: Dialect) -> bool {
    let kw_len = rest
        .bytes()
        .take_while(|b| b.is_ascii_lowercase() || (dialect == Dialect::Zhang && *b == b'-'))
        .count();
    if kw_len == 0 {
        return false;
    }
    let kw = &rest[..kw_len];
    let after = &rest[kw_len..];
    if !after.is_empty() && !after.starts_with([' ', '\t']) {
        return false;
    }
    DatedKeyword::parse(kw).is_some()
}
