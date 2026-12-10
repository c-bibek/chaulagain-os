// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Reading the files of /proc and /sys as bytes, and taking them apart:
//! what the system writes there is in no particular encoding, so text is
//! made valid UTF-8 only where it is shown.

use std::io::Read;

/// The file's bytes; empty when it cannot be opened, what was read when
/// reading fails halfway.
pub fn read_file(path: &str) -> Vec<u8> {
    let Ok(mut file) = std::fs::File::open(path) else { return Vec::new() };
    let mut contents = Vec::new();
    // On an error the bytes read so far stay; interruptions are retried.
    let _ = file.read_to_end(&mut contents);
    contents
}

/// The C locale's white space.
pub fn is_space(c: u8) -> bool {
    matches!(c, b' ' | b'\t' | b'\n' | b'\r' | 0x0b | 0x0c)
}

/// White-space-separated fields, none empty.
pub fn split_fields(line: &[u8]) -> Vec<&[u8]> {
    line.split(|&c| is_space(c)).filter(|field| !field.is_empty()).collect()
}

/// Every piece between separators, empty ones included.
pub fn split(text: &[u8], separator: u8) -> Vec<&[u8]> {
    text.split(|&c| c == separator).collect()
}

pub fn trimmed(text: &[u8]) -> &[u8] {
    let start = text.iter().position(|&c| !is_space(c)).unwrap_or(text.len());
    let end = text.iter().rposition(|&c| !is_space(c)).map_or(start, |end| end + 1);
    &text[start..end.max(start)]
}

fn digits(text: &[u8]) -> Option<&str> {
    if text.is_empty() || !text.iter().all(u8::is_ascii_digit) {
        return None;
    }
    std::str::from_utf8(text).ok()
}

/// An unsigned decimal; nothing for anything else, a sign or trailing
/// text included.
pub fn parse_unsigned(text: &[u8]) -> Option<u64> {
    digits(trimmed(text))?.parse().ok()
}

/// A signed decimal, one leading '+' allowed.
pub fn parse_signed(text: &[u8]) -> Option<i64> {
    let mut text = trimmed(text);
    if let Some(rest) = text.strip_prefix(b"+") {
        text = rest;
    }
    let (negative, magnitude) = match text.strip_prefix(b"-") {
        Some(rest) => (true, rest),
        None => (false, text),
    };
    let magnitude = digits(magnitude)?;
    let value: i128 = magnitude.parse().ok()?;
    let value = if negative { -value } else { value };
    i64::try_from(value).ok()
}

/// 0 when the text is no number.
pub fn to_unsigned(text: &[u8]) -> u64 {
    parse_unsigned(text).unwrap_or(0)
}

pub fn to_signed(text: &[u8]) -> i64 {
    parse_signed(text).unwrap_or(0)
}

/// Whether the path names something, links followed.
pub fn file_exists(path: &str) -> bool {
    std::fs::metadata(path).is_ok()
}

/// Where a symbolic link points, made absolute; empty for anything else.
pub fn sym_link_target(path: &str) -> Vec<u8> {
    use std::os::unix::ffi::OsStrExt;
    let Ok(target) = std::fs::read_link(path) else { return Vec::new() };
    let target = target.as_os_str().as_bytes().to_vec();
    if target.is_empty() || target.len() >= libc::PATH_MAX as usize {
        return Vec::new();
    }
    if target[0] == b'/' {
        return target;
    }
    let directory = match path.rfind('/') {
        Some(slash) => &path[..slash],
        None => ".",
    };
    let mut joined = directory.as_bytes().to_vec();
    joined.push(b'/');
    joined.extend_from_slice(&target);
    // Relative targets come out clean, as the path of the file they name.
    match std::fs::canonicalize(std::ffi::OsStr::from_bytes(&joined)) {
        Ok(resolved) => resolved.as_os_str().as_bytes().to_vec(),
        Err(_) => joined,
    }
}

/// The last component of a path.
pub fn file_name(path: &str) -> &str {
    match path.rfind('/') {
        Some(slash) => &path[slash + 1..],
        None => path,
    }
}

/// The bytes after the last '/'.
pub fn file_name_bytes(path: &[u8]) -> &[u8] {
    match path.iter().rposition(|&c| c == b'/') {
        Some(slash) => &path[slash + 1..],
        None => path,
    }
}

/// Follows every link to the file itself; empty when it does not exist.
pub fn canonical_path(path: &str) -> String {
    std::fs::canonicalize(path).map(|path| path.to_string_lossy().into_owned()).unwrap_or_default()
}

