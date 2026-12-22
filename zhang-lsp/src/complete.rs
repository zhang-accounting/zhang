//! Completion of the text at the cursor, by where the cursor is and the symbols of the ledger.

mod candidates;
mod slot;

use zhang_syntax::keywords::UndatedKeyword;
use zhang_syntax::lex::indentation_width;
use zhang_syntax::BlockKind;

use self::candidates::Candidates;
use self::slot::{CursorLine, Owner};
use crate::context::{CalendarDay, LedgerContext};
use crate::document::Document;
use crate::header::{split_posting, Header, BLANK};
use crate::json::{json_object, ToJson};

/// The completions of a position and the range they replace.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompletionList {
    /// Start of the replaced text, in UTF-16 code units. The text from here to the cursor is what the items match.
    pub from: u32,
    /// End of the replaced text: the end of the word the cursor is in, at or after the cursor.
    pub to: u32,
    /// The items, best first.
    pub items: Vec<CompletionItem>,
    /// Whether more items match than the list holds, so that typing on must ask again.
    pub is_incomplete: bool,
}

/// One completion.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompletionItem {
    /// The text shown, such as an account's name.
    pub label: String,
    pub kind: CompletionKind,
    /// What else to show: an account's alias and commodities, a keyword's meaning.
    pub detail: Option<String>,
    /// The text to write from `from` to `to`, with the quotes and escapes the position needs.
    pub insert_text: String,
}

/// What a completion stands for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CompletionKind {
    Keyword,
    Account,
    Commodity,
    Payee,
    Tag,
    Link,
    MetaKey,
    Option,
    Budget,
}

json_object!(CompletionList {
    from,
    to,
    items,
    is_incomplete
});
json_object!(CompletionItem {
    label,
    kind,
    detail,
    insert_text
});

impl CompletionKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Keyword => "keyword",
            Self::Account => "account",
            Self::Commodity => "commodity",
            Self::Payee => "payee",
            Self::Tag => "tag",
            Self::Link => "link",
            Self::MetaKey => "meta_key",
            Self::Option => "option",
            Self::Budget => "budget",
        }
    }
}

impl ToJson for CompletionKind {
    fn write_json(&self, out: &mut String) {
        self.as_str().write_json(out);
    }
}

impl Document<'_> {
    /// The completions at `offset`; `None` where nothing can be completed, as in a comment, a number or a narration.
    pub fn complete(&self, offset: u32, context: &LedgerContext) -> Option<CompletionList> {
        let cursor = self.byte_at(offset);
        let (slot, cursor) = match self.line_index_at(cursor) {
            Some(index) => {
                let line = self.lines[index];
                // the cursor may be within the line break
                let cursor = cursor.min(line.content_end);
                let column = cursor - line.start;
                let at = CursorLine::new(self.dialect, line.text, column);
                let slot = if line.is_indented() {
                    at.body_slot(self.owner_of(index, column)?)
                } else {
                    at.head_slot()
                };
                (slot?, cursor)
            }
            // the empty line after the last line break
            None => (CursorLine::new(self.dialect, "", 0).head_slot()?, cursor),
        };
        let (from, to) = (self.utf16_at(cursor - slot.before), self.utf16_at(cursor + slot.after));
        let (items, is_incomplete) = Candidates::of(&slot, self.dialect, context).into_items(&slot);
        (!items.is_empty()).then_some(CompletionList {
            from,
            to,
            items,
            is_incomplete,
        })
    }

    /// The entry the indented line `line_index` belongs to, for a cursor `column` bytes into the line.
    fn owner_of(&self, line_index: usize, column: usize) -> Option<Owner> {
        let block_index = self.block_index_of(line_index)?;
        let block = match self.blocks[block_index] {
            block if block.kind == BlockKind::Entry && block.line_start < line_index => block,
            // a blank line under a directive is where its next metadata line goes
            block if block.kind == BlockKind::Blank => *self.blocks.get(block_index.checked_sub(1)?)?,
            _ => return None,
        };
        if block.kind != BlockKind::Entry {
            return None;
        }
        let header = self.lines[block.line_start].text;
        let day = match Header::parse(header, self.dialect) {
            Some(Header::Dated { .. })
            | Some(Header::Undated {
                keyword: UndatedKeyword::Plugin,
                ..
            }) => return Some(Owner::Directive),
            Some(Header::Undated { .. }) => return None,
            Some(Header::Transaction { date, .. }) => CalendarDay::parse(date),
            // the date is being edited
            None if header.starts_with(|c: char| c.is_ascii_digit()) => None,
            None => return None,
        };
        let line = self.lines[line_index];
        let indent = indentation_width(&line.indent()[..column.min(line.indent().len())]);
        let posting = self.lines[block.line_start + 1..line_index]
            .iter()
            .rev()
            .find(|it| split_posting(it.text.trim_start_matches(BLANK), self.dialect).is_some());
        Some(Owner::Transaction {
            day,
            under_posting: posting.is_some_and(|it| indentation_width(it.indent()) < indent),
        })
    }
}
