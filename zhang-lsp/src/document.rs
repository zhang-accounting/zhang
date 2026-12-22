//! A ledger document split into lines and blocks, which every feature reads.

use zhang_syntax::lex::BOM;
use zhang_syntax::{slice_blocks, Block, Dialect, LineIndex, LogicalLine};

/// One ledger document in a dialect. Building it splits the text once; its methods answer the editor's requests.
#[derive(Debug, Clone)]
pub struct Document<'a> {
    pub(crate) source: &'a str,
    pub(crate) dialect: Dialect,
    pub(crate) lines: Vec<LogicalLine<'a>>,
    pub(crate) blocks: Vec<Block>,
    index: LineIndex<'a>,
    /// Where the text starts, after a byte order mark.
    text_start: usize,
}

impl<'a> Document<'a> {
    pub fn new(source: &'a str, dialect: Dialect) -> Self {
        let text_start = if source.starts_with(BOM) { BOM.len_utf8() } else { 0 };
        let (lines, blocks) = slice_blocks(source, text_start, dialect);
        Self {
            source,
            dialect,
            lines,
            blocks,
            index: LineIndex::new(source),
            text_start,
        }
    }

    /// The byte offset of a UTF-16 offset, moved to a character boundary of the text.
    pub(crate) fn byte_at(&self, utf16_offset: u32) -> usize {
        self.index.byte_offset(utf16_offset).max(self.text_start)
    }

    pub(crate) fn utf16_at(&self, byte_offset: usize) -> u32 {
        self.index.utf16_offset(byte_offset)
    }

    /// The lines of `block`.
    pub(crate) fn block_lines(&self, block: &Block) -> &[LogicalLine<'a>] {
        &self.lines[block.line_start..block.line_end]
    }

    /// The index of the line the cursor at `byte` is on; `None` on the empty line after a final line break.
    pub(crate) fn line_index_at(&self, byte: usize) -> Option<usize> {
        let index = self.lines.partition_point(|line| line.end <= byte);
        if index < self.lines.len() {
            return Some(index);
        }
        let last = self.lines.last()?;
        last.eol.is_empty().then_some(index - 1)
    }

    /// The index of the block that holds the line `line_index`.
    pub(crate) fn block_index_of(&self, line_index: usize) -> Option<usize> {
        let index = self.blocks.partition_point(|block| block.line_end <= line_index);
        (index < self.blocks.len()).then_some(index)
    }
}
