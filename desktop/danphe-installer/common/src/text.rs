// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Text as the system's files and programs hand it over: bytes, split at
//! ASCII whitespace or a separator, and numbers in decimal.

/// Space, tab, line feed, vertical tab, form feed and carriage return.
pub fn is_space(c: u8) -> bool {
    matches!(c, b' ' | b'\t' | b'\n' | 0x0b | 0x0c | b'\r')
}

/// Without the whitespace at either end.
pub fn trimmed(text: &[u8]) -> &[u8] {
    let start = text.iter().position(|&c| !is_space(c)).unwrap_or(text.len());
    let end = text.iter().rposition(|&c| !is_space(c)).map_or(start, |last| last + 1);
    &text[start..end]
}

/// Trimmed, with each run of whitespace inside made one space.
pub fn simplified(text: &[u8]) -> Vec<u8> {
    let mut result = Vec::with_capacity(text.len());
    let mut space = false;
    for &c in trimmed(text) {
        if is_space(c) {
            space = true;
            continue;
        }
        if space {
            result.push(b' ');
        }
        space = false;
        result.push(c);
    }
    result
}

/// The words between runs of whitespace.
pub fn split_whitespace(text: &[u8]) -> Vec<&[u8]> {
    text.split(|&c| is_space(c)).filter(|word| !word.is_empty()).collect()
}

/// The parts between separators, empty ones included: "a\n" is "a" and "".
pub fn split(text: &[u8], separator: u8) -> Vec<&[u8]> {
    text.split(|&c| c == separator).collect()
}

/// A decimal number of the type, with an optional sign, between whitespace;
/// none on any other character, out of the type's range or for no digits.
pub fn to_number<T: TryFrom<i128>>(text: &[u8]) -> Option<T> {
    let mut digits = trimmed(text);
    let mut negative = false;
    if let Some((&sign @ (b'+' | b'-'), rest)) = digits.split_first() {
        negative = sign == b'-';
        digits = rest;
    }
    if digits.is_empty() || !digits.iter().all(u8::is_ascii_digit) {
        return None;
    }
    // Wider than any value of the types asked for; more digits overflow.
    let mut magnitude: i128 = 0;
    for &digit in digits {
        magnitude = magnitude.checked_mul(10)?.checked_add(i128::from(digit - b'0'))?;
        if magnitude > i128::from(u64::MAX) + 1 {
            return None;
        }
    }
    T::try_from(if negative { -magnitude } else { magnitude }).ok()
}

/// Every occurrence of `from` replaced with `to`.
pub fn replace_all(text: &[u8], from: &[u8], to: &[u8]) -> Vec<u8> {
    let mut result = Vec::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.windows(from.len()).position(|window| window == from) {
        result.extend_from_slice(&rest[..at]);
        result.extend_from_slice(to);
        rest = &rest[at + from.len()..];
    }
    result.extend_from_slice(rest);
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trims_and_simplifies_ascii_whitespace() {
        assert_eq!(trimmed(b" \t\x0bx y\x0c\r\n"), b"x y");
        assert_eq!(trimmed(b"   "), b"");
        assert_eq!(simplified(b"  FAST  SSD\t512GB   \n"), b"FAST SSD 512GB");
        assert_eq!(split_whitespace(b"  de_DE.UTF-8\t UTF-8\n"), vec![&b"de_DE.UTF-8"[..], b"UTF-8"]);
        assert_eq!(split(b"a\n\nb\n", b'\n'), vec![&b"a"[..], b"", b"b", b""]);
        assert_eq!(split(b"", b'\n'), vec![&b""[..]]);
    }

    #[test]
    fn numbers_take_a_sign_and_keep_to_the_range() {
        assert_eq!(to_number::<u64>(b"1000215216\n"), Some(1_000_215_216));
        assert_eq!(to_number::<u64>(b" +7 "), Some(7));
        assert_eq!(to_number::<u64>(b"-0"), Some(0));
        assert_eq!(to_number::<u64>(b"-1"), None);
        assert_eq!(to_number::<u64>(b"18446744073709551615"), Some(u64::MAX));
        assert_eq!(to_number::<u64>(b"18446744073709551616"), None);
        assert_eq!(to_number::<i32>(b"-2147483648"), Some(i32::MIN));
        assert_eq!(to_number::<i32>(b"2147483648"), None);
        assert_eq!(to_number::<u32>(b"1000x"), None);
        assert_eq!(to_number::<u32>(b"+-1"), None);
        assert_eq!(to_number::<u32>(b""), None);
        assert_eq!(to_number::<u32>(b"0x10"), None);
        assert_eq!(to_number::<u32>(b"99999999999999999999999999999999999999999"), None);
    }

    #[test]
    fn replaces_every_occurrence() {
        assert_eq!(replace_all(b"/media/a\\040b\\040c", b"\\040", b" "), b"/media/a b c");
        assert_eq!(replace_all(b"it's", b"'", b"'\\''"), b"it'\\''s");
    }
}
