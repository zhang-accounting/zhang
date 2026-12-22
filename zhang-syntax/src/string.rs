//! Quoting and unquoting of ledger string literals.
//!
//! Both `zhang-syntax` and `zhang-core` read double-quoted strings with these
//! combinators and write them with [`quote_as`], so escaping, escape decoding and
//! invalid-escape diagnostics stay identical across the backend ledger parser and
//! the browser editor.

use std::fmt::Write;

use nom::bytes::complete::take_while1;
use nom::character::complete::char;
use nom::combinator::recognize;
use nom::error::{Error as NomError, ErrorKind};
use nom::multi::{fold_many0, many0_count};
use nom::sequence::delimited;
use nom::{Err as NomErr, IResult};

/// The nom error kind of a malformed `\u` escape sequence. Raised as
/// [`nom::Err::Failure`] so parsers never backtrack past it.
const INVALID_ESCAPE: ErrorKind = ErrorKind::EscapedTransform;

/// If `err` is the malformed escape error raised by [`quoted_string`] or
/// [`quoted_string_raw`], returns the input slice starting at the backslash.
pub fn invalid_escape_at<'a>(err: &NomErr<NomError<&'a str>>) -> Option<&'a str> {
    match err {
        NomErr::Failure(error) if error.code == INVALID_ESCAPE => Some(error.input),
        _ => None,
    }
}

/// One piece of the body of a quoted string after escape decoding.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StringFragment<'a> {
    /// A run of characters that are not escaped, kept as they are.
    Literal(&'a str),
    /// The character an escape sequence decodes to.
    Escaped(char),
    /// An unknown escape `\X`, kept verbatim as the two characters `\` and `X`.
    Verbatim(char),
}

impl StringFragment<'_> {
    /// Append this decoded fragment to `output`.
    pub fn push_to(self, output: &mut String) {
        match self {
            Self::Literal(literal) => output.push_str(literal),
            Self::Escaped(c) => output.push(c),
            Self::Verbatim(c) => {
                output.push('\\');
                output.push(c);
            }
        }
    }
}

/// Parse one [`StringFragment`] of a quoted string body: a run of literal
/// characters or a single escape sequence.
///
/// Fails with a recoverable error on the closing `"`, at the end of the input,
/// and on a trailing backslash. A malformed `\u` escape fails with
/// [`nom::Err::Failure`] positioned at its backslash.
pub fn string_fragment(i: &str) -> IResult<&str, StringFragment<'_>> {
    if i.starts_with('\\') {
        escape_sequence(i)
    } else {
        let (rest, literal) = take_while1(|c: char| c != '"' && c != '\\')(i)?;
        Ok((rest, StringFragment::Literal(literal)))
    }
}

/// Parse a double-quoted string and decode its escape sequences.
pub fn quoted_string(i: &str) -> IResult<&str, String> {
    delimited(
        char('"'),
        fold_many0(string_fragment, String::new, |mut output, fragment| {
            fragment.push_to(&mut output);
            output
        }),
        char('"'),
    )(i)
}

/// Parse a double-quoted string and return its raw slice (including the
/// surrounding quotes) without allocating a decoded [`String`].
///
/// Runs the exact same escape validation as [`quoted_string`], so malformed
/// `\u` escapes fail with [`nom::Err::Failure`] at the backslash.
pub fn quoted_string_raw(i: &str) -> IResult<&str, &str> {
    recognize(delimited(char('"'), many0_count(string_fragment), char('"')))(i)
}

/// Parse an escape sequence; `i` must start with `\`.
fn escape_sequence(i: &str) -> IResult<&str, StringFragment<'_>> {
    let (after_backslash, _) = char('\\')(i)?;
    let mut chars = after_backslash.chars();
    let Some(escaped) = chars.next() else {
        return Err(NomErr::Error(NomError::new(i, ErrorKind::Char)));
    };
    let rest = chars.as_str();
    let decoded = match escaped {
        '"' => '"',
        '\\' => '\\',
        '/' => '/',
        'b' => '\u{08}',
        'f' => '\u{0c}',
        'n' => '\n',
        'r' => '\r',
        't' => '\t',
        'u' => return unicode_escape(i, rest),
        '$' => '$',
        '`' => '`',
        'a' => '\u{07}',
        'v' => '\u{0b}',
        'e' => '\u{1b}',
        other => return Ok((rest, StringFragment::Verbatim(other))),
    };
    Ok((rest, StringFragment::Escaped(decoded)))
}

