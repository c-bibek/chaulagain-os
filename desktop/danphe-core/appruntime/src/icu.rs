// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Locale ids through the system's ICU: their language, script and
//! country, and the subtags a bare language most likely means ("ja" is
//! "ja_Jpan_JP"). The same library and data the rest of the desktop uses,
//! so every program reads a language code alike.

use std::ffi::{CStr, CString, c_char};

mod ffi {
    use std::ffi::c_char;
    include!(concat!(env!("OUT_DIR"), "/icu_functions.rs"));
}

type IdFunction = unsafe extern "C" fn(*const c_char, *mut c_char, i32, *mut i32) -> i32;

// ICU's language field holds fewer characters than this.
const LANGUAGE_CAPACITY: usize = 12;

// One of ICU's functions from a locale id to text; nothing when it fails.
fn call(function: IdFunction, id: &CStr) -> Option<CString> {
    let mut buffer = vec![0u8; 512];
    let mut status = 0;
    // SAFETY: `id` is NUL-terminated and the buffer valid for writes of the
    // capacity given; ICU writes no further.
    let length = unsafe { function(id.as_ptr(), buffer.as_mut_ptr().cast(), buffer.len() as i32, &mut status) };
    // Errors are above zero, warnings below.
    if status > 0 || length < 0 || length as usize >= buffer.len() {
        return None;
    }
    buffer.truncate(length as usize);
    CString::new(buffer).ok()
}

fn text(value: CString) -> String {
    value.to_string_lossy().into_owned()
}

/// A locale as ICU reads an id.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Locale {
    name: CString,
    pub language: String,
    pub script: String,
    pub country: String,
}

impl Locale {
    /// The locale of an id such as "zh_Hans_CN" or "en-US"; nothing for one
    /// ICU cannot read.
    pub fn new(id: &str) -> Option<Locale> {
        let id = CString::new(id).ok()?;
        Self::from_name(call(ffi::uloc_getName, &id)?)
    }

    fn from_name(name: CString) -> Option<Locale> {
        let language = text(call(ffi::uloc_getLanguage, &name)?);
        if language.len() >= LANGUAGE_CAPACITY {
            return None;
        }
        let script = text(call(ffi::uloc_getScript, &name)?);
        let country = text(call(ffi::uloc_getCountry, &name)?);
        Some(Locale { name, language, script, country })
    }

    /// With the script and country it most likely has; nothing when ICU
    /// cannot tell.
    pub fn with_likely_subtags(&self) -> Option<Locale> {
        let maximized = call(ffi::uloc_addLikelySubtags, &self.name)?;
        Self::from_name(call(ffi::uloc_getName, &maximized)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_ids_and_their_likely_subtags() {
        let locale = Locale::new("zh-Hant-TW").unwrap();
        assert_eq!((locale.language.as_str(), locale.script.as_str(), locale.country.as_str()), ("zh", "Hant", "TW"));
        let full = Locale::new("ja").unwrap().with_likely_subtags().unwrap();
        assert_eq!((full.language.as_str(), full.script.as_str(), full.country.as_str()), ("ja", "Jpan", "JP"));
        let serbian = Locale::new("sr_Latn").unwrap().with_likely_subtags().unwrap();
        assert_eq!((serbian.script.as_str(), serbian.country.as_str()), ("Latn", "RS"));
        assert_eq!(Locale::new("").unwrap().language, "");
    }
}
