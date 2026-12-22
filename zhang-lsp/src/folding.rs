//! The ranges of a document an editor can fold.

use zhang_syntax::lex::indentation_width;
use zhang_syntax::{Block, BlockKind, LogicalLine};

use crate::document::Document;
use crate::header::{split_posting, Header, BLANK};
use crate::json::{json_object, ToJson};

/// A range to fold: from the end of its first line, which stays visible, to the end of its last.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FoldingRange {
    /// End of the first line, in UTF-16 code units.
    pub start: u32,
    /// End of the last line, in UTF-16 code units.
    pub end: u32,
    /// 1-based number of the first line.
    pub start_line: u32,
    /// 1-based number of the last line.
    pub end_line: u32,
    pub kind: FoldingKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FoldingKind {
    /// A transaction with its postings.
    Transaction,
    /// A directive or a posting with its metadata.
    Metadata,
    /// Comment lines in a row.
    Comment,
}

json_object!(FoldingRange {
    start,
    end,
    start_line,
    end_line,
    kind
});

impl FoldingKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Transaction => "transaction",
            Self::Metadata => "metadata",
            Self::Comment => "comment",
        }
    }
}

impl ToJson for FoldingKind {
    fn write_json(&self, out: &mut String) {
        self.as_str().write_json(out);
    }
}

impl Document<'_> {
    /// The ranges to fold, by their first line; a posting's metadata is nested in its transaction.
    pub fn folding_ranges(&self) -> Vec<FoldingRange> {
        let mut ranges = Vec::new();
        let same_run = |a: &Block, b: &Block| a.kind == BlockKind::Comment && b.kind == BlockKind::Comment;
        for run in self.blocks.chunk_by(same_run) {
            let (Some(first), Some(last)) = (run.first(), run.last()) else { continue };
            match first.kind {
                BlockKind::Blank => {}
                BlockKind::Comment => ranges.extend(self.fold(&self.lines[first.line_start..last.line_end], FoldingKind::Comment)),
                BlockKind::Entry => self.fold_entry(self.block_lines(first), &mut ranges),
            }
        }
        ranges
    }

    fn fold_entry(&self, lines: &[LogicalLine<'_>], ranges: &mut Vec<FoldingRange>) {
        let Some(header) = lines.first() else { return };
        let kind = match Header::parse(header.text, self.dialect) {
            Some(Header::Dated { .. } | Header::Undated { .. }) => FoldingKind::Metadata,
            Some(Header::Transaction { .. }) | None => FoldingKind::Transaction,
        };
        ranges.extend(self.fold(lines, kind));
        if kind != FoldingKind::Transaction {
            return;
        }
        let mut at = 1;
        while let Some(line) = lines.get(at) {
            let mut end = at + 1;
            if split_posting(line.text.trim_start_matches(BLANK), self.dialect).is_some() {
                // the metadata of a posting is indented deeper than it
                let indent = indentation_width(line.indent());
                let is_metadata = |it: &&LogicalLine<'_>| it.is_blank() || indentation_width(it.indent()) > indent;
                end += lines[end..].iter().take_while(is_metadata).count();
                ranges.extend(self.fold(&lines[at..end], FoldingKind::Metadata));
            }
            at = end;
        }
    }

    /// The range of `lines` without the blank ones at the end, if it is more than one line of the document.
    fn fold(&self, lines: &[LogicalLine<'_>], kind: FoldingKind) -> Option<FoldingRange> {
        let first = lines.first()?;
        let last = lines.iter().rfind(|it| !it.is_blank())?;
        // a string may span lines: the first line of the document ends in it
        let first_len = first.text.find(['\r', '\n']).unwrap_or(first.text.len());
        (first.line_number < last.end_line_number).then(|| FoldingRange {
            start: self.utf16_at(first.start + first_len),
            end: self.utf16_at(last.content_end),
            start_line: first.line_number as u32,
            end_line: last.end_line_number as u32,
            kind,
        })
    }
}
