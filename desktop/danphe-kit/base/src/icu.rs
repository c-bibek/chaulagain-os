// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The parts of the system's ICU the locale and collation modules use: the
//! same library and CLDR data as the rest of the desktop, so names,
//! formats and sort orders come out alike in every program.

#![allow(dead_code)]

use std::ffi::{CStr, CString, c_char, c_void};

#[allow(non_snake_case, dead_code)]
pub(crate) mod ffi {
    use std::ffi::{c_char, c_void};
    include!(concat!(env!("OUT_DIR"), "/icu_functions.rs"));
}

// Enumerations of ICU's C interface, as its headers number them; the test
// below compares them with the installed headers.
pub(crate) const UDAT_FULL: i32 = 0;
pub(crate) const UDAT_SHORT: i32 = 3;
pub(crate) const UDAT_NONE: i32 = -1;
pub(crate) const UDAT_MONTHS: i32 = 1;
pub(crate) const UDAT_SHORT_MONTHS: i32 = 2;
pub(crate) const UDAT_WEEKDAYS: i32 = 3;
pub(crate) const UDAT_SHORT_WEEKDAYS: i32 = 4;
pub(crate) const UDAT_AM_PMS: i32 = 5;
pub(crate) const UDAT_NARROW_MONTHS: i32 = 8;
pub(crate) const UDAT_NARROW_WEEKDAYS: i32 = 9;
pub(crate) const UDAT_STANDALONE_MONTHS: i32 = 10;
pub(crate) const UDAT_STANDALONE_SHORT_MONTHS: i32 = 11;
pub(crate) const UDAT_STANDALONE_NARROW_MONTHS: i32 = 12;
pub(crate) const UDAT_STANDALONE_WEEKDAYS: i32 = 13;
pub(crate) const UDAT_STANDALONE_SHORT_WEEKDAYS: i32 = 14;
pub(crate) const UDAT_STANDALONE_NARROW_WEEKDAYS: i32 = 15;
pub(crate) const UCAL_GREGORIAN: i32 = 1;
pub(crate) const UCAL_FIRST_DAY_OF_WEEK: i32 = 1;
pub(crate) const UCAL_SUNDAY: i32 = 1;
pub(crate) const UCAL_WEEKDAY: i32 = 0;
pub(crate) const UCAL_STANDARD: i32 = 0;
pub(crate) const UCAL_DST: i32 = 2;
pub(crate) const UNUM_DECIMAL: i32 = 1;
pub(crate) const UNUM_DECIMAL_SEPARATOR_SYMBOL: i32 = 0;
pub(crate) const UNUM_GROUPING_SEPARATOR_SYMBOL: i32 = 1;
pub(crate) const UNUM_ZERO_DIGIT_SYMBOL: i32 = 4;
pub(crate) const UNUM_MINUS_SIGN_SYMBOL: i32 = 6;
pub(crate) const UNUM_PLUS_SIGN_SYMBOL: i32 = 7;
pub(crate) const UMS_US: i32 = 1;
pub(crate) const UMS_UK: i32 = 2;
pub(crate) const URES_STRING: i32 = 0;
pub(crate) const UDISPCTX_STANDARD_NAMES: i32 = 0;
pub(crate) const UDISPCTX_DIALECT_NAMES: i32 = 1;
pub(crate) const UDISPCTX_CAPITALIZATION_FOR_UI_LIST_OR_MENU: i32 = 0x103;
pub(crate) const UCOL_LESS: i32 = -1;
pub(crate) const UCOL_GREATER: i32 = 1;
pub(crate) const UCOL_ALTERNATE_HANDLING: i32 = 1;
pub(crate) const UCOL_STRENGTH: i32 = 5;
pub(crate) const UCOL_NUMERIC_COLLATION: i32 = 7;
pub(crate) const UCOL_SECONDARY: i32 = 1;
pub(crate) const UCOL_SHIFTED: i32 = 20;
pub(crate) const UCOL_ON: i32 = 17;

