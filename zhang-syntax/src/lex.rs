//! Shared `nom` 7 lexical combinators and low-level rules for zhang and
//! beancount text formats.
//!
//! `zhang-core` and `extensions/beancount` reuse these primitives directly so
//! the editor tokenizer, formatter, diagnostics, and backend ledger parser
//! share a single lexical source of truth.

use nom::branch::alt;
use nom::bytes::complete::{tag, take_while, take_while1, take_while_m_n};
use nom::character::complete::{char, line_ending, one_of, satisfy, space0};
use nom::combinator::{opt, recognize, value, verify};
use nom::multi::many1_count;
use nom::sequence::{delimited, pair, preceded, tuple};
use nom::IResult;

/// UTF-8 byte order mark (`U+FEFF`), stripped at the start of ledger files.
pub const BOM: char = '\u{feff}';

/// Ledger text dialect supported by `zhang-syntax`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum Dialect {
    /// Zhang's native ledger format (`.zhang`).
    #[default]
    Zhang,
    /// Beancount ledger format (`.bean` / `.beancount`).
    Beancount,
}

impl Dialect {
    /// Parse a dialect name (`"zhang"` or `"beancount"` / `"bean"`), case-insensitively.
    pub fn parse(name: &str) -> Option<Self> {
        match name.trim().to_ascii_lowercase().as_str() {
            "zhang" => Some(Self::Zhang),
            "beancount" | "bean" => Some(Self::Beancount),
            _ => None,
        }
    }

    /// Whether `c` is a valid posting flag character in this dialect.
    pub fn is_posting_flag_char(self, c: char) -> bool {
        match self {
            Self::Zhang => is_posting_flag_char(c),
            Self::Beancount => is_flag_char(c),
        }
    }

    /// Parse a comment prefix (`;`, `#`, `//`, and in beancount also `*`).
    pub fn comment_prefix(self, i: &str) -> IResult<&str, &str> {
        match self {
            Self::Zhang => zhang_comment_prefix(i),
            Self::Beancount => beancount_comment_prefix(i),
        }
    }
}

/// Byte offset of `sub` (which must be a sub-slice of `original`) within `original`.
pub fn offset(original: &str, sub: &str) -> usize {
    sub.as_ptr() as usize - original.as_ptr() as usize
}

/// The 1-based line and character column of byte `offset` in `text`.
///
/// `from` is a known `(line, byte_offset)` at or before `offset` so callers
/// scanning forward count each line once; pass `(1, 0)` from the start.
pub fn line_column(text: &str, from: (usize, usize), offset: usize) -> (usize, usize) {
    let line = from.0 + text[from.1..offset].bytes().filter(|byte| *byte == b'\n').count();
    let line_start = text[..offset].rfind('\n').map_or(0, |index| index + 1);
    (line, text[line_start..offset].chars().count() + 1)
}

/// The width in columns of leading horizontal whitespace `indent`; a tab
/// advances to the next multiple of four columns.
pub fn indentation_width(indent: &str) -> usize {
    indent.chars().fold(0, |width, c| if c == '\t' { (width / 4 + 1) * 4 } else { width + 1 })
}

/// Whether `c` is an ASCII decimal digit.
pub fn is_digit(c: char) -> bool {
    c.is_ascii_digit()
}

/// A whitespace-only line together with its terminating line ending.
pub fn blank_line(i: &str) -> IResult<&str, ()> {
    value((), pair(space0, line_ending))(i)
}

/// Comment prefix in a zhang file: `//`, `;`, or `#`.
///
/// `*` is never a comment prefix in zhang (it is only a flag).
pub fn zhang_comment_prefix(i: &str) -> IResult<&str, &str> {
    alt((tag("//"), tag(";"), tag("#")))(i)
}

/// Comment prefix in a beancount file: `//`, `;`, `*`, or `#`.
pub fn beancount_comment_prefix(i: &str) -> IResult<&str, &str> {
    alt((tag("//"), tag(";"), tag("*"), tag("#")))(i)
}

/// `unquote_string`: a bare word terminated by whitespace, quote, colon, paren, or comma.
pub fn unquote_string_raw(i: &str) -> IResult<&str, &str> {
    take_while1(|c: char| !matches!(c, '"' | ':' | '(' | ')' | ',' | ' ' | '\t' | '\n' | '\r'))(i)
}

/// Whether `c` may appear in an account name component (same rule as `Account::from_str`).
pub fn is_account_component_char(c: char) -> bool {
    !matches!(c, '"' | ':' | '(' | ')' | ',' | ' ' | '\t' | '\n' | '\r')
}

