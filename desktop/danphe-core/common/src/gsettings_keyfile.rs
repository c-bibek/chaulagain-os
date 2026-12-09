// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! INI files several programs share, read and changed a group at a time:
//! the lines a change doesn't touch stay byte for byte as they were.
//!
//! The session runs GLib's settings with their keyfile backend: settings
//! at /a/b/ live in group [a/b] of ~/.config/glib-2.0/settings/keyfile,
//! each value written as GVariant text, and a missing key means the
//! schema's default. [`gsettings`] reads and writes those values.

use std::collections::BTreeMap;

/// The raw text after '=' for every key of a group.
pub type Group = BTreeMap<String, String>;

fn is_space(c: u8) -> bool {
    matches!(c, b' ' | b'\t' | b'\n' | b'\x0b' | b'\x0c' | b'\r')
}

fn trimmed(text: &[u8]) -> &[u8] {
    let start = text.iter().position(|&c| !is_space(c)).unwrap_or(text.len());
    let end = text.iter().rposition(|&c| !is_space(c)).map_or(start, |end| end + 1);
    &text[start..end.max(start)]
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

// The file's lines without their line breaks, the empty ones at the end
// left out.
fn read_lines(path: &str) -> Vec<Vec<u8>> {
    let Ok(contents) = std::fs::read(path) else { return Vec::new() };
    let mut lines: Vec<Vec<u8>> = contents.split(|&c| c == b'\n').map(<[u8]>::to_vec).collect();
    while lines.last().is_some_and(Vec::is_empty) {
        lines.pop();
    }
    lines
}

fn is_group_header(line: &[u8]) -> bool {
    line.first() == Some(&b'[')
}

/// Line-preserving access to an INI-style file.
pub mod keyfile {
    use super::*;

    /// The raw text after '=' for every key, by group.
    pub fn read(path: &str) -> BTreeMap<String, Group> {
        let mut groups: BTreeMap<String, Group> = BTreeMap::new();
        let mut current: Option<String> = None;
        for raw in read_lines(path) {
            let line = trimmed(&raw);
            if is_group_header(line) {
                current = match line.iter().position(|&c| c == b']') {
                    Some(end) if end > 0 => {
                        let name = text(&line[1..end]);
                        groups.entry(name.clone()).or_default();
                        Some(name)
                    }
                    _ => None,
                };
                continue;
            }
            let Some(group) = &current else { continue };
            if line.starts_with(b"#") || line.starts_with(b";") {
                continue;
            }
            if let Some(equals) = line.iter().position(|&c| c == b'=').filter(|&at| at > 0) {
                let key = text(trimmed(&line[..equals]));
                let value = text(trimmed(&line[equals + 1..]));
                groups.entry(group.clone()).or_default().insert(key, value);
            }
        }
        groups
    }

    /// Replaces or appends the given keys of one group, the group appended
    /// when missing. True only when the file changed.
    pub fn write_group(path: &str, group: &str, values: &Group) -> bool {
        let mut lines = read_lines(path);
        let mut pending = values.clone();
        let header = format!("[{group}]");
        let mut changed = false;
        let mut group_end: Option<usize> = None;
        let mut in_group = false;
        let mut group_found = false;
        for i in 0..lines.len() {
            let line = trimmed(&lines[i]).to_vec();
            if is_group_header(&line) {
                if in_group {
                    group_end = Some(i);
                    break;
                }
                in_group = line == header.as_bytes();
                group_found = group_found || in_group;
                continue;
            }
            if !in_group {
                continue;
            }
            let Some(equals) = line.iter().position(|&c| c == b'=').filter(|&at| at > 0) else { continue };
            let key = text(trimmed(&line[..equals]));
            let Some(value) = pending.remove(&key) else { continue };
            if trimmed(&line[equals + 1..]) != value.as_bytes() {
                lines[i] = format!("{key}={value}").into_bytes();
                changed = true;
            }
        }
        if in_group && group_end.is_none() {
            group_end = Some(lines.len());
        }

        let added: Vec<Vec<u8>> = pending.iter().map(|(key, value)| format!("{key}={value}").into_bytes()).collect();
        if !group_found {
            if !lines.is_empty() {
                lines.push(Vec::new());
            }
            lines.push(header.into_bytes());
            lines.extend(added);
            changed = true;
        } else if !added.is_empty() {
            // The blank line before the next group stays after the new keys.
            let mut insert_at = group_end.unwrap_or(lines.len());
            while insert_at > 0 && trimmed(&lines[insert_at - 1]).is_empty() {
                insert_at -= 1;
            }
            lines.splice(insert_at..insert_at, added);
            changed = true;
        }

        if !changed {
            return false;
        }
        let mut contents = lines.join(&b'\n');
        contents.push(b'\n');
        // GLib replaces the file atomically too; a partial write would read
        // as empty.
        danphe_base::file::write_atomically(path, contents).is_ok()
    }
}

/// GLib's settings in the session's keyfile.
pub mod gsettings {
    use super::*;

    /// A value to write.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum Value {
        Bool(bool),
        Int(i32),
        String(String),
        StringList(Vec<String>),
    }

    /// Where the session's settings library keeps its settings.
    pub fn path() -> String {
        format!("{}/glib-2.0/settings/keyfile", danphe_base::paths::config_home())
    }

    pub fn read() -> BTreeMap<String, Group> {
        keyfile::read(&path())
    }

    /// Writes the values as GVariant text; true only when the file changed.
    pub fn write_group(group: &str, values: &BTreeMap<String, Value>) -> bool {
        write_group_at(&path(), group, values)
    }

    /// [`write_group`] into the keyfile at `path`.
    pub fn write_group_at(path: &str, group: &str, values: &BTreeMap<String, Value>) -> bool {
        let text: Group = values
            .iter()
            .map(|(key, value)| {
                let text = match value {
                    Value::Bool(flag) => bool_value(*flag),
                    Value::Int(number) => int_value(*number),
                    Value::String(string) => string_value(string),
                    Value::StringList(list) => string_list_value(list),
                };
                (key.clone(), text)
            })
            .collect();
        keyfile::write_group(path, group, &text)
    }

    fn append_utf8(out: &mut Vec<u8>, code: u32) {
        match char::from_u32(code) {
            Some(c) => out.extend_from_slice(c.encode_utf8(&mut [0; 4]).as_bytes()),
            None => out.extend_from_slice("\u{fffd}".as_bytes()),
        }
    }

    // strtoul(3) in base 16 over the whole text.
    fn hex_number(text: &[u8]) -> Option<u64> {
        let mut at = text.iter().position(|&c| !is_space(c)).unwrap_or(text.len());
        let negative = text.get(at) == Some(&b'-');
        if matches!(text.get(at), Some(b'+' | b'-')) {
            at += 1;
        }
        if text.len() > at + 2 && text[at] == b'0' && text[at + 1] | 0x20 == b'x' && text[at + 2].is_ascii_hexdigit()
        {
            at += 2;
        }
        let digits = &text[at..];
        if digits.is_empty() || !digits.iter().all(u8::is_ascii_hexdigit) {
            return None;
        }
        let value = digits
            .iter()
            .try_fold(0u64, |value, &c| value.checked_mul(16)?.checked_add(u64::from((c as char).to_digit(16)?)));
        // An overflow reads as the largest number.
        let value = value.unwrap_or(u64::MAX);
        Some(if negative { value.wrapping_neg() } else { value })
    }

    // One quoted GVariant string at text[*at], *at moving past it.
    fn parse_string(text: &[u8], at: &mut usize) -> Option<Vec<u8>> {
        let quote = *text.get(*at)?;
        if quote != b'\'' && quote != b'"' {
            return None;
        }
        let mut result = Vec::new();
        *at += 1;
        while *at < text.len() {
            let c = text[*at];
            if c == quote {
                *at += 1;
                return Some(result);
            }
            if c != b'\\' {
                result.push(c);
                *at += 1;
                continue;
            }
            *at += 1;
            let escaped = *text.get(*at)?;
            match escaped {
                b'n' => result.push(b'\n'),
                b't' => result.push(b'\t'),
                b'r' => result.push(b'\r'),
                b'b' => result.push(0x08),
                b'f' => result.push(0x0c),
                b'v' => result.push(0x0b),
                b'a' => result.push(0x07),
                b'u' | b'U' => {
                    let digits = if escaped == b'u' { 4 } else { 8 };
                    let hex = text.get(*at + 1..(*at + 1 + digits).min(text.len()))?;
                    if hex.len() != digits {
                        return None;
                    }
                    append_utf8(&mut result, hex_number(hex)? as u32);
                    *at += digits;
                }
                other => result.push(other),
            }
            *at += 1;
        }
        None
    }

    fn skip_spaces(text: &[u8], at: &mut usize) {
        while *at < text.len() && is_space(text[*at]) {
            *at += 1;
        }
    }

    /// A GVariant string; `fallback` for anything else.
    pub fn to_string(value: &str, fallback: &str) -> String {
        let mut at = 0;
        parse_string(value.as_bytes(), &mut at).map(|bytes| text(&bytes)).unwrap_or_else(|| fallback.to_owned())
    }

    /// strtol(3) in base 10, which has to read the whole number; other
    /// writers may annotate the type, as in "uint32 8080".
    pub fn to_int(value: &str, fallback: i32) -> i32 {
        let number = value.rfind(' ').map_or(value, |space| &value[space + 1..]).as_bytes();
        if number.is_empty() {
            return fallback;
        }
        let mut at = number.iter().position(|&c| !is_space(c)).unwrap_or(number.len());
        let negative = number.get(at) == Some(&b'-');
        if matches!(number.get(at), Some(b'+' | b'-')) {
            at += 1;
        }
        let digits = &number[at..];
        if digits.is_empty() || !digits.iter().all(u8::is_ascii_digit) {
            return fallback;
        }
        let magnitude =
            digits.iter().try_fold(0i128, |value, &c| Some(value * 10 + i128::from(c - b'0')).filter(|v| *v < 1 << 70));
        let value = magnitude.map_or(if negative { i64::MIN } else { i64::MAX }, |magnitude| {
            let signed = if negative { -magnitude } else { magnitude };
            signed.clamp(i128::from(i64::MIN), i128::from(i64::MAX)) as i64
        });
        value as i32
    }

    pub fn to_bool(value: &str, fallback: bool) -> bool {
        match value {
            "true" => true,
            "false" => false,
            _ => fallback,
        }
    }

    pub fn to_string_list(value: &str, fallback: &[String]) -> Vec<String> {
        let mut list = value.as_bytes();
        let annotated;
        if let Some(rest) = list.strip_prefix(b"@as") {
            annotated = trimmed(rest).to_vec();
            list = &annotated;
        }
        if list.first() != Some(&b'[') {
            return fallback.to_vec();
        }
        let mut result = Vec::new();
        let mut at = 1;
        skip_spaces(list, &mut at);
        if list.get(at) == Some(&b']') {
            return result;
        }
        while at < list.len() {
            let Some(item) = parse_string(list, &mut at) else { return fallback.to_vec() };
            result.push(text(&item));
            skip_spaces(list, &mut at);
            match list.get(at) {
                Some(b']') => return result,
                Some(b',') => {
                    at += 1;
                    skip_spaces(list, &mut at);
                }
                _ => return fallback.to_vec(),
            }
        }
        fallback.to_vec()
    }

    /// GVariant text for a string: single quotes, the quote, backslash and
    /// line break escaped.
    pub fn string_value(value: &str) -> String {
        let mut escaped = String::with_capacity(value.len() + 2);
        escaped.push('\'');
        for c in value.chars() {
            match c {
                '\\' => escaped.push_str("\\\\"),
                '\'' => escaped.push_str("\\'"),
                '\n' => escaped.push_str("\\n"),
                c => escaped.push(c),
            }
        }
        escaped.push('\'');
        escaped
    }

    pub fn int_value(value: i32) -> String {
        value.to_string()
    }

    pub fn bool_value(value: bool) -> String {
        if value { "true".into() } else { "false".into() }
    }

    pub fn string_list_value(values: &[String]) -> String {
        let items: Vec<String> = values.iter().map(|value| string_value(value)).collect();
        format!("[{}]", items.join(", "))
    }
}

