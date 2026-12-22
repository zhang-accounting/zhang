//! Open document state, incremental text synchronization, and UTF-16 position mapping.

use std::convert::TryFrom;

use lsp_types::{Position, Range, TextDocumentContentChangeEvent};
use zhang_syntax::lex::BOM;
use zhang_syntax::Dialect;

/// Precomputed 0-based line table mapping between UTF-8 byte offsets,
/// UTF-16 document code unit offsets, and LSP `(line, utf16_character)` positions.
#[derive(Debug, Clone)]
pub(crate) struct LspLineMap {
    /// `(byte_start, utf16_start)` for each 0-based line.
    lines: Vec<(usize, u32)>,
    total_bytes: usize,
    total_utf16: u32,
}

impl LspLineMap {
    /// Build a line map over `source` in a single linear scan.
    pub(crate) fn new(source: &str) -> Self {
        let mut lines = vec![(0, 0)];
        let mut utf16 = 0u32;
        for (byte_idx, ch) in source.char_indices() {
            utf16 = utf16.saturating_add(ch.len_utf16() as u32);
            if ch == '\n' {
                lines.push((byte_idx + 1, utf16));
            }
        }
        Self {
            lines,
            total_bytes: source.len(),
            total_utf16: utf16,
        }
    }

    /// Byte range `[start, content_end)` of 0-based `line`, excluding any trailing `\r` or `\n`.
    pub(crate) fn line_content_bytes(&self, source: &str, line: usize) -> (usize, usize) {
        let Some(&(start, _)) = self.lines.get(line) else {
            return (source.len(), source.len());
        };
        let raw_end = self.lines.get(line + 1).map_or(source.len(), |&(next, _)| next);
        let mut content_end = raw_end;
        if content_end > start && source.as_bytes().get(content_end - 1) == Some(&b'\n') {
            content_end -= 1;
        }
        if content_end > start && source.as_bytes().get(content_end - 1) == Some(&b'\r') {
            content_end -= 1;
        }
        (start, content_end)
    }

    /// Length of 0-based `line` in UTF-16 code units, excluding line endings (`\r`, `\n`).
    pub(crate) fn line_content_utf16_len(&self, source: &str, line: usize) -> u32 {
        let (start, end) = self.line_content_bytes(source, line);
        utf16_len(&source[start..end])
    }

    /// Convert an LSP 0-based `(line, character)` position to a valid UTF-8 byte offset.
    ///
    /// Out-of-bounds lines or columns clamp safely to the line or document end,
    /// and positions inside a surrogate pair align to the start of that character.
    pub(crate) fn position_to_byte(&self, source: &str, pos: Position) -> usize {
        let line_idx = pos.line as usize;
        let Some(&(line_start, _)) = self.lines.get(line_idx) else {
            return source.len();
        };
        let line_end = self.lines.get(line_idx + 1).map_or(source.len(), |&(next, _)| next);
        let line_slice = &source[line_start..line_end];
        let mut utf16 = 0u32;
        for (rel_byte, ch) in line_slice.char_indices() {
            if utf16 >= pos.character || ch == '\n' || ch == '\r' {
                return line_start + rel_byte;
            }
            let width = ch.len_utf16() as u32;
            if utf16.saturating_add(width) > pos.character {
                return line_start + rel_byte;
            }
            utf16 = utf16.saturating_add(width);
        }
        // Reached end of line slice (last line without trailing newline).
        line_end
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
        let (line_byte, line_utf16) = self.lines[line_idx];
        line_utf16.saturating_add(utf16_len(&source[line_byte..clamped]))
    }

    /// Convert a UTF-8 byte offset into a 0-based LSP [`Position`].
    pub(crate) fn byte_to_position(&self, source: &str, byte_offset: usize) -> Position {
        let clamped = floor_char_boundary(source, byte_offset);
        let line_idx = self.line_index_for_byte(clamped);
        let (line_byte, _) = self.lines[line_idx];
        let col = utf16_len(&source[line_byte..clamped]);
        Position::new(u32::try_from(line_idx).unwrap_or(u32::MAX), col)
    }

