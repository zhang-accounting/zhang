//! Where the cursor is: which kind of symbol the grammar expects there, and the text a completion replaces.

use std::borrow::Cow;

use zhang_syntax::keywords::{DatedKeyword, UndatedKeyword};
use zhang_syntax::lex::{date_only_raw, is_account_component_char, number_raw, Dialect, ACCOUNT_ROOTS};
use zhang_syntax::string::{quote_as, quoted_string_raw, QuoteStyle};

use crate::context::CalendarDay;
use crate::header::{split_flag, split_posting, Header, Piece, Pieces, Shape, BLANK};

/// The kind of symbol expected at the cursor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Expected {
    DatedKeyword,
    UndatedKeyword,
    /// An account, for a directive of the day.
    Account(Option<CalendarDay>),
    /// The start of a line in a transaction: the account of a posting, or a metadata key.
    PostingOrMeta {
        day: Option<CalendarDay>,
        meta_first: bool,
    },
    MetaKey,
    Commodity,
    Payee,
    Tag,
    Link,
    Budget,
    Option,
}

impl Expected {
    /// Whether `c` continues a word of this kind.
    ///
    /// The grammar reads `#trip;note` and `#trip#food` as one tag each, but a mark written against the word is more
    /// likely meant to start a comment or the next tag: a completion that replaced it would lose the text behind it.
    fn continues(self, c: char) -> bool {
        match self {
            Self::DatedKeyword | Self::UndatedKeyword => is_keyword_char(c),
            Self::Account(_) => is_account_component_char(c) || c == ':',
            Self::Commodity => is_commodity_char(c),
            Self::Tag | Self::Link => is_account_component_char(c) && !matches!(c, ';' | '#' | '^'),
            Self::PostingOrMeta { .. } | Self::MetaKey | Self::Payee | Self::Budget | Self::Option => is_account_component_char(c) && c != ';',
        }
    }
}

/// How a completion is written where the cursor is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Quoting {
    Bare,
    /// As a string, with its quotes.
    Quoted,
    /// Behind the opening quote of a string, which `closed` tells to have a closing one too.
    Inside {
        closed: bool,
    },
}

/// The text at the cursor a completion replaces, and what it can be replaced with.
#[derive(Debug, Clone)]
pub(super) struct Slot<'a> {
    pub(super) expected: Expected,
    /// The text in front of the cursor the completions match, without quotes, escapes and the `#` or `^` of a tag or link.
    pub(super) typed: Cow<'a, str>,
    /// How many bytes in front of the cursor are replaced.
    pub(super) before: usize,
    /// How many bytes behind the cursor are replaced.
    pub(super) after: usize,
    /// Whether a `:` follows the replaced text, as behind a metadata key.
    pub(super) colon_follows: bool,
    quoting: Quoting,
    style: QuoteStyle,
}

impl Slot<'_> {
    /// `text` as it is written here.
    pub(super) fn write(&self, text: &str) -> String {
        let closed = match self.quoting {
            Quoting::Bare => return text.to_owned(),
            Quoting::Quoted => return self.quote(text),
            Quoting::Inside { closed } => closed,
        };
        let quoted = self.quote(text);
        quoted[1..quoted.len() - usize::from(closed)].to_owned()
    }

    /// `text` as a string of the document's dialect, with its quotes.
    pub(super) fn quote(&self, text: &str) -> String {
        quote_as(text, self.style)
    }
}

/// The entry an indented line belongs to.
#[derive(Debug, Clone, Copy)]
pub(super) enum Owner {
    Transaction {
        day: Option<CalendarDay>,
        /// Whether the line is indented deeper than the posting above it, as the metadata of that posting is.
        under_posting: bool,
    },
    /// A directive that only takes metadata.
    Directive,
}

/// A line split at the cursor.
#[derive(Debug, Clone, Copy)]
pub(super) struct CursorLine<'a> {
    dialect: Dialect,
    line: &'a str,
    before: &'a str,
    after: &'a str,
}