/// `account_type = "Assets" | "Liabilities" | "Equity" | "Income" | "Expenses"`.
pub fn account_type(i: &str) -> IResult<&str, &str> {
    alt((tag("Assets"), tag("Liabilities"), tag("Equity"), tag("Income"), tag("Expenses")))(i)
}

/// `account_name = account_type (":" account_component)+`, returning the full raw slice.
pub fn account_name_raw(i: &str) -> IResult<&str, &str> {
    recognize(pair(account_type, many1_count(preceded(char(':'), take_while1(is_account_component_char)))))(i)
}

/// `commodity_name = ASCII_ALPHA (ASCII_ALPHANUMERIC | "." | "_" | "-" | "'")*`.
pub fn commodity_name_raw(i: &str) -> IResult<&str, &str> {
    recognize(pair(
        satisfy(|c: char| c.is_ascii_alphabetic()),
        take_while(|c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '\'')),
    ))(i)
}

/// Whether `c` is a standalone flag character: `*`, `!`, `#`, `&`, `?`, `%`, or ASCII uppercase.
pub fn is_flag_char(c: char) -> bool {
    matches!(c, '*' | '!' | '#' | '&' | '?' | '%') || c.is_ascii_uppercase()
}

/// Whether `c` is a zhang posting flag character (any flag char except `#`, which starts a comment).
pub fn is_posting_flag_char(c: char) -> bool {
    is_flag_char(c) && c != '#'
}

/// `flag = "txn" | flag_char`.
pub fn transaction_flag_raw(i: &str) -> IResult<&str, &str> {
    alt((tag("txn"), recognize(satisfy(is_flag_char))))(i)
}

/// An unquoted metadata key: a bare word that does not start with a comment prefix or `*`.
pub fn meta_key(i: &str) -> IResult<&str, &str> {
    verify(unquote_string_raw, |key: &str| zhang_comment_prefix(key).is_err() && !key.starts_with('*'))(i)
}

/// Comma surrounded by optional horizontal whitespace.
pub fn comma_separator(i: &str) -> IResult<&str, ()> {
    value((), tuple((space0, char(','), space0)))(i)
}

/// Beancount booking method string on `open` directives.
pub fn booking_method_raw(i: &str) -> IResult<&str, &str> {
    delimited(
        char('"'),
        alt((tag("STRICT"), tag("FIFO"), tag("LIFO"), tag("AVERAGE_ONLY"), tag("AVERAGE"), tag("NONE"))),
        char('"'),
    )(i)
}

/// Raw `YYYY-MM-DD` date token (1–2 digits for month and day, matching `NaiveDate::parse_from_str`).
pub fn date_only_raw(i: &str) -> IResult<&str, &str> {
    recognize(tuple((
        take_while_m_n(4, 4, is_digit),
        char('-'),
        take_while_m_n(1, 2, is_digit),
        char('-'),
        take_while_m_n(1, 2, is_digit),
    )))(i)
}

/// Raw `YYYY-MM-DD HH:MM` timestamp token (zhang only).
pub fn date_hour_raw(i: &str) -> IResult<&str, &str> {
    recognize(tuple((
        date_only_raw,
        char(' '),
        take_while_m_n(1, 2, is_digit),
        char(':'),
        take_while_m_n(1, 2, is_digit),
    )))(i)
}

/// Raw `YYYY-MM-DD HH:MM:SS` timestamp token (zhang only).
pub fn datetime_raw(i: &str) -> IResult<&str, &str> {
    recognize(tuple((
        date_only_raw,
        char(' '),
        take_while_m_n(1, 2, is_digit),
        char(':'),
        take_while_m_n(1, 2, is_digit),
        char(':'),
        take_while_m_n(1, 2, is_digit),
    )))(i)
}

/// Whether `(year, month, day)` is a valid Gregorian calendar date.
pub fn is_valid_calendar_date(year: u32, month: u32, day: u32) -> bool {
    if !(1..=12).contains(&month) || day == 0 {
        return false;
    }
    let is_leap = (year.is_multiple_of(4) && !year.is_multiple_of(100)) || year.is_multiple_of(400);
    let max_day = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if is_leap => 29,
        2 => 28,
        _ => return false,
    };
    day <= max_day
}