// Capacities of ICU's locale id parts, from uloc.h.
pub(crate) const ULOC_LANG_CAPACITY: usize = 12;
pub(crate) const ULOC_COUNTRY_CAPACITY: usize = 4;
pub(crate) const ULOC_SCRIPT_CAPACITY: usize = 6;
pub(crate) const ULOC_FULLNAME_CAPACITY: usize = 157;
pub(crate) const ULOC_KEYWORDS_CAPACITY: usize = 96;
pub(crate) const ULOC_KEYWORD_AND_VALUES_CAPACITY: usize = 100;

pub(crate) use ffi::DATA_NAME;

/// Errors are above zero; warnings, below it, are a success.
pub(crate) fn failed(status: i32) -> bool {
    status > 0
}

pub(crate) fn c_string(text: &str) -> CString {
    CString::new(text).unwrap_or_else(|error| {
        let end = error.nul_position();
        CString::new(&text[..end]).unwrap_or_default()
    })
}

/// UTF-16 from ICU as UTF-8; a lone surrogate becomes U+FFFD.
pub(crate) fn from_utf16(text: &[u16]) -> String {
    String::from_utf16_lossy(text)
}

/// `length` units at `text`, as ICU hands out its strings; empty for none.
pub(crate) fn from_utf16_raw(text: *const u16, length: i32) -> String {
    if text.is_null() || length <= 0 {
        return String::new();
    }
    // SAFETY: ICU returned the pointer with this many units after it.
    from_utf16(unsafe { std::slice::from_raw_parts(text, length as usize) })
}

pub(crate) fn to_utf16(text: &str) -> Vec<u16> {
    text.encode_utf16().collect()
}

/// Calls an ICU function that writes UTF-16 into a buffer of `capacity`
/// units, as the callers in C do with a fixed array; empty on failure.
pub(crate) fn utf16_result(capacity: usize, call: impl FnOnce(*mut u16, i32, &mut i32) -> i32) -> Option<String> {
    let mut buffer = vec![0u16; capacity];
    let mut status = 0;
    let length = call(buffer.as_mut_ptr(), capacity as i32, &mut status);
    if failed(status) || length < 0 {
        return None;
    }
    Some(from_utf16(&buffer[..(length as usize).min(capacity)]))
}

/// One of ICU's functions from a locale id into a char array of
/// `capacity`: what it wrote up to the first NUL, as a C caller reads the
/// array, even when it reports an error. `None` with the status on error.
pub(crate) fn id_result(
    capacity: usize,
    call: impl FnOnce(*mut c_char, i32, &mut i32) -> i32,
) -> (String, i32) {
    let mut buffer = vec![0u8; capacity + 1];
    let mut status = 0;
    call(buffer.as_mut_ptr().cast(), capacity as i32, &mut status);
    let text = CStr::from_bytes_until_nul(&buffer).map(|text| text.to_string_lossy().into_owned()).unwrap_or_default();
    (text, status)
}

type IdFunction = unsafe extern "C" fn(*const c_char, *mut c_char, i32, *mut i32) -> i32;

fn id_part(function: IdFunction, id: &str, capacity: usize) -> (String, i32) {
    let id = c_string(id);
    // SAFETY: a NUL-terminated id in, a buffer one longer than the capacity
    // given out; ICU writes no further.
    id_result(capacity, |buffer, capacity, status| unsafe { function(id.as_ptr(), buffer, capacity, status) })
}

/// uloc_addLikelySubtags into a full-name array; the id itself on failure.
pub(crate) fn likely_subtags(id: &str) -> String {
    let (likely, status) = id_part(ffi::uloc_addLikelySubtags, id, ULOC_FULLNAME_CAPACITY);
    if failed(status) { id.to_owned() } else { likely }
}

pub(crate) fn language_of(id: &str) -> String {
    id_part(ffi::uloc_getLanguage, id, ULOC_LANG_CAPACITY).0
}

pub(crate) fn country_of(id: &str) -> String {
    id_part(ffi::uloc_getCountry, id, ULOC_COUNTRY_CAPACITY).0
}

pub(crate) fn script_of(id: &str) -> String {
    id_part(ffi::uloc_getScript, id, ULOC_SCRIPT_CAPACITY).0
}

