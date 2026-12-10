// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The few fontconfig calls the text engine makes: listing a family's
//! fonts, matching a pattern, sorting fallback families and reading the
//! rendering defaults. Skia links fontconfig already; these use the
//! current configuration, the one Skia's font manager loads too.

use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::ptr::NonNull;

#[repr(C)]
struct RawPattern {
    _opaque: [u8; 0],
}

#[repr(C)]
struct RawObjectSet {
    _opaque: [u8; 0],
}

#[repr(C)]
struct RawFontSet {
    nfont: c_int,
    sfont: c_int,
    fonts: *mut *mut RawPattern,
}

const RESULT_MATCH: c_int = 0;
const MATCH_PATTERN: c_int = 0;

#[link(name = "fontconfig")]
unsafe extern "C" {
    fn FcPatternCreate() -> *mut RawPattern;
    fn FcPatternDestroy(pattern: *mut RawPattern);
    fn FcPatternAddString(pattern: *mut RawPattern, object: *const c_char, value: *const c_char) -> c_int;
    fn FcPatternAddInteger(pattern: *mut RawPattern, object: *const c_char, value: c_int) -> c_int;
    fn FcPatternAddBool(pattern: *mut RawPattern, object: *const c_char, value: c_int) -> c_int;
    fn FcPatternGetString(pattern: *const RawPattern, object: *const c_char, n: c_int, value: *mut *const c_char)
    -> c_int;
    fn FcPatternGetInteger(pattern: *const RawPattern, object: *const c_char, n: c_int, value: *mut c_int) -> c_int;
    fn FcPatternGetBool(pattern: *const RawPattern, object: *const c_char, n: c_int, value: *mut c_int) -> c_int;
    fn FcObjectSetBuild(first: *const c_char, ...) -> *mut RawObjectSet;
    fn FcObjectSetDestroy(objects: *mut RawObjectSet);
    fn FcFontList(config: *mut c_void, pattern: *mut RawPattern, objects: *mut RawObjectSet) -> *mut RawFontSet;
    fn FcFontSort(
        config: *mut c_void,
        pattern: *mut RawPattern,
        trim: c_int,
        charset: *mut *mut c_void,
        result: *mut c_int,
    ) -> *mut RawFontSet;
    fn FcFontSetDestroy(set: *mut RawFontSet);
    fn FcConfigSubstitute(config: *mut c_void, pattern: *mut RawPattern, kind: c_int) -> c_int;
    fn FcDefaultSubstitute(pattern: *mut RawPattern);
    fn FcFontMatch(config: *mut c_void, pattern: *mut RawPattern, result: *mut c_int) -> *mut RawPattern;
    fn FcNameParse(name: *const c_char) -> *mut RawPattern;
    fn FcFontSetCreate() -> *mut RawFontSet;
    fn FcFreeTypeQueryAll(
        file: *const c_char,
        id: std::ffi::c_uint,
        blanks: *mut c_void,
        count: *mut c_int,
        set: *mut RawFontSet,
    ) -> std::ffi::c_uint;
    fn FcPatternGetDouble(pattern: *const RawPattern, object: *const c_char, n: c_int, value: *mut f64) -> c_int;
    fn FcPatternGetCharSet(pattern: *const RawPattern, object: *const c_char, n: c_int, value: *mut *mut c_void)
    -> c_int;
    fn FcCharSetFirstPage(characters: *const c_void, map: *mut u32, next: *mut u32) -> u32;
    fn FcCharSetNextPage(characters: *const c_void, map: *mut u32, next: *mut u32) -> u32;
    fn FcWeightToOpenTypeDouble(weight: f64) -> f64;
    fn FcInitLoadConfigAndFonts() -> *mut c_void;
    fn FcConfigDestroy(config: *mut c_void);
}

