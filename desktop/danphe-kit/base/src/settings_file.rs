// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Settings files, read and written: the dialect [`crate::settings`] reads,
//! for a program that keeps its own settings. A write merges the changes
//! into what the file holds by then, which another program may have
//! written since, and sorts the groups and keys: [General] first, then the
//! groups by name. Values written by others in forms not understood here
//! are kept unchanged.

use std::collections::BTreeMap;

use crate::settings::{Value, decode_utf8, hex_value, parse_file, parse_raw, utf16};

/// A settings file, with the changes not written yet on top.
#[derive(Debug)]
pub struct SettingsFile {
    path: String,
    // Escaped as in the file, by "group/key".
    values: BTreeMap<String, Vec<u8>>,
    // Not written yet; None removes the key.
    changes: BTreeMap<String, Option<Vec<u8>>>,
}

impl SettingsFile {
    /// Reads the file; a missing one is empty.
    pub fn new(path: impl Into<String>) -> Self {
        let mut file = SettingsFile { path: path.into(), values: BTreeMap::new(), changes: BTreeMap::new() };
        file.reload();
        file
    }

    pub fn path(&self) -> &str {
        &self.path
    }

    /// Reads the file again; changes not written yet stay on top.
    pub fn reload(&mut self) {
        self.values.clear();
        if let Ok(contents) = std::fs::read(&self.path) {
            parse_file(&contents, &mut self.values);
        }
        let changes = std::mem::take(&mut self.changes);
        for (key, raw) in &changes {
            self.apply(key, raw.as_deref());
        }
        self.changes = changes;
    }

    /// Writes the changes into what the file holds by now; false when it
    /// cannot, and the changes wait for the next try.
    pub fn sync(&mut self) -> bool {
        if self.changes.is_empty() {
            return true;
        }
        let changes = std::mem::take(&mut self.changes);
        self.values.clear();
        if let Ok(contents) = std::fs::read(&self.path) {
            parse_file(&contents, &mut self.values);
        }
        for (key, raw) in &changes {
            self.apply(key, raw.as_deref());
        }
        if crate::file::write_atomically(&self.path, write_file(&self.values)).is_err() {
            self.changes = changes;
            return false;
        }
        true
    }

    fn apply(&mut self, key: &str, raw: Option<&[u8]>) {
        match raw {
            Some(raw) => {
                self.values.insert(key.to_owned(), raw.to_vec());
            }
            None => {
                self.values.remove(key);
            }
        }
    }

    fn set_raw(&mut self, key: &str, raw: Vec<u8>) {
        self.apply(key, Some(&raw));
        self.changes.insert(key.to_owned(), Some(raw));
    }

    /// The value as written in the file, escaped; for tests.
    pub fn raw_value(&self, key: &str) -> Option<String> {
        self.values.get(key).map(|raw| String::from_utf8_lossy(raw).into_owned())
    }

    pub fn contains(&self, key: &str) -> bool {
        self.values.contains_key(key)
    }

    /// The keys directly in a group, "" being the top level.
    pub fn child_keys(&self, group: &str) -> Vec<String> {
        let prefix = if group.is_empty() { String::new() } else { format!("{group}/") };
        self.values
            .keys()
            .filter_map(|key| key.strip_prefix(prefix.as_str()))
            .filter(|rest| !rest.contains('/'))
            .map(str::to_owned)
            .collect()
    }

    /// The groups directly in a group, "" being the top level.
    pub fn child_groups(&self, group: &str) -> Vec<String> {
        let prefix = if group.is_empty() { String::new() } else { format!("{group}/") };
        let mut groups: Vec<String> = Vec::new();
        for key in self.values.keys() {
            let Some(rest) = key.strip_prefix(prefix.as_str()) else { continue };
            let Some(slash) = rest.find('/') else { continue };
            let name = &rest[..slash];
            if !groups.iter().any(|group| group == name) {
                groups.push(name.to_owned());
            }
        }
        groups
    }