/// uloc_getBaseName; the id itself on failure.
pub(crate) fn base_name(id: &str) -> String {
    let (name, status) = id_part(ffi::uloc_getBaseName, id, ULOC_FULLNAME_CAPACITY);
    if failed(status) { id.to_owned() } else { name }
}

/// The id with a keyword set, such as "calendar=gregorian"; the id as it
/// was on failure.
pub(crate) fn with_keyword(id: &str, keyword: &str, value: &str) -> String {
    let capacity = ULOC_FULLNAME_CAPACITY + ULOC_KEYWORD_AND_VALUES_CAPACITY;
    let mut buffer = vec![0u8; capacity + 1];
    let bytes = id.as_bytes();
    // As snprintf into the array: cut to fit, always terminated.
    let copied = bytes.len().min(capacity - 1);
    buffer[..copied].copy_from_slice(&bytes[..copied]);
    let (keyword, value) = (c_string(keyword), c_string(value));
    let mut status = 0;
    // SAFETY: the buffer holds a terminated id and has `capacity` bytes.
    unsafe {
        ffi::uloc_setKeywordValue(keyword.as_ptr(), value.as_ptr(), buffer.as_mut_ptr().cast(), capacity as i32, &mut status);
    }
    if failed(status) {
        return id.to_owned();
    }
    CStr::from_bytes_until_nul(&buffer).map(|text| text.to_string_lossy().into_owned()).unwrap_or_default()
}

/// A keyword's value in the id; empty when it has none.
pub(crate) fn keyword_value(id: &str, keyword: &str) -> String {
    let (id, keyword) = (c_string(id), c_string(keyword));
    let mut buffer = vec![0u8; ULOC_KEYWORDS_CAPACITY];
    let mut status = 0;
    // SAFETY: terminated strings in, the buffer's own capacity given.
    let length = unsafe {
        ffi::uloc_getKeywordValue(id.as_ptr(), keyword.as_ptr(), buffer.as_mut_ptr().cast(), buffer.len() as i32, &mut status)
    };
    if failed(status) || length <= 0 {
        return String::new();
    }
    String::from_utf8_lossy(&buffer[..(length as usize).min(buffer.len())]).into_owned()
}

/// A resource bundle, closed when it goes.
pub(crate) struct Resource(*mut c_void);

impl Resource {
    pub(crate) fn open(package: Option<&str>, id: &str) -> Option<Resource> {
        let package = package.map(c_string);
        let id = c_string(id);
        let mut status = 0;
        // SAFETY: terminated strings or null for the package.
        let bundle =
            unsafe { ffi::ures_open(package.as_ref().map_or(std::ptr::null(), |p| p.as_ptr()), id.as_ptr(), &mut status) };
        if failed(status) {
            if !bundle.is_null() {
                // SAFETY: ICU's own handle.
                unsafe { ffi::ures_close(bundle) };
            }
            return None;
        }
        (!bundle.is_null()).then_some(Resource(bundle))
    }

    pub(crate) fn as_ptr(&self) -> *const c_void {
        self.0
    }

    /// A nested resource by its keys, inherited from parent locales as
    /// needed, as CLDR does.
    pub(crate) fn find(&self, keys: &[&str]) -> Option<Resource> {
        let mut current: Option<Resource> = None;
        for key in keys {
            let parent = current.as_ref().map_or(self.0 as *const c_void, |r| r.0 as *const c_void);
            let key = c_string(key);
            let mut status = 0;
            // SAFETY: a live bundle and a terminated key; a fresh child is
            // returned, ours to close.
            let child = unsafe { ffi::ures_getByKeyWithFallback(parent, key.as_ptr(), std::ptr::null_mut(), &mut status) };
            if failed(status) {
                if !child.is_null() {
                    unsafe { ffi::ures_close(child) };
                }
                return None;
            }
            current = Some(Resource(child));
        }
        current
    }

    /// The string of a string resource; empty for another type.
    pub(crate) fn string(&self) -> String {
        // SAFETY: a live bundle.
        if unsafe { ffi::ures_getType(self.0) } != URES_STRING {
            return String::new();
        }
        let (mut length, mut status) = (0, 0);
        // SAFETY: as above; the string stays with the bundle.
        let text = unsafe { ffi::ures_getString(self.0, &mut length, &mut status) };
        if failed(status) { String::new() } else { from_utf16_raw(text, length) }
    }

