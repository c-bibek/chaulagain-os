// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! JSON, as the file manager's chooser exchanges it with the portal: RFC
//! 8259 text, numbers as doubles, objects keeping their members in the
//! order read or added (a repeated key keeps its first place and its last
//! value), written compact.

/// A JSON value.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum Value {
    #[default]
    Null,
    Bool(bool),
    Number(f64),
    String(String),
    Array(Vec<Value>),
    Object(Vec<(String, Value)>),
}

static NULL: Value = Value::Null;

// Deeper nesting fails to parse.
const MAXIMUM_DEPTH: usize = 1024;

impl Value {
    pub fn object() -> Value {
        Value::Object(Vec::new())
    }

    /// None when the text is not JSON; white space around it is allowed.
    pub fn parse(text: &str) -> Option<Value> {
        let mut parser = Parser { text: text.as_bytes(), position: 0 };
        let value = parser.value(0)?;
        parser.skip_space();
        (parser.position == parser.text.len()).then_some(value)
    }

    /// Compact, without white space.
    pub fn serialize(&self) -> String {
        let mut out = String::new();
        write(&mut out, self);
        out
    }

    pub fn is_number(&self) -> bool {
        matches!(self, Value::Number(_))
    }

    pub fn is_array(&self) -> bool {
        matches!(self, Value::Array(_))
    }

    pub fn is_object(&self) -> bool {
        matches!(self, Value::Object(_))
    }

    /// The number; `fallback` for anything else.
    pub fn to_double(&self, fallback: f64) -> f64 {
        match self {
            Value::Number(number) => *number,
            _ => fallback,
        }
    }

    /// The text; empty for anything else.
    pub fn to_string_value(&self) -> String {
        match self {
            Value::String(text) => text.clone(),
            _ => String::new(),
        }
    }

    /// The elements; none for anything else.
    pub fn to_array(&self) -> &[Value] {
        match self {
            Value::Array(array) => array,
            _ => &[],
        }
    }

    /// An object's member; null when there is none.
    pub fn get(&self, key: &str) -> &Value {
        match self {
            Value::Object(members) => members.iter().find(|(name, _)| name == key).map_or(&NULL, |(_, value)| value),
            _ => &NULL,
        }
    }

    /// Adds the member, or replaces its value; turns null into an object.
    pub fn insert(&mut self, key: &str, value: Value) {
        if *self == Value::Null {
            *self = Value::object();
        }
        if let Value::Object(members) = self {
            match members.iter_mut().find(|(name, _)| name == key) {
                Some((_, existing)) => *existing = value,
                None => members.push((key.to_owned(), value)),
            }
        }
    }
}

impl From<bool> for Value {
    fn from(value: bool) -> Value {
        Value::Bool(value)
    }
}

impl From<i64> for Value {
    fn from(value: i64) -> Value {
        Value::Number(value as f64)
    }
}

impl From<&str> for Value {
    fn from(value: &str) -> Value {
        Value::String(value.to_owned())
    }
}

impl From<String> for Value {
    fn from(value: String) -> Value {
        Value::String(value)
    }
}

impl From<Vec<Value>> for Value {
    fn from(value: Vec<Value>) -> Value {
        Value::Array(value)
    }
}

struct Parser<'a> {
    text: &'a [u8],
    position: usize,
}

