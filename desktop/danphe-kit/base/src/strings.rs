// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Text helpers Rust's own strings lack: ASCII-only case folding and white
//! space (with the vertical tab, which `u8::is_ascii_whitespace` leaves
//! out), fields of a separated text, numbers read and written the way the
//! C++ programs did (`printf`-style and shortest forms), and hex.
//!
//! What `str` already does is used as it is: `split` keeps empty parts
//! (filter them out to skip them), `join`, `replace` (but an empty pattern
//! there inserts between every character, where nothing was replaced
//! before), `eq_ignore_ascii_case`, `to_ascii_lowercase`, `to_uppercase`
//! (full Unicode upper case, locale independent: "ß" is "SS"),
//! `String::from_utf8_lossy` (each maximal invalid subsequence becomes one
//! U+FFFD) and `encode_utf16`/`String::from_utf16_lossy`.

use std::cmp::Ordering;

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum CaseSensitivity {
    Sensitive,
    Insensitive,
}

/// Space, tab, newline, vertical tab, form feed and carriage return.
pub const fn is_ascii_whitespace(c: u8) -> bool {
    matches!(c, b' ' | b'\t' | b'\n' | 0x0b | 0x0c | b'\r')
}

fn is_space(c: char) -> bool {
    c.is_ascii() && is_ascii_whitespace(c as u8)
}

/// Byte order, case folded by ASCII when insensitive.
pub fn compare(a: &str, b: &str, cs: CaseSensitivity) -> Ordering {
    match cs {
        CaseSensitivity::Sensitive => a.cmp(b),
        CaseSensitivity::Insensitive => {
            let a = a.bytes().map(|c| c.to_ascii_lowercase());
            let b = b.bytes().map(|c| c.to_ascii_lowercase());
            a.cmp(b)
        }
    }
}

/// For sorting: `names.sort_by(|a, b| strings::compare_ignore_ascii_case(a, b))`.
pub fn compare_ignore_ascii_case(a: &str, b: &str) -> Ordering {
    compare(a, b, CaseSensitivity::Insensitive)
}

pub fn starts_with(text: &str, prefix: &str, cs: CaseSensitivity) -> bool {
    text.len() >= prefix.len() && equal_bytes(&text.as_bytes()[..prefix.len()], prefix.as_bytes(), cs)
}

pub fn ends_with(text: &str, suffix: &str, cs: CaseSensitivity) -> bool {
    text.len() >= suffix.len() && equal_bytes(&text.as_bytes()[text.len() - suffix.len()..], suffix.as_bytes(), cs)
}

fn equal_bytes(a: &[u8], b: &[u8], cs: CaseSensitivity) -> bool {
    match cs {
        CaseSensitivity::Sensitive => a == b,
        CaseSensitivity::Insensitive => a.eq_ignore_ascii_case(b),
    }
}

/// The byte offset of the first match at or after `from`.
pub fn index_of(text: &str, needle: &str, from: usize, cs: CaseSensitivity) -> Option<usize> {
    let (text, needle) = (text.as_bytes(), needle.as_bytes());
    if from > text.len() || needle.len() > text.len() - from {
        return None;
    }
    (from..=text.len() - needle.len()).find(|&i| equal_bytes(&text[i..i + needle.len()], needle, cs))
}

pub fn contains(text: &str, needle: &str, cs: CaseSensitivity) -> bool {
    index_of(text, needle, 0, cs).is_some()
}

/// True when `list` has an element equal to `value`.
pub fn list_contains<S: AsRef<str>>(list: &[S], value: &str, cs: CaseSensitivity) -> bool {
    list.iter().any(|item| compare(item.as_ref(), value, cs) == Ordering::Equal)
}

/// Without leading and trailing ASCII white space.
pub fn trimmed(text: &str) -> &str {
    text.trim_matches(is_space)
}

/// Trimmed, with each inner run of ASCII white space as one space.
pub fn simplified(text: &str) -> String {
    split_whitespace(text).join(" ")
}

