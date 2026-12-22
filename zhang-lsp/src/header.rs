//! Reading the line that starts an entry, finished or still being typed.

use zhang_syntax::keywords::{DatedKeyword, UndatedKeyword};
use zhang_syntax::lex::{account_name_raw, date_raw, transaction_flag_raw, unquote_string_raw, Dialect};
use zhang_syntax::string::{quoted_string, quoted_string_raw};

pub(crate) const BLANK: [char; 2] = [' ', '\t'];

/// The start of an entry: which directive it is, and the text after its keyword.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Header<'a> {
    Undated {
        keyword: UndatedKeyword,
        args: &'a str,
    },
    Dated {
        date: &'a str,
        keyword: DatedKeyword,
        args: &'a str,
    },
    /// A date followed by anything but a directive's keyword.
    Transaction {
        date: &'a str,
        rest: &'a str,
    },
}

impl<'a> Header<'a> {
    /// Read `line`; `None` when it starts with neither a valid date nor an undated keyword.
    pub(crate) fn parse(line: &'a str, dialect: Dialect) -> Option<Self> {
        if let Ok((args, word)) = unquote_string_raw(line) {
            if let Some(keyword) = UndatedKeyword::parse(word) {
                return Some(Self::Undated { keyword, args });
            }
        }
        let (after_date, date) = date_raw(dialect, line).ok()?;
        let rest = after_date.trim_start_matches(BLANK);
        if rest.len() == after_date.len() && !rest.is_empty() {
            return None;
        }
        let word_len = rest.find(BLANK).unwrap_or(rest.len());
        Some(match DatedKeyword::parse(&rest[..word_len]) {
            Some(keyword) => Self::Dated {
                date,
                keyword,
                args: &rest[word_len..],
            },
            None => Self::Transaction { date, rest },
        })
    }
}

/// The flag `rest` of a transaction starts with, and the text after it.
pub(crate) fn split_flag(rest: &str) -> (Option<&str>, &str) {
    match transaction_flag_raw(rest) {
        Ok((after, flag)) if after.is_empty() || after.starts_with([' ', '\t', '^']) => (Some(flag), after),
        _ => (None, rest),
    }
}

/// The account a posting line without its indentation starts with, after its flag if it has one, and the text after
/// that account.
pub(crate) fn split_posting(content: &str, dialect: Dialect) -> Option<(&str, &str)> {
    let unflagged = || {
        let mut chars = content.chars();
        let flag = chars.next().filter(|c| dialect.is_posting_flag_char(*c));
        let after_flag = flag.map(|_| chars.as_str()).filter(|it| it.starts_with(BLANK))?;
        account_name_raw(after_flag.trim_start_matches(BLANK)).ok()
    };
    let (rest, account) = account_name_raw(content).ok().or_else(unflagged)?;
    Some((account, rest))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Shape {
    Word,
    /// A string with both its quotes.
    Quoted,
    /// A string without a closing quote, through the end of the text.
    Unterminated,
}

/// A word or a string of a header.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Piece<'a> {
    pub(crate) text: &'a str,
    /// Byte offset in the text that was split.
    pub(crate) start: usize,
    pub(crate) shape: Shape,
}

impl Piece<'_> {
    pub(crate) fn end(&self) -> usize {
        self.start + self.text.len()
    }

    /// The text without quotes and escapes.
    pub(crate) fn unquoted(&self) -> String {
        match self.shape {
            Shape::Word => self.text.to_owned(),
            Shape::Quoted => quoted_string(self.text).map_or_else(|_| self.text.to_owned(), |(_, text)| text),
            Shape::Unterminated => match quoted_string(&format!("{}\"", self.text)) {
                Ok((_, text)) => text,
                Err(_) => self.text.trim_start_matches('"').to_owned(),
            },
        }
    }
}

/// The pieces of the text after a header's keyword or flag, up to a comment.
#[derive(Debug, Clone)]
pub(crate) struct Pieces<'a> {
    pub(crate) items: Vec<Piece<'a>>,
    /// Whether the text ends in a comment.
    pub(crate) in_comment: bool,
}

impl<'a> Pieces<'a> {
    pub(crate) fn split(text: &'a str) -> Self {
        let mut items = Vec::new();
        let mut rest = text.trim_start_matches(BLANK);
        while !rest.is_empty() {
            let start = text.len() - rest.len();
            // a `#` with a word behind it is a tag, and one at the end may become one
            if rest.starts_with(';') || rest.starts_with("//") || rest.strip_prefix('#').is_some_and(|it| it.starts_with(BLANK)) {
                return Self { items, in_comment: true };
            }
            let (piece, shape) = Self::first(rest);
            items.push(Piece { text: piece, start, shape });
            let after = &rest[piece.len()..];
            if shape == Shape::Word && after.starts_with(';') {
                return Self { items, in_comment: true };
            }
            rest = after.trim_start_matches(BLANK);
        }
        Self { items, in_comment: false }
    }

    /// The piece `rest` starts with, which is never empty.
    fn first(rest: &'a str) -> (&'a str, Shape) {
        if rest.starts_with('"') {
            return match quoted_string_raw(rest) {
                Ok((_, raw)) => (raw, Shape::Quoted),
                Err(_) => (rest, Shape::Unterminated),
            };
        }
        // an account may hold a `;`, and one being typed may end with a `:`
        let account_len = account_name_raw(rest).map_or(0, |(_, account)| account.len());
        let len = rest[account_len..].find([' ', '\t', '"', ';']).map_or(rest.len(), |at| account_len + at);
        (&rest[..len], Shape::Word)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(text: &str) -> (Vec<&str>, bool) {
        let pieces = Pieces::split(text);
        (pieces.items.iter().map(|it| it.text).collect(), pieces.in_comment)
    }

    #[test]
    fn a_header_is_split_into_words_and_strings() {
        assert_eq!(texts(r#" "A \"B" "c" #tag ^link"#), (vec![r#""A \"B""#, "\"c\"", "#tag", "^link"], false));
        assert_eq!(texts(" Assets:A;b CNY;note"), (vec!["Assets:A;b", "CNY"], true));
        assert_eq!(texts(" Assets:A;b: x"), (vec!["Assets:A;b:", "x"], false));
        assert_eq!(texts(" \"open"), (vec!["\"open"], false));
        assert_eq!(texts(" \"a\" # note"), (vec!["\"a\""], true));
        assert_eq!(texts(" \"a\" #"), (vec!["\"a\"", "#"], false));
        assert_eq!(texts(" ,;"), (vec![","], true));
        assert_eq!(texts("  "), (vec![], false));
    }

    #[test]
    fn a_header_names_its_directive() {
        let zhang = |line| Header::parse(line, Dialect::Zhang);
        assert!(matches!(
            zhang("option \"a\""),
            Some(Header::Undated {
                keyword: UndatedKeyword::Option,
                args: " \"a\""
            })
        ));
        assert!(matches!(
            zhang("2026-01-01 09:30 budget-add Food"),
            Some(Header::Dated {
                date: "2026-01-01 09:30",
                keyword: DatedKeyword::BudgetAdd,
                args: " Food"
            })
        ));
        assert!(matches!(zhang("2026-01-01 * \"a\""), Some(Header::Transaction { rest: "* \"a\"", .. })));
        assert!(matches!(zhang("2026-01-01"), Some(Header::Transaction { rest: "", .. })));
        assert!(zhang("2026-13-01 open").is_none());
        assert!(zhang("2026-01-01x").is_none());
    }
}
