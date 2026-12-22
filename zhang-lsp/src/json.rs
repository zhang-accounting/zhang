//! The JSON a snapshot is read from and results are written to.
//!
//! The browser editor loads this crate as WebAssembly, where a general JSON library and the number formatting it
//! brings would be a third of the compressed module. The shapes here are fixed and hold only strings, integers and
//! booleans, so this reads and writes just those; strings are decoded by the reader of the ledger's own strings,
//! which takes every escape of JSON.

use std::fmt::Write;

use zhang_syntax::string::quoted_string;

/// The deepest nesting of a value the reader skips, far beyond any snapshot.
const MAX_DEPTH: usize = 32;

/// A text that is not the JSON of a snapshot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("not a snapshot of a ledger's symbols: unexpected text at byte {offset}")]
pub struct MalformedContext {
    /// Byte offset of the first character that does not fit.
    pub offset: usize,
}

type Read<T> = Result<T, MalformedContext>;

/// Reads one JSON value after another.
pub(crate) struct JsonReader<'a> {
    text: &'a str,
    at: usize,
}

impl<'a> JsonReader<'a> {
    pub(crate) fn new(text: &'a str) -> Self {
        Self { text, at: 0 }
    }

    /// Nothing but whitespace follows.
    pub(crate) fn end(&mut self) -> Read<()> {
        match self.rest() {
            "" => Ok(()),
            _ => Err(self.malformed()),
        }
    }

    /// An object, giving each of its keys to `field`, which reads or skips the value.
    pub(crate) fn object(&mut self, field: &mut dyn FnMut(&mut Self, &str) -> Read<()>) -> Read<()> {
        self.list('{', '}', &mut |reader| {
            let key = reader.string()?;
            reader.expect(':')?;
            field(reader, &key)
        })
    }

    pub(crate) fn array<T>(&mut self, item: impl Fn(&mut Self) -> Read<T>) -> Read<Vec<T>> {
        let mut items = Vec::new();
        self.list('[', ']', &mut |reader| {
            items.push(item(reader)?);
            Ok(())
        })?;
        Ok(items)
    }

    pub(crate) fn string(&mut self) -> Read<String> {
        let (rest, text) = quoted_string(self.rest()).map_err(|_| self.malformed())?;
        self.at = self.text.len() - rest.len();
        Ok(text)
    }

    /// An integer without a fraction or an exponent.
    pub(crate) fn integer<T: std::str::FromStr>(&mut self) -> Read<T> {
        let rest = self.rest();
        let len = rest.find(|c: char| !c.is_ascii_digit() && c != '-').unwrap_or(rest.len());
        let number = rest[..len].parse().map_err(|_| self.malformed())?;
        self.at += len;
        Ok(number)
    }

    /// `null`, or the value `read` reads.
    pub(crate) fn optional<T>(&mut self, read: impl Fn(&mut Self) -> Read<T>) -> Read<Option<T>> {
        if self.rest().starts_with("null") {
            self.at += "null".len();
            return Ok(None);
        }
        read(self).map(Some)
    }

    /// Any value, left out.
    pub(crate) fn skip(&mut self) -> Read<()> {
        self.skip_nested(0)
    }

    fn skip_nested(&mut self, depth: usize) -> Read<()> {
        let rest = self.rest();
        match rest.chars().next() {
            Some('{' | '[') if depth == MAX_DEPTH => Err(self.malformed()),
            Some('{') => self.object(&mut |reader, _| reader.skip_nested(depth + 1)),
            Some('[') => self.list('[', ']', &mut |reader| reader.skip_nested(depth + 1)),
            Some('"') => self.string().map(|_| ()),
            _ => {
                // a number, `true`, `false` or `null`
                let is_scalar = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '+' | '.');
                let len = rest.find(|c| !is_scalar(c)).unwrap_or(rest.len());
                if len == 0 {
                    return Err(self.malformed());
                }
                self.at += len;
                Ok(())
            }
        }
    }

    /// What `item` reads, any number of times, between `open` and `close` and separated by commas.
    fn list(&mut self, open: char, close: char, item: &mut dyn FnMut(&mut Self) -> Read<()>) -> Read<()> {
        self.expect(open)?;
        if self.rest().starts_with(close) {
            return self.expect(close);
        }
        loop {
            item(self)?;
            if !self.rest().starts_with(',') {
                return self.expect(close);
            }
            self.expect(',')?;
        }
    }

    fn expect(&mut self, c: char) -> Read<()> {
        if !self.rest().starts_with(c) {
            return Err(self.malformed());
        }
        self.at += c.len_utf8();
        Ok(())
    }

    /// The text from the next value on.
    fn rest(&mut self) -> &'a str {
        let rest = self.text[self.at..].trim_start_matches([' ', '\t', '\n', '\r']);
        self.at = self.text.len() - rest.len();
        rest
    }

    fn malformed(&self) -> MalformedContext {
        MalformedContext { offset: self.at }
    }
}