    /// Convert a UTF-16 document code unit offset into a 0-based LSP [`Position`].
    pub(crate) fn utf16_to_position(&self, utf16_offset: u32) -> Position {
        let clamped = utf16_offset.min(self.total_utf16);
        let line_idx = self.lines.partition_point(|&(_, start)| start <= clamped).saturating_sub(1);
        let (_, line_utf16) = self.lines[line_idx];
        Position::new(u32::try_from(line_idx).unwrap_or(u32::MAX), clamped.saturating_sub(line_utf16))
    }

    /// Convert a UTF-16 document offset range `[start, end)` to an LSP [`Range`].
    pub(crate) fn utf16_range_to_lsp(&self, start: u32, end: u32) -> Range {
        Range::new(self.utf16_to_position(start), self.utf16_to_position(end.max(start)))
    }

    /// Convert a UTF-8 byte range `[start, end)` to an LSP [`Range`].
    pub(crate) fn byte_range_to_lsp(&self, source: &str, start: usize, end: usize) -> Range {
        let start_clamped = start.min(self.total_bytes);
        let end_clamped = end.max(start_clamped).min(self.total_bytes);
        Range::new(self.byte_to_position(source, start_clamped), self.byte_to_position(source, end_clamped))
    }

    fn line_index_for_byte(&self, byte_offset: usize) -> usize {
        match self.lines.binary_search_by_key(&byte_offset, |&(b, _)| b) {
            Ok(idx) => idx,
            Err(idx) => idx.saturating_sub(1),
        }
    }
}

/// An in-memory open document synchronized from the LSP client.
#[derive(Debug, Clone)]
pub(crate) struct OpenDocument {
    pub(crate) text: String,
    pub(crate) version: i32,
    pub(crate) dialect: Dialect,
    pub(crate) line_map: LspLineMap,
}

impl OpenDocument {
    /// Construct a new open document with its initial text, version, and dialect.
    pub(crate) fn new(text: String, version: i32, dialect: Dialect) -> Self {
        let line_map = LspLineMap::new(&text);
        Self {
            text,
            version,
            dialect,
            line_map,
        }
    }

    /// Apply a sequence of incremental or full-document LSP change events.
    pub(crate) fn apply_changes(&mut self, version: i32, changes: Vec<TextDocumentContentChangeEvent>) {
        for change in changes {
            match change.range {
                Some(range) => {
                    let start = self.line_map.position_to_byte(&self.text, range.start);
                    let end = self.line_map.position_to_byte(&self.text, range.end).max(start);
                    self.text.replace_range(start..end, &change.text);
                }
                None => {
                    self.text = change.text;
                }
            }
            self.line_map = LspLineMap::new(&self.text);
        }
        self.version = version;
    }

    /// Range covering the entire 0-based `line` (without trailing line break),
    /// or `(line, 0)..(line, 0)` when out of range.
    pub(crate) fn line_range(&self, line: u32) -> Range {
        let len = self.line_map.line_content_utf16_len(&self.text, line as usize);
        Range::new(Position::new(line, 0), Position::new(line, len))
    }
}

/// Length in UTF-8 bytes of a leading UTF-8 BOM (`\u{feff}`), or `0` when absent.
pub(crate) fn bom_byte_len(text: &str) -> usize {
    if text.starts_with(BOM) {
        BOM.len_utf8()
    } else {
        0
    }
}

fn utf16_len(slice: &str) -> u32 {
    if slice.is_ascii() {
        u32::try_from(slice.len()).unwrap_or(u32::MAX)
    } else {
        slice.chars().map(|ch| ch.len_utf16() as u32).sum()
    }
}

fn floor_char_boundary(source: &str, byte_offset: usize) -> usize {
    let mut idx = byte_offset.min(source.len());
    while idx > 0 && !source.is_char_boundary(idx) {
        idx -= 1;
    }
    idx
}