    fn value(&self, key: &str) -> Value {
        match self.values.get(key) {
            Some(raw) => parse_raw(raw),
            None => Value::Missing,
        }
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

    /// Any text but an empty one, "0" and "false" is true.
    pub fn bool_value(&self, key: &str, fallback: bool) -> bool {
        match self.value(key) {
            Value::String(text) => !(text.is_empty() || text == "0" || text.eq_ignore_ascii_case("false")),
            _ => fallback,
        }
    }

    /// A whole number, spaces around it allowed; `fallback` otherwise.
    pub fn int_value(&self, key: &str, fallback: i64) -> i64 {
        match self.value(key) {
            Value::String(text) => parse_integer(trim(&text)).unwrap_or(fallback),
            _ => fallback,
        }
    }

    pub fn double_value(&self, key: &str, fallback: f64) -> f64 {
        match self.value(key) {
            Value::String(text) => parse_double(trim(&text)).unwrap_or(fallback),
            _ => fallback,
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

    pub fn set_string(&mut self, key: &str, value: &str) {
        self.set_raw(key, escape_text_value(value));
    }

    pub fn set_bool(&mut self, key: &str, value: bool) {
        self.set_raw(key, if value { b"true".to_vec() } else { b"false".to_vec() });
    }

    pub fn set_int(&mut self, key: &str, value: i64) {
        self.set_raw(key, value.to_string().into_bytes());
    }

    pub fn set_double(&mut self, key: &str, value: f64) {
        self.set_raw(key, format_double(value).into_bytes());
    }

    pub fn set_string_list(&mut self, key: &str, value: &[String]) {
        // An empty list and a list of one empty string differ only this way.
        if value.is_empty() {
            self.set_raw(key, b"@Invalid()".to_vec());
            return;
        }
        let mut raw = Vec::new();
        for (i, item) in value.iter().enumerate() {
            if i != 0 {
                raw.extend_from_slice(b", ");
            }
            raw.extend(escape_text_value(item));
        }
        self.set_raw(key, raw);
    }

    /// Stores `raw` as it is, already in the file's form, such as
    /// "@Size(800 600)".
    pub fn set_raw_value(&mut self, key: &str, raw: &str) {
        self.set_raw(key, raw.as_bytes().to_vec());
    }

    /// Removes the key, or the group and everything in it.
    pub fn remove(&mut self, key: &str) {
        if key.is_empty() {
            return;
        }
        let prefix = format!("{key}/");
        let mut keys: Vec<String> =
            self.values.keys().filter(|existing| *existing == key || existing.starts_with(&prefix)).cloned().collect();
        if keys.is_empty() {
            keys.push(key.to_owned());
        }
        for removed in keys {
            self.apply(&removed, None);
            self.changes.insert(removed, None);
        }
    }
}

impl Drop for SettingsFile {
    /// Writes what changed.
    fn drop(&mut self) {
        self.sync();
    }
}

fn trim(text: &str) -> &str {
    text.trim_matches(|c| c == ' ' || c == '\t')
}

// As C++'s from_chars reads one: an optional minus, digits, nothing else.
fn parse_integer(text: &str) -> Option<i64> {
    let digits = text.strip_prefix('-').unwrap_or(text);
    if digits.is_empty() || !digits.bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

// As from_chars reads a double: no plus sign, no hexadecimal form.
fn parse_double(text: &str) -> Option<f64> {
    let unsigned = text.strip_prefix('-').unwrap_or(text);
    if unsigned.is_empty() || unsigned.starts_with(['+', '-']) || unsigned.starts_with("0x") || unsigned.starts_with("0X")
    {
        return None;
    }
    text.parse().ok()
}

/// The shortest text that reads back as `value`, fixed or with an
/// exponent, whichever is shorter (fixed on a tie), as C++'s to_chars
/// writes a double: "6500", "0.5", "1e+21", "1e-07".
pub fn format_double(value: f64) -> String {
    if value.is_nan() {
        return if value.is_sign_negative() { "-nan".into() } else { "nan".into() };
    }
    if value.is_infinite() {
        return if value < 0.0 { "-inf".into() } else { "inf".into() };
    }
    let fixed = format!("{value}");
    let scientific = {
        let text = format!("{value:e}");
        match text.split_once('e') {
            Some((mantissa, exponent)) => {
                let (sign, digits) = match exponent.strip_prefix('-') {
                    Some(digits) => ('-', digits),
                    None => ('+', exponent),
                };
                format!("{mantissa}e{sign}{digits:0>2}")
            }
            None => text,
        }
    };
    if scientific.len() < fixed.len() { scientific } else { fixed }
}

const HEX_UPPER: &[u8; 16] = b"0123456789ABCDEF";

// Letters, digits, '_', '-' and '.' stay; '/' becomes '\', other units up
// to 0xFF %XX and the rest %UXXXX.
fn escape_key(key: &str) -> String {
    let mut result = String::new();
    for unit in utf16(key.as_bytes()) {
        if unit == u16::from(b'/') {
            result.push('\\');
        } else if unit < 0x80 && ((unit as u8).is_ascii_alphanumeric() || matches!(unit as u8, b'_' | b'-' | b'.')) {
            result.push(unit as u8 as char);
        } else if unit <= 0xFF {
            result.push('%');
            result.push(HEX_UPPER[usize::from(unit / 16)] as char);
            result.push(HEX_UPPER[usize::from(unit % 16)] as char);
        } else {
            result.push_str("%U");
            for shift in [12, 8, 4, 0] {
                result.push(HEX_UPPER[usize::from((unit >> shift) & 0xF)] as char);
            }
        }
    }
    result
}

// A string value: a leading @ is doubled so it reads back as text.
fn escape_text_value(value: &str) -> Vec<u8> {
    if value.starts_with('@') { escape_string(format!("@{value}").as_bytes()) } else { escape_string(value.as_bytes()) }
}

// C-style escapes, quoted when the text holds ';', ',' or '=' or begins or
// ends with a space; other characters above 0x1F go out as they are.
fn escape_string(text: &[u8]) -> Vec<u8> {
    let mut result: Vec<u8> = Vec::new();
    let mut needs_quotes = false;
    let mut escape_next_if_digit = false;
    let mut i = 0;
    while i < text.len() {
        let start = i;
        let c = decode_utf8(text, &mut i);
        if c == u32::from(b';') || c == u32::from(b',') || c == u32::from(b'=') {
            needs_quotes = true;
        }
        if escape_next_if_digit && c < 0x80 && hex_value(c as u8).is_some() {
            result.extend_from_slice(format!("\\x{c:x}").as_bytes());
            continue;
        }
        escape_next_if_digit = false;
        match c {
            0 => {
                result.extend_from_slice(b"\\0");
                escape_next_if_digit = true;
            }
            0x07 => result.extend_from_slice(b"\\a"),
            0x08 => result.extend_from_slice(b"\\b"),
            0x0C => result.extend_from_slice(b"\\f"),
            0x0A => result.extend_from_slice(b"\\n"),
            0x0D => result.extend_from_slice(b"\\r"),
            0x09 => result.extend_from_slice(b"\\t"),
            0x0B => result.extend_from_slice(b"\\v"),
            0x22 => result.extend_from_slice(b"\\\""),
            0x5C => result.extend_from_slice(b"\\\\"),
            c if c <= 0x1F => {
                result.extend_from_slice(format!("\\x{c:x}").as_bytes());
                escape_next_if_digit = true;
            }
            _ => result.extend_from_slice(&text[start..i]),
        }
    }
    if needs_quotes || result.first() == Some(&b' ') || result.last() == Some(&b' ') {
        let mut quoted = Vec::with_capacity(result.len() + 2);
        quoted.push(b'"');
        quoted.extend(result);
        quoted.push(b'"');
        return quoted;
    }
    result
}

fn section_of(key: &str) -> &str {
    key.find('/').map_or("", |slash| &key[..slash])
}

// [General] first, then the groups and the keys in each sorted.
fn write_file(values: &BTreeMap<String, Vec<u8>>) -> Vec<u8> {
    let mut sections: BTreeMap<&str, Vec<(&str, &[u8])>> = BTreeMap::new();
    for (key, raw) in values {
        let section = section_of(key);
        let name = if section.is_empty() { key.as_str() } else { &key[section.len() + 1..] };
        sections.entry(section).or_default().push((name, raw));
    }
    let mut contents: Vec<u8> = Vec::new();
    for (section, mut keys) in sections {
        if !contents.is_empty() {
            contents.push(b'\n');
        }
        let escaped = escape_key(section);
        if escaped.is_empty() {
            contents.extend_from_slice(b"[General]\n");
        } else if escaped.eq_ignore_ascii_case("general") {
            contents.extend_from_slice(b"[%General]\n");
        } else {
            contents.extend_from_slice(format!("[{escaped}]\n").as_bytes());
        }
        keys.sort();
        for (name, raw) in keys {
            contents.extend_from_slice(escape_key(name).as_bytes());
            contents.push(b'=');
            contents.extend_from_slice(raw);
            contents.push(b'\n');
        }
    }
    contents
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temporary() -> (crate::file::TemporaryDirectory, String) {
        let directory = crate::file::TemporaryDirectory::new(std::env::temp_dir(), "settings-file").unwrap();
        let path = directory.path().join("test.conf").to_string_lossy().into_owned();
        (directory, path)
    }

    #[test]
    fn writes_sorted_groups_and_reads_back() {
        let (_directory, path) = temporary();
        {
            let mut settings = SettingsFile::new(path.as_str());
            settings.set_string("top", "value");
            settings.set_bool("Night Light/Enabled", true);
            settings.set_int("Battery/LastChargedSecs", 1_700_000_000);
            settings.set_double("NightLight/Temperature", 0.25);
            settings.set_string_list("Language/preferredLanguages", &["de".into(), "fr, CA".into()]);
            settings.set_string_list("Appearance/UserWallpapers", &[]);
            settings.set_string("Appearance/Text", "@at, ; = \"q\" \\ \t ");
            assert!(settings.sync());
        }
        let written = std::fs::read_to_string(&path).unwrap();
        assert_eq!(
            written,
            "[General]\ntop=value\n\n[Appearance]\nText=\"@@at, ; = \\\"q\\\" \\\\ \\t \"\nUserWallpapers=@Invalid()\n\n\
             [Battery]\nLastChargedSecs=1700000000\n\n[Language]\npreferredLanguages=de, \"fr, CA\"\n\n\
             [Night%20Light]\nEnabled=true\n\n[NightLight]\nTemperature=0.25\n"
        );
        let settings = SettingsFile::new(path.as_str());
        assert!(settings.bool_value("Night Light/Enabled", false));
        assert_eq!(settings.int_value("Battery/LastChargedSecs", 0), 1_700_000_000);
        assert_eq!(settings.double_value("NightLight/Temperature", 0.0), 0.25);
        assert_eq!(settings.string_list_value("Language/preferredLanguages", &[]), ["de", "fr, CA"]);
        assert!(settings.string_list_value("Appearance/UserWallpapers", &["x".into()]).is_empty());
        assert_eq!(settings.string_value("Appearance/Text", ""), "@at, ; = \"q\" \\ \t ");
        assert_eq!(settings.child_keys(""), ["top"]);
        assert_eq!(settings.child_groups(""), ["Appearance", "Battery", "Language", "Night Light", "NightLight"]);
    }

    #[test]
    fn a_write_keeps_what_others_wrote_since() {
        let (_directory, path) = temporary();
        std::fs::write(&path, "[A]\nkept=@Size(1 2)\nold=1\n").unwrap();
        let mut settings = SettingsFile::new(path.as_str());
        std::fs::write(&path, "[A]\nkept=@Size(1 2)\nold=1\nother=2\n").unwrap();
        settings.set_int("A/new", 3);
        settings.remove("A/old");
        assert!(settings.sync());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "[A]\nkept=@Size(1 2)\nnew=3\nother=2\n");
        settings.remove("A");
        assert!(settings.sync());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "");
    }

    #[test]
    fn typed_reads_take_the_fallback_for_other_forms() {
        let (_directory, path) = temporary();
        std::fs::write(&path, "[G]\nint= 42 \nplus=+4\nlist=1, 2\ndouble=1e3\nfalse=FALSE\nzero=0\nempty=\nyes=no\n").unwrap();
        let settings = SettingsFile::new(path.as_str());
        assert_eq!(settings.int_value("G/int", 0), 42);
        assert_eq!(settings.int_value("G/plus", 7), 7);
        assert_eq!(settings.int_value("G/list", 7), 7);
        assert_eq!(settings.double_value("G/double", 0.0), 1000.0);
        assert_eq!(settings.double_value("G/plus", 1.5), 1.5);
        assert!(!settings.bool_value("G/false", true));
        assert!(!settings.bool_value("G/zero", true));
        assert!(!settings.bool_value("G/empty", true));
        assert!(settings.bool_value("G/yes", false));
        assert!(settings.bool_value("G/missing", true));
    }

    #[test]
    fn doubles_are_written_as_shortly_as_they_read_back() {
        assert_eq!(format_double(6500.0), "6500");
        assert_eq!(format_double(0.5), "0.5");
        assert_eq!(format_double(10.5), "10.5");
        assert_eq!(format_double(1e21), "1e+21");
        assert_eq!(format_double(1e-7), "1e-07");
        assert_eq!(format_double(-0.001), "-0.001");
        assert_eq!(format_double(123456.0), "123456");
        assert_eq!(format_double(1e4), "10000");
        assert_eq!(format_double(1e5), "1e+05");
        assert_eq!(format_double(1e6), "1e+06");
    }

    #[test]
    fn control_characters_escape_and_the_next_hex_digit_too() {
        // The character's code in hexadecimal, as the reader takes it back.
        assert_eq!(escape_string(b"a\x01b"), b"a\\x1\\x62".to_vec());
        assert_eq!(escape_string(b"a\x01g"), b"a\\x1g".to_vec());
        assert_eq!(escape_string("caf\u{e9}".as_bytes()), "caf\u{e9}".as_bytes().to_vec());
        assert_eq!(escape_key("a b/c\u{e9}\u{4e2d}"), "a%20b\\c%E9%U4E2D");
    }
}