/// Decode `\uXXXX`, a surrogate pair `\uXXXX\uXXXX`, or legacy `\u{H}` (1–6 hex
/// digits). `escape` starts at the backslash and `rest` follows `u`.
fn unicode_escape<'a>(escape: &'a str, rest: &'a str) -> IResult<&'a str, StringFragment<'a>> {
    let invalid = || NomErr::Failure(NomError::new(escape, INVALID_ESCAPE));

    if let Some(braced) = rest.strip_prefix('{') {
        let digits_len = braced.find(|c: char| !c.is_ascii_hexdigit()).unwrap_or(braced.len());
        let digits = &braced[..digits_len];
        let rest = braced[digits_len..].strip_prefix('}').ok_or_else(invalid)?;
        if digits.is_empty() || digits.len() > 6 {
            return Err(invalid());
        }
        let value = u32::from_str_radix(digits, 16).map_err(|_| invalid())?;
        let decoded = char::from_u32(value).ok_or_else(invalid)?;
        return Ok((rest, StringFragment::Escaped(decoded)));
    }

    let (rest, value) = four_hex_digits(rest).ok_or_else(invalid)?;
    if let Some(decoded) = char::from_u32(value) {
        return Ok((rest, StringFragment::Escaped(decoded)));
    }
    if (0xD800..0xDC00).contains(&value) {
        if let Some((rest, low)) = rest.strip_prefix("\\u").and_then(four_hex_digits) {
            if (0xDC00..0xE000).contains(&low) {
                let combined = 0x10000 + ((value - 0xD800) << 10) + (low - 0xDC00);
                let decoded = char::from_u32(combined).ok_or_else(invalid)?;
                return Ok((rest, StringFragment::Escaped(decoded)));
            }
        }
    }
    Err(invalid())
}

/// Read exactly four ASCII hex digits from the start of `i`.
fn four_hex_digits(i: &str) -> Option<(&str, u32)> {
    let digits = i.get(..4)?;
    if !digits.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    let value = u32::from_str_radix(digits, 16).ok()?;
    Some((&i[4..], value))
}

/// How [`quote_as`] writes control characters; see `zhang_core::utils::string_`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum QuoteStyle {
    /// zhang's text format: `\n`, `\t`, `\r`, and `\uXXXX` for other controls and
    /// for invisible or text-reordering characters, see `zhang_core::utils::string_`.
    #[default]
    Zhang,
    /// beancount's text format: only the escapes Python beancount decodes
    /// (`\n`, `\t`, `\r`, `\b`, `\f`), other controls are written raw.
    Beancount,
}

/// Write `s` as a double-quoted ledger string in the given style. See
/// `zhang_core::utils::string_` for the rules; [`quoted_string`] reads the result back to `s`.
pub fn quote_as(s: &str, style: QuoteStyle) -> String {
    let mut output = String::with_capacity(s.len() + 2);
    output.push('"');

    for c in s.chars() {
        match (c, style) {
            ('"', _) => output.push_str("\\\""),
            ('\\', _) => output.push_str("\\\\"),
            ('\n', _) => output.push_str("\\n"),
            ('\t', _) => output.push_str("\\t"),
            ('\r', _) => output.push_str("\\r"),
            ('\u{08}', QuoteStyle::Beancount) => output.push_str("\\b"),
            ('\u{0c}', QuoteStyle::Beancount) => output.push_str("\\f"),
            // all of these are in the BMP, so four hex digits are enough
            (c, QuoteStyle::Zhang) if c.is_control() || is_hidden_format_char(c) => {
                let _ = write!(output, "\\u{:04x}", c as u32);
            }
            (c, _) => output.push(c),
        }
    }

    output.push('"');
    output
}

/// Characters [`QuoteStyle::Zhang`] writes as `\uXXXX` although they are not
/// controls: they are invisible, or reorder the text around them in an editor
/// (the "Trojan Source" bidi controls), or are dropped by some editors.
fn is_hidden_format_char(c: char) -> bool {
    matches!(
        c,
        '\u{061c}' | '\u{200b}' | '\u{200e}' | '\u{200f}' | '\u{2028}' | '\u{2029}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{feff}'
    )
}