impl<'a> CursorLine<'a> {
    /// `line` with the cursor at the byte offset `cursor`, which is a character boundary in it.
    pub(super) fn new(dialect: Dialect, line: &'a str, cursor: usize) -> Self {
        let (before, after) = line.split_at(cursor);
        // a string may span lines: what is replaced ends with the cursor's own line
        let after = after.split(['\r', '\n']).next().unwrap_or_default();
        Self {
            dialect,
            line: &line[..cursor + after.len()],
            before,
            after,
        }
    }

    /// The slot on a line that is not indented.
    pub(super) fn head_slot(&self) -> Option<Slot<'a>> {
        if self.before.is_empty() && !self.after.trim_start_matches(BLANK).is_empty() {
            return None;
        }
        if self.before.chars().all(is_keyword_char) {
            return Some(self.word(Expected::UndatedKeyword, self.before));
        }
        match Header::parse(self.before, self.dialect)? {
            Header::Undated { keyword, args } => self.undated_slot(keyword, args),
            Header::Dated { date, keyword, args } => self.dated_slot(CalendarDay::parse(date), keyword, args),
            Header::Transaction { rest, .. } => self.transaction_slot(rest),
        }
    }

    /// The slot on an indented line of `owner`.
    pub(super) fn body_slot(&self, owner: Owner) -> Option<Slot<'a>> {
        let content = self.before.trim_start_matches(BLANK);
        if content.len() == self.before.len() {
            return None;
        }
        let Owner::Transaction { day, under_posting } = owner else {
            return self.meta_slot(content, Expected::MetaKey);
        };
        if let Some((_, tail)) = split_posting(content, self.dialect) {
            if tail.starts_with(BLANK) {
                return self.amount_commodity_slot(tail);
            }
        }
        let is_comment = self.dialect.comment_prefix(content).is_ok();
        if let Some(account) = self.after_posting_flag(content) {
            // `# ` and `* ` start a comment in beancount until an account follows
            let is_account = !account.contains([' ', '\t', '"']) && (!is_comment || starts_account(account));
            return is_account.then(|| self.word(Expected::Account(day), account));
        }
        if is_comment {
            return None;
        }
        let word_after = self.after.find([' ', '\t', '"']).unwrap_or(self.after.len());
        let word = &self.line[self.before.len() - content.len()..self.before.len() + word_after];
        // `Assets:B` is an account and `note:b` a metadata key; a root may be typed short or in lower case (`as:b`)
        let is_root = |it: &str| {
            !it.is_empty()
                && ACCOUNT_ROOTS
                    .iter()
                    .any(|root| root.get(..it.len()).is_some_and(|start| start.eq_ignore_ascii_case(it)))
        };
        let is_account = word.split_once(':').is_some_and(|(root, _)| is_root(root));
        if is_account && !content.contains([' ', '\t', '"']) {
            return Some(self.word(Expected::Account(day), content));
        }
        let meta_first = under_posting;
        self.meta_slot(content, Expected::PostingOrMeta { day, meta_first })
    }

    /// The slot on a metadata line, whose key is `expected`.
    fn meta_slot(&self, content: &'a str, expected: Expected) -> Option<Slot<'a>> {
        if let Some((key, value)) = content.split_once(':') {
            let (done, typing) = pieces_at_cursor(value)?;
            return (key.trim_end_matches(BLANK) == "budget" && done.is_empty())
                .then(|| self.name_slot(Expected::Budget, typing))
                .flatten();
        }
        (!content.contains([' ', '\t', '"'])).then(|| self.word(expected, content))
    }

    /// The text of a posting line behind its flag and the space after it, if it has one.
    fn after_posting_flag(&self, content: &'a str) -> Option<&'a str> {
        let mut chars = content.chars();
        let flag = chars.next()?;
        let rest = chars.as_str();
        (self.dialect.is_posting_flag_char(flag) && rest.starts_with(BLANK)).then(|| rest.trim_start_matches(BLANK))
    }

    fn undated_slot(&self, keyword: UndatedKeyword, args: &'a str) -> Option<Slot<'a>> {
        let (done, typing) = pieces_at_cursor(args)?;
        if !done.is_empty() || !args.starts_with(BLANK) {
            return None;
        }
        match keyword {
            UndatedKeyword::Option => Some(self.string_slot(Expected::Option, typing)),
            UndatedKeyword::PushTag | UndatedKeyword::PopTag => match typing {
                Some(piece) => self.marked_slot(piece).filter(|slot| slot.expected == Expected::Tag),
                None => Some(self.word(Expected::Tag, "")),
            },
            UndatedKeyword::PushMeta | UndatedKeyword::PopMeta => self.meta_slot(typing.map_or("", |it| it.text), Expected::MetaKey),
            UndatedKeyword::Include | UndatedKeyword::Plugin => None,
        }
    }

    /// The slot behind a date that no directive's keyword follows, in the text `rest` after it.
    fn transaction_slot(&self, rest: &'a str) -> Option<Slot<'a>> {
        if rest.chars().all(is_keyword_char) {
            // directly behind the date it is still being typed
            return self.before.ends_with(is_blank_or_keyword_char).then(|| self.word(Expected::DatedKeyword, rest));
        }
        let (flag, args) = split_flag(rest);
        if flag.is_some() && args.is_empty() {
            return None;
        }
        let (done, typing) = pieces_at_cursor(args)?;
        let marked = typing.filter(|it| it.text.starts_with(['#', '^']));
        if let Some(piece) = marked {
            let has_header = flag.is_some() || done.first().is_some_and(|it| it.shape == Shape::Quoted);
            return has_header.then(|| self.marked_slot(piece)).flatten();
        }
        // the first string is the payee; without a flag it must have its quote already
        let is_payee = done.is_empty() && (flag.is_some() || typing.is_some_and(|it| it.shape == Shape::Unterminated));
        is_payee.then(|| self.string_slot(Expected::Payee, typing))
    }

    fn dated_slot(&self, day: Option<CalendarDay>, keyword: DatedKeyword, args: &'a str) -> Option<Slot<'a>> {
        if args.is_empty() {
            let typed = &self.before[self.before.len() - keyword.as_str().len()..];
            return Some(self.word(Expected::DatedKeyword, typed));
        }
        let (done, typing) = pieces_at_cursor(args)?;
        // the text after the first `count` arguments
        let tail = |count: usize| done.get(count - 1).map(|it| &args[it.end()..]);
        match (keyword, done.len()) {
            (DatedKeyword::Open | DatedKeyword::Close | DatedKeyword::Note | DatedKeyword::Document | DatedKeyword::Balance, 0)
            | (DatedKeyword::Pad, 0 | 1) => self.word_slot(Expected::Account(day), typing),
            (DatedKeyword::Open, _) => self.listed_commodity_slot(tail(1)?),
            (DatedKeyword::Note | DatedKeyword::Document, 2..) => self.marked_slot(typing?),
            (DatedKeyword::Balance, count) => match done.get(count.saturating_sub(2)..) {
                Some([with, pad]) if self.dialect == Dialect::Zhang && with.text == "with" && pad.text == "pad" => {
                    self.word_slot(Expected::Account(day), typing)
                }
                _ => self.amount_commodity_slot(tail(1)?),
            },
            (DatedKeyword::Price | DatedKeyword::Commodity, 0) => self.word_slot(Expected::Commodity, typing),
            (DatedKeyword::Price, _) => self.amount_commodity_slot(tail(1)?),
            (DatedKeyword::Budget, 1) => self.name_slot(Expected::Commodity, typing),
            (DatedKeyword::BudgetAdd | DatedKeyword::BudgetClose, 0) | (DatedKeyword::BudgetTransfer, 0 | 1) => self.name_slot(Expected::Budget, typing),
            (DatedKeyword::BudgetAdd, _) => self.amount_commodity_slot(tail(1)?),
            (DatedKeyword::BudgetTransfer, _) => self.amount_commodity_slot(tail(2)?),
            (DatedKeyword::Custom, 1..) => self.custom_slot(day, &done[0].unquoted(), tail(1)?, typing),
            _ => None,
        }
    }

    /// The slot in the values `args` of a `custom` directive of the type `kind`: beancount writes budgets with it, and
    /// any other may hold accounts.
    fn custom_slot(&self, day: Option<CalendarDay>, kind: &str, args: &'a str, typing: Option<Piece<'a>>) -> Option<Slot<'a>> {
        let budget = DatedKeyword::parse(kind).filter(|it| it.is_budget() && self.dialect == Dialect::Beancount);
        match budget {
            Some(keyword) => self.dated_slot(day, keyword, args),
            None => typing
                .filter(|it| it.shape == Shape::Word && starts_account(it.text))
                .map(|it| self.word(Expected::Account(day), it.text)),
        }
    }

    /// The slot of the commodity behind a number at the end of `tail`, the text of a posting or directive after its
    /// account or name.
    fn amount_commodity_slot(&self, tail: &'a str) -> Option<Slot<'a>> {
        if ends_in_string_or_comment(tail, self.dialect) {
            return None;
        }
        let (lead, commodity) = split_commodity(tail);
        let number = lead.trim_end_matches(BLANK);
        if commodity.is_empty() && number.len() == lead.len() {
            // the number is still being typed
            return None;
        }
        let last = number.rsplit([' ', '\t', ',', '{', '@', '~']).next()?;
        // the date and time of a cost are no numbers
        let is_number = ends_in_number(last) && date_only_raw(last).is_err() && !last.contains(':');
        is_number.then(|| self.word(Expected::Commodity, commodity))
    }

    /// The slot in the comma-separated commodities `tail` of an `open`.
    fn listed_commodity_slot(&self, tail: &'a str) -> Option<Slot<'a>> {
        let (lead, commodity) = split_commodity(tail);
        let lead = lead.trim_end_matches(BLANK);
        (lead.is_empty() || lead.ends_with(',')).then(|| self.word(Expected::Commodity, commodity))
    }

    /// The slot of the tag or link `piece`, by its `#` or `^`.
    fn marked_slot(&self, piece: Piece<'a>) -> Option<Slot<'a>> {
        let (expected, typed) = match (piece.text.strip_prefix('#'), piece.text.strip_prefix('^')) {
            (Some(tag), _) => (Expected::Tag, tag),
            (_, Some(link)) => (Expected::Link, link),
            _ => return None,
        };
        Some(Slot {
            before: piece.text.len(),
            ..self.word(expected, typed)
        })
    }

    /// The slot of a word that takes no quotes.
    fn word_slot(&self, expected: Expected, typing: Option<Piece<'a>>) -> Option<Slot<'a>> {
        let typed = typing.map_or(Some(""), |it| (it.shape == Shape::Word).then_some(it.text))?;
        typed.chars().all(|c| expected.continues(c)).then(|| self.word(expected, typed))
    }

    /// The slot of the name of a budget or its commodity: a word in zhang, a string in beancount.
    fn name_slot(&self, expected: Expected, typing: Option<Piece<'a>>) -> Option<Slot<'a>> {
        match self.dialect {
            Dialect::Zhang => self.word_slot(expected, typing),
            Dialect::Beancount => Some(self.string_slot(expected, typing)),
        }
    }

    /// The slot of a string: a completion is written with its quotes, or within those the string already has.
    fn string_slot(&self, expected: Expected, typing: Option<Piece<'a>>) -> Slot<'a> {
        let Some(piece) = typing.filter(|it| it.shape == Shape::Unterminated) else {
            return Slot {
                quoting: Quoting::Quoted,
                ..self.word(expected, typing.map_or("", |it| it.text))
            };
        };
        let string = &self.line[self.before.len() - piece.text.len()..];
        // a quote directly in front of other text opens the next string rather than closing this one
        let closing = quoted_string_raw(string)
            .ok()
            .filter(|(rest, _)| rest.is_empty() || rest.starts_with([' ', '\t', '#', '^', ';']))
            .and_then(|(_, raw)| raw.len().checked_sub(piece.text.len() + 1));
        Slot {
            typed: piece.unquoted().into(),
            before: piece.text.len() - 1,
            after: closing.unwrap_or(0),
            quoting: Quoting::Inside { closed: closing.is_some() },
            ..self.word(expected, "")
        }
    }

    /// The slot of the word the cursor is in, of which `typed` is in front of the cursor.
    fn word(&self, expected: Expected, typed: &'a str) -> Slot<'a> {
        let after = self.after.find(|c| !expected.continues(c)).unwrap_or(self.after.len());
        Slot {
            expected,
            typed: typed.into(),
            before: typed.len(),
            after,
            colon_follows: self.after[after..].trim_start_matches(BLANK).starts_with(':'),
            quoting: Quoting::Bare,
            style: match self.dialect {
                Dialect::Zhang => QuoteStyle::Zhang,
                Dialect::Beancount => QuoteStyle::Beancount,
            },
        }
    }
}

/// The finished pieces of `args`, which ends at the cursor, and the one being typed, if the cursor touches one. `None`
/// in a comment and directly behind a finished string, where nothing can be written.
fn pieces_at_cursor(args: &str) -> Option<(Vec<Piece<'_>>, Option<Piece<'_>>)> {
    let Pieces { mut items, in_comment } = Pieces::split(args);
    if in_comment {
        return None;
    }
    let typing = items.pop_if(|it| it.end() == args.len());
    typing.is_none_or(|it| it.shape != Shape::Quoted).then_some((items, typing))
}

fn is_keyword_char(c: char) -> bool {
    c.is_ascii_lowercase() || c == '-'
}

fn is_blank_or_keyword_char(c: char) -> bool {
    BLANK.contains(&c) || is_keyword_char(c)
}

fn is_commodity_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '\'')
}

/// Whether `word` is the beginning of an account name.
fn starts_account(word: &str) -> bool {
    match word.split_once(':') {
        Some((root, _)) => ACCOUNT_ROOTS.contains(&root),
        None => !word.is_empty() && ACCOUNT_ROOTS.iter().any(|root| root.starts_with(word)),
    }
}

/// `text` split in front of the commodity it ends with, which may be empty: `10 CN` into `10 ` and `CN`.
fn split_commodity(text: &str) -> (&str, &str) {
    let run = text.trim_end_matches(is_commodity_char).len();
    let start = text[run..].find(|c: char| c.is_ascii_alphabetic()).map_or(text.len(), |at| run + at);
    text.split_at(start)
}

/// Whether `text` ends in a number or an expression, rather than in a commodity with digits at its end such as `SP500`.
fn ends_in_number(text: &str) -> bool {
    let (digits, name) = split_commodity(text);
    if name.is_empty() {
        return text.ends_with(|c: char| c.is_ascii_digit() || matches!(c, '.' | ')'));
    }
    // the `e5` of `1e5` is its exponent
    let number = digits.trim_end_matches(|c: char| c.is_ascii_digit() || c == '.').len();
    number_raw(&text[number..]).is_ok_and(|(rest, _)| rest.is_empty())
}

/// Whether `text`, the end of a posting or of a directive with an amount, ends within a string or a comment.
fn ends_in_string_or_comment(text: &str, dialect: Dialect) -> bool {
    let bytes = text.as_bytes();
    let mut cost_depth = 0usize;
    let mut at = 0usize;
    while let Some(&byte) = bytes.get(at) {
        match byte {
            b'"' => match quoted_string_raw(&text[at..]) {
                Ok((_, raw)) => {
                    at += raw.len();
                    continue;
                }
                Err(_) => return true,
            },
            b'{' => cost_depth += 1,
            b'}' => cost_depth = cost_depth.saturating_sub(1),
            b';' => return true,
            b'/' if bytes.get(at + 1) == Some(&b'/') => return true,
            // within a cost, `#` and `*` are its own syntax
            b'#' if cost_depth == 0 => return true,
            b'*' if cost_depth == 0 && dialect == Dialect::Beancount && !is_multiplication(&text[..at], &text[at + 1..]) => return true,
            _ => {}
        }
        at += 1;
    }
    false
}

/// Whether a `*` between `before` and `after` multiplies: beancount starts a comment with any other.
fn is_multiplication(before: &str, after: &str) -> bool {
    let after = after.trim_start_matches(BLANK);
    before.trim_end_matches(BLANK).ends_with(|c: char| c.is_ascii_digit() || matches!(c, '.' | ')'))
        && (after.is_empty() || after.starts_with(|c: char| c.is_ascii_digit() || matches!(c, '-' | '(')))
}
