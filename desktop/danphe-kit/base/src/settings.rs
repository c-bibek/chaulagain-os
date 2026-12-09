// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Settings files, read: INI files in the common desktop dialect that
//! Danphe's programs keep in ~/.config/danphe. Keys outside a group are in
//! [General], a key is named "group/key", names may hold %XX escapes and
//! values C-style ones, a comma makes a list, and @Invalid() is an empty
//! list. Values in forms not understood here read as missing.
//!
//! Text that is not UTF-8 is read a byte at a time, each byte the character
//! of that number; what comes out is UTF-8, a character that cannot be
//! replaced by U+FFFD.

use std::collections::BTreeMap;

/// A settings file as it was when read.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Settings {
    // The raw value, as written after '=', by "group/key".
    values: BTreeMap<String, Vec<u8>>,
}

// A value as read: a string, a list, or one of the @ forms.
#[derive(Debug, PartialEq)]
pub(crate) enum Value {
    Missing,
    Invalid,
    String(String),
    List(Vec<String>),
    // @Size, @Point, @Rect, @Variant and @DateTime: no string.
    Other,
}

impl Settings {
    /// Reads the file; a missing or unreadable one is empty.
    pub fn read(path: &str) -> Self {
        Self::parse(&std::fs::read(path).unwrap_or_default())
    }

    /// The settings in a file's contents.
    pub fn parse(contents: &[u8]) -> Self {
        let mut values = BTreeMap::new();
        parse_file(contents, &mut values);
        Settings { values }
    }

    pub fn contains(&self, key: &str) -> bool {
        self.values.contains_key(key)
    }

    /// The string, or the one string of a list; `fallback` when the key is
    /// missing or holds something else.
    pub fn string_value(&self, key: &str, fallback: &str) -> String {
        match self.value(key) {
            Value::String(string) => string,
            Value::List(list) if list.len() == 1 => list.into_iter().next().unwrap_or_default(),
            _ => fallback.to_owned(),
        }
    }

    /// The list, a string as a list of one, and none for @Invalid();
    /// `fallback` when the key is missing or holds something else.
    pub fn string_list_value(&self, key: &str, fallback: &[String]) -> Vec<String> {
        match self.value(key) {
            Value::List(list) => list,
            Value::String(string) => vec![string],
            Value::Invalid => Vec::new(),
            _ => fallback.to_vec(),
        }
    }

    fn value(&self, key: &str) -> Value {
        match self.values.get(key) {
            Some(raw) => parse_raw(raw),
            None => Value::Missing,
        }
    }
}

// One character from UTF-8 at `*at`, which moves past it; a malformed byte
// stands for itself.
pub(crate) fn decode_utf8(text: &[u8], at: &mut usize) -> u32 {
    let first = text[*at];
    let length = if first < 0x80 {
        1
    } else if first >> 5 == 6 {
        2
    } else if first >> 4 == 14 {
        3
    } else if first >> 3 == 30 {
        4
    } else {
        0
    };
    if length == 0 || *at + length > text.len() {
        *at += 1;
        return u32::from(first);
    }
    let mut c = if length == 1 { u32::from(first) } else { u32::from(first & (0xFF >> (length + 1))) };
    for k in 1..length {
        let byte = text[*at + k];
        if byte & 0xC0 != 0x80 {
            *at += 1;
            return u32::from(first);
        }
        c = (c << 6) | u32::from(byte & 0x3F);
    }
    *at += length;
    c
}

fn append_utf8(out: &mut Vec<u8>, c: u32) {
    if c < 0x80 {
        out.push(c as u8);
    } else if c < 0x800 {
        out.extend([0xC0 | (c >> 6) as u8, 0x80 | (c & 0x3F) as u8]);
    } else if c < 0x10000 {
        out.extend([0xE0 | (c >> 12) as u8, 0x80 | ((c >> 6) & 0x3F) as u8, 0x80 | (c & 0x3F) as u8]);
    } else {
        out.extend([
            0xF0 | (c >> 18) as u8,
            0x80 | ((c >> 12) & 0x3F) as u8,
            0x80 | ((c >> 6) & 0x3F) as u8,
            0x80 | (c & 0x3F) as u8,
        ]);
    }
}