pub const FAMILY: &CStr = c"family";
pub const FAMILY_LANG: &CStr = c"familylang";
pub const STYLE: &CStr = c"style";
pub const FILE: &CStr = c"file";
pub const INDEX: &CStr = c"index";
pub const WEIGHT: &CStr = c"weight";
pub const WIDTH: &CStr = c"width";
pub const SLANT: &CStr = c"slant";
pub const SPACING: &CStr = c"spacing";
pub const VARIABLE: &CStr = c"variable";
pub const LANG: &CStr = c"lang";
pub const ANTIALIAS: &CStr = c"antialias";
pub const RGBA: &CStr = c"rgba";
pub const HINTING: &CStr = c"hinting";
pub const HINT_STYLE: &CStr = c"hintstyle";
pub const FONT_FORMAT: &CStr = c"fontformat";
pub const STYLE_LANG: &CStr = c"stylelang";
pub const POSTSCRIPT_NAME: &CStr = c"postscriptname";
pub const FONT_VERSION: &CStr = c"fontversion";
pub const CHARSET: &CStr = c"charset";

/// Words in a character set's page map, and the end of its pages.
const CHARSET_MAP_SIZE: usize = 256 / 32;
const CHARSET_DONE: u32 = u32::MAX;

pub const WEIGHT_THIN: i32 = 0;
pub const WEIGHT_EXTRALIGHT: i32 = 40;
pub const WEIGHT_LIGHT: i32 = 50;
pub const WEIGHT_DEMILIGHT: i32 = 55;
pub const WEIGHT_BOOK: i32 = 75;
pub const WEIGHT_REGULAR: i32 = 80;
pub const WEIGHT_MEDIUM: i32 = 100;
pub const WEIGHT_DEMIBOLD: i32 = 180;
pub const WEIGHT_BOLD: i32 = 200;
pub const WEIGHT_EXTRABOLD: i32 = 205;
pub const WEIGHT_BLACK: i32 = 210;
pub const WEIGHT_EXTRABLACK: i32 = 215;

pub const WIDTH_ULTRACONDENSED: i32 = 50;
pub const WIDTH_EXTRACONDENSED: i32 = 63;
pub const WIDTH_CONDENSED: i32 = 75;
pub const WIDTH_SEMICONDENSED: i32 = 87;
pub const WIDTH_NORMAL: i32 = 100;
pub const WIDTH_SEMIEXPANDED: i32 = 113;
pub const WIDTH_EXPANDED: i32 = 125;
pub const WIDTH_EXTRAEXPANDED: i32 = 150;
pub const WIDTH_ULTRAEXPANDED: i32 = 200;

pub const SLANT_ROMAN: i32 = 0;
pub const SLANT_ITALIC: i32 = 100;
pub const SLANT_OBLIQUE: i32 = 110;

pub const RGBA_RGB: i32 = 1;
pub const RGBA_BGR: i32 = 2;
pub const RGBA_VRGB: i32 = 3;
pub const RGBA_VBGR: i32 = 4;

pub const HINT_NONE: i32 = 0;
pub const HINT_SLIGHT: i32 = 1;
pub const HINT_MEDIUM: i32 = 2;

pub const MONO: i32 = 100;

/// A pattern this side owns.
pub struct Pattern(NonNull<RawPattern>);

impl Pattern {
    pub fn new() -> Pattern {
        // SAFETY: plain constructor; null only when out of memory.
        Pattern(NonNull::new(unsafe { FcPatternCreate() }).expect("fontconfig is out of memory"))
    }

    /// fontconfig's name syntax, such as "sans-serif".
    pub fn parse(name: &str) -> Option<Pattern> {
        let name = CString::new(name).ok()?;
        // SAFETY: the name is a valid C string for the call.
        NonNull::new(unsafe { FcNameParse(name.as_ptr()) }).map(Pattern)
    }

    fn raw(&self) -> *mut RawPattern {
        self.0.as_ptr()
    }

