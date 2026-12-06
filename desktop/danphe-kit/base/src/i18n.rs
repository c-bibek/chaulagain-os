// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Text people read, translated through the gettext catalogs installed in
//! /usr/share/locale. A program sets its own domain once; a library looks
//! its text up in its own domain with the `d` forms. Source strings are US
//! English, with named placeholders, "{name}", that [`format`] fills in, so
//! a translation can move them.

use std::ffi::{CStr, CString, c_char, c_ulong};

const LOCALE_DIR: &str = "/usr/share/locale";

// The C library's message catalogs.
unsafe extern "C" {
    fn bindtextdomain(domain: *const c_char, dir: *const c_char) -> *mut c_char;
    fn bind_textdomain_codeset(domain: *const c_char, codeset: *const c_char) -> *mut c_char;
    fn textdomain(domain: *const c_char) -> *mut c_char;
    fn dgettext(domain: *const c_char, id: *const c_char) -> *mut c_char;
    fn dngettext(domain: *const c_char, id: *const c_char, plural: *const c_char, n: c_ulong) -> *mut c_char;
}

fn c_string(text: &str) -> CString {
    // A text with a NUL can't be in a catalog; looked up up to it.
    CString::new(text).unwrap_or_else(|error| {
        let end = error.nul_position();
        CString::new(&text[..end]).unwrap_or_default()
    })
}

/// Binds `domain` to the installed catalogs and makes it the one [`tr`] reads.
pub fn set_domain(domain: &str) {
    bind_domain(domain);
    let domain = c_string(domain);
    // SAFETY: a valid C string; the library copies it.
    unsafe {
        textdomain(domain.as_ptr());
    }
}

/// Binds `domain` without making it current, for a library's own catalog.
pub fn bind_domain(domain: &str) {
    let (domain, dir, codeset) = (c_string(domain), c_string(LOCALE_DIR), c_string("UTF-8"));
    // SAFETY: valid C strings; the library copies them.
    unsafe {
        bindtextdomain(domain.as_ptr(), dir.as_ptr());
        bind_textdomain_codeset(domain.as_ptr(), codeset.as_ptr());
    }
}

fn lookup(domain: Option<&str>, key: &str) -> Option<String> {
    let domain = domain.map(c_string);
    let key = c_string(key);
    // SAFETY: valid C strings in; the library returns either the key's own
    // pointer or a string in a loaded catalog, which stays valid.
    let translated = unsafe {
        CStr::from_ptr(dgettext(domain.as_ref().map_or(std::ptr::null(), |d| d.as_ptr()), key.as_ptr()))
    };
    Some(translated.to_string_lossy().into_owned())
}

/// `text` in the program's language.
pub fn tr(text: &str) -> String {
    dtr(None, text)
}

/// The same text can need different translations in different places; the
/// context tells them apart and is never shown.
pub fn trc(context: &str, text: &str) -> String {
    dtrc(None, context, text)
}

/// The singular or a plural form for `n`, with "{n}" filled in.
pub fn trn(singular: &str, plural: &str, n: u64) -> String {
    dtrn(None, singular, plural, n)
}

pub fn dtr(domain: Option<&str>, text: &str) -> String {
    // The catalogs map the empty text to their header.
    if text.is_empty() {
        return String::new();
    }
    lookup(domain, text).unwrap_or_else(|| text.to_owned())
}

pub fn dtrc(domain: Option<&str>, context: &str, text: &str) -> String {
    let key = format!("{context}\u{4}{text}");
    match lookup(domain, &key) {
        Some(translated) if translated != key => translated,
        _ => text.to_owned(),
    }
}

pub fn dtrn(domain: Option<&str>, singular: &str, plural: &str, n: u64) -> String {
    let (domain, singular, plural) = (domain.map(c_string), c_string(singular), c_string(plural));
    // SAFETY: as in `lookup`.
    let chosen = unsafe {
        CStr::from_ptr(dngettext(
            domain.as_ref().map_or(std::ptr::null(), |d| d.as_ptr()),
            singular.as_ptr(),
            plural.as_ptr(),
            n as c_ulong,
        ))
    };
    // Plain digits for now; grouped the locale's way once the locale
    // module comes over.
    format(&chosen.to_string_lossy(), &[("n", &n.to_string())])
}

/// Marks text translated later, where it's shown, for tables built before
/// the domain is set; the text unchanged.
pub const fn tr_noop(text: &str) -> &str {
    text
}

/// Replaces each "{name}" in `pattern` with its argument; unknown names stay.
pub fn format(pattern: &str, arguments: &[(&str, &str)]) -> String {
    let mut result = String::with_capacity(pattern.len());
    let mut rest = pattern;
    while let Some(open) = rest.find('{') {
        let Some(close) = rest[open + 1..].find('}').map(|c| open + 1 + c) else {
            break;
        };
        result.push_str(&rest[..open]);
        let name = &rest[open + 1..close];
        match arguments.iter().find(|(key, _)| *key == name) {
            Some((_, value)) => result.push_str(value),
            None => result.push_str(&rest[open..=close]),
        }
        rest = &rest[close + 1..];
    }
    result.push_str(rest);
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_fills_named_placeholders_and_keeps_unknown_ones() {
        assert_eq!(format("{a} and {b}", &[("b", "2"), ("a", "1")]), "1 and 2");
        assert_eq!(format("{a} {missing}", &[("a", "x")]), "x {missing}");
        assert_eq!(format("open { only", &[]), "open { only");
        assert_eq!(format("", &[]), "");
    }

    #[test]
    fn untranslated_text_comes_back_as_is() {
        set_domain("danphe-kit-test-without-catalog");
        assert_eq!(tr("Calculator"), "Calculator");
        assert_eq!(trc("menu", "Window"), "Window");
        assert_eq!(tr(""), "");
    }
}
