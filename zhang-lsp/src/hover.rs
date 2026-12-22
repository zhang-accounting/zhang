//! What the symbol at the cursor is, and where it is defined.

use zhang_syntax::lex::account_name_raw;
use zhang_syntax::{tokenize, BlockKind, TokenKind};

use crate::builtin::{self, Builtin};
use crate::context::{AccountSymbol, CommoditySymbol, LedgerContext, Location};
use crate::document::Document;
use crate::json::{json_object, write_object, ToJson};

/// What is known about the symbol at a position.
#[derive(Debug, Clone, PartialEq)]
pub struct Hover {
    /// Start of the symbol, in UTF-16 code units.
    pub start: u32,
    /// End of the symbol, in UTF-16 code units.
    pub end: u32,
    pub content: HoverContent,
}

/// The facts to show, left to the host to lay out and to translate their labels.
#[derive(Debug, Clone, PartialEq)]
pub enum HoverContent {
    /// An account, with its state and balance at the time of the ledger's snapshot.
    Account(AccountSymbol),
    Commodity(CommoditySymbol),
    /// The keyword of a directive.
    Directive(Builtin),
    /// The name of an option the language defines.
    Option(Builtin),
}

json_object!(Hover { start, end, content });

/// The fields of the symbol, but for its definition, behind the `kind` that tells what it is.
impl ToJson for HoverContent {
    fn write_json(&self, out: &mut String) {
        match self {
            Self::Account(it) => write_object(
                out,
                &[
                    ("kind", &"account"),
                    ("name", &it.name),
                    ("status", &it.status),
                    ("open_date", &it.open_date),
                    ("close_date", &it.close_date),
                    ("alias", &it.alias),
                    ("currencies", &it.currencies),
                    ("balances", &it.balances),
                ],
            ),
            Self::Commodity(it) => write_object(
                out,
                &[
                    ("kind", &"commodity"),
                    ("name", &it.name),
                    ("precision", &it.precision),
                    ("latest_price", &it.latest_price),
                ],
            ),
            Self::Directive(it) | Self::Option(it) => {
                let kind = if matches!(self, Self::Option(_)) { "option" } else { "directive" };
                write_object(
                    out,
                    &[("kind", &kind), ("name", &it.name), ("syntax", &it.syntax), ("description", &it.description)],
                );
            }
        }
    }
}

/// Where the symbol at a position is defined.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Definition {
    /// Start of the symbol, in UTF-16 code units.
    pub start: u32,
    /// End of the symbol, in UTF-16 code units.
    pub end: u32,
    /// The file of the definition by its path within the ledger.
    pub file: String,
    /// 1-based line of the definition.
    pub line: u32,
}

json_object!(Definition { start, end, file, line });

/// A symbol of the document, by the text it is written as.
#[derive(Debug, Clone, Copy)]
enum Symbol<'a> {
    Account(&'a str),
    Commodity(&'a str),
    Directive(Builtin),
    Option(Builtin),
}

impl Document<'_> {
    /// What is known about the account, commodity, directive keyword or option at `offset`.
    pub fn hover(&self, offset: u32, context: &LedgerContext) -> Option<Hover> {
        let (symbol, start, end) = self.symbol_at(offset)?;
        let content = match symbol {
            Symbol::Account(name) => HoverContent::Account(context.account(name)?.clone()),
            Symbol::Commodity(name) => HoverContent::Commodity(context.commodity(name)?.clone()),
            Symbol::Directive(keyword) => HoverContent::Directive(keyword),
            Symbol::Option(option) => HoverContent::Option(option),
        };
        Some(Hover { start, end, content })
    }

    /// Where the account at `offset` is opened, or the commodity at `offset` defined.
    pub fn definition(&self, offset: u32, context: &LedgerContext) -> Option<Definition> {
        let (symbol, start, end) = self.symbol_at(offset)?;
        let location = match symbol {
            Symbol::Account(name) => context.account(name)?.definition.as_ref(),
            Symbol::Commodity(name) => context.commodity(name)?.definition.as_ref(),
            Symbol::Directive(_) | Symbol::Option(_) => None,
        };
        let Location { file, line } = location?.clone();
        Some(Definition { start, end, file, line })
    }

    /// The symbol at `offset` with its range in UTF-16 code units; between two symbols, the one behind.
    fn symbol_at(&self, offset: u32) -> Option<(Symbol<'_>, u32, u32)> {
        let cursor = self.byte_at(offset);
        let block = self.blocks[self.block_index_of(self.line_index_at(cursor)?)?];
        if block.kind != BlockKind::Entry {
            return None;
        }
        // a block reads the same alone as in its document
        let text = &self.source[block.start..block.end];
        let tokens = tokenize(text, self.dialect);
        let block_start = self.utf16_at(block.start);
        let at = self.utf16_at(cursor) - block_start;
        let index = tokens.iter().rposition(|it| it.start <= at && at <= it.end)?;
        let token = tokens[index];
        let byte_of = |utf16: u32| self.byte_at(block_start + utf16) - block.start;
        let token_text = &text[byte_of(token.start)..byte_of(token.end)];
        let found = |symbol| Some((symbol, block_start + token.start, block_start + token.end));
        match token.kind {
            TokenKind::AccountRoot | TokenKind::AccountSegment | TokenKind::Punctuation => {
                let root = tokens[..=index].iter().rfind(|it| it.kind == TokenKind::AccountRoot)?;
                let (_, account) = account_name_raw(&text[byte_of(root.start)..]).ok()?;
                let end = self.utf16_at(block.start + byte_of(root.start) + account.len());
                (block_start + token.end <= end).then_some((Symbol::Account(account), block_start + root.start, end))
            }
            TokenKind::Commodity => found(Symbol::Commodity(token_text.trim_matches('"'))),
            TokenKind::Directive => {
                // the keyword of the entry comes first; those behind it are the `with pad` of a balance
                let is_first = tokens[..index].iter().all(|it| it.kind != TokenKind::Directive);
                let keyword = if is_first { builtin::keyword(token_text)? } else { builtin::WITH_PAD };
                found(Symbol::Directive(keyword))
            }
            TokenKind::Flag if token_text == builtin::TRANSACTION.name => found(Symbol::Directive(builtin::TRANSACTION)),
            TokenKind::String if index == 1 && text.starts_with("option") => found(Symbol::Option(builtin::option(token_text.trim_matches('"'))?)),
            _ => None,
        }
    }
}
