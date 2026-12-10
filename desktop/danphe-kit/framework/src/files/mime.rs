// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! MIME types from the shared-mime-info files of the XDG data directories;
//! every function may run on any thread.

use std::collections::{BTreeMap, HashMap};
use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::sync::Mutex;

use danphe_base::locale::Locale;

use super::mime_sniffer;
use super::path_utils::stat;

/// The type of the file at `path`: a directory is inode/directory, a
/// device, fifo or socket its inode/ type, anything else is matched by name
/// and its first 16 KiB. Reads the file.
pub fn type_for_file(path: impl AsRef<OsStr>) -> String {
    let path = path.as_ref().as_bytes();
    if let Some(st) = stat(path) {
        match st.st_mode & libc::S_IFMT {
            libc::S_IFDIR => return "inode/directory".to_owned(),
            libc::S_IFCHR => return "inode/chardevice".to_owned(),
            libc::S_IFBLK => return "inode/blockdevice".to_owned(),
            libc::S_IFIFO => return "inode/fifo".to_owned(),
            libc::S_IFSOCK => return "inode/socket".to_owned(),
            _ => {}
        }
    }
    mime_sniffer::mime_type_for_file(path)
}

/// The same for a file known to be regular, without the stat.
pub fn type_for_regular_file(path: impl AsRef<OsStr>) -> String {
    mime_sniffer::mime_type_for_file(path.as_ref().as_bytes())
}

/// The type a name or alias stands for; empty for an unknown one.
pub fn canonical_name(name: &str) -> String {
    mime_sniffer::canonical_name(name)
}

pub fn inherits(kind: &str, ancestor: &str) -> bool {
    mime_sniffer::inherits(kind, ancestor)
}

fn decode_entities(text: &str) -> String {
    let mut result = String::with_capacity(text.len());
    let bytes = text.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != b'&' {
            out.push(bytes[i]);
            i += 1;
            continue;
        }
        let Some(end) = bytes[i..].iter().position(|&c| c == b';').map(|p| p + i) else {
            out.push(bytes[i]);
            i += 1;
            continue;
        };
        let entity = &bytes[i + 1..end];
        match entity {
            b"amp" => out.push(b'&'),
            b"lt" => out.push(b'<'),
            b"gt" => out.push(b'>'),
            b"quot" => out.push(b'"'),
            b"apos" => out.push(b'\''),
            _ if entity.first() == Some(&b'#') => {
                let hex = entity.len() > 1 && (entity[1] == b'x' || entity[1] == b'X');
                let digits = String::from_utf8_lossy(&entity[if hex { 2 } else { 1 }..]).into_owned();
                let value = strtoul(&digits, if hex { 16 } else { 10 });
                if value != 0 {
                    let mut encoded = Vec::new();
                    if value < 0x80 {
                        encoded.push(value as u8);
                    } else if value < 0x800 {
                        encoded.push((0xC0 | (value >> 6)) as u8);
                        encoded.push((0x80 | (value & 0x3F)) as u8);
                    } else if value < 0x10000 {
                        encoded.push((0xE0 | (value >> 12)) as u8);
                        encoded.push((0x80 | ((value >> 6) & 0x3F)) as u8);
                        encoded.push((0x80 | (value & 0x3F)) as u8);
                    } else {
                        encoded.push((0xF0 | (value >> 18)) as u8);
                        encoded.push((0x80 | ((value >> 12) & 0x3F)) as u8);
                        encoded.push((0x80 | ((value >> 6) & 0x3F)) as u8);
                        encoded.push((0x80 | (value & 0x3F)) as u8);
                    }
                    out.extend_from_slice(&encoded);
                }
            }
            _ => out.extend_from_slice(&bytes[i..=end]),
        }
        i = end + 1;
    }
    result.push_str(&String::from_utf8_lossy(&out));
    result
}

