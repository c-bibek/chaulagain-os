// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! JSON values, read from and written to RFC 8259 text the way Danphe's
//! programs have written their files (display.json and others): numbers
//! are doubles, whole ones below 2^53 written without a fraction and the
//! rest in their shortest form; objects keep their members in the order
//! read or added; indented text uses four spaces and puts even an empty
//! container's close on a line of its own.

use std::ops::Index;

use crate::strings::shortest;

// Deeper nesting fails to parse.
const MAXIMUM_DEPTH: usize = 1024;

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

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Type {
    Null,
    Bool,
    Number,
    String,
    Array,
    Object,
}

static NULL: Value = Value::Null;

impl Value {
    /// An object with these members.
    pub fn object(members: Vec<(String, Value)>) -> Value {
        Value::Object(members)
    }

    /// Nothing when the text is not JSON; white space around it is allowed.
    pub fn parse(text: &str) -> Option<Value> {
        let mut parser = Parser { text: text.as_bytes(), position: 0 };
        let value = parser.value(0)?;
        parser.skip_space();
        (parser.position == parser.text.len()).then_some(value)
    }

    /// Compact, without white space; else indented by four spaces, with a
    /// line break at the end.
    pub fn serialize(&self, compact: bool) -> String {
        let mut out = String::new();
        write(&mut out, self, compact, 0);
        if !compact {
            out.push('\n');
        }
        out
    }

    pub fn value_type(&self) -> Type {
        match self {
            Value::Null => Type::Null,
            Value::Bool(_) => Type::Bool,
            Value::Number(_) => Type::Number,
            Value::String(_) => Type::String,
            Value::Array(_) => Type::Array,
            Value::Object(_) => Type::Object,
        }
    }

    pub fn is_null(&self) -> bool {
        matches!(self, Value::Null)
    }
    pub fn is_bool(&self) -> bool {
        matches!(self, Value::Bool(_))
    }
    pub fn is_number(&self) -> bool {
        matches!(self, Value::Number(_))
    }
    pub fn is_string(&self) -> bool {
        matches!(self, Value::String(_))
    }
    pub fn is_array(&self) -> bool {
        matches!(self, Value::Array(_))
    }
    pub fn is_object(&self) -> bool {
        matches!(self, Value::Object(_))
    }

    /// The fallback when the value is of another type.
    pub fn to_bool(&self, fallback: bool) -> bool {
        if let Value::Bool(value) = self { *value } else { fallback }
    }

    pub fn to_double(&self, fallback: f64) -> f64 {
        if let Value::Number(value) = self { *value } else { fallback }
    }

    /// Rounded to the nearest integer, halfway away from zero, and clamped
    /// to the range; the fallback for anything but a finite number.
    pub fn to_int(&self, fallback: i64) -> i64 {
        match self {
            Value::Number(value) if value.is_finite() => {
                if *value >= 9223372036854775807.0 {
                    i64::MAX
                } else if *value <= -9223372036854775808.0 {
                    i64::MIN
                } else {
                    value.round() as i64
                }
            }
            _ => fallback,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        if let Value::String(value) = self { Some(value) } else { None }
    }

    /// The string, or the fallback for another type.
    pub fn to_string_or(&self, fallback: &str) -> String {
        self.as_str().unwrap_or(fallback).to_owned()
    }

    /// An array's elements; none for another type.
    pub fn to_array(&self) -> &[Value] {
        if let Value::Array(array) = self { array } else { &[] }
    }

    /// An object's members; none for another type.
    pub fn to_object(&self) -> &[(String, Value)] {
        if let Value::Object(object) = self { object } else { &[] }
    }

    /// An object's member; a null value when there is none.
    pub fn get(&self, key: &str) -> &Value {
        self.to_object().iter().find(|(name, _)| name == key).map_or(&NULL, |(_, value)| value)
    }

    pub fn contains(&self, key: &str) -> bool {
        self.to_object().iter().any(|(name, _)| name == key)
    }

    /// Adds the member, or replaces its value; turns a null value into an
    /// object. Nothing for other types.
    pub fn insert(&mut self, key: impl Into<String>, value: impl Into<Value>) {
        if self.is_null() {
            *self = Value::Object(Vec::new());
        }
        let Value::Object(object) = self else { return };
        let (key, value) = (key.into(), value.into());
        match object.iter_mut().find(|(name, _)| *name == key) {
            Some(member) => member.1 = value,
            None => object.push((key, value)),
        }
    }

    /// An array's element; a null value past its end.
    pub fn at(&self, index: usize) -> &Value {
        self.to_array().get(index).unwrap_or(&NULL)
    }

    /// Adds to an array; turns a null value into one. Nothing for other
    /// types.
    pub fn append(&mut self, value: impl Into<Value>) {
        if self.is_null() {
            *self = Value::Array(Vec::new());
        }
        if let Value::Array(array) = self {
            array.push(value.into());
        }
    }

    /// Elements of an array, members of an object.
    pub fn size(&self) -> usize {
        match self {
            Value::Array(array) => array.len(),
            Value::Object(object) => object.len(),
            _ => 0,
        }
    }
}

impl Index<&str> for Value {
    type Output = Value;
    fn index(&self, key: &str) -> &Value {
        self.get(key)
    }
}

impl Index<usize> for Value {
    type Output = Value;
    fn index(&self, index: usize) -> &Value {
        self.at(index)
    }
}

impl From<bool> for Value {
    fn from(value: bool) -> Value {
        Value::Bool(value)
    }
}

impl From<i32> for Value {
    fn from(value: i32) -> Value {
        Value::Number(f64::from(value))
    }
}

impl From<i64> for Value {
    fn from(value: i64) -> Value {
        Value::Number(value as f64)
    }
}

impl From<f64> for Value {
    fn from(value: f64) -> Value {
        Value::Number(value)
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

impl From<()> for Value {
    fn from((): ()) -> Value {
        Value::Null
    }
}

struct Parser<'a> {
    text: &'a [u8],
    position: usize,
}

impl Parser<'_> {
    fn skip_space(&mut self) {
        while self.position < self.text.len() && matches!(self.text[self.position], b' ' | b'\t' | b'\n' | b'\r') {
            self.position += 1;
        }
    }