/// A result that is written as JSON.
pub trait ToJson {
    /// Append the value to `out`.
    fn write_json(&self, out: &mut String);

    /// The value as a JSON text.
    fn to_json(&self) -> String {
        let mut out = String::new();
        self.write_json(&mut out);
        out
    }
}

impl ToJson for str {
    fn write_json(&self, out: &mut String) {
        out.push('"');
        for c in self.chars() {
            match c {
                '"' => out.push_str("\\\""),
                '\\' => out.push_str("\\\\"),
                '\n' => out.push_str("\\n"),
                '\r' => out.push_str("\\r"),
                '\t' => out.push_str("\\t"),
                c if u32::from(c) < 0x20 => {
                    let _ = write!(out, "\\u{:04x}", u32::from(c));
                }
                c => out.push(c),
            }
        }
        out.push('"');
    }
}

impl ToJson for &str {
    fn write_json(&self, out: &mut String) {
        (**self).write_json(out);
    }
}

impl ToJson for String {
    fn write_json(&self, out: &mut String) {
        self.as_str().write_json(out);
    }
}

impl ToJson for bool {
    fn write_json(&self, out: &mut String) {
        out.push_str(if *self { "true" } else { "false" });
    }
}

impl ToJson for u32 {
    fn write_json(&self, out: &mut String) {
        let _ = write!(out, "{self}");
    }
}

impl ToJson for i32 {
    fn write_json(&self, out: &mut String) {
        let _ = write!(out, "{self}");
    }
}

impl<T: ToJson> ToJson for Option<T> {
    fn write_json(&self, out: &mut String) {
        match self {
            Some(value) => value.write_json(out),
            None => out.push_str("null"),
        }
    }
}

impl<T: ToJson> ToJson for Vec<T> {
    fn write_json(&self, out: &mut String) {
        out.push('[');
        for (index, item) in self.iter().enumerate() {
            if index > 0 {
                out.push(',');
            }
            item.write_json(out);
        }
        out.push(']');
    }
}

/// Append an object with `fields` to `out`, in their order.
pub(crate) fn write_object(out: &mut String, fields: &[(&str, &dyn ToJson)]) {
    out.push('{');
    for (index, (key, value)) in fields.iter().enumerate() {
        if index > 0 {
            out.push(',');
        }
        key.write_json(out);
        out.push(':');
        value.write_json(out);
    }
    out.push('}');
}

/// Implements [`ToJson`] for a struct as an object with the named fields.
macro_rules! json_object {
    ($type:ty { $($field:ident),+ $(,)? }) => {
        impl $crate::json::ToJson for $type {
            fn write_json(&self, out: &mut String) {
                $crate::json::write_object(out, &[$((stringify!($field), &self.$field)),+]);
            }
        }
    };
}
pub(crate) use json_object;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strings_are_written_as_json_reads_them() {
        for text in ["", "a\"b\\c/", "\n\r\t\u{0}\u{8}\u{1f}\u{7f}", "账户 😀 👨\u{200d}👩", "\u{2028}\u{feff}"] {
            let json = text.to_json();
            assert_eq!(serde_json::from_str::<String>(&json).unwrap(), text, "{json}");
            assert_eq!(JsonReader::new(&json).string().as_deref(), Ok(text), "{json}");
            // as another writer escapes it, all but ASCII
            let escaped = text.encode_utf16().map(|it| format!("\\u{it:04x}")).collect::<String>();
            assert_eq!(JsonReader::new(&format!("\"{escaped}\"")).string().as_deref(), Ok(text));
        }
    }

    #[test]
    fn values_that_are_not_asked_for_are_skipped() {
        let skipped = [r#"{"a": [1, -2.5e+3, true, null, {"b": "]}"}], "c": {}}"#, " [ ] ", "\"\\\"\"", "false", "1"];
        for text in skipped {
            let mut reader = JsonReader::new(text);
            assert_eq!(reader.skip().and_then(|()| reader.end()), Ok(()), "{text}");
        }
        for text in ["", "{", "[1,]", "{\"a\" 1}", "{a: 1}", "[1 2]", "\"a", "1 2", &"[".repeat(100_000)] {
            let mut reader = JsonReader::new(text);
            assert!(reader.skip().and_then(|()| reader.end()).is_err(), "{:.20}", text);
        }
    }
}