/// Split at runs of ASCII white space, no empty parts.
pub fn split_whitespace(text: &str) -> Vec<&str> {
    text.split(is_space).filter(|part| !part.is_empty()).collect()
}

/// Fields `start` to `end` (inclusive) of `text` split at `separator`,
/// joined back with it. Negative indices count from the end: -1 is the
/// last.
pub fn section(text: &str, separator: char, start: i32, end: i32) -> &str {
    let fields: Vec<&str> = text.split(separator).collect();
    let count = fields.len() as i32;
    let (mut start, mut end) = (start, end);
    if start < 0 {
        start += count;
    }
    if end < 0 {
        end += count;
    }
    let start = start.max(0);
    let end = end.min(count - 1);
    if start > end || start >= count {
        return "";
    }
    let first = fields[start as usize].as_ptr() as usize - text.as_ptr() as usize;
    let last = fields[end as usize].as_ptr() as usize - text.as_ptr() as usize + fields[end as usize].len();
    &text[first..last]
}

mod sealed {
    pub trait Integer: Copy {
        const MIN: i128;
        const MAX: i128;
        fn from_i128(value: i128) -> Self;
    }
}

macro_rules! integer {
    ($($t:ty)*) => {$(
        impl sealed::Integer for $t {
            const MIN: i128 = <$t>::MIN as i128;
            const MAX: i128 = <$t>::MAX as i128;
            fn from_i128(value: i128) -> Self {
                value as $t
            }
        }
    )*};
}
integer!(i8 i16 i32 i64 isize u8 u16 u32 u64 usize);

/// Parses the whole of `text` after trimming ASCII white space; a leading
/// '+' is taken. Base 0 picks 16 for "0x", 2 for "0b" and 8 for "0"
/// prefixes, else 10. Nothing for any other character, a value out of the
/// type's range, or an empty text; "-0" reads as 0 even unsigned.
pub fn to_number<T: sealed::Integer>(text: &str, base: u32) -> Option<T> {
    let mut text = trimmed(text);
    let mut negative = false;
    if let Some(rest) = text.strip_prefix('+') {
        text = rest;
    } else if let Some(rest) = text.strip_prefix('-') {
        negative = true;
        text = rest;
    }
    let mut base = base;
    if base == 0 {
        let bytes = text.as_bytes();
        if bytes.len() > 1 && bytes[0] == b'0' && (bytes[1] == b'x' || bytes[1] == b'X') {
            base = 16;
            text = &text[2..];
        } else if bytes.len() > 1 && bytes[0] == b'0' && (bytes[1] == b'b' || bytes[1] == b'B') {
            base = 2;
            text = &text[2..];
        } else if bytes.len() > 1 && bytes[0] == b'0' {
            base = 8;
            text = &text[1..];
        } else {
            base = 10;
        }
    }
    if !(2..=36).contains(&base) || text.is_empty() || text.starts_with(['+', '-']) {
        return None;
    }
    // Read unsigned in the widest type, so that a signed minimum reads back.
    let magnitude = i128::from(u64::from_str_radix(text, base).ok()?);
    let value = if negative { -magnitude } else { magnitude };
    if T::MIN == 0 && negative {
        return (magnitude == 0).then(|| T::from_i128(0));
    }
    (T::MIN..=T::MAX).contains(&value).then(|| T::from_i128(value))
}

/// Parses the whole of `text` after trimming ASCII white space as a
/// decimal or "inf"/"nan" number; one leading '+' is taken. Nothing for
/// anything else, or for a value too large or too small for a double.
pub fn to_double(text: &str) -> Option<f64> {
    let mut text = trimmed(text);
    if let Some(rest) = text.strip_prefix('+') {
        if rest.starts_with('-') {
            return None;
        }
        text = rest;
    }
    parse_double(text)
}