impl Parser<'_> {
    fn skip_space(&mut self) {
        while matches!(self.text.get(self.position), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.position += 1;
        }
    }

    fn consume(&mut self, word: &[u8]) -> bool {
        if self.text[self.position..].starts_with(word) {
            self.position += word.len();
            return true;
        }
        false
    }

    fn value(&mut self, depth: usize) -> Option<Value> {
        if depth > MAXIMUM_DEPTH {
            return None;
        }
        self.skip_space();
        match *self.text.get(self.position)? {
            b'{' => self.object(depth),
            b'[' => self.array(depth),
            b'"' => self.string().map(Value::String),
            _ if self.consume(b"true") => Some(Value::Bool(true)),
            _ if self.consume(b"false") => Some(Value::Bool(false)),
            _ if self.consume(b"null") => Some(Value::Null),
            _ => self.number(),
        }
    }

    fn object(&mut self, depth: usize) -> Option<Value> {
        self.position += 1;
        let mut object = Value::object();
        self.skip_space();
        if self.consume(b"}") {
            return Some(object);
        }
        loop {
            self.skip_space();
            if self.text.get(self.position) != Some(&b'"') {
                return None;
            }
            let key = self.string();
            self.skip_space();
            let key = key?;
            if !self.consume(b":") {
                return None;
            }
            let value = self.value(depth + 1)?;
            object.insert(&key, value);
            self.skip_space();
            if self.consume(b"}") {
                return Some(object);
            }
            if !self.consume(b",") {
                return None;
            }
        }
    }

    fn array(&mut self, depth: usize) -> Option<Value> {
        self.position += 1;
        let mut array = Vec::new();
        self.skip_space();
        if self.consume(b"]") {
            return Some(Value::Array(array));
        }
        loop {
            array.push(self.value(depth + 1)?);
            self.skip_space();
            if self.consume(b"]") {
                return Some(Value::Array(array));
            }
            if !self.consume(b",") {
                return None;
            }
        }
    }

    fn hex4(&mut self) -> Option<u32> {
        let digits = self.text.get(self.position..self.position + 4)?;
        let mut value = 0;
        for &digit in digits {
            self.position += 1;
            value = value << 4 | (digit as char).to_digit(16)?;
        }
        Some(value)
    }

    fn string(&mut self) -> Option<String> {
        self.position += 1;
        let mut text = Vec::new();
        while let Some(&c) = self.text.get(self.position) {
            self.position += 1;
            match c {
                b'"' => return Some(String::from_utf8_lossy(&text).into_owned()),
                0..0x20 => return None,
                b'\\' => {}
                _ => {
                    text.push(c);
                    continue;
                }
            }
            let escape = *self.text.get(self.position)?;
            self.position += 1;
            match escape {
                b'"' | b'\\' | b'/' => text.push(escape),
                b'b' => text.push(8),
                b'f' => text.push(12),
                b'n' => text.push(b'\n'),
                b'r' => text.push(b'\r'),
                b't' => text.push(b'\t'),
                b'u' => {
                    let mut code = self.hex4()?;
                    if (0xd800..0xdc00).contains(&code) {
                        if !self.consume(b"\\u") {
                            return None;
                        }
                        let low = self.hex4()?;
                        if !(0xdc00..0xe000).contains(&low) {
                            return None;
                        }
                        code = 0x10000 + ((code - 0xd800) << 10) + (low - 0xdc00);
                    } else if (0xdc00..0xe000).contains(&code) {
                        return None;
                    }
                    let mut buffer = [0; 4];
                    text.extend_from_slice(char::from_u32(code)?.encode_utf8(&mut buffer).as_bytes());
                }
                _ => return None,
            }
        }
        None
    }

    fn digits(&mut self) -> usize {
        let from = self.position;
        while self.text.get(self.position).is_some_and(u8::is_ascii_digit) {
            self.position += 1;
        }
        self.position - from
    }

    fn number(&mut self) -> Option<Value> {
        let start = self.position;
        if self.text.get(self.position) == Some(&b'-') {
            self.position += 1;
        }
        let integer_start = self.position;
        let integer_digits = self.digits();
        if integer_digits == 0 || (integer_digits > 1 && self.text[integer_start] == b'0') {
            return None;
        }
        if self.text.get(self.position) == Some(&b'.') {
            self.position += 1;
            if self.digits() == 0 {
                return None;
            }
        }
        if matches!(self.text.get(self.position), Some(b'e' | b'E')) {
            self.position += 1;
            if matches!(self.text.get(self.position), Some(b'+' | b'-')) {
                self.position += 1;
            }
            if self.digits() == 0 {
                return None;
            }
        }
        // Correctly rounded, too large to infinity and too small to zero,
        // each with its sign, as the C library's reader takes them.
        let lexeme = std::str::from_utf8(&self.text[start..self.position]).ok()?;
        lexeme.parse::<f64>().ok().map(Value::Number)
    }
}

fn write_string(out: &mut String, text: &str) {
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
}

// The shortest text that reads back the same, in fixed or scientific
// notation, whichever is shorter (fixed on a tie), as std::to_chars.
fn shortest(value: f64) -> String {
    let scientific = format!("{value:e}");
    let (mantissa, exponent) = scientific.split_once('e').unwrap();
    let exponent: i32 = exponent.parse().unwrap();
    let sign = if exponent < 0 { '-' } else { '+' };
    let scientific = format!("{mantissa}e{sign}{:02}", exponent.abs());
    let fixed = format!("{value}");
    if fixed.len() <= scientific.len() { fixed } else { scientific }
}

