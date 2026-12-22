//! Lossless line and top-level block slicing over ledger source text.
//!
//! Splitting input into logical lines (keeping multi-line quoted strings intact
//! while ignoring quotes inside comments) and grouping indented continuations
//! into top-level blocks lets the analyzer recover cleanly from syntax errors
//! and lets the formatter pass broken blocks, comments, and blank lines through
//! verbatim.

use crate::lex::Dialect;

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

/// A top-level block sliced from the source text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Block<'a> {
    /// Kind of block.
    pub kind: BlockKind,
    /// Logical lines belonging to this block (non-empty).
    pub lines: Vec<LogicalLine<'a>>,
    /// Inclusive byte start in the original source.
    pub start: usize,
    /// Exclusive byte end in the original source (including the last line's EOL).
    pub end: usize,
}

impl Block<'_> {
    /// 1-based starting line number of this block.
    pub fn start_line(&self) -> usize {
        self.lines[0].line_number
    }

    /// 1-based ending line number of this block.
    pub fn end_line(&self) -> usize {
        self.lines[self.lines.len() - 1].end_line_number
    }
}

/// Split `source` (starting at byte offset `base_offset`, usually 0 or 3 after BOM)
/// into logical lines without breaking inside double-quoted strings and without
/// letting quotes inside comments swallow subsequent lines.
pub fn split_logical_lines(source: &str, base_offset: usize, dialect: Dialect) -> Vec<LogicalLine<'_>> {
    let mut result = Vec::new();
    let bytes = source.as_bytes();
    let mut pos = 0usize;
    let mut line_no = 1usize;

    while pos < bytes.len() {
        let line_start = pos;
        let start_line_no = line_no;
        let first_non_space = pos + bytes[pos..].iter().take_while(|b| matches!(b, b' ' | b'\t')).count();

        // Check whether the whole line is a comment line (except an indented
        // beancount posting starting with `* ` or `# ` followed by an account).
        let whole_line_comment = if first_non_space < bytes.len() {
            let rest = &source[first_non_space..];
            let starts_comment = dialect.comment_prefix(rest).is_ok();
            let is_indented = first_non_space > line_start;
            let is_beancount_flagged_posting = dialect == Dialect::Beancount
                && is_indented
                && (rest.starts_with("* ") || rest.starts_with("*\t") || rest.starts_with("# ") || rest.starts_with("#\t"));
            let is_zhang_flagged_posting = dialect == Dialect::Zhang && is_indented && (rest.starts_with("* ") || rest.starts_with("*\t"));
            starts_comment && !is_beancount_flagged_posting && !is_zhang_flagged_posting
        } else {
            false
        };

        let mut in_quote = false;
        let mut escaped = false;
        let mut in_comment = whole_line_comment;
        let mut brace_depth = 0usize;
        let mut content_end = bytes.len();
        let mut next_pos = bytes.len();

        let mut i = pos;
        while i < bytes.len() {
            let b = bytes[i];
            if in_comment {
                if b == b'\n' {
                    content_end = if i > line_start && bytes[i - 1] == b'\r' { i - 1 } else { i };
                    next_pos = i + 1;
                    line_no += 1;
                    break;
                }
                i += 1;
            } else if in_quote {
                if escaped {
                    escaped = false;
                } else if b == b'\\' {
                    escaped = true;
                } else if b == b'"' {
                    in_quote = false;
                } else if b == b'\n' {
                    line_no += 1;
                }
                i += 1;
            } else if b == b'"' {
                in_quote = true;
                i += 1;
            } else if b == b'{' {
                brace_depth += 1;
                i += 1;
            } else if b == b'}' {
                brace_depth = brace_depth.saturating_sub(1);
                i += 1;
            } else if b == b';'
                || (b == b'/' && bytes.get(i + 1) == Some(&b'/'))
                || (b == b'#'
                    && brace_depth == 0
                    && i > line_start
                    && matches!(bytes[i - 1], b' ' | b'\t')
                    && matches!(bytes.get(i + 1), Some(b' ' | b'\t' | b'\r' | b'\n') | None))
            {
                in_comment = true;
                i += 1;
            } else if b == b'\n' {
                content_end = if i > line_start && bytes[i - 1] == b'\r' { i - 1 } else { i };
                next_pos = i + 1;
                line_no += 1;
                break;
            } else {
                i += 1;
            }
        }

        // If a quoted string was never closed before EOF, fall back to the first
        // physical newline on that line so an unterminated quote never swallows the
        // rest of the file.
        if in_quote {
            line_no = start_line_no;
            let mut j = line_start;
            content_end = bytes.len();
            next_pos = bytes.len();
            while j < bytes.len() {
                if bytes[j] == b'\n' {
                    content_end = if j > line_start && bytes[j - 1] == b'\r' { j - 1 } else { j };
                    next_pos = j + 1;
                    line_no += 1;
                    break;
                }
                j += 1;
            }
        }

        let end_line_no = if next_pos > content_end { line_no - 1 } else { line_no };
        result.push(LogicalLine {
            line_number: start_line_no,
            end_line_number: end_line_no,
            start: base_offset + line_start,
            content_end: base_offset + content_end,
            end: base_offset + next_pos,
            text: &source[line_start..content_end],
            eol: &source[content_end..next_pos],
        });
        pos = next_pos;
    }

    result
}

