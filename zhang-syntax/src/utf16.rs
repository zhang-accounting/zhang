//! UTF-8 byte offset to UTF-16 code unit offset and 1-based line/column conversion.
//!
//! JavaScript strings, CodeMirror 6, and the Language Server Protocol all address
//! document positions in UTF-16 code units, where BMP characters (including CJK)
//! count as 1 unit and supplementary-plane characters (such as emoji) count as 2.

/// Monotonic cursor translating UTF-8 byte offsets in a single `&str` into UTF-16
/// code unit offsets in O(n) total time with zero heap allocations.
#[derive(Debug, Clone, Copy)]
pub struct Utf16Cursor<'a> {
    source: &'a str,
    byte_pos: usize,
    utf16_pos: u32,
}

impl<'a> Utf16Cursor<'a> {
    /// Create a cursor positioned at the start of `source`.
    pub fn new(source: &'a str) -> Self {
        Self {
            source,
            byte_pos: 0,
            utf16_pos: 0,
        }
    }

    /// Advance (or, if needed, fall back to a scan from 0) to `target_byte` and
    /// return the corresponding UTF-16 code unit offset.
    pub fn utf16_offset(&mut self, target_byte: usize) -> u32 {
        let clamped = floor_char_boundary(self.source, target_byte);
        if clamped < self.byte_pos {
            self.byte_pos = 0;
            self.utf16_pos = 0;
        }
        if clamped > self.byte_pos {
            let slice = &self.source[self.byte_pos..clamped];
            self.utf16_pos += utf16_len(slice);
            self.byte_pos = clamped;
        }
        self.utf16_pos
    }
}

/// Count UTF-16 code units in `s` (fast path for pure-ASCII slices).
#[inline]
pub fn utf16_len(s: &str) -> u32 {
    if s.is_ascii() {
        s.len() as u32
    } else {
        s.chars().map(|c| c.len_utf16() as u32).sum()
    }
}

/// Largest valid UTF-8 character boundary `<= byte_offset` within `s`.
#[inline]
pub fn floor_char_boundary(s: &str, byte_offset: usize) -> usize {
    let mut idx = byte_offset.min(s.len());
    while idx > 0 && !s.is_char_boundary(idx) {
        idx -= 1;
    }
    idx
}

/// Precomputed line table for converting arbitrary UTF-8 byte offsets into
/// UTF-16 document offsets and 1-based `(line, utf16_column)` pairs.
#[derive(Debug, Clone)]
pub struct LineIndex<'a> {
    source: &'a str,
    /// `(byte_start, utf16_start)` for every line (0-indexed).
    lines: Vec<(usize, u32)>,
}

impl<'a> LineIndex<'a> {
    /// Build a line index over `source` in a single linear scan.
    pub fn new(source: &'a str) -> Self {
        let mut lines = vec![(0, 0)];
        let mut utf16 = 0u32;
        for (byte_idx, ch) in source.char_indices() {
            utf16 += ch.len_utf16() as u32;
            if ch == '\n' {
                lines.push((byte_idx + 1, utf16));
            }
        }
        Self { source, lines }
    }

    /// Convert a UTF-8 byte offset into `(utf16_offset, line_1based, utf16_col_1based)`.
    pub fn position(&self, byte_offset: usize) -> (u32, u32, u32) {
        let clamped = floor_char_boundary(self.source, byte_offset);
        let line_idx = match self.lines.binary_search_by_key(&clamped, |&(b, _)| b) {
            Ok(idx) => idx,
            Err(idx) => idx.saturating_sub(1),
        };
        let (line_byte, line_utf16) = self.lines[line_idx];
        let col_utf16 = utf16_len(&self.source[line_byte..clamped]);
        (line_utf16 + col_utf16, (line_idx + 1) as u32, col_utf16 + 1)
    }

    /// Convert a UTF-8 byte offset into a UTF-16 code unit offset.
    pub fn utf16_offset(&self, byte_offset: usize) -> u32 {
        self.position(byte_offset).0
    }
}
