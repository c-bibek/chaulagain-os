// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! JSON values as the display manager's messages carry them. Strings are
//! bytes, taken as they come, and every string's bytes are wiped when the
//! value goes: a message may hold a password. Members keep their order; a
//! repeated name replaces the earlier value in its place. Text is written
//! compactly, with only the escapes JSON needs.

use danphe_base::secret::Secret;

// Deeper nesting fails to parse.
const MAXIMUM_DEPTH: usize = 1024;

/// One JSON value.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum Json {
    #[default]
    Null,
    Bool(bool),
    Number(f64),
    /// The bytes as they came, wiped when dropped.
    String(Secret),
    Array(Vec<Json>),
    /// Members in their order, names as bytes.
    Object(Vec<(Vec<u8>, Json)>),
}

static NULL: Json = Json::Null;

impl Json {
    /// An object of these members, in this order.
    pub fn object<const N: usize>(members: [(&str, Json); N]) -> Json {
        Json::Object(members.into_iter().map(|(name, value)| (name.as_bytes().to_vec(), value)).collect())
    }

    /// A string of these bytes.
    pub fn bytes(bytes: &[u8]) -> Json {
        Json::String(Secret::from_bytes(bytes))
    }

    /// An array of strings.
    pub fn strings<T: AsRef<[u8]>>(items: &[T]) -> Json {
        Json::Array(items.iter().map(|item| Json::bytes(item.as_ref())).collect())
    }

    pub fn parse(text: &[u8]) -> Option<Json> {
        let mut parser = Parser { text, position: 0 };
        let value = parser.value(0)?;
        parser.skip_space();
        (parser.position == text.len()).then_some(value)
    }

    pub fn is_null(&self) -> bool {
        matches!(self, Json::Null)
    }

    pub fn is_object(&self) -> bool {
        matches!(self, Json::Object(_))
    }

    pub fn is_array(&self) -> bool {
        matches!(self, Json::Array(_))
    }

    /// The member called `name`; null when there is none or this is no object.
    pub fn get(&self, name: &str) -> &Json {
        match self {
            Json::Object(members) => {
                members.iter().find(|(member, _)| member == name.as_bytes()).map_or(&NULL, |(_, value)| value)
            }
            _ => &NULL,
        }
    }

    /// Sets the member `name`, in its place when it is there already. Null
    /// becomes an object first; other values are left alone.
    pub fn insert(&mut self, name: &str, value: Json) {
        if self.is_null() {
            *self = Json::Object(Vec::new());
        }
        if let Json::Object(members) = self {
            match members.iter_mut().find(|(member, _)| member == name.as_bytes()) {
                Some((_, existing)) => *existing = value,
                None => members.push((name.as_bytes().to_vec(), value)),
            }
        }
    }

    /// The string's bytes; none for anything else.
    pub fn to_bytes(&self) -> &[u8] {
        match self {
            Json::String(bytes) => bytes.as_bytes(),
            _ => &[],
        }
    }

    /// The string as text, a malformed sequence as U+FFFD; empty for
    /// anything else.
    pub fn to_text(&self) -> String {
        String::from_utf8_lossy(self.to_bytes()).into_owned()
    }

    pub fn to_bool(&self) -> bool {
        matches!(self, Json::Bool(true))
    }

    /// The number rounded, half away from zero, within the range of i64; 0
    /// for anything else.
    pub fn to_int(&self) -> i64 {
        match self {
            Json::Number(number) if number.is_finite() => {
                if *number >= 9_223_372_036_854_775_807.0 {
                    i64::MAX
                } else if *number <= -9_223_372_036_854_775_808.0 {
                    i64::MIN
                } else {
                    number.round() as i64
                }
            }
            _ => 0,
        }
    }

    /// The array's items; none for anything else.
    pub fn as_array(&self) -> &[Json] {
        match self {
            Json::Array(items) => items,
            _ => &[],
        }
    }