/// The text from_chars reads in full: '-', then digits with a point and an
/// exponent, "inf", "infinity" or "nan" in any case, or "nan(...)". A finite
/// number out of range is nothing.
pub(crate) fn parse_double(text: &str) -> Option<f64> {
    let unsigned = text.strip_prefix('-').unwrap_or(text);
    if unsigned.starts_with(['+', '-']) || unsigned.is_empty() {
        return None;
    }
    let lower = unsigned.to_ascii_lowercase();
    if lower == "inf" || lower == "infinity" {
        return Some(if text.starts_with('-') { f64::NEG_INFINITY } else { f64::INFINITY });
    }
    if lower == "nan"
        || (lower.starts_with("nan(")
            && lower.ends_with(')')
            && lower[4..lower.len() - 1].bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_'))
    {
        return Some(if text.starts_with('-') { -f64::NAN } else { f64::NAN });
    }
    // Digits, an optional point and fraction, an optional exponent.
    let bytes = unsigned.as_bytes();
    let mut i = 0;
    let mut digits = 0;
    let mut nonzero = false;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        nonzero |= bytes[i] != b'0';
        i += 1;
        digits += 1;
    }
    if i < bytes.len() && bytes[i] == b'.' {
        i += 1;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            nonzero |= bytes[i] != b'0';
            i += 1;
            digits += 1;
        }
    }
    if digits == 0 {
        return None;
    }
    if i < bytes.len() && (bytes[i] == b'e' || bytes[i] == b'E') {
        let mut k = i + 1;
        if k < bytes.len() && (bytes[k] == b'+' || bytes[k] == b'-') {
            k += 1;
        }
        let start = k;
        while k < bytes.len() && bytes[k].is_ascii_digit() {
            k += 1;
        }
        // "1e" or "1e+" ends before the 'e'; the rest is left unread.
        if k > start {
            i = k;
        }
    }
    if i != bytes.len() {
        return None;
    }
    let value: f64 = text.parse().ok()?;
    if value.is_infinite() || (value == 0.0 && nonzero) {
        return None;
    }
    Some(value)
}

/// `value` in `base` (2 to 36), lower-case letters past 9.
pub fn number_in_base(value: i64, base: u32) -> String {
    let digits = unsigned_in_base(value.unsigned_abs(), base);
    if value < 0 { format!("-{digits}") } else { digits }
}

pub fn unsigned_in_base(value: u64, base: u32) -> String {
    let base = u64::from(base.clamp(2, 36));
    let mut digits = Vec::new();
    let mut rest = value;
    loop {
        digits.push(b"0123456789abcdefghijklmnopqrstuvwxyz"[(rest % base) as usize]);
        rest /= base;
        if rest == 0 {
            break;
        }
    }
    digits.reverse();
    String::from_utf8(digits).expect("ASCII")
}

/// How [`number`] writes a double, as printf's conversions.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum FloatFormat {
    /// %g: fixed or scientific, whichever suits, without trailing zeros.
    General,
    /// %f.
    Fixed,
    /// %e.
    Scientific,
}

/// As printf's `%.*g`, `%.*f` or `%.*e` with `precision` (at most 40);
/// `None` gives the shortest text that reads back to the same value in that
/// form. The default of the C++ programs was `General` with precision 6.
pub fn number(value: f64, format: FloatFormat, precision: Option<u32>) -> String {
    if let Some(text) = non_finite(value) {
        return text;
    }
    let sign = if value.is_sign_negative() { "-" } else { "" };
    let magnitude = value.abs();
    let body = match (format, precision.map(|p| p.min(40) as usize)) {
        (FloatFormat::Fixed, Some(precision)) => format!("{magnitude:.precision$}"),
        (FloatFormat::Fixed, None) => {
            let (digits, exponent) = decimal_digits(magnitude, None);
            fixed_shortest(magnitude, &digits, exponent)
        }
        (FloatFormat::Scientific, Some(precision)) => {
            let (digits, exponent) = decimal_digits(magnitude, Some(precision + 1));
            scientific(&digits, exponent)
        }
        (FloatFormat::Scientific, None) => {
            let (digits, exponent) = decimal_digits(magnitude, None);
            scientific(&digits, exponent)
        }
        (FloatFormat::General, Some(precision)) => {
            let precision = precision.max(1);
            let (digits, exponent) = decimal_digits(magnitude, Some(precision));
            if exponent >= -4 && exponent < precision as i32 {
                fixed(digits.trim_end_matches('0'), exponent)
            } else {
                scientific(digits.trim_end_matches('0'), exponent)
            }
        }
        (FloatFormat::General, None) => {
            let (digits, exponent) = decimal_digits(magnitude, None);
            // The style as %g with its default precision picks it, the digits
            // the shortest.
            if (-4..6).contains(&exponent) {
                fixed(&digits, exponent)
            } else {
                scientific(&digits, exponent)
            }
        }
    };
    format!("{sign}{body}")
}