    fn consume(&mut self, word: &[u8]) -> bool {
        if self.text[self.position..].starts_with(word) {
            self.position += word.len();
            true
        } else {
            false
        }
    }

    fn value(&mut self, depth: usize) -> Option<Value> {
        if depth > MAXIMUM_DEPTH {
            return None;
        }
        self.skip_space();
        match self.text.get(self.position)? {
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
        let mut object = Value::Object(Vec::new());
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
            object.insert(key, value);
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
        self.position += 4;
        digits.iter().try_fold(0u32, |value, &c| Some(value << 4 | (c as char).to_digit(16)?))
    }

    fn string(&mut self) -> Option<String> {
        self.position += 1;
        let mut text: Vec<u8> = Vec::new();
        while self.position < self.text.len() {
            let c = self.text[self.position];
            self.position += 1;
            if c == b'"' {
                return String::from_utf8(text).ok();
            }
            if c < 0x20 {
                return None;
            }
            if c != b'\\' {
                text.push(c);
                continue;
            }
            let escape = *self.text.get(self.position)?;
            self.position += 1;
            match escape {
                b'"' | b'\\' | b'/' => text.push(escape),
                b'b' => text.push(0x08),
                b'f' => text.push(0x0c),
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
                    let mut buffer = [0u8; 4];
                    text.extend_from_slice(char::from_u32(code)?.encode_utf8(&mut buffer).as_bytes());
                }
                _ => return None,
            }
        }
        None
    }

