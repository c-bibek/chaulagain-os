// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! JSON, read as the rest of the desktop reads it: strict RFC 8259 with
//! at most 1024 levels of nesting, strings kept as the bytes they hold, a
//! key given twice taking its last value, and numbers too large for a
//! double read as infinite. What the session needs of a document is the
//! strings of an object.

const MAXIMUM_DEPTH: usize = 1024;

#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Null,
    Bool(bool),
    Number,
    String(Vec<u8>),
    Array(Vec<Value>),
    Object(Vec<(Vec<u8>, Value)>),
}

impl Value {
    /// The document in `text`; nothing when it is not one value alone.
    pub fn parse(text: &[u8]) -> Option<Value> {
        let mut parser = Parser { text, position: 0 };
        let value = parser.value(0)?;
        parser.skip_space();
        (parser.position == text.len()).then_some(value)
    }

    pub fn is_object(&self) -> bool {
        matches!(self, Value::Object(_))
    }

    /// The string a member of an object holds; empty for anything else.
    pub fn string_member(&self, key: &str) -> Vec<u8> {
        let Value::Object(members) = self else { return Vec::new() };
        match members.iter().find(|(name, _)| name == key.as_bytes()) {
            Some((_, Value::String(text))) => text.clone(),
            _ => Vec::new(),
        }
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
            return true;
        }
        false
    }

    fn peek(&self) -> Option<u8> {
        self.text.get(self.position).copied()
    }

    fn value(&mut self, depth: usize) -> Option<Value> {
        if depth > MAXIMUM_DEPTH {
            return None;
        }
        self.skip_space();
        match self.peek()? {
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
        let mut members: Vec<(Vec<u8>, Value)> = Vec::new();
        self.skip_space();
        if self.consume(b"}") {
            return Some(Value::Object(members));
        }
        loop {
            self.skip_space();
            if self.peek() != Some(b'"') {
                return None;
            }
            let key = self.string();
            self.skip_space();
            let key = key?;
            if !self.consume(b":") {
                return None;
            }
            let value = self.value(depth + 1)?;
            match members.iter_mut().find(|(name, _)| *name == key) {
                Some(member) => member.1 = value,
                None => members.push((key, value)),
            }
            self.skip_space();
            if self.consume(b"}") {
                return Some(Value::Object(members));
            }
            if !self.consume(b",") {
                return None;
            }
        }
    }

    fn array(&mut self, depth: usize) -> Option<Value> {
        self.position += 1;
        let mut items = Vec::new();
        self.skip_space();
        if self.consume(b"]") {
            return Some(Value::Array(items));
        }
        loop {
            items.push(self.value(depth + 1)?);
            self.skip_space();
            if self.consume(b"]") {
                return Some(Value::Array(items));
            }
            if !self.consume(b",") {
                return None;
            }
        }
    }

    fn hex4(&mut self) -> Option<u32> {
        let digits = self.text.get(self.position..self.position + 4)?;
        let mut value = 0;
        for &c in digits {
            self.position += 1;
            value = (value << 4) | (c as char).to_digit(16)?;
        }
        Some(value)
    }

    fn string(&mut self) -> Option<Vec<u8>> {
        self.position += 1;
        let mut text = Vec::new();
        while let Some(c) = self.peek() {
            self.position += 1;
            match c {
                b'"' => return Some(text),
                0..0x20 => return None,
                b'\\' => {}
                _ => {
                    text.push(c);
                    continue;
                }
            }
            let escape = self.peek()?;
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
                        let low = self.hex4().filter(|low| (0xdc00..0xe000).contains(low))?;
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

    fn digits(&mut self) -> usize {
        let from = self.position;
        while self.peek().is_some_and(|c| c.is_ascii_digit()) {
            self.position += 1;
        }
        self.position - from
    }

    // The number's form only: every number of a valid form reads, those too
    // large for a double as infinite.
    fn number(&mut self) -> Option<Value> {
        if self.peek() == Some(b'-') {
            self.position += 1;
        }
        let integer_start = self.position;
        let integer_digits = self.digits();
        if integer_digits == 0 || (integer_digits > 1 && self.text[integer_start] == b'0') {
            return None;
        }
        if self.peek() == Some(b'.') {
            self.position += 1;
            if self.digits() == 0 {
                return None;
            }
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            self.position += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.position += 1;
            }
            if self.digits() == 0 {
                return None;
            }
        }
        Some(Value::Number)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_objects_as_the_desktop_does() {
        let document = Value::parse(b" {\"DISPLAY\": \":1\", \"XAUTHORITY\":\"/a\\/b\", \"n\": -1.5e3, \"DISPLAY\": \":2\"}\n").unwrap();
        assert!(document.is_object());
        assert_eq!(document.string_member("DISPLAY"), b":2");
        assert_eq!(document.string_member("XAUTHORITY"), b"/a/b");
        assert_eq!(document.string_member("n"), b"");
        assert_eq!(document.string_member("missing"), b"");
        assert_eq!(Value::parse(b"\"\\u00e9\\ud83d\\ude00\"").unwrap(), Value::String("é😀".as_bytes().to_vec()));
        assert_eq!(Value::parse(b"1e400"), Some(Value::Number));
        assert_eq!(Value::parse(b"[\"\xff\"]"), Some(Value::Array(vec![Value::String(vec![0xff])])));
        for bad in [&b""[..], b"{", b"{} x", b"01", b"1.", b"\"\\ud800\"", b"\"\\udc00\"", b"\"a\nb\"", b"{'a':1}", b"[1,]", b"\x0b1"] {
            assert_eq!(Value::parse(bad), None, "{}", String::from_utf8_lossy(bad));
        }
        let deep = format!("{}{}", "[".repeat(1025), "]".repeat(1025));
        assert_eq!(Value::parse(deep.as_bytes()).map(|_| ()), Some(()));
        let deeper = format!("{}{}", "[".repeat(1026), "]".repeat(1026));
        assert_eq!(Value::parse(deeper.as_bytes()), None);
    }
}
