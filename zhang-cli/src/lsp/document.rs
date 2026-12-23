//! Open document state, incremental text synchronization, and UTF-16 position mapping.
//!
//! Recognizes all three LSP line break sequences (`\r\n`, `\n`, and `\r`) and guarantees
//! that reverse coordinate conversions never land inside a `\r\n` pair or a UTF-16 surrogate pair.

use std::borrow::Cow;
use std::convert::TryFrom;
use std::sync::Arc;

use lsp_types::{Position, Range, TextDocumentContentChangeEvent};
use zhang_syntax::lex::BOM;
use zhang_syntax::Dialect;

/// Byte and UTF-16 metadata for one 0-based line of a document.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct LineSpan {
    /// Start byte offset of the line.
    pub(crate) byte_start: usize,
    /// Exclusive end byte offset of the line content (excluding `\r\n`, `\n`, or `\r`).
    pub(crate) content_end: usize,
    /// Exclusive end byte offset of the line including its line terminator.
    pub(crate) byte_end: usize,
    /// Cumulative UTF-16 code unit offset of `byte_start`.
    pub(crate) utf16_start: u32,
    /// UTF-16 length of `source[byte_start..content_end]`.
    pub(crate) content_utf16_len: u32,
}

/// Precomputed 0-based line table mapping between UTF-8 byte offsets,
/// UTF-16 document code unit offsets, and LSP `(line, utf16_character)` positions.
#[derive(Debug, Clone)]
pub(crate) struct LspLineMap {
    lines: Vec<LineSpan>,
    total_bytes: usize,
    total_utf16: u32,
}

impl LspLineMap {
    /// Build a line map over `source` in a single linear scan supporting `\r\n`, `\n`, and `\r`.
    pub(crate) fn new(source: &str) -> Self {
        let bytes = source.as_bytes();
        let mut lines = Vec::new();
        let mut line_byte_start = 0usize;
        let mut line_utf16_start = 0u32;
        let mut cur_utf16 = 0u32;

        let mut chars = source.char_indices().peekable();
        while let Some((byte_idx, ch)) = chars.next() {
            if ch == '\r' {
                let content_end = byte_idx;
                let content_utf16_len = cur_utf16.saturating_sub(line_utf16_start);
                let is_crlf = bytes.get(byte_idx + 1) == Some(&b'\n');
                let eol_len = if is_crlf {
                    let _ = chars.next();
                    2
                } else {
                    1
                };
                let byte_end = byte_idx + eol_len;
                cur_utf16 = cur_utf16.saturating_add(eol_len as u32);
                lines.push(LineSpan {
                    byte_start: line_byte_start,
                    content_end,
                    byte_end,
                    utf16_start: line_utf16_start,
                    content_utf16_len,
                });
                line_byte_start = byte_end;
                line_utf16_start = cur_utf16;
            } else if ch == '\n' {
                let content_end = byte_idx;
                let content_utf16_len = cur_utf16.saturating_sub(line_utf16_start);
                let byte_end = byte_idx + 1;
                cur_utf16 = cur_utf16.saturating_add(1);
                lines.push(LineSpan {
                    byte_start: line_byte_start,
                    content_end,
                    byte_end,
                    utf16_start: line_utf16_start,
                    content_utf16_len,
                });
                line_byte_start = byte_end;
                line_utf16_start = cur_utf16;
            } else {
                cur_utf16 = cur_utf16.saturating_add(ch.len_utf16() as u32);
            }
        }

        // Always push the trailing line (even when the document is empty or ends with a newline).
        lines.push(LineSpan {
            byte_start: line_byte_start,
            content_end: source.len(),
            byte_end: source.len(),
            utf16_start: line_utf16_start,
            content_utf16_len: cur_utf16.saturating_sub(line_utf16_start),
        });

        Self {
            lines,
            total_bytes: source.len(),
            total_utf16: cur_utf16,
        }
    }

    /// All line spans in document order.
    pub(crate) fn lines(&self) -> &[LineSpan] {
        &self.lines
    }

    /// Lookup a 0-based line span.
    pub(crate) fn line(&self, line: usize) -> Option<LineSpan> {
        self.lines.get(line).copied()
    }

    /// Length of 0-based `line` in UTF-16 code units, excluding its line terminator.
    pub(crate) fn line_content_utf16_len(&self, line: usize) -> u32 {
        self.lines.get(line).map_or(0, |span| span.content_utf16_len)
    }