/// The shortest text that reads back to `value`, fixed or scientific,
/// whichever is shorter and fixed on a tie: as C++'s `std::format("{}")`
/// and `std::to_chars` write a double. 1e5 is "1e+05", 1e4 "10000".
pub fn shortest(value: f64) -> String {
    if let Some(text) = non_finite(value) {
        return text;
    }
    let sign = if value.is_sign_negative() { "-" } else { "" };
    let (digits, exponent) = decimal_digits(value.abs(), None);
    let length = digits.len() as i32;
    // The power of ten of the last digit.
    let last = exponent - (length - 1);
    let fixed_length = if last >= 0 {
        length + last
    } else if -last < length {
        length + 1
    } else {
        2 - last
    };
    let scientific_length = length + i32::from(length > 1) + 2 + if exponent.abs() >= 100 { 3 } else { 2 };
    let body = if fixed_length <= scientific_length {
        fixed_shortest(value.abs(), &digits, exponent)
    } else {
        scientific(&digits, exponent)
    };
    format!("{sign}{body}")
}

fn non_finite(value: f64) -> Option<String> {
    if value.is_nan() {
        return Some(if value.is_sign_negative() { "-nan" } else { "nan" }.to_owned());
    }
    if value.is_infinite() {
        return Some(if value < 0.0 { "-inf" } else { "inf" }.to_owned());
    }
    None
}

// The significant digits of a non-negative finite value and the power of
// ten of the first: `count` digits rounded half to even as printf does, or
// the shortest that read back. Zero is "0" (or zeros) at power 0.
fn decimal_digits(value: f64, count: Option<usize>) -> (String, i32) {
    let text = match count {
        Some(count) => format!("{:.*e}", count.saturating_sub(1), value),
        None => format!("{value:e}"),
    };
    let (mantissa, exponent) = text.split_once('e').expect("scientific form");
    let digits: String = mantissa.chars().filter(|c| *c != '.').collect();
    (digits, exponent.parse().expect("an exponent"))
}

// Shortest digits written out in full; a whole number past them is written
// with all its digits, as the exact value, not padded with zeros.
fn fixed_shortest(magnitude: f64, digits: &str, exponent: i32) -> String {
    if exponent >= digits.len() as i32 {
        return format!("{magnitude:.0}");
    }
    fixed(digits, exponent)
}

// Digits with the first at power `exponent`, as d.ddde+XX.
fn scientific(digits: &str, exponent: i32) -> String {
    let digits = if digits.is_empty() { "0" } else { digits };
    let mut text = digits[..1].to_owned();
    if digits.len() > 1 {
        text.push('.');
        text.push_str(&digits[1..]);
    }
    let sign = if exponent < 0 { '-' } else { '+' };
    format!("{text}e{sign}{:02}", exponent.abs())
}

// Digits with the first at power `exponent`, written out in full.
fn fixed(digits: &str, exponent: i32) -> String {
    let digits = if digits.is_empty() { "0" } else { digits };
    if exponent < 0 {
        return format!("0.{}{digits}", "0".repeat((-exponent - 1) as usize));
    }
    let integer = exponent as usize + 1;
    if digits.len() <= integer {
        format!("{digits}{}", "0".repeat(integer - digits.len()))
    } else {
        format!("{}.{}", &digits[..integer], &digits[integer..])
    }
}