// C's strtoul: white space, a sign, then the digits it can read; the value
// as the char32_t the description keeps.
fn strtoul(text: &str, base: u32) -> u32 {
    let text = text.trim_start();
    let (negative, text) = match text.as_bytes().first() {
        Some(b'-') => (true, &text[1..]),
        Some(b'+') => (false, &text[1..]),
        _ => (false, text),
    };
    let text = if base == 16 { text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")).unwrap_or(text) } else { text };
    let mut value: u64 = 0;
    for c in text.chars() {
        let Some(digit) = c.to_digit(base) else { break };
        value = value.saturating_mul(u64::from(base)).saturating_add(u64::from(digit));
    }
    let value = if value > u64::from(u32::MAX) { u64::MAX } else { value };
    let value = if negative { value.wrapping_neg() } else { value };
    value as u32
}

fn find_from(text: &str, needle: &str, from: usize) -> Option<usize> {
    text.get(from..)?.find(needle).map(|p| p + from)
}

// The comment elements of a type file, by xml:lang; "default" for the one
// without.
fn comments(kind: &str) -> BTreeMap<String, String> {
    let mut result = BTreeMap::new();
    for directory in mime_sniffer::mime_directories() {
        let Ok(contents) = std::fs::read(format!("{directory}/{kind}.xml")) else { continue };
        let xml = String::from_utf8_lossy(&contents);
        let mut at = 0;
        while let Some(start) = find_from(&xml, "<comment", at) {
            let Some(tag_end) = find_from(&xml, ">", start) else { break };
            let tag = &xml.as_bytes()[start..tag_end];
            at = tag_end + 1;
            if tag.len() > 8 && !matches!(tag[8], b' ' | b'\t' | b'\n') {
                continue;
            }
            if tag.last() == Some(&b'/') {
                continue;
            }
            let Some(close) = find_from(&xml, "</comment>", at) else { break };
            let mut language = "default".to_owned();
            if let Some(lang) = find_from(&xml[start..tag_end], "xml:lang=", 0) {
                if lang + 10 <= tag.len() {
                    let quote = tag[lang + 9];
                    if let Some(end) = tag[lang + 10..].iter().position(|&c| c == quote) {
                        language = String::from_utf8_lossy(&tag[lang + 10..lang + 10 + end]).into_owned();
                    }
                }
            }
            result.entry(language).or_insert_with(|| decode_entities(&xml[at..close]));
            at = close + 10;
        }
        // The first directory that has the type describes it.
        return result;
    }
    result
}

static DESCRIPTIONS: Mutex<Option<HashMap<String, HashMap<String, String>>>> = Mutex::new(None);

/// The description in the session's language (its LC_MESSAGES), else the
/// untranslated one, else the type itself. Looked up once per type and
/// language.
pub fn description(kind: &str) -> String {
    let locale = Locale::system();
    let mut name = locale.name();
    {
        let cache = DESCRIPTIONS.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(text) = cache.as_ref().and_then(|cache| cache.get(&name)).and_then(|types| types.get(kind)) {
            return text.clone();
        }
    }
    let key = name.clone();

    let all = comments(kind);
    // The session's messages locale, then its language alone, then the
    // untranslated description; "C" reads as en_US.
    if name == "C" {
        name = "en_US".to_owned();
    }
    let mut languages = vec![name.clone()];
    if let Some(cut) = name.find('_') {
        languages.push(name[..cut].to_owned());
    }
    languages.push("default".to_owned());

    let mut text = kind.to_owned();
    for language in &languages {
        if let Some(found) = all.get(language).filter(|found| !found.is_empty()) {
            text = found.clone();
            break;
        }
    }

    let mut cache = DESCRIPTIONS.lock().unwrap_or_else(|e| e.into_inner());
    cache.get_or_insert_with(HashMap::new).entry(key).or_default().entry(kind.to_owned()).or_insert_with(|| text.clone());
    text
}

/// The icon the type names, else the type with '/' replaced by '-'.
pub fn icon_name(kind: &str) -> String {
    danphe_base::mime_database::icon_name(kind)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entities_decode() {
        assert_eq!(decode_entities("a &amp; b &lt;c&gt; &#233;&#x263A; &unknown; &"), "a & b <c> é☺ &unknown; &");
        assert_eq!(decode_entities("&#0;x"), "x");
    }
}