fn write_number(out: &mut String, value: f64) {
    // null for NaN or infinity; whole numbers below 2^53 without a fraction.
    if !value.is_finite() {
        out.push_str("null");
    } else if value == value.trunc() && value.abs() < 9007199254740992.0 {
        out.push_str(&(value as i64).to_string());
    } else {
        out.push_str(&shortest(value));
    }
}

fn write(out: &mut String, value: &Value) {
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(value) => out.push_str(if *value { "true" } else { "false" }),
        Value::Number(number) => write_number(out, *number),
        Value::String(text) => write_string(out, text),
        Value::Array(array) => {
            out.push('[');
            for (index, element) in array.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                write(out, element);
            }
            out.push(']');
        }
        Value::Object(members) => {
            out.push('{');
            for (index, (key, element)) in members.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                write_string(out, key);
                out.push(':');
                write(out, element);
            }
            out.push('}');
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_what_rfc_8259_allows_and_nothing_else() {
        assert_eq!(Value::parse(" {\"a\" : [1, -2.5e1, true, null, \"x\"]}\n"), {
            let mut object = Value::object();
            object.insert(
                "a",
                Value::Array(vec![
                    Value::Number(1.0),
                    Value::Number(-25.0),
                    Value::Bool(true),
                    Value::Null,
                    Value::String("x".into()),
                ]),
            );
            Some(object)
        });
        for bad in
            ["", "{", "[1,]", "{\"a\":1,}", "01", "+1", "1.", ".5", "1e", "-", "\"\u{1}\"", "nul", "[1] x", "'a'"]
        {
            assert_eq!(Value::parse(bad), None, "{bad:?}");
        }
        assert_eq!(Value::parse("1e400"), Some(Value::Number(f64::INFINITY)));
        assert_eq!(Value::parse("-1e-400"), Some(Value::Number(-0.0)));
        let deep = |n: usize| "[".repeat(n) + &"]".repeat(n);
        assert!(Value::parse(&deep(1025)).is_some());
        assert!(Value::parse(&deep(1026)).is_none());
    }

    #[test]
    fn escapes_and_surrogates() {
        assert_eq!(Value::parse(r#""\"\\\/\b\f\n\r\té😀""#), Some(Value::String("\"\\/\u{8}\u{c}\n\r\té😀".into())));
        assert_eq!(Value::parse(r#""\ud83d""#), None);
        assert_eq!(Value::parse(r#""\ude00""#), None);
        assert_eq!(Value::parse(r#""\x""#), None);
    }

    #[test]
    fn a_repeated_key_keeps_its_place_and_its_last_value() {
        let value = Value::parse(r#"{"a":1,"b":2,"a":3}"#).unwrap();
        assert_eq!(value.serialize(), r#"{"a":3,"b":2}"#);
        assert_eq!(value.get("a"), &Value::Number(3.0));
        assert_eq!(value.get("c"), &Value::Null);
        assert_eq!(Value::Null.get("a"), &Value::Null);
    }

    #[test]
    fn writes_compact_text() {
        let mut value = Value::object();
        value.insert("s", "a\"b\\c\u{1}\u{7f}é".into());
        value.insert("n", Value::Array(vec![0i64.into(), (-3i64).into(), Value::Number(-0.0), Value::Number(0.5)]));
        value.insert("big", Value::Number(9007199254740992.0));
        value.insert("nan", Value::Number(f64::NAN));
        value.insert("e", Value::Array(vec![]));
        value.insert("o", Value::object());
        assert_eq!(
            value.serialize(),
            "{\"s\":\"a\\\"b\\\\c\\u0001\u{7f}é\",\"n\":[0,-3,0,0.5],\"big\":9007199254740992,\
             \"nan\":null,\"e\":[],\"o\":{}}"
        );
        assert_eq!(shortest(1e21), "1e+21");
        assert_eq!(shortest(-2.5e300), "-2.5e+300");
        assert_eq!(shortest(1.5e-7), "1.5e-07");
        assert_eq!(shortest(123456.5), "123456.5");
    }
}
