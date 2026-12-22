//! The outline of a document: its transactions and directives.

use zhang_syntax::keywords::{DatedKeyword, UndatedKeyword};
use zhang_syntax::{Block, BlockKind};

use crate::document::Document;
use crate::header::{split_flag, Header, Piece, Pieces, Shape};
use crate::json::{json_object, ToJson};

/// An entry of the document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocumentSymbol {
    pub kind: SymbolKind,
    /// What tells the entry apart: the payee of a transaction, or its narration without one; the first argument of a
    /// directive, such as its account. Falls back to the date or the keyword, so it is never empty.
    pub name: String,
    /// The narration of a transaction with a payee, or the other arguments of a directive.
    pub detail: Option<String>,
    /// The date, with its time if it has one, as written; `None` for a directive without one.
    pub date: Option<String>,
    /// Start of the entry, in UTF-16 code units.
    pub start: u32,
    /// End of the entry with its postings and metadata, in UTF-16 code units.
    pub end: u32,
    /// End of the entry's first line, in UTF-16 code units.
    pub header_end: u32,
    /// 1-based number of the first line.
    pub start_line: u32,
    /// 1-based number of the last line.
    pub end_line: u32,
}

/// What an entry is, written as `transaction` or the keyword of the directive.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SymbolKind {
    Transaction,
    Dated(DatedKeyword),
    Undated(UndatedKeyword),
}

impl SymbolKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Transaction => "transaction",
            Self::Dated(keyword) => keyword.as_str(),
            Self::Undated(keyword) => keyword.as_str(),
        }
    }
}

impl ToJson for SymbolKind {
    fn write_json(&self, out: &mut String) {
        self.as_str().write_json(out);
    }
}

json_object!(DocumentSymbol {
    kind,
    name,
    detail,
    date,
    start,
    end,
    header_end,
    start_line,
    end_line
});

impl Header<'_> {
    fn symbol_kind(&self) -> SymbolKind {
        match self {
            Self::Transaction { .. } => SymbolKind::Transaction,
            Self::Dated { keyword, .. } => SymbolKind::Dated(*keyword),
            Self::Undated { keyword, .. } => SymbolKind::Undated(*keyword),
        }
    }

    fn date(&self) -> Option<&str> {
        match self {
            Self::Transaction { date, .. } | Self::Dated { date, .. } => Some(date),
            Self::Undated { .. } => None,
        }
    }

    /// The name and the detail of the entry's [`DocumentSymbol`], without empty ones.
    fn title(&self) -> (Option<String>, Option<String>) {
        let texts = match self {
            Self::Transaction { rest, .. } => {
                let (_, strings) = split_flag(rest);
                let strings = Pieces::split(strings).items.into_iter().take_while(|it| it.shape != Shape::Word);
                strings.take(2).map(|it| it.unquoted()).collect::<Vec<_>>()
            }
            Self::Dated { args, .. } | Self::Undated { args, .. } => match Pieces::split(args).items.as_slice() {
                [name, value] => vec![name.unquoted(), value.unquoted()],
                [name, first, .., last] => vec![name.unquoted(), args[first.start..last.end()].to_owned()],
                pieces => pieces.iter().map(Piece::unquoted).collect(),
            },
        };
        // on one line, as a string may span several
        let one_line = |text: String| text.split_whitespace().collect::<Vec<_>>().join(" ");
        let mut texts = texts.into_iter().map(one_line).filter(|it| !it.is_empty());
        (texts.next(), texts.next())
    }
}

impl Document<'_> {
    /// The entries in document order. One whose first line has neither a date nor a keyword is left out; one with any
    /// other syntax error is kept.
    pub fn document_symbols(&self) -> Vec<DocumentSymbol> {
        let entries = self.blocks.iter().filter(|it| it.kind == BlockKind::Entry);
        entries.filter_map(|it| self.symbol_of(it)).collect()
    }

    fn symbol_of(&self, block: &Block) -> Option<DocumentSymbol> {
        let lines = self.block_lines(block);
        let first = lines.first()?;
        let last = lines.iter().rfind(|it| !it.is_blank())?;
        let header = Header::parse(first.text, self.dialect)?;
        let kind = header.symbol_kind();
        let (name, detail) = header.title();
        Some(DocumentSymbol {
            kind,
            name: name.unwrap_or_else(|| header.date().unwrap_or(kind.as_str()).to_owned()),
            detail,
            date: header.date().map(str::to_owned),
            start: self.utf16_at(first.start),
            end: self.utf16_at(last.content_end),
            header_end: self.utf16_at(first.content_end),
            start_line: first.line_number as u32,
            end_line: last.end_line_number as u32,
        })
    }
}