    pub fn view(&self) -> PatternRef<'_> {
        PatternRef { raw: self.0.as_ptr(), _owner: std::marker::PhantomData }
    }

    pub fn add_string(&mut self, object: &CStr, value: &str) {
        if let Ok(value) = CString::new(value) {
            // SAFETY: fontconfig copies the string.
            unsafe { FcPatternAddString(self.raw(), object.as_ptr(), value.as_ptr()) };
        }
    }

    pub fn add_integer(&mut self, object: &CStr, value: i32) {
        // SAFETY: a valid pattern and object name.
        unsafe { FcPatternAddInteger(self.raw(), object.as_ptr(), value) };
    }

    pub fn add_bool(&mut self, object: &CStr, value: bool) {
        // SAFETY: a valid pattern and object name.
        unsafe { FcPatternAddBool(self.raw(), object.as_ptr(), c_int::from(value)) };
    }

    /// The configuration's substitutions, then the defaults.
    pub fn substitute(&mut self) {
        // SAFETY: the current configuration (null) and a valid pattern.
        unsafe {
            FcConfigSubstitute(std::ptr::null_mut(), self.raw(), MATCH_PATTERN);
            FcDefaultSubstitute(self.raw());
        }
    }

    /// Only the defaults, as for the session's language.
    pub fn default_substitute(&mut self) {
        // SAFETY: a valid pattern.
        unsafe { FcDefaultSubstitute(self.raw()) };
    }

    /// The best installed font for the (substituted) pattern.
    pub fn font_match(&mut self) -> Option<Pattern> {
        let mut result = RESULT_MATCH;
        // SAFETY: the current configuration and a valid pattern; the match is
        // a new pattern we own.
        NonNull::new(unsafe { FcFontMatch(std::ptr::null_mut(), self.raw(), &mut result) }).map(Pattern)
    }

    /// Every installed font, best first, untrimmed.
    pub fn font_sort(&mut self) -> Option<FontSet> {
        let mut result = RESULT_MATCH;
        // SAFETY: the current configuration and a valid pattern; the set is
        // ours to destroy.
        let set =
            unsafe { FcFontSort(std::ptr::null_mut(), self.raw(), 0, std::ptr::null_mut(), &mut result) };
        NonNull::new(set).map(FontSet)
    }

    /// The installed fonts matching the pattern, with only these objects.
    pub fn font_list(&mut self, objects: &[&CStr]) -> Option<FontSet> {
        // SAFETY: the current configuration.
        unsafe { self.font_list_in(std::ptr::null_mut(), objects) }
    }

    /// The same in a configuration; null for the current one.
    ///
    /// # Safety
    /// `config` is null or a live fontconfig configuration.
    unsafe fn font_list_in(&mut self, config: *mut c_void, objects: &[&CStr]) -> Option<FontSet> {
        // The variadic set builder wants a null-terminated list, so the set
        // is built from at most eight names.
        let mut names = [std::ptr::null::<c_char>(); 9];
        for (slot, object) in names.iter_mut().zip(objects.iter().take(8)) {
            *slot = object.as_ptr();
        }
        // SAFETY: every argument is a valid C string or the terminating null.
        let set = unsafe {
            FcObjectSetBuild(
                names[0], names[1], names[2], names[3], names[4], names[5], names[6], names[7], names[8],
                std::ptr::null::<c_char>(),
            )
        };
        if set.is_null() {
            return None;
        }
        // SAFETY: valid pattern and object set; the object set is destroyed
        // right after, the font set is ours.
        let fonts = unsafe {
            let fonts = FcFontList(config, self.raw(), set);
            FcObjectSetDestroy(set);
            fonts
        };
        NonNull::new(fonts).map(FontSet)
    }
}

impl Default for Pattern {
    fn default() -> Self {
        Pattern::new()
    }
}

impl Drop for Pattern {
    fn drop(&mut self) {
        // SAFETY: the pattern is ours.
        unsafe { FcPatternDestroy(self.raw()) };
    }
}

/// A pattern borrowed from a pattern or font set.
#[derive(Copy, Clone)]
pub struct PatternRef<'a> {
    raw: *mut RawPattern,
    _owner: std::marker::PhantomData<&'a ()>,
}