    /// The compact text, into a buffer wiped when it goes.
    pub fn serialize(&self) -> Secret {
        let mut out = Secret::new();
        write(&mut out, self);
        out
    }
}

impl From<bool> for Json {
    fn from(value: bool) -> Json {
        Json::Bool(value)
    }
}

impl From<i64> for Json {
    fn from(value: i64) -> Json {
        Json::Number(value as f64)
    }
}

impl From<i32> for Json {
    fn from(value: i32) -> Json {
        Json::Number(f64::from(value))
    }
}

impl From<&str> for Json {
    fn from(value: &str) -> Json {
        Json::bytes(value.as_bytes())
    }
}

impl From<&String> for Json {
    fn from(value: &String) -> Json {
        Json::bytes(value.as_bytes())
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

    fn value(&mut self, depth: usize) -> Option<Json> {
        if depth > MAXIMUM_DEPTH {
            return None;
        }
        self.skip_space();
        let c = *self.text.get(self.position)?;
        match c {
            b'{' => self.object(depth),
            b'[' => self.array(depth),
            b'"' => self.string().map(Json::String),
            _ if self.consume(b"true") => Some(Json::Bool(true)),
            _ if self.consume(b"false") => Some(Json::Bool(false)),
            _ if self.consume(b"null") => Some(Json::Null),
            _ => self.number(),
        }
    }

    fn object(&mut self, depth: usize) -> Option<Json> {
        self.position += 1;
        let mut object = Json::Object(Vec::new());
        self.skip_space();
        if self.consume(b"}") {
            return Some(object);
        }
        loop {
            self.skip_space();
            if self.text.get(self.position) != Some(&b'"') {
                return None;
            }
            let name = self.string()?;
            self.skip_space();
            if !self.consume(b":") {
                return None;
            }
            let value = self.value(depth + 1)?;
            if let Json::Object(members) = &mut object {
                match members.iter_mut().find(|(member, _)| member.as_slice() == name.as_bytes()) {
                    Some((_, existing)) => *existing = value,
                    None => members.push((name.as_bytes().to_vec(), value)),
                }
            }
            self.skip_space();
            if self.consume(b"}") {
                return Some(object);
            }
            if !self.consume(b",") {
                return None;
            }
        }
    }

    fn array(&mut self, depth: usize) -> Option<Json> {
        self.position += 1;
        let mut items = Vec::new();
        self.skip_space();
        if self.consume(b"]") {
            return Some(Json::Array(items));
        }
        loop {
            items.push(self.value(depth + 1)?);
            self.skip_space();
            if self.consume(b"]") {
                return Some(Json::Array(items));
            }
            if !self.consume(b",") {
                return None;
            }
        }
    }

    fn hex4(&mut self) -> Option<u32> {
        let digits = self.text.get(self.position..self.position + 4)?;
        self.position += 4;
        digits.iter().try_fold(0u32, |value, &digit| Some(value << 4 | (digit as char).to_digit(16)?))
    }

    fn string(&mut self) -> Option<Secret> {
        self.position += 1;
        let mut text = Secret::new();
        while self.position < self.text.len() {
            let c = self.text[self.position];
            self.position += 1;
            if c == b'"' {
                return Some(text);
            }
            if c < 0x20 {
                return None;
            }
            if c != b'\\' {
                // The bytes up to the next quote, escape or control character at once.
                let end = self.text[self.position..]
                    .iter()
                    .position(|&b| b == b'"' || b == b'\\' || b < 0x20)
                    .map_or(self.text.len(), |at| self.position + at);
                text.push(&self.text[self.position - 1..end]);
                self.position = end;
                continue;
            }
            let escape = *self.text.get(self.position)?;
            self.position += 1;
            match escape {
                b'"' | b'\\' | b'/' => text.push(&[escape]),
                b'b' => text.push(b"\x08"),
                b'f' => text.push(b"\x0c"),
                b'n' => text.push(b"\n"),
                b'r' => text.push(b"\r"),
                b't' => text.push(b"\t"),
                b'u' => {
                    let mut code = self.hex4()?;
                    if (0xD800..0xDC00).contains(&code) {
                        if !self.consume(b"\\u") {
                            return None;
                        }
                        let low = self.hex4()?;
                        if !(0xDC00..0xE000).contains(&low) {
                            return None;
                        }
                        code = 0x10000 + ((code - 0xD800) << 10) + (low - 0xDC00);
                    } else if (0xDC00..0xE000).contains(&code) {
                        return None;
                    }
                    let mut buffer = [0u8; 4];
                    let encoded = char::from_u32(code)?.encode_utf8(&mut buffer);
                    text.push(encoded.as_bytes());
                }
                _ => return None,
            }
        }
        None
    }

    fn number(&mut self) -> Option<Json> {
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
        // ASCII by now; too large a number reads as infinite, too small as zero.
        let number = std::str::from_utf8(&self.text[start..self.position]).ok()?;
        number.parse::<f64>().ok().map(Json::Number)
    }

    fn digits(&mut self) -> usize {
        let from = self.position;
        while self.position < self.text.len() && self.text[self.position].is_ascii_digit() {
            self.position += 1;
        }
        self.position - from
    }
}

fn write_string(out: &mut Secret, text: &[u8]) {
    out.push(b"\"");
    let mut start = 0;
    for (at, &c) in text.iter().enumerate() {
        let escape: &[u8] = match c {
            b'"' => b"\\\"",
            b'\\' => b"\\\\",
            0x08 => b"\\b",
            0x0C => b"\\f",
            b'\n' => b"\\n",
            b'\r' => b"\\r",
            b'\t' => b"\\t",
            c if c < 0x20 => {
                out.push(&text[start..at]);
                out.push(format!("\\u{:04x}", c).as_bytes());
                start = at + 1;
                continue;
            }
            _ => continue,
        };
        out.push(&text[start..at]);
        out.push(escape);
        start = at + 1;
    }
    out.push(&text[start..]);
    out.push(b"\"");
}

// null for NaN or infinity; whole numbers below 2^53 without a fraction;
// others as short as they read back, fixed or with an exponent, whichever
// is shorter.
fn write_number(out: &mut Secret, value: f64) {
    if !value.is_finite() {
        out.push(b"null");
    } else if value == value.trunc() && value.abs() < 9_007_199_254_740_992.0 {
        out.push((value as i64).to_string().as_bytes());
    } else {
        out.push(shortest(value).as_bytes());
    }
}

fn shortest(value: f64) -> String {
    let fixed = format!("{value}");
    let scientific = format!("{value:e}");
    let scientific = match scientific.split_once('e') {
        Some((mantissa, exponent)) => {
            let (sign, digits) = match exponent.strip_prefix('-') {
                Some(digits) => ('-', digits),
                None => ('+', exponent),
            };
            format!("{mantissa}e{sign}{digits:0>2}")
        }
        None => scientific,
    };
    if scientific.len() < fixed.len() { scientific } else { fixed }
}

fn write(out: &mut Secret, value: &Json) {
    match value {
        Json::Null => out.push(b"null"),
        Json::Bool(true) => out.push(b"true"),
        Json::Bool(false) => out.push(b"false"),
        Json::Number(number) => write_number(out, *number),
        Json::String(text) => write_string(out, text.as_bytes()),
        Json::Array(items) => {
            out.push(b"[");
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(b",");
                }
                write(out, item);
            }
            out.push(b"]");
        }
        Json::Object(members) => {
            out.push(b"{");
            for (i, (name, item)) in members.iter().enumerate() {
                if i > 0 {
                    out.push(b",");
                }
                write_string(out, name);
                out.push(b":");
                write(out, item);
            }
            out.push(b"}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(value: &Json) -> String {
        String::from_utf8(value.serialize().as_bytes().to_vec()).unwrap()
    }

    #[test]
    fn members_keep_their_order_and_a_repeated_name_its_place() {
        let value = Json::parse(br#"{"b":1,"a":[true,false,null],"b":"x"}"#).unwrap();
        assert_eq!(text(&value), r#"{"b":"x","a":[true,false,null]}"#);
        let mut built = Json::object([("type", "start".into()), ("pid", 42i64.into())]);
        built.insert("type", "stop".into());
        built.insert("new", Json::Null);
        assert_eq!(text(&built), r#"{"type":"stop","pid":42,"new":null}"#);
    }

    #[test]
    fn strings_escape_what_json_needs_and_keep_other_bytes() {
        let value = Json::bytes(b"q\"b\\s\x08\x0c\n\r\t\x01\x7f\xc3\xa9\xff/");
        assert_eq!(value.serialize().as_bytes(), b"\"q\\\"b\\\\s\\b\\f\\n\\r\\t\\u0001\x7f\xc3\xa9\xff/\"");
        let parsed = Json::parse(b"\"\\u00e9\\ud83d\\ude00\\/\\u0000\xff\"").unwrap();
        assert_eq!(parsed.to_bytes(), b"\xc3\xa9\xf0\x9f\x98\x80/\x00\xff");
        assert!(Json::parse(b"\"\\ud800\"").is_none());
        assert!(Json::parse(b"\"\\udc00\"").is_none());
        assert!(Json::parse(b"\"a\nb\"").is_none());
        assert!(Json::parse(b"\"\\x\"").is_none());
    }

    #[test]
    fn numbers_read_and_write_as_they_always_have() {
        for (input, output) in [
            ("0", "0"),
            ("-0", "0"),
            ("42", "42"),
            ("2.5", "2.5"),
            ("1e3", "1000"),
            ("1E+21", "1e+21"),
            ("1e-7", "1e-07"),
            ("9007199254740993", "9007199254740992"),
            ("1e400", "null"),
        ] {
            assert_eq!(text(&Json::parse(input.as_bytes()).unwrap()), output, "{input}");
        }
        for bad in ["01", "1.", ".5", "-", "1e", "+1", "0x1"] {
            assert!(Json::parse(bad.as_bytes()).is_none(), "{bad}");
        }
        assert_eq!(Json::parse(b"2.5").unwrap().to_int(), 3);
        assert_eq!(Json::parse(b"-2.5").unwrap().to_int(), -3);
        assert_eq!(Json::parse(b"1e300").unwrap().to_int(), i64::MAX);
        assert_eq!(Json::parse(b"\"2\"").unwrap().to_int(), 0);
    }

    #[test]
    fn documents_are_one_value_with_space_around_it() {
        assert!(Json::parse(b" {\"a\" : [ 1 , 2 ] } \r\n").is_some());
        assert!(Json::parse(b"{} {}").is_none());
        assert!(Json::parse(b"truex").is_none());
        assert!(Json::parse(b"").is_none());
        assert!(Json::parse(b"{\"a\" 1}").is_none());
        assert!(Json::parse(b"[1,]").is_none());
        let deep = "[".repeat(1025) + &"]".repeat(1025);
        assert!(Json::parse(deep.as_bytes()).is_some());
        let deeper = "[".repeat(1026) + &"]".repeat(1026);
        assert!(Json::parse(deeper.as_bytes()).is_none());
    }

    #[test]
    fn reads_of_the_wrong_kind_give_nothing() {
        let value = Json::parse(br#"{"s":"x","b":true,"n":1,"a":["p",2]}"#).unwrap();
        assert_eq!(value.get("s").to_text(), "x");
        assert_eq!(value.get("n").to_text(), "");
        assert!(value.get("b").to_bool());
        assert!(!value.get("s").to_bool());
        assert!(value.get("missing").is_null());
        assert_eq!(value.get("a").as_array().len(), 2);
        assert!(value.get("s").as_array().is_empty());
        assert!(Json::from("x").get("s").is_null());
    }
}