    fn number(&mut self) -> Option<Value> {
        let start = self.position;
        if self.text.get(self.position) == Some(&b'-') {
            self.position += 1;
        }
        let digits = |parser: &mut Parser| {
            let from = parser.position;
            while parser.position < parser.text.len() && parser.text[parser.position].is_ascii_digit() {
                parser.position += 1;
            }
            parser.position - from
        };
        let integer_start = self.position;
        let integer_digits = digits(self);
        if integer_digits == 0 || (integer_digits > 1 && self.text[integer_start] == b'0') {
            return None;
        }
        if self.text.get(self.position) == Some(&b'.') {
            self.position += 1;
            if digits(self) == 0 {
                return None;
            }
        }
        if matches!(self.text.get(self.position), Some(b'e' | b'E')) {
            self.position += 1;
            if matches!(self.text.get(self.position), Some(b'+' | b'-')) {
                self.position += 1;
            }
            if digits(self) == 0 {
                return None;
            }
        }
        // A number too large or too small for a double is infinite or zero
        // with its sign, as other readers take it.
        let number = std::str::from_utf8(&self.text[start..self.position]).ok()?;
        number.parse::<f64>().ok().map(Value::Number)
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

// null for NaN or infinity; whole numbers below 2^53 without a fraction.
fn write_number(out: &mut String, value: f64) {
    if !value.is_finite() {
        out.push_str("null");
    } else if value == value.trunc() && value.abs() < 9007199254740992.0 {
        out.push_str(&(value as i64).to_string());
    } else {
        out.push_str(&shortest(value));
    }
}

fn write(out: &mut String, value: &Value, compact: bool, indent: usize) {
    let newline = |out: &mut String, level: usize| {
        if !compact {
            out.push('\n');
            out.push_str(&" ".repeat(level * 4));
        }
    };
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(value) => out.push_str(if *value { "true" } else { "false" }),
        Value::Number(value) => write_number(out, *value),
        Value::String(value) => write_string(out, value),
        Value::Array(array) => {
            out.push('[');
            for (i, element) in array.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                newline(out, indent + 1);
                write(out, element, compact, indent + 1);
            }
            // Indented, even an empty container closes on a line of its own.
            newline(out, indent);
            out.push(']');
        }
        Value::Object(object) => {
            out.push('{');
            for (i, (key, member)) in object.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                newline(out, indent + 1);
                write_string(out, key);
                out.push_str(if compact { ":" } else { ": " });
                write(out, member, compact, indent + 1);
            }
            newline(out, indent);
            out.push('}');
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_documents() {
        let value = Value::parse(
            r#" {"name": "Copy", "keys": ["Ctrl", "C"], "enabled": true, "id": 42, "ratio": -1.5e2, "none": null} "#,
        )
        .unwrap();
        assert_eq!(value["name"].to_string_or(""), "Copy");
        assert_eq!(value["keys"].size(), 2);
        assert_eq!(value["keys"][1].to_string_or(""), "C");
        assert!(value["enabled"].to_bool(false));
        assert_eq!(value["id"].to_int(0), 42);
        assert_eq!(value["ratio"].to_double(0.0), -150.0);
        assert!(value["none"].is_null());
        assert!(value.contains("none"));
        assert!(!value.contains("missing"));
        assert!(value["missing"].is_null());
    }

    #[test]
    fn reads_escapes() {
        let value = Value::parse(r#"["a\"b\\c\/d\n", "\u00e9\ud83d\ude00"]"#).unwrap();
        assert_eq!(value[0].to_string_or(""), "a\"b\\c/d\n");
        assert_eq!(value[1].to_string_or(""), "\u{e9}\u{1F600}");
    }

    #[test]
    fn refuses_invalid_text() {
        for text in ["", "{", "[1,]", "{\"a\" 1}", "01", "1.", "\"\\x\"", "\"\\ud800\"", "nul", "[1] 2", "\"a\nb\""] {
            assert_eq!(Value::parse(text), None, "{text}");
        }
        let deep = format!("{}{}", "[".repeat(1100), "]".repeat(1100));
        assert_eq!(Value::parse(&deep), None);
        let fine = format!("{}{}", "[".repeat(1000), "]".repeat(1000));
        assert!(Value::parse(&fine).is_some());
    }

    #[test]
    fn serializes_compact_or_indented() {
        let mut value = Value::object(Vec::new());
        value.insert("text", "tab\there \"quoted\"");
        value.insert("whole", 3.0);
        value.insert("fraction", 0.1);
        let mut list = Value::Null;
        list.append(true);
        list.append(());
        value.insert("list", list);
        assert_eq!(value.serialize(true), r#"{"text":"tab\there \"quoted\"","whole":3,"fraction":0.1,"list":[true,null]}"#);
        assert_eq!(Value::parse(&value.serialize(true)), Some(value));
        assert_eq!(Value::Array(Vec::new()).serialize(false), "[\n]\n");
        assert_eq!(Value::object(Vec::new()).serialize(false), "{\n}\n");
        assert_eq!(Value::object(Vec::new()).serialize(true), "{}");
        assert_eq!(
            Value::parse(r#"{"e":{},"x":{"b":[],"d":1.5}}"#).unwrap().serialize(false),
            "{\n    \"e\": {\n    },\n    \"x\": {\n        \"b\": [\n        ],\n        \"d\": 1.5\n    }\n}\n"
        );
        assert_eq!(Value::parse("{\"a\":[1]}").unwrap().serialize(false), "{\n    \"a\": [\n        1\n    ]\n}\n");
        assert_eq!(Value::from("\u{1}").serialize(true), "\"\\u0001\"");
        assert_eq!(Value::from(1e300).serialize(true), "1e+300");
        assert_eq!(Value::from(-0.0).serialize(true), "0");
        assert_eq!(Value::from(f64::NAN).serialize(true), "null");
    }

    #[test]
    fn reads_numbers_out_of_range() {
        let value = Value::parse("[1e400, -1e400, 1e-400, -1e-400, 1234567890123456789e300]").unwrap();
        assert_eq!(value[0].to_double(0.0), f64::INFINITY);
        assert_eq!(value[1].to_double(0.0), f64::NEG_INFINITY);
        assert_eq!(value[2].to_double(1.0), 0.0);
        assert!(value[3].to_double(0.0).is_sign_negative());
        assert_eq!(value[4].to_double(0.0), f64::INFINITY);
        assert_eq!(value[0].to_int(-1), -1);
    }

    #[test]
    fn clamps_integers_out_of_range() {
        assert_eq!(Value::from(1e19).to_int(0), i64::MAX);
        assert_eq!(Value::from(-1e19).to_int(0), i64::MIN);
        assert_eq!(Value::from(9223372036854775807.0).to_int(0), i64::MAX);
        assert_eq!(Value::from(-9223372036854775808.0).to_int(0), i64::MIN);
        assert_eq!(Value::from(-2.5).to_int(0), -3);
    }
}