impl PatternRef<'_> {
    pub fn string(&self, object: &CStr, n: i32) -> Option<String> {
        let mut value: *const c_char = std::ptr::null();
        // SAFETY: fontconfig hands out a pointer into the pattern, which
        // lives as long as the borrow; it is copied out at once.
        unsafe {
            if FcPatternGetString(self.raw, object.as_ptr(), n, &mut value) != RESULT_MATCH || value.is_null() {
                return None;
            }
            Some(CStr::from_ptr(value).to_string_lossy().into_owned())
        }
    }

    pub fn integer(&self, object: &CStr, n: i32) -> Option<i32> {
        let mut value: c_int = 0;
        // SAFETY: a valid pattern and an out parameter.
        let found = unsafe { FcPatternGetInteger(self.raw, object.as_ptr(), n, &mut value) };
        (found == RESULT_MATCH).then_some(value)
    }

    pub fn double(&self, object: &CStr, n: i32) -> Option<f64> {
        let mut value = 0.0;
        // SAFETY: a valid pattern and an out parameter.
        let found = unsafe { FcPatternGetDouble(self.raw, object.as_ptr(), n, &mut value) };
        (found == RESULT_MATCH).then_some(value)
    }

    /// The characters of a character set value, as inclusive ranges in
    /// ascending order.
    pub fn character_ranges(&self, object: &CStr, n: i32) -> Option<Vec<(u32, u32)>> {
        let mut characters: *mut c_void = std::ptr::null_mut();
        // SAFETY: a valid pattern; the set belongs to it and is only read
        // while the borrow lives.
        unsafe {
            if FcPatternGetCharSet(self.raw, object.as_ptr(), n, &mut characters) != RESULT_MATCH
                || characters.is_null()
            {
                return None;
            }
            let mut ranges: Vec<(u32, u32)> = Vec::new();
            let mut map = [0u32; CHARSET_MAP_SIZE];
            let mut next = 0u32;
            let mut page = FcCharSetFirstPage(characters, map.as_mut_ptr(), &mut next);
            while page != CHARSET_DONE {
                for (word, bits) in map.iter().enumerate() {
                    for bit in 0..32 {
                        if bits & (1 << bit) == 0 {
                            continue;
                        }
                        let character = page + (word * 32 + bit) as u32;
                        match ranges.last_mut() {
                            Some(last) if last.1 + 1 == character => last.1 = character,
                            _ => ranges.push((character, character)),
                        }
                    }
                }
                page = FcCharSetNextPage(characters, map.as_mut_ptr(), &mut next);
            }
            Some(ranges)
        }
    }

    pub fn boolean(&self, object: &CStr, n: i32) -> Option<bool> {
        let mut value: c_int = 0;
        // SAFETY: a valid pattern and an out parameter.
        let found = unsafe { FcPatternGetBool(self.raw, object.as_ptr(), n, &mut value) };
        (found == RESULT_MATCH).then_some(value != 0)
    }
}

/// A set of fonts this side owns.
pub struct FontSet(NonNull<RawFontSet>);

/// FreeType's weight scale from fontconfig's.
pub fn weight_to_open_type(weight: f64) -> f64 {
    // SAFETY: a pure conversion.
    unsafe { FcWeightToOpenTypeDouble(weight) }
}

impl FontSet {
    /// Every face of a font file as fontconfig reads it, named instances of
    /// variable fonts included; empty for other files.
    pub fn query_file(path: &str) -> Option<FontSet> {
        let path = CString::new(path).ok()?;
        // SAFETY: a new set we own, filled by fontconfig from the file.
        unsafe {
            let set = NonNull::new(FcFontSetCreate())?;
            let mut count: c_int = 0;
            FcFreeTypeQueryAll(path.as_ptr(), u32::MAX, std::ptr::null_mut(), &mut count, set.as_ptr());
            Some(FontSet(set))
        }
    }

    /// The fonts of a freshly loaded configuration that match the pattern,
    /// with only these objects: the font directories are read anew.
    pub fn list_fresh(pattern: &mut Pattern, objects: &[&CStr]) -> Option<FontSet> {
        // SAFETY: a configuration of our own, destroyed after the listing,
        // which the returned set does not borrow from.
        unsafe {
            let config = FcInitLoadConfigAndFonts();
            if config.is_null() {
                return None;
            }
            let fonts = pattern.font_list_in(config, objects);
            FcConfigDestroy(config);
            fonts
        }
    }