/// Lower-case hex, two digits a byte.
pub fn to_hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut text = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        text.push(DIGITS[usize::from(byte >> 4)] as char);
        text.push(DIGITS[usize::from(byte & 0xf)] as char);
    }
    text
}

/// Nothing on an odd length or a character that is not a hex digit.
pub fn from_hex(hex: &str) -> Option<Vec<u8>> {
    let hex = hex.as_bytes();
    if hex.len() % 2 != 0 {
        return None;
    }
    hex.chunks(2)
        .map(|pair| {
            let high = (pair[0] as char).to_digit(16)?;
            let low = (pair[1] as char).to_digit(16)?;
            Some((high << 4 | low) as u8)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::CaseSensitivity::{Insensitive, Sensitive};
    use super::*;

    #[test]
    fn case() {
        assert_eq!("eDP-1 Ä".to_ascii_lowercase(), "edp-1 Ä");
        assert!("Almond".eq_ignore_ascii_case("aLMOND"));
        assert!(!"Almond".eq_ignore_ascii_case("Almonds"));
        assert_eq!(compare("a", "B", Insensitive), Ordering::Less);
        assert_eq!(compare("a", "B", Sensitive), Ordering::Greater);
        assert_eq!(compare("abc", "abc", Sensitive), Ordering::Equal);
        assert!(starts_with("eDP-1", "edp", Insensitive));
        assert!(!starts_with("eDP-1", "edp", Sensitive));
        assert!(ends_with("file.PNG", ".png", Insensitive));
        assert!(contains("Danphe Keyboard", "keyboard", Insensitive));
        assert_eq!(index_of("abcABC", "C", 3, Insensitive), Some(5));
        assert_eq!(index_of("abc", "x", 0, Sensitive), None);
        assert_eq!(index_of("abc", "", 3, Sensitive), Some(3));
        assert_eq!(index_of("abc", "", 4, Sensitive), None);

        let list = ["Foo", "bar"];
        assert!(list_contains(&list, "foo", Insensitive));
        assert!(!list_contains(&list, "foo", Sensitive));

        let mut names = vec!["b", "C", "a"];
        names.sort_by(|a, b| compare_ignore_ascii_case(a, b));
        assert_eq!(names, ["a", "b", "C"]);
    }

    #[test]
    fn trim_and_simplify() {
        assert_eq!(trimmed("  a b \t\n"), "a b");
        assert_eq!(trimmed(" \t "), "");
        assert_eq!(trimmed("\x0ba\x0b"), "a");
        assert_eq!(trimmed("\u{a0}a"), "\u{a0}a");
        assert_eq!(simplified("  a \t b\n\nc  "), "a b c");
    }

    #[test]
    fn split_and_join() {
        let parts: Vec<&str> = "a,,b".split(',').collect();
        assert_eq!(parts, ["a", "", "b"]);
        let parts: Vec<&str> = "a,,b,".split(',').filter(|p| !p.is_empty()).collect();
        assert_eq!(parts, ["a", "b"]);
        assert_eq!("".split(',').collect::<Vec<_>>(), [""]);
        assert_eq!("a::b".split("::").collect::<Vec<_>>(), ["a", "b"]);
        assert_eq!(split_whitespace("  one two\tthree "), ["one", "two", "three"]);
        assert_eq!(["a", "b", "c"].join(", "), "a, b, c");
        assert_eq!(Vec::<String>::new().join("-"), "");
    }

    #[test]
    fn section_counts_fields_from_either_end() {
        assert_eq!(section("card0/DP-1", '/', -1, -1), "DP-1");
        assert_eq!(section("key@port", '@', 0, 0), "key");
        assert_eq!(section("a,b,c,d", ',', 1, 2), "b,c");
        assert_eq!(section("a,b,c", ',', 1, -1), "b,c");
        assert_eq!(section("a,b,c", ',', 5, -1), "");
        assert_eq!(section("Name,Room", ',', 0, 0), "Name");
        assert_eq!(section("plain", '_', 0, 0), "plain");
    }

    #[test]
    fn replace() {
        assert_eq!("a-b-c".replace('-', "::"), "a::b::c");
        assert_eq!("aaa".replace("aa", "b"), "ba");
    }

    #[test]
    fn parse_numbers() {
        assert_eq!(to_number::<i32>("42", 10), Some(42));
        assert_eq!(to_number::<i32>(" -42 ", 10), Some(-42));
        assert_eq!(to_number::<i32>("+7", 10), Some(7));
        assert_eq!(to_number::<i32>("2147483647", 10), Some(i32::MAX));
        assert_eq!(to_number::<i32>("-2147483648", 10), Some(i32::MIN));
        assert_eq!(to_number::<i32>("2147483648", 10), None);
        assert_eq!(to_number::<i32>("-2147483649", 10), None);
        assert_eq!(to_number::<i64>("-9223372036854775808", 10), Some(i64::MIN));
        assert_eq!(to_number::<u64>("18446744073709551615", 10), Some(u64::MAX));
        assert_eq!(to_number::<u64>("18446744073709551616", 10), None);
        assert_eq!(to_number::<u32>("-1", 10), None);
        assert_eq!(to_number::<u32>("-0", 10), Some(0));
        assert_eq!(to_number::<i32>("12a", 10), None);
        assert_eq!(to_number::<i32>("", 10), None);
        assert_eq!(to_number::<i32>("+-1", 10), None);
        assert_eq!(to_number::<i32>("ff", 16), Some(255));
        assert_eq!(to_number::<i32>("0x1F", 0), Some(31));
        assert_eq!(to_number::<i32>("010", 0), Some(8));
        assert_eq!(to_number::<i32>("0b101", 0), Some(5));
        assert_eq!(to_number::<i32>("0", 0), Some(0));
        assert_eq!(to_number::<u8>("256", 10), None);

        assert_eq!(to_double("1.5"), Some(1.5));
        assert_eq!(to_double(" -2e3 "), Some(-2000.0));
        assert_eq!(to_double("+0.25"), Some(0.25));
        assert_eq!(to_double("1.5x"), None);
        assert_eq!(to_double("+-1"), None);
        assert_eq!(to_double("++1"), None);
        assert_eq!(to_double(""), None);
        assert_eq!(to_double(".5"), Some(0.5));
        assert_eq!(to_double("5."), Some(5.0));
        assert_eq!(to_double("1e"), None);
        assert_eq!(to_double("INF"), Some(f64::INFINITY));
        assert!(to_double("nan").unwrap().is_nan());
        assert_eq!(to_double("1e400"), None);
        assert_eq!(to_double("1e-400"), None);
        assert_eq!(to_double("0e-400"), Some(0.0));
        assert_eq!(to_double("0x10"), None);
    }

    #[test]
    fn format_numbers() {
        assert_eq!(number_in_base(-42, 10), "-42");
        assert_eq!(unsigned_in_base(255, 16), "ff");
        assert_eq!(unsigned_in_base(u64::MAX, 10), "18446744073709551615");
        assert_eq!(number_in_base(i64::MIN, 10), "-9223372036854775808");
        let g = |v| number(v, FloatFormat::General, Some(6));
        assert_eq!(g(1.5), "1.5");
        assert_eq!(g(0.1 + 0.2), "0.3");
        assert_eq!(g(1234567.0), "1.23457e+06");
        assert_eq!(g(2.0), "2");
        assert_eq!(g(0.0001), "0.0001");
        assert_eq!(g(0.00001), "1e-05");
        assert_eq!(g(0.0), "0");
        assert_eq!(g(-0.0), "-0");
        assert_eq!(number(1.25, FloatFormat::Fixed, Some(1)), "1.2");
        assert_eq!(number(1.0 / 3.0, FloatFormat::Fixed, Some(3)), "0.333");
        assert_eq!(number(0.1 + 0.2, FloatFormat::General, None), "0.30000000000000004");
        assert_eq!(number(100.0, FloatFormat::General, None), "100");
        assert_eq!(number(100000.0, FloatFormat::General, None), "100000");
        assert_eq!(number(1000000.0, FloatFormat::General, None), "1e+06");
        assert_eq!(number(1234567.891, FloatFormat::General, None), "1.234567891e+06");
        assert_eq!(number(0.0001, FloatFormat::General, None), "0.0001");
        assert_eq!(number(1e100, FloatFormat::Fixed, None).len(), 101);
        assert_eq!(shortest(123456789012345680000.0), "123456789012345683968");
        assert_eq!(number(1e22, FloatFormat::Fixed, None), "10000000000000000000000");
        assert_eq!(number(1.5e-7, FloatFormat::Scientific, None), "1.5e-07");
        assert_eq!(number(1234.5, FloatFormat::Scientific, Some(2)), "1.23e+03");
        assert_eq!(number(f64::INFINITY, FloatFormat::General, Some(6)), "inf");
        assert_eq!(number(f64::NAN, FloatFormat::Fixed, Some(2)), "nan");
    }

    #[test]
    fn shortest_is_fixed_unless_scientific_is_shorter() {
        assert_eq!(shortest(100.0), "100");
        assert_eq!(shortest(10000.0), "10000");
        assert_eq!(shortest(100000.0), "1e+05");
        assert_eq!(shortest(123456.0), "123456");
        assert_eq!(shortest(0.001), "0.001");
        assert_eq!(shortest(0.0001), "1e-04");
        assert_eq!(shortest(1.5), "1.5");
        assert_eq!(shortest(-2.25), "-2.25");
        assert_eq!(shortest(0.0), "0");
        assert_eq!(shortest(1e100), "1e+100");
        assert_eq!(shortest(0.1 + 0.2), "0.30000000000000004");
    }

    #[test]
    fn utf8() {
        assert_eq!(String::from_utf8_lossy(b"a\xE4\xB8z"), "a\u{fffd}z");
        assert_eq!(String::from_utf8_lossy(b"\xC0\x80"), "\u{fffd}\u{fffd}");
        assert_eq!(String::from_utf8_lossy(b"\xF0\x9F\x98"), "\u{fffd}");
        let text = "aé中😀";
        let utf16: Vec<u16> = text.encode_utf16().collect();
        assert_eq!(utf16.len(), 5);
        assert_eq!(String::from_utf16_lossy(&utf16), text);
        assert_eq!(String::from_utf16_lossy(&[0x61, 0xD800, 0x62]), "a\u{fffd}b");
        let latin1: String = b"caf\xE9".iter().map(|&c| char::from(c)).collect();
        assert_eq!(latin1, "café");
    }

    #[test]
    fn hex() {
        assert_eq!(to_hex(b"\x00\xff\x10"), "00ff10");
        assert_eq!(from_hex("00FFffffffffff00"), Some(b"\x00\xff\xff\xff\xff\xff\xff\x00".to_vec()));
        assert_eq!(from_hex("abc"), None);
        assert_eq!(from_hex("zz"), None);
        assert_eq!(from_hex(""), Some(Vec::new()));
    }

    #[test]
    fn unicode_upper_case() {
        assert_eq!("é".to_uppercase(), "É");
        assert_eq!("ß".to_uppercase(), "SS");
        assert_eq!("ŉ".to_uppercase(), "ʼN");
        assert_eq!("ﬃ".to_uppercase(), "FFI");
        assert_eq!("ΐ".to_uppercase(), "\u{0399}\u{0308}\u{0301}");
        assert_eq!("istanbul".to_uppercase(), "ISTANBUL");
        assert_eq!("ǆ".to_uppercase(), "Ǆ");
        assert_eq!("𐐨".to_uppercase(), "𐐀");
        assert_eq!("中文 a1!".to_uppercase(), "中文 A1!");
    }
}