    /// Convert an LSP 0-based `(line, character)` position to a valid UTF-8 byte offset.
    ///
    /// Out-of-bounds lines clamp to EOF, out-of-bounds columns clamp to line content end,
    /// and positions inside a surrogate pair align to the start of that character.
    pub(crate) fn position_to_byte(&self, source: &str, pos: Position) -> usize {
        let Some(span) = self.lines.get(pos.line as usize) else {
            return source.len();
        };
        let content = &source[span.byte_start..span.content_end];
        let mut utf16 = 0u32;
        for (rel_byte, ch) in content.char_indices() {
            if utf16 >= pos.character {
                return span.byte_start + rel_byte;
            }
            let width = ch.len_utf16() as u32;
            if utf16.saturating_add(width) > pos.character {
                return span.byte_start + rel_byte;
            }
            utf16 = utf16.saturating_add(width);
        }
        span.content_end
    }

    /// Convert an LSP 0-based position to a UTF-16 document code unit offset.
    pub(crate) fn position_to_utf16(&self, source: &str, pos: Position) -> u32 {
        let byte = self.position_to_byte(source, pos);
        self.byte_to_utf16(source, byte)
    }

    /// Convert a UTF-8 byte offset into a UTF-16 document code unit offset.
    pub(crate) fn byte_to_utf16(&self, source: &str, byte_offset: usize) -> u32 {
        let clamped = floor_char_boundary(source, byte_offset);
        let line_idx = self.line_index_for_byte(clamped);
        let span = self.lines[line_idx];
        let capped = clamped.min(span.content_end);
        span.utf16_start.saturating_add(utf16_len(&source[span.byte_start..capped]))
    }

    /// Convert a UTF-8 byte offset into a 0-based LSP [`Position`], clamped to line content
    /// so it never falls between `\r` and `\n`.
    pub(crate) fn byte_to_position(&self, source: &str, byte_offset: usize) -> Position {
        let clamped = floor_char_boundary(source, byte_offset);
        let line_idx = self.line_index_for_byte(clamped);
        let span = self.lines[line_idx];
        let capped = clamped.min(span.content_end);
        let col = utf16_len(&source[span.byte_start..capped]);
        Position::new(u32::try_from(line_idx).unwrap_or(u32::MAX), col)
    }

    /// Convert a UTF-16 document code unit offset into a 0-based LSP [`Position`],
    /// clamped to line content so it never falls inside a `\r\n` terminator and aligned
    /// to character boundaries so it never lands inside a UTF-16 surrogate pair.
    pub(crate) fn utf16_to_position(&self, source: &str, utf16_offset: u32) -> Position {
        let clamped = utf16_offset.min(self.total_utf16);
        let line_idx = self.lines.partition_point(|span| span.utf16_start <= clamped).saturating_sub(1);
        let span = self.lines[line_idx];
        let raw_col = clamped.saturating_sub(span.utf16_start).min(span.content_utf16_len);
        let col = align_utf16_column(source, span, raw_col);
        Position::new(u32::try_from(line_idx).unwrap_or(u32::MAX), col)
    }

    /// Convert a UTF-16 document offset range `[start, end)` to an LSP [`Range`].
    pub(crate) fn utf16_range_to_lsp(&self, source: &str, start: u32, end: u32) -> Range {
        Range::new(self.utf16_to_position(source, start), self.utf16_to_position(source, end.max(start)))
    }

    /// Convert a UTF-8 byte range `[start, end)` to an LSP [`Range`].
    pub(crate) fn byte_range_to_lsp(&self, source: &str, start: usize, end: usize) -> Range {
        let start_clamped = start.min(self.total_bytes);
        let end_clamped = end.max(start_clamped).min(self.total_bytes);
        Range::new(self.byte_to_position(source, start_clamped), self.byte_to_position(source, end_clamped))
    }

    fn line_index_for_byte(&self, byte_offset: usize) -> usize {
        self.lines.partition_point(|span| span.byte_start <= byte_offset).saturating_sub(1)
    }
}

/// An in-memory open document synchronized from the LSP client.
///
/// Text is stored as a shared immutable [`Arc<str>`] so background reload snapshots
/// clone only a reference count rather than copying the full file buffer.
#[derive(Debug, Clone)]
pub(crate) struct OpenDocument {
    pub(crate) text: Arc<str>,
    pub(crate) version: i32,
    pub(crate) dialect: Dialect,
    pub(crate) line_map: LspLineMap,
}