// UTF-16 units, the units keys and values are escaped by.
pub(crate) fn utf16(text: &[u8]) -> Vec<u16> {
    let mut units = Vec::with_capacity(text.len());
    let mut at = 0;
    while at < text.len() {
        let c = decode_utf8(text, &mut at);
        if c > 0xFFFF {
            units.push((0xD800 + ((c - 0x10000) >> 10)) as u16);
            units.push((0xDC00 + ((c - 0x10000) & 0x3FF)) as u16);
        } else {
            units.push(c as u16);
        }
    }
    units
}

fn from_utf16(units: &[u16]) -> Vec<u8> {
    let mut out = Vec::with_capacity(units.len());
    let mut i = 0;
    while i < units.len() {
        let mut c = u32::from(units[i]);
        if (0xD800..0xDC00).contains(&c) && i + 1 < units.len() && (0xDC00..0xE000).contains(&units[i + 1]) {
            c = 0x10000 + ((c - 0xD800) << 10) + (u32::from(units[i + 1]) - 0xDC00);
            i += 1;
        }
        append_utf8(&mut out, c);
        i += 1;
    }
    out
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

pub(crate) fn hex_value(c: u8) -> Option<u32> {
    (c as char).to_digit(16)
}

// "\" for "/", %XX and %UXXXX for the units they name.
fn unescape_key(key: &[u8]) -> String {
    let units = utf16(key);
    let mut result: Vec<u16> = Vec::with_capacity(units.len());
    let mut i = 0;
    while i < units.len() {
        let unit = units[i];
        if unit == u16::from(b'\\') {
            result.push(u16::from(b'/'));
            i += 1;
            continue;
        }
        if unit != u16::from(b'%') || i == units.len() - 1 {
            result.push(unit);
            i += 1;
            continue;
        }
        let (first, digits) = if units[i + 1] == u16::from(b'U') { (i + 2, 4) } else { (i + 1, 2) };
        if first + digits > units.len() {
            result.push(u16::from(b'%'));
            i += 1;
            continue;
        }
        let value = units[first..first + digits].iter().try_fold(0u32, |value, &digit| {
            let digit = if digit < 0x80 { hex_value(digit as u8) } else { None };
            digit.map(|digit| value * 16 + digit)
        });
        match value {
            Some(value) => {
                result.push(value as u16);
                i = first + digits;
            }
            None => {
                result.push(u16::from(b'%'));
                i += 1;
            }
        }
    }
    text(&from_utf16(&result))
}

// Undoes the C-style escaping: the value as UTF-16 units, or the list its
// commas made of it.
fn unescape_value(raw: &[u8]) -> Result<Vec<Vec<u16>>, Vec<u16>> {
    const ESCAPES: [(u8, u8); 11] = [
        (b'a', 0x07),
        (b'b', 0x08),
        (b'f', 0x0C),
        (b'n', b'\n'),
        (b'r', b'\r'),
        (b't', b'\t'),
        (b'v', 0x0B),
        (b'"', b'"'),
        (b'?', b'?'),
        (b'\'', b'\''),
        (b'\\', b'\\'),
    ];
    let space = |unit: u16| unit == u16::from(b' ') || unit == u16::from(b'\t');

    let mut string: Vec<u16> = Vec::new();
    let mut list: Option<Vec<Vec<u16>>> = None;
    let mut in_quotes = false;
    let mut current_quoted = false;
    let mut chop_limit = 0;
    let mut i = 0;

    let skip_spaces = |i: &mut usize, string: &Vec<u16>, chop_limit: &mut usize| {
        while *i < raw.len() && (raw[*i] == b' ' || raw[*i] == b'\t') {
            *i += 1;
        }
        *chop_limit = string.len();
    };
    let chop_trailing_spaces = |string: &mut Vec<u16>, chop_limit: usize| {
        while string.len() > chop_limit && string.last().is_some_and(|&unit| space(unit)) {
            string.pop();
        }
    };

    skip_spaces(&mut i, &string, &mut chop_limit);
    while i < raw.len() {
        let c = raw[i];
        if c == b'\\' {
            i += 1;
            if i >= raw.len() {
                break;
            }
            let escape = raw[i];
            i += 1;
            if let Some(&(_, value)) = ESCAPES.iter().find(|(name, _)| *name == escape) {
                string.push(u16::from(value));
                continue;
            }
            if escape == b'x' || (b'0'..=b'7').contains(&escape) {
                let hex = escape == b'x';
                let mut value: u16 = if hex { 0 } else { u16::from(escape - b'0') };
                if hex && (i >= raw.len() || hex_value(raw[i]).is_none()) {
                    continue;
                }
                while i < raw.len() {
                    let digit = if hex {
                        hex_value(raw[i])
                    } else {
                        (b'0'..=b'7').contains(&raw[i]).then(|| u32::from(raw[i] - b'0'))
                    };
                    let Some(digit) = digit else { break };
                    value = value.wrapping_mul(if hex { 16 } else { 8 }).wrapping_add(digit as u16);
                    i += 1;
                }
                string.push(value);
            } else if (escape == b'\n' || escape == b'\r')
                && i < raw.len()
                && (raw[i] == b'\n' || raw[i] == b'\r')
                && raw[i] != escape
            {
                i += 1;
            }
            chop_limit = string.len();
            continue;
        }
        if c == b'"' {
            i += 1;
            current_quoted = true;
            in_quotes = !in_quotes;
            if !in_quotes {
                skip_spaces(&mut i, &string, &mut chop_limit);
            }
            continue;
        }
        if c == b',' && !in_quotes {
            if !current_quoted {
                chop_trailing_spaces(&mut string, chop_limit);
            }
            list.get_or_insert_with(Vec::new).push(std::mem::take(&mut string));
            current_quoted = false;
            i += 1;
            skip_spaces(&mut i, &string, &mut chop_limit);
            continue;
        }
        let mut j = i + 1;
        while j < raw.len() && !matches!(raw[j], b'\\' | b'"' | b',') {
            j += 1;
        }
        string.extend(utf16(&raw[i..j]));
        i = j;
    }
    if !current_quoted {
        chop_trailing_spaces(&mut string, chop_limit);
    }
    match list {
        Some(mut list) => {
            list.push(string);
            Ok(list)
        }
        None => Err(string),
    }
}

// "@Size(1 2)" and the like: `count` integers, spaces before each.
fn parse_numbers(text: &[u8], count: usize) -> bool {
    let mut at = 0;
    for _ in 0..count {
        while at < text.len() && text[at] == b' ' {
            at += 1;
        }
        let start = at;
        if at < text.len() && text[at] == b'-' {
            at += 1;
        }
        let digits = at;
        while at < text.len() && text[at].is_ascii_digit() {
            at += 1;
        }
        if at == digits || std::str::from_utf8(&text[start..at]).ok().and_then(|n| n.parse::<i32>().ok()).is_none() {
            return false;
        }
    }
    true
}

fn parse_string(units: &[u16]) -> Value {
    let bytes = from_utf16(units);
    if !bytes.starts_with(b"@") {
        return Value::String(text(&bytes));
    }
    if bytes.ends_with(b")") {
        let inner = |prefix: usize| &bytes[prefix..bytes.len() - 1];
        if bytes.starts_with(b"@ByteArray(") {
            // Latin-1 bytes.
            let latin1: Vec<u8> = units[11..units.len() - 1].iter().map(|&unit| unit as u8).collect();
            return Value::String(text(&latin1));
        }
        if bytes.starts_with(b"@String(") {
            return Value::String(text(inner(8)));
        }
        if bytes == b"@Invalid()" {
            return Value::Invalid;
        }
        if (bytes.starts_with(b"@Size(") && parse_numbers(inner(6), 2))
            || (bytes.starts_with(b"@Point(") && parse_numbers(inner(7), 2))
            || (bytes.starts_with(b"@Rect(") && parse_numbers(inner(6), 4))
            || bytes.starts_with(b"@Variant(")
            || bytes.starts_with(b"@DateTime(")
        {
            return Value::Other;
        }
    }
    Value::String(text(if bytes.starts_with(b"@@") { &bytes[1..] } else { &bytes }))
}

pub(crate) fn parse_raw(raw: &[u8]) -> Value {
    match unescape_value(raw) {
        Err(string) => parse_string(&string),
        Ok(list) => Value::List(
            list.iter()
                .map(|item| match parse_string(item) {
                    Value::String(string) => string,
                    _ => text(&from_utf16(item)),
                })
                .collect(),
        ),
    }
}

fn trimmed(text: &[u8]) -> &[u8] {
    let start = text.iter().position(|&c| c != b' ' && c != b'\t').unwrap_or(text.len());
    let end = text.iter().rposition(|&c| c != b' ' && c != b'\t').map_or(start, |end| end + 1);
    &text[start..end.max(start)]
}

fn find(text: &[u8], byte: u8, from: usize) -> Option<usize> {
    text.get(from..)?.iter().position(|&c| c == byte).map(|at| at + from)
}

pub(crate) fn parse_file(contents: &[u8], values: &mut BTreeMap<String, Vec<u8>>) {
    let mut section = String::new();
    let mut position = 0;
    while position < contents.len() {
        let end = find(contents, b'\n', position).unwrap_or(contents.len());
        let mut line = contents[position..end].to_vec();
        position = end + 1;
        // A value continues on the next line after an escaped line break.
        while !line.is_empty() {
            let end = line.len() - usize::from(line.last() == Some(&b'\r'));
            let backslashes = line[..end].iter().rev().take_while(|&&c| c == b'\\').count();
            if backslashes % 2 == 0 || position >= contents.len() {
                break;
            }
            let next = find(contents, b'\n', position).unwrap_or(contents.len());
            line.push(b'\n');
            line.extend_from_slice(&contents[position..next]);
            position = next + 1;
        }
        if line.last() == Some(&b'\r') {
            line.pop();
        }

        let Some(start) = line.iter().position(|&c| c != b' ' && c != b'\t') else { continue };
        if line[start] == b';' || line[start] == b'#' {
            continue;
        }
        if line[start] == b'[' {
            let close = find(&line, b']', start).unwrap_or(line.len());
            let name = trimmed(&line[start + 1..close]);
            section = if name.eq_ignore_ascii_case(b"general") {
                String::new()
            } else if name.eq_ignore_ascii_case(b"%general") {
                format!("{}/", text(&name[1..]))
            } else {
                format!("{}/", unescape_key(name))
            };
            continue;
        }
        let Some(equals) = find(&line, b'=', start) else { continue };
        let key = format!("{section}{}", unescape_key(trimmed(&line[start..equals])));
        values.insert(key, line[equals + 1..].to_vec());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings(contents: &str) -> Settings {
        Settings::parse(contents.as_bytes())
    }

    #[test]
    fn reads_groups_and_keys() {
        let s = settings("top=1\n[General]\nmore=2\n[Language]\nlanguage = de_DE\n; comment\n# other\n[a%20b]\nc%2Fd=x\n");
        assert_eq!(s.string_value("top", ""), "1");
        assert_eq!(s.string_value("more", ""), "2");
        assert_eq!(s.string_value("Language/language", ""), "de_DE");
        assert_eq!(s.string_value("a b/c/d", ""), "x");
        assert_eq!(s.string_value("missing", "fallback"), "fallback");
        assert!(s.contains("Language/language"));
    }

    #[test]
    fn reads_lists_and_escapes() {
        let s = settings(
            "[Language]\npreferredLanguages=de, \"fr, CA\" , en\none=only\nnone=@Invalid()\nsize=@Size(1 2)\n\
             escaped=\"a\\tb\\x41\\101\"\nbytes=@ByteArray(abc)\nat=@@x\nstring=@String(@x)\n",
        );
        assert_eq!(s.string_list_value("Language/preferredLanguages", &[]), ["de", "fr, CA", "en"]);
        assert_eq!(s.string_list_value("Language/one", &[]), ["only"]);
        assert!(s.string_list_value("Language/none", &["x".into()]).is_empty());
        assert_eq!(s.string_list_value("Language/size", &["x".into()]), ["x"]);
        assert_eq!(s.string_value("Language/size", "f"), "f");
        assert_eq!(s.string_value("Language/escaped", ""), "a\tbAA");
        assert_eq!(s.string_value("Language/bytes", ""), "abc");
        assert_eq!(s.string_value("Language/at", ""), "@x");
        assert_eq!(s.string_value("Language/string", ""), "@x");
        assert_eq!(s.string_value("Language/preferredLanguages", "f"), "f");
    }

    #[test]
    fn continues_values_over_escaped_line_breaks() {
        let s = settings("[G]\nkey=one\\\r\ntwo\nnext=3\n");
        assert_eq!(s.string_value("G/key", ""), "onetwo");
        assert_eq!(s.string_value("G/next", ""), "3");
    }

    #[test]
    fn reads_bytes_that_are_not_utf8_one_by_one() {
        let s = Settings::parse(b"[G]\nkey=caf\xe9\n");
        assert_eq!(s.string_value("G/key", ""), "caf\u{e9}");
    }
}