/// Group logical lines into lossless top-level blocks.
///
/// The concatenation of `&source[block.start..block.end]` across all returned
/// blocks equals `&source[base_offset..]` byte-for-byte.
pub fn slice_blocks<'a>(source: &'a str, base_offset: usize, dialect: Dialect) -> Vec<Block<'a>> {
    let lines = split_logical_lines(&source[base_offset..], base_offset, dialect);
    let mut blocks = Vec::new();
    let mut idx = 0usize;

    while idx < lines.len() {
        let line = lines[idx];
        if line.is_blank() {
            blocks.push(Block {
                kind: BlockKind::Blank,
                lines: vec![line],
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
                lines: vec![line],
                start: line.start,
                end: line.end,
            });
            idx += 1;
            continue;
        }

        let mut group = vec![line];
        let is_txn_candidate = looks_like_transaction_header(line.text, dialect);
        let is_metable_candidate = looks_like_metable_directive(line.text, dialect);
        idx += 1;

        while idx < lines.len() {
            let next = lines[idx];
            if !next.is_indented() {
                break;
            }
            if is_txn_candidate {
                group.push(next);
                idx += 1;
            } else if is_metable_candidate {
                let next_trimmed = next.text.trim_start_matches([' ', '\t']);
                if next.is_blank() || dialect.comment_prefix(next_trimmed).is_ok() {
                    break;
                }
                group.push(next);
                idx += 1;
            } else {
                break;
            }
        }

        let start = group[0].start;
        let end = group[group.len() - 1].end;
        blocks.push(Block {
            kind: BlockKind::Entry,
            lines: group,
            start,
            end,
        });
    }

    blocks
}

/// Quick lookahead: could `line` be a transaction header (starts with a date and
/// NOT a known dated directive keyword)?
fn looks_like_transaction_header(line: &str, dialect: Dialect) -> bool {
    let Ok((rest, _)) = crate::lex::date_raw(dialect, line) else {
        return false;
    };
    let rest = rest.trim_start_matches([' ', '\t']);
    if rest.is_empty() {
        return false;
    }
    !starts_with_dated_keyword(rest, dialect)
}

/// Quick lookahead: could `line` be a metable directive (`plugin` or dated directive)?
fn looks_like_metable_directive(line: &str, dialect: Dialect) -> bool {
    if line.starts_with("plugin") && line[6..].starts_with([' ', '\t']) {
        return true;
    }
    let Ok((rest, _)) = crate::lex::date_raw(dialect, line) else {
        return false;
    };
    let rest = rest.trim_start_matches([' ', '\t']);
    starts_with_dated_keyword(rest, dialect)
}

fn starts_with_dated_keyword(rest: &str, dialect: Dialect) -> bool {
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
    matches!(
        kw,
        "open"
            | "close"
            | "note"
            | "balance"
            | "pad"
            | "document"
            | "price"
            | "event"
            | "query"
            | "commodity"
            | "custom"
            | "budget"
            | "budget-add"
            | "budget-transfer"
            | "budget-close"
    )
}