impl OpenDocument {
    /// Construct a new open document with its initial text, version, and dialect.
    pub(crate) fn new(text: String, version: i32, dialect: Dialect) -> Self {
        let line_map = LspLineMap::new(&text);
        Self {
            text: Arc::from(text),
            version,
            dialect,
            line_map,
        }
    }

    /// Apply a sequence of incremental or full-document LSP change events.
    pub(crate) fn apply_changes(&mut self, version: i32, changes: Vec<TextDocumentContentChangeEvent>) {
        if changes.is_empty() {
            self.version = version;
            return;
        }
        let mut buffer = self.text.to_string();
        for change in changes {
            match change.range {
                Some(range) => {
                    let start = self.line_map.position_to_byte(&buffer, range.start);
                    let end = self.line_map.position_to_byte(&buffer, range.end).max(start);
                    buffer.replace_range(start..end, &change.text);
                }
                None => {
                    buffer = change.text;
                }
            }
            self.line_map = LspLineMap::new(&buffer);
        }
        self.text = Arc::from(buffer);
        self.version = version;
    }

    /// Range covering the entire 0-based `line` (without trailing line break),
    /// or `None` when `line` is out of bounds of the current document.
    pub(crate) fn line_range(&self, line: u32) -> Option<Range> {
        let span = self.line_map.line(line as usize)?;
        Some(Range::new(Position::new(line, 0), Position::new(line, span.content_utf16_len)))
    }

    /// Text view for `zhang-syntax` and `zhang-lsp` analysis where bare `\r` is mapped
    /// 1:1 to `\n` without shifting any byte, UTF-16, or line offset.
    pub(crate) fn analysis_text(&self) -> Cow<'_, str> {
        normalize_bare_cr(&self.text)
    }
}

/// Map bare `\r` (not followed by `\n`) to `\n` with identical byte, UTF-16, and line offsets
/// so `zhang-syntax` and `zhang-lsp` agree with [`LspLineMap`] on classic CR line breaks.
///
/// Zero-copy (`Cow::Borrowed`) when `source` contains no bare `\r`.
pub(crate) fn normalize_bare_cr(source: &str) -> Cow<'_, str> {
    let bytes = source.as_bytes();
    let has_bare_cr = bytes.iter().enumerate().any(|(i, &b)| b == b'\r' && bytes.get(i + 1) != Some(&b'\n'));
    if !has_bare_cr {
        return Cow::Borrowed(source);
    }
    let mut out = Vec::with_capacity(bytes.len());
    for (i, &b) in bytes.iter().enumerate() {
        if b == b'\r' && bytes.get(i + 1) != Some(&b'\n') {
            out.push(b'\n');
        } else {
            out.push(b);
        }
    }
    Cow::Owned(String::from_utf8(out).unwrap_or_else(|_| source.to_owned()))
}

/// Length in UTF-8 bytes of a leading UTF-8 BOM (`\u{feff}`), or `0` when absent.
pub(crate) fn bom_byte_len(text: &str) -> usize {
    if text.starts_with(BOM) {
        BOM.len_utf8()
    } else {
        0
    }
}

/// Count UTF-16 code units in `slice` (fast path for pure ASCII).
pub(crate) fn utf16_len(slice: &str) -> u32 {
    if slice.is_ascii() {
        u32::try_from(slice.len()).unwrap_or(u32::MAX)
    } else {
        slice.chars().map(|ch| ch.len_utf16() as u32).sum()
    }
}

fn align_utf16_column(source: &str, span: LineSpan, raw_col: u32) -> u32 {
    if raw_col == 0 || span.content_utf16_len as usize == span.content_end - span.byte_start {
        return raw_col;
    }
    let mut utf16 = 0u32;
    for ch in source[span.byte_start..span.content_end].chars() {
        if utf16 >= raw_col {
            return utf16;
        }
        let width = ch.len_utf16() as u32;
        if utf16.saturating_add(width) > raw_col {
            return utf16;
        }
        utf16 = utf16.saturating_add(width);
    }
    span.content_utf16_len
}

fn floor_char_boundary(source: &str, byte_offset: usize) -> usize {
    let mut idx = byte_offset.min(source.len());
    while idx > 0 && !source.is_char_boundary(idx) {
        idx -= 1;
    }
    idx
}