#[cfg(test)]
mod tests {
    use super::gsettings::*;

    #[test]
    fn reads_gvariant_text() {
        assert_eq!(to_string("'it\\'s \\u00e9'", ""), "it's \u{e9}");
        assert_eq!(to_string("\"a\\tb\" trailing", ""), "a\tb");
        assert_eq!(to_string("bare", "f"), "f");
        assert_eq!(to_int("uint32 8080", 1), 8080);
        assert_eq!(to_int("-5", 1), -5);
        assert_eq!(to_int("x", 1), 1);
        assert_eq!(to_int("", 1), 1);
        assert_eq!(to_string_list("@as []", &[]), Vec::<String>::new());
        assert_eq!(to_string_list("['a',\"b\" ]", &[]), ["a", "b"]);
        assert_eq!(to_string_list("['a' 'b']", &["f".into()]), ["f"]);
        assert!(to_bool("true", false));
        assert!(!to_bool("True", false));
    }

    #[test]
    fn writes_gvariant_text() {
        assert_eq!(string_value("it's a\\b\nc"), "'it\\'s a\\\\b\\nc'");
        assert_eq!(string_list_value(&["a".into(), "b'c".into()]), "['a', 'b\\'c']");
        assert_eq!(string_list_value(&[]), "[]");
        assert_eq!(int_value(-3), "-3");
        assert_eq!(bool_value(false), "false");
    }
}