/// Validate a raw date or datetime string (`YYYY-MM-DD`, `YYYY-MM-DD HH:MM`, or
/// `YYYY-MM-DD HH:MM:SS`) without pulling in `chrono`.
pub fn is_valid_date_str(s: &str) -> bool {
    let (date_part, time_part) = match s.split_once(' ') {
        Some((d, t)) => (d, Some(t)),
        None => (s, None),
    };
    let mut dparts = date_part.split('-');
    let (Some(y), Some(m), Some(d), None) = (dparts.next(), dparts.next(), dparts.next(), dparts.next()) else {
        return false;
    };
    let (Ok(year), Ok(month), Ok(day)) = (y.parse::<u32>(), m.parse::<u32>(), d.parse::<u32>()) else {
        return false;
    };
    if !is_valid_calendar_date(year, month, day) {
        return false;
    }
    if let Some(time) = time_part {
        let mut tparts = time.split(':');
        let (Some(h), Some(min)) = (tparts.next(), tparts.next()) else {
            return false;
        };
        let sec = tparts.next();
        if tparts.next().is_some() {
            return false;
        }
        let (Ok(hour), Ok(minute)) = (h.parse::<u32>(), min.parse::<u32>()) else {
            return false;
        };
        if hour > 23 || minute > 59 {
            return false;
        }
        if let Some(sec_str) = sec {
            let Ok(second) = sec_str.parse::<u32>() else {
                return false;
            };
            if second > 59 {
                return false;
            }
        }
    }
    true
}

/// Parse a validated date token according to `dialect` (longest form first for zhang).
pub fn date_raw(dialect: Dialect, i: &str) -> IResult<&str, &str> {
    match dialect {
        Dialect::Zhang => verify(alt((datetime_raw, date_hour_raw, date_only_raw)), is_valid_date_str)(i),
        Dialect::Beancount => verify(date_only_raw, is_valid_date_str)(i),
    }
}

/// Raw numeric literal supporting `,`/`_` group separators, fractional digits,
/// and optional scientific exponent.
pub fn number_raw(i: &str) -> IResult<&str, &str> {
    recognize(tuple((
        take_while1(is_digit),
        take_while(|c: char| is_digit(c) || matches!(c, ',' | '_')),
        opt(pair(char('.'), take_while(is_digit))),
        opt(tuple((one_of("eE"), opt(one_of("+-")), take_while1(is_digit)))),
    )))(i)
}

/// Parse an arithmetic expression matching zhang's `number_expr` grammar and
/// return its raw source slice without evaluating it.
pub fn number_expr_raw(i: &str) -> IResult<&str, &str> {
    recognize(add_expr_raw)(i)
}

fn add_expr_raw(i: &str) -> IResult<&str, ()> {
    let (mut i, _) = mul_expr_raw(i)?;
    while let Ok((next, _)) = binary_op_raw("+-", i) {
        let (after, _) = mul_expr_raw(next)?;
        i = after;
    }
    Ok((i, ()))
}

fn mul_expr_raw(i: &str) -> IResult<&str, ()> {
    let (mut i, _) = atom_expr_raw(i)?;
    while let Ok((next, _)) = binary_op_raw("*/", i) {
        let (after, _) = atom_expr_raw(next)?;
        i = after;
    }
    Ok((i, ()))
}

fn atom_expr_raw(i: &str) -> IResult<&str, ()> {
    let (i, _) = opt(char('-'))(i)?;
    let (i, _) = space0(i)?;
    alt((value((), number_raw), delimited(pair(char('('), space0), add_expr_raw, pair(space0, char(')')))))(i)
}

fn binary_op_raw<'a>(ops: &'static str, i: &'a str) -> IResult<&'a str, char> {
    let (i, _) = space0(i)?;
    let (i, op) = one_of(ops)(i)?;
    let (i, _) = space0(i)?;
    Ok((i, op))
}

/// Raw `posting_amount = number_expr space* commodity_name`.
pub fn posting_amount_raw(i: &str) -> IResult<&str, (&str, &str)> {
    let (i, number) = number_expr_raw(i)?;
    let (i, _) = space0(i)?;
    let (i, commodity) = commodity_name_raw(i)?;
    Ok((i, (number, commodity)))
}

/// Parse a `#tag` or `^link` token without leading spaces. Returns `(is_tag, full_raw_slice)`.
pub fn tag_or_link_raw(i: &str) -> IResult<&str, (bool, &str)> {
    alt((
        |s| {
            let (rest, raw) = recognize(preceded(char('#'), unquote_string_raw))(s)?;
            Ok((rest, (true, raw)))
        },
        |s| {
            let (rest, raw) = recognize(preceded(char('^'), unquote_string_raw))(s)?;
            Ok((rest, (false, raw)))
        },
    ))(i)
}