    pub(crate) fn string_at(&self, keys: &[&str]) -> String {
        self.find(keys).map(|resource| resource.string()).unwrap_or_default()
    }

    pub(crate) fn string_by_index(&self, index: i32) -> Option<String> {
        let (mut length, mut status) = (0, 0);
        // SAFETY: a live bundle.
        let text = unsafe { ffi::ures_getStringByIndex(self.0, index, &mut length, &mut status) };
        (!failed(status)).then(|| from_utf16_raw(text, length))
    }
}

impl Drop for Resource {
    fn drop(&mut self) {
        // SAFETY: opened by ICU, closed once.
        unsafe { ffi::ures_close(self.0) };
    }
}

/// An ICU handle closed by `close` when it goes.
pub(crate) struct Handle {
    pointer: *mut c_void,
    close: unsafe extern "C" fn(*mut c_void),
}

impl Handle {
    /// Nothing for a null pointer.
    pub(crate) fn new(pointer: *mut c_void, close: unsafe extern "C" fn(*mut c_void)) -> Option<Handle> {
        (!pointer.is_null()).then_some(Handle { pointer, close })
    }

    pub(crate) fn as_ptr(&self) -> *mut c_void {
        self.pointer
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: the handle came from the function `close` belongs to.
        unsafe { (self.close)(self.pointer) };
    }
}

