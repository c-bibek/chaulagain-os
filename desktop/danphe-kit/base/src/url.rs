// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! file: URLs and the text/uri-list format of drops and the clipboard,
//! with percent escapes. Paths are bytes, so a file name that is not UTF-8
//! goes through unchanged.

use std::ffi::OsString;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};

/// "%41" and the like decoded; a malformed escape stays as it is.
pub fn percent_decoded(text: &str) -> Vec<u8> {
    let bytes = text.as_bytes();
    let mut result = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let high = (bytes[i + 1] as char).to_digit(16);
            let low = (bytes[i + 2] as char).to_digit(16);
            if let (Some(high), Some(low)) = (high, low) {
                result.push((high << 4 | low) as u8);
                i += 3;
                continue;
            }
        }
        result.push(bytes[i]);
        i += 1;
    }
    result
}

/// Every byte but unreserved ones (letters, digits, "-._~") and those in
/// `keep` written as %XX.
pub fn percent_encoded(bytes: &[u8], keep: &str) -> String {
    const DIGITS: &[u8; 16] = b"0123456789ABCDEF";
    let mut result = String::with_capacity(bytes.len());
    for &c in bytes {
        if c.is_ascii_alphanumeric() || matches!(c, b'-' | b'.' | b'_' | b'~') || keep.as_bytes().contains(&c) {
            result.push(c as char);
        } else {
            result.push('%');
            result.push(DIGITS[usize::from(c >> 4)] as char);
            result.push(DIGITS[usize::from(c & 0xf)] as char);
        }
    }
    result
}

/// The path of a file: URL ("file:///a%20b" or "file://localhost/a"), or
/// nothing for another scheme or host.
pub fn to_local_file(url: &str) -> Option<PathBuf> {
    if url.len() < 5 || !url.as_bytes()[..5].eq_ignore_ascii_case(b"file:") {
        return None;
    }
    let mut rest = &url[5..];
    if let Some(after) = rest.strip_prefix("//") {
        let slash = after.find('/');
        let host = &after[..slash.unwrap_or(after.len())];
        if !host.is_empty() && !host.eq_ignore_ascii_case("localhost") {
            return None;
        }
        rest = match slash {
            Some(slash) => &after[slash..],
            None => "/",
        };
    }
    // A query or fragment is not part of the path.
    let rest = &rest[..rest.find(['?', '#']).unwrap_or(rest.len())];
    if !rest.starts_with('/') {
        return None;
    }
    Some(PathBuf::from(OsString::from_vec(percent_decoded(rest))))
}

pub fn is_local_file(url: &str) -> bool {
    to_local_file(url).is_some()
}

/// "file://" and the absolute path, with what needs it escaped.
pub fn from_local_file(path: impl AsRef<Path>) -> String {
    format!("file://{}", percent_encoded(path.as_ref().as_os_str().as_bytes(), "/!$&'()*+,;=:@"))
}

/// The URLs of a text/uri-list, as dropped or pasted: one a line, trimmed,
/// empty lines and "#" comments left out.
pub fn parse_uri_list(text: &str) -> Vec<String> {
    let space = |c: char| matches!(c, ' ' | '\t' | '\r' | '\x0b' | '\x0c');
    text.split('\n')
        .map(|line| line.trim_matches(space))
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .map(str::to_owned)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_files() {
        assert_eq!(to_local_file("file:///home/a%20b"), Some(PathBuf::from("/home/a b")));
        assert_eq!(to_local_file("FILE://localhost/tmp/x"), Some(PathBuf::from("/tmp/x")));
        assert_eq!(to_local_file("file://LOCALHOST"), Some(PathBuf::from("/")));
        assert_eq!(to_local_file("file:/tmp/y?query#frag"), Some(PathBuf::from("/tmp/y")));
        assert_eq!(to_local_file("file://server/share"), None);
        assert_eq!(to_local_file("https://example.org/"), None);
        assert_eq!(to_local_file("file:relative"), None);
        assert_eq!(to_local_file("file:"), None);
        assert!(is_local_file("file:///"));
        assert_eq!(from_local_file("/home/a b/ü#1"), "file:///home/a%20b/%C3%BC%231");
        let raw = PathBuf::from(OsString::from_vec(b"/tmp/\xff".to_vec()));
        assert_eq!(from_local_file(&raw), "file:///tmp/%FF");
        assert_eq!(to_local_file(&from_local_file(&raw)), Some(raw));
    }

    #[test]
    fn local_files_as_the_cpp_test_checks_them() {
        assert_eq!(to_local_file("file:///usr/share/a%20b.jpg"), Some(PathBuf::from("/usr/share/a b.jpg")));
        assert_eq!(to_local_file("file://localhost/x"), Some(PathBuf::from("/x")));
        assert_eq!(to_local_file("FILE:/x?y#z"), Some(PathBuf::from("/x")));
        assert_eq!(to_local_file("file://server/x"), None);
        assert_eq!(to_local_file("https://example.org/x"), None);
        assert_eq!(to_local_file("/plain/path"), None);
        assert_eq!(from_local_file("/a b/ü#"), "file:///a%20b/%C3%BC%23");
        assert_eq!(to_local_file(&from_local_file("/a b/ü#")), Some(PathBuf::from("/a b/ü#")));
        assert_eq!(percent_decoded("100%"), b"100%");
        assert_eq!(percent_decoded("%zz%41"), b"%zzA");
        assert_eq!(
            parse_uri_list("file:///a.ics\r\n# a comment\r\n\r\n  file:///b%20c.ics  \r\nhttps://x/y"),
            ["file:///a.ics", "file:///b%20c.ics", "https://x/y"]
        );
        assert_eq!(parse_uri_list("file:///a\n"), ["file:///a"]);
        assert!(parse_uri_list("\r\n \n").is_empty());
    }

    #[test]
    fn escapes() {
        assert_eq!(percent_decoded("a%41%zz%4"), b"aA%zz%4");
        assert_eq!(percent_decoded("%41"), b"A");
        assert_eq!(percent_decoded("%4"), b"%4");
        assert_eq!(percent_encoded(b"a b/c~", "/"), "a%20b/c~");
        assert_eq!(percent_encoded(b"\x00\xff", ""), "%00%FF");
    }

    #[test]
    fn uri_lists() {
        let text = "# comment\r\nfile:///a\r\n\r\n  https://b/  \nfile:///c";
        assert_eq!(parse_uri_list(text), ["file:///a", "https://b/", "file:///c"]);
        assert!(parse_uri_list("").is_empty());
    }
}
