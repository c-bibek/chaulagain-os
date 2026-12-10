// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Text compared as Unicode case folding does, through the system's ICU:
//! the search finds "ärger" in "ÄRGER" as every Danphe program would.

use std::ffi::{CString, c_void};
use std::sync::OnceLock;

/// ICU's default folding, U_FOLD_CASE_DEFAULT.
pub const FOLD_CASE_DEFAULT: u32 = 0;

type FoldCase = unsafe extern "C" fn(i32, u32) -> i32;
type IsWhiteSpace = unsafe extern "C" fn(i32) -> i8;

struct Functions {
    fold_case: Option<FoldCase>,
    is_white_space: Option<IsWhiteSpace>,
}

fn symbol(name: &str) -> Option<*mut c_void> {
    let name = CString::new(name).ok()?;
    // SAFETY: a lookup in the libraries already loaded.
    let found = unsafe { libc::dlsym(libc::RTLD_DEFAULT, name.as_ptr()) };
    (!found.is_null()).then_some(found)
}

// ICU names its entry points after its version, u_foldCase_76; an
// unrenamed build first, then the newest release down.
fn versioned(name: &str) -> Option<*mut c_void> {
    std::iter::once(String::new())
        .chain((40..=200).rev().map(|version| format!("_{version}")))
        .find_map(|suffix| symbol(&format!("{name}{suffix}")))
}

fn functions() -> &'static Functions {
    static FUNCTIONS: OnceLock<Functions> = OnceLock::new();
    FUNCTIONS.get_or_init(|| {
        if versioned("u_foldCase").is_none() {
            // Not loaded yet by anything else in the program.
            for version in (40..=200).rev() {
                let Ok(library) = CString::new(format!("libicuuc.so.{version}")) else { continue };
                // SAFETY: opening a system library by name; it stays loaded.
                if !unsafe { libc::dlopen(library.as_ptr(), libc::RTLD_NOW | libc::RTLD_GLOBAL) }.is_null() {
                    break;
                }
            }
        }
        // SAFETY: each pointer is the ICU entry point of that name, whose
        // C signature the type spells.
        unsafe {
            Functions {
                fold_case: versioned("u_foldCase").map(|f| std::mem::transmute::<*mut c_void, FoldCase>(f)),
                is_white_space: versioned("u_isUWhiteSpace")
                    .map(|f| std::mem::transmute::<*mut c_void, IsWhiteSpace>(f)),
            }
        }
    })
}

fn fold(c: char) -> u32 {
    match functions().fold_case {
        // SAFETY: a plain function of a code point.
        Some(fold) => unsafe { fold(c as i32, FOLD_CASE_DEFAULT) as u32 },
        None => c.to_lowercase().next().map_or(c as u32, |c| c as u32),
    }
}

fn is_space(c: char) -> bool {
    let code = c as u32;
    if (0x09..=0x0D).contains(&code) || code == 0x20 || code == 0x85 || code == 0xA0 {
        return true;
    }
    match functions().is_white_space {
        // SAFETY: a plain function of a code point.
        Some(is_white_space) => unsafe { is_white_space(code as i32) != 0 },
        None => c.is_whitespace(),
    }
}

/// Without white space at either end, by Unicode's definition.
pub fn trimmed(text: &str) -> String {
    text.trim_matches(is_space).to_owned()
}

/// Whether the text contains the other one, ignoring case.
pub fn contains_ignoring_case(text: &str, part: &str) -> bool {
    let haystack: Vec<u32> = text.chars().map(fold).collect();
    let needle: Vec<u32> = part.chars().map(fold).collect();
    needle.is_empty() || haystack.windows(needle.len()).any(|window| window == needle.as_slice())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folds_and_trims_as_unicode_does() {
        assert!(contains_ignoring_case("ÄRGER im Büro", "ärger"));
        // Simple folding, one code point for one: ß stays itself.
        assert!(!contains_ignoring_case("Straße", "STRASSE"));
        assert!(contains_ignoring_case("anything", ""));
        assert!(!contains_ignoring_case("", "a"));
        assert_eq!(trimmed("\u{3000} ÄRGER \u{2003}\n"), "ÄRGER");
        assert_eq!(trimmed("  "), "");
    }

    // U_FOLD_CASE_DEFAULT as the installed header defines it; skipped
    // without the header.
    #[test]
    fn constant_matches_the_installed_header() {
        let Ok(header) = std::fs::read_to_string("/usr/include/unicode/stringoptions.h") else {
            eprintln!("skipped: ICU's headers are not installed");
            return;
        };
        assert!(header.contains(&format!("#define U_FOLD_CASE_DEFAULT {FOLD_CASE_DEFAULT}\n")));
    }
}
