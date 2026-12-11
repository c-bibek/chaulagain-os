// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! String helpers the client's parsers and forms share.

/// C's isspace in the C locale.
pub fn is_space(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\x0B' | '\x0C' | '\r')
}

pub fn trimmed(text: &str) -> String {
    text.trim_matches(is_space).to_owned()
}

pub fn lower(text: &str) -> String {
    text.to_ascii_lowercase()
}

pub fn equals_ignoring_case(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.eq_ignore_ascii_case(b)
}

/// Without empty parts.
pub fn split(text: &str, separator: char) -> Vec<String> {
    text.split(separator).filter(|part| !part.is_empty()).map(str::to_owned).collect()
}

pub fn join(parts: &[String], separator: &str) -> String {
    parts.join(separator)
}

/// "%1", "%2" ... replaced in order.
pub fn arg(pattern: &str, values: &[&str]) -> String {
    crate::i18n::arg(pattern, values)
}

/// A random version 4 UUID, as NetworkManager's profiles carry.
pub fn new_uuid() -> String {
    let mut bytes = [0u8; 16];
    let mut filled = 0;
    while filled < bytes.len() {
        // SAFETY: writes at most the rest of the buffer.
        let read = unsafe { libc::getrandom(bytes[filled..].as_mut_ptr().cast(), bytes.len() - filled, 0) };
        if read > 0 {
            filled += read as usize;
        }
    }
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let hex: Vec<String> = bytes.iter().map(|b| format!("{b:02x}")).collect();
    format!(
        "{}-{}-{}-{}-{}",
        hex[0..4].concat(),
        hex[4..6].concat(),
        hex[6..8].concat(),
        hex[8..10].concat(),
        hex[10..16].concat()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn helpers_behave_as_the_parsers_expect() {
        assert_eq!(trimmed("  a b\t\n"), "a b");
        assert_eq!(split(",a,,b,", ','), vec!["a", "b"]);
        assert!(equals_ignoring_case("WireGuard", "wireguard"));
        let uuid = new_uuid();
        assert_eq!(uuid.len(), 36);
        assert_eq!(&uuid[14..15], "4");
        assert!(matches!(&uuid[19..20], "8" | "9" | "a" | "b"));
    }
}