/// Directory entries other than . and .., in no particular order.
pub fn directory_entries(path: &str) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(path) else { return Vec::new() };
    entries.filter_map(Result::ok).map(|entry| entry.file_name().to_string_lossy().into_owned()).collect()
}

/// The text as valid UTF-8, each invalid byte replaced on its own, as text
/// shown from the system arrives in no particular encoding.
pub fn valid_utf8(text: &[u8]) -> String {
    const MINIMUM: [u32; 5] = [0, 0, 0x80, 0x800, 0x10000];
    let mut result = String::with_capacity(text.len());
    let mut i = 0;
    while i < text.len() {
        let byte = text[i];
        if byte < 0x80 {
            result.push(byte as char);
            i += 1;
            continue;
        }
        let (length, mut code_point) = if byte & 0xE0 == 0xC0 {
            (2, u32::from(byte & 0x1F))
        } else if byte & 0xF0 == 0xE0 {
            (3, u32::from(byte & 0x0F))
        } else if byte & 0xF8 == 0xF0 {
            (4, u32::from(byte & 0x07))
        } else {
            (0, 0)
        };
        let mut valid = length > 0 && i + length <= text.len();
        let mut k = 1;
        while valid && k < length {
            let next = text[i + k];
            valid = next & 0xC0 == 0x80;
            code_point = code_point << 6 | u32::from(next & 0x3F);
            k += 1;
        }
        // Overlong forms, surrogates and values past Unicode are invalid too.
        valid = valid
            && code_point >= MINIMUM[length]
            && code_point <= 0x10FFFF
            && !(0xD800..=0xDFFF).contains(&code_point);
        match valid.then(|| char::from_u32(code_point)).flatten() {
            Some(c) => {
                result.push(c);
                i += length;
            }
            None => {
                result.push('\u{FFFD}');
                i += 1;
            }
        }
    }
    result
}

/// A counter's growth; 0 when it went back, as after a reset.
pub fn counter_delta(current: u64, previous: u64) -> u64 {
    current.saturating_sub(previous)
}

/// Bytes per second.
pub fn byte_rate(current: u64, previous: u64, elapsed: f64) -> f64 {
    if elapsed > 0.0 { counter_delta(current, previous) as f64 / elapsed } else { 0.0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_take_digits_only() {
        assert_eq!(parse_unsigned(b" 42\n"), Some(42));
        assert_eq!(parse_unsigned(b"+42"), None);
        assert_eq!(parse_unsigned(b"-1"), None);
        assert_eq!(parse_unsigned(b"4 2"), None);
        assert_eq!(parse_unsigned(b""), None);
        assert_eq!(parse_unsigned(b"18446744073709551616"), None);
        assert_eq!(parse_signed(b"+7"), Some(7));
        assert_eq!(parse_signed(b"-7"), Some(-7));
        assert_eq!(parse_signed(b"++7"), None);
        assert_eq!(parse_signed(b"+-7"), Some(-7));
        assert_eq!(parse_signed(b"-"), None);
        assert_eq!(parse_signed(b"-9223372036854775808"), Some(i64::MIN));
        assert_eq!(parse_signed(b"9223372036854775808"), None);
    }

    #[test]
    fn fields_and_pieces() {
        assert_eq!(split_fields(b"  a\tb  c\n"), vec![&b"a"[..], b"b", b"c"]);
        assert_eq!(split(b"a::b", b':'), vec![&b"a"[..], b"", b"b"]);
        assert_eq!(split(b"", b':'), vec![&b""[..]]);
        assert_eq!(trimmed(b" \x0b x \x0c"), b"x");
        assert_eq!(trimmed(b"   "), b"");
    }

    #[test]
    fn invalid_bytes_are_replaced_one_by_one() {
        assert_eq!(valid_utf8("Ärger €".as_bytes()), "Ärger €");
        assert_eq!(valid_utf8(b"a\xffb"), "a\u{FFFD}b");
        // A truncated sequence: each of its bytes on its own.
        assert_eq!(valid_utf8(b"\xe2\x82"), "\u{FFFD}\u{FFFD}");
        // Overlong, surrogate and beyond Unicode.
        assert_eq!(valid_utf8(b"\xc0\xaf"), "\u{FFFD}\u{FFFD}");
        assert_eq!(valid_utf8(b"\xed\xa0\x80"), "\u{FFFD}\u{FFFD}\u{FFFD}");
        assert_eq!(valid_utf8(b"\xf4\x90\x80\x80"), "\u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD}");
    }

    #[test]
    fn rates_need_time() {
        assert_eq!(counter_delta(5, 10), 0);
        assert_eq!(byte_rate(30, 10, 2.0), 10.0);
        assert_eq!(byte_rate(30, 10, 0.0), 0.0);
    }
}