// SAFETY: the handles used across threads (collators) are only read by
// ICU's thread-safe functions once opened.
unsafe impl Send for Handle {}
unsafe impl Sync for Handle {}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    // The constants above, as the installed headers number them. Skipped
    // without the headers or a C compiler; a failure to build with them is
    // a failure.
    #[test]
    fn constants_match_the_installed_headers() {
        if !std::path::Path::new("/usr/include/unicode/udat.h").exists() {
            eprintln!("skipped: ICU's headers are not installed");
            return;
        }
        let Ok(compiler) = Command::new("cc").arg("--version").output() else {
            eprintln!("skipped: no C compiler");
            return;
        };
        assert!(compiler.status.success());
        let names = [
            ("UDAT_FULL", UDAT_FULL),
            ("UDAT_SHORT", UDAT_SHORT),
            ("UDAT_NONE", UDAT_NONE),
            ("UDAT_MONTHS", UDAT_MONTHS),
            ("UDAT_SHORT_MONTHS", UDAT_SHORT_MONTHS),
            ("UDAT_WEEKDAYS", UDAT_WEEKDAYS),
            ("UDAT_SHORT_WEEKDAYS", UDAT_SHORT_WEEKDAYS),
            ("UDAT_AM_PMS", UDAT_AM_PMS),
            ("UDAT_NARROW_MONTHS", UDAT_NARROW_MONTHS),
            ("UDAT_NARROW_WEEKDAYS", UDAT_NARROW_WEEKDAYS),
            ("UDAT_STANDALONE_MONTHS", UDAT_STANDALONE_MONTHS),
            ("UDAT_STANDALONE_SHORT_MONTHS", UDAT_STANDALONE_SHORT_MONTHS),
            ("UDAT_STANDALONE_NARROW_MONTHS", UDAT_STANDALONE_NARROW_MONTHS),
            ("UDAT_STANDALONE_WEEKDAYS", UDAT_STANDALONE_WEEKDAYS),
            ("UDAT_STANDALONE_SHORT_WEEKDAYS", UDAT_STANDALONE_SHORT_WEEKDAYS),
            ("UDAT_STANDALONE_NARROW_WEEKDAYS", UDAT_STANDALONE_NARROW_WEEKDAYS),
            ("UCAL_GREGORIAN", UCAL_GREGORIAN),
            ("UCAL_FIRST_DAY_OF_WEEK", UCAL_FIRST_DAY_OF_WEEK),
            ("UCAL_SUNDAY", UCAL_SUNDAY),
            ("UCAL_WEEKDAY", UCAL_WEEKDAY),
            ("UCAL_STANDARD", UCAL_STANDARD),
            ("UCAL_DST", UCAL_DST),
            ("UNUM_DECIMAL", UNUM_DECIMAL),
            ("UNUM_DECIMAL_SEPARATOR_SYMBOL", UNUM_DECIMAL_SEPARATOR_SYMBOL),
            ("UNUM_GROUPING_SEPARATOR_SYMBOL", UNUM_GROUPING_SEPARATOR_SYMBOL),
            ("UNUM_ZERO_DIGIT_SYMBOL", UNUM_ZERO_DIGIT_SYMBOL),
            ("UNUM_MINUS_SIGN_SYMBOL", UNUM_MINUS_SIGN_SYMBOL),
            ("UNUM_PLUS_SIGN_SYMBOL", UNUM_PLUS_SIGN_SYMBOL),
            ("UMS_US", UMS_US),
            ("UMS_UK", UMS_UK),
            ("URES_STRING", URES_STRING),
            ("UDISPCTX_STANDARD_NAMES", UDISPCTX_STANDARD_NAMES),
            ("UDISPCTX_DIALECT_NAMES", UDISPCTX_DIALECT_NAMES),
            ("UDISPCTX_CAPITALIZATION_FOR_UI_LIST_OR_MENU", UDISPCTX_CAPITALIZATION_FOR_UI_LIST_OR_MENU),
            ("UCOL_LESS", UCOL_LESS),
            ("UCOL_GREATER", UCOL_GREATER),
            ("UCOL_ALTERNATE_HANDLING", UCOL_ALTERNATE_HANDLING),
            ("UCOL_STRENGTH", UCOL_STRENGTH),
            ("UCOL_NUMERIC_COLLATION", UCOL_NUMERIC_COLLATION),
            ("UCOL_SECONDARY", UCOL_SECONDARY),
            ("UCOL_SHIFTED", UCOL_SHIFTED),
            ("UCOL_ON", UCOL_ON),
            ("ULOC_LANG_CAPACITY", ULOC_LANG_CAPACITY as i32),
            ("ULOC_COUNTRY_CAPACITY", ULOC_COUNTRY_CAPACITY as i32),
            ("ULOC_SCRIPT_CAPACITY", ULOC_SCRIPT_CAPACITY as i32),
            ("ULOC_FULLNAME_CAPACITY", ULOC_FULLNAME_CAPACITY as i32),
            ("ULOC_KEYWORDS_CAPACITY", ULOC_KEYWORDS_CAPACITY as i32),
            ("ULOC_KEYWORD_AND_VALUES_CAPACITY", ULOC_KEYWORD_AND_VALUES_CAPACITY as i32),
            ("(int)sizeof(UBool)", 1),
            ("(int)sizeof(UChar)", 2),
            ("(int)sizeof(UErrorCode)", 4),
        ];
        let directory = crate::file::TemporaryDirectory::new(std::env::temp_dir(), "icu-constants-").unwrap();
        let mut source = String::from(
            "#include <stdio.h>\n#include <unicode/udat.h>\n#include <unicode/ucal.h>\n#include <unicode/unum.h>\n\
             #include <unicode/ulocdata.h>\n#include <unicode/ures.h>\n#include <unicode/udisplaycontext.h>\n\
             #include <unicode/ucol.h>\n#include <unicode/uloc.h>\nint main(void) {\n",
        );
        for (name, _) in &names {
            source.push_str(&format!("    printf(\"%d\\n\", (int)({name}));\n"));
        }
        source.push_str("    printf(\"%s\\n\", U_ICUDATA_NAME);\n    return 0;\n}\n");
        let (c, program) = (directory.path().join("check.c"), directory.path().join("check"));
        std::fs::write(&c, source).unwrap();
        let built = Command::new("cc").arg(&c).arg("-o").arg(&program).output().unwrap();
        assert!(built.status.success(), "{}", String::from_utf8_lossy(&built.stderr));
        let output = Command::new(&program).output().unwrap();
        let output = String::from_utf8(output.stdout).unwrap();
        let lines: Vec<&str> = output.lines().collect();
        for ((name, value), line) in names.iter().zip(&lines) {
            assert_eq!(line.parse::<i32>().unwrap(), *value, "{name}");
        }
        assert_eq!(lines[names.len()], DATA_NAME);
    }
}