    pub fn patterns(&self) -> impl Iterator<Item = PatternRef<'_>> {
        // SAFETY: the set's array holds `nfont` patterns for the set's life.
        let set = unsafe { self.0.as_ref() };
        let fonts = if set.fonts.is_null() || set.nfont <= 0 {
            &[][..]
        } else {
            unsafe { std::slice::from_raw_parts(set.fonts, set.nfont as usize) }
        };
        fonts.iter().map(|&raw| PatternRef { raw, _owner: std::marker::PhantomData })
    }
}

impl Drop for FontSet {
    fn drop(&mut self) {
        // SAFETY: the set is ours.
        unsafe { FcFontSetDestroy(self.0.as_ptr()) };
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::process::Command;

    use super::*;

    // The names, constants and the font set's layout above against the
    // system's fontconfig header: a C program prints the header's own
    // values. Without the header (no libfontconfig-dev) the check is
    // skipped; with it, a program that does not build fails it.
    #[test]
    fn bindings_match_the_header() {
        if !Path::new("/usr/include/fontconfig/fontconfig.h").exists() {
            eprintln!("fontconfig's header is not installed; bindings not checked");
            return;
        }
        let dir = std::env::temp_dir().join(format!("danphe-fc-check-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let source = dir.join("check.c");
        std::fs::write(
            &source,
            r#"
#include <stddef.h>
#include <stdio.h>
#include <fontconfig/fontconfig.h>
int main(void)
{
    printf("%s %s %s %s %s %s %s %s %s %s\n", FC_FAMILY, FC_FAMILYLANG, FC_STYLE, FC_STYLELANG, FC_FILE, FC_INDEX,
           FC_FONTFORMAT, FC_POSTSCRIPT_NAME, FC_FONTVERSION, FC_CHARSET);
    printf("%s %s %s %s %s\n", FC_WEIGHT, FC_SLANT, FC_SPACING, FC_VARIABLE, FC_LANG);
    printf("%d %u %d %d %d %d %d\n", FC_CHARSET_MAP_SIZE, (unsigned)FC_CHARSET_DONE, FC_WEIGHT_REGULAR,
           FC_SLANT_ROMAN, FC_MONO, (int)FcResultMatch, (int)FcMatchPattern);
    printf("%zu %zu %zu\n", offsetof(FcFontSet, nfont), offsetof(FcFontSet, sfont), offsetof(FcFontSet, fonts));
    return 0;
}
"#,
        )
        .unwrap();
        let program = dir.join("check");
        let built = Command::new("cc").arg(&source).arg("-o").arg(&program).status().expect("a C compiler");
        assert!(built.success(), "the fontconfig check does not build");
        let output = Command::new(&program).output().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        let printed = String::from_utf8(output.stdout).unwrap();
        let name = |value: &CStr| value.to_str().unwrap().to_owned();
        let expected = format!(
            "{}\n{}\n{} {} {} {} {} {} {}\n{} {} {}\n",
            [FAMILY, FAMILY_LANG, STYLE, STYLE_LANG, FILE, INDEX, FONT_FORMAT, POSTSCRIPT_NAME, FONT_VERSION, CHARSET]
                .map(name)
                .join(" "),
            [WEIGHT, SLANT, SPACING, VARIABLE, LANG].map(name).join(" "),
            CHARSET_MAP_SIZE,
            CHARSET_DONE,
            WEIGHT_REGULAR,
            SLANT_ROMAN,
            MONO,
            RESULT_MATCH,
            MATCH_PATTERN,
            std::mem::offset_of!(RawFontSet, nfont),
            std::mem::offset_of!(RawFontSet, sfont),
            std::mem::offset_of!(RawFontSet, fonts),
        );
        assert_eq!(printed, expected);
    }
}
