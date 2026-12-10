// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The ICU character properties and grapheme boundaries the text engine
//! asks for, from the ICU Skia's text shaping already links. ICU versions
//! its entry points ("u_charType_76"), so they are looked up once by name
//! in the running program rather than bound to one release.

use std::ffi::{CString, c_char, c_void};
use std::sync::OnceLock;

/// `UProperty` values.
pub const PROPERTY_EMOJI_PRESENTATION: i32 = 58;
pub const PROPERTY_EXTENDED_PICTOGRAPHIC: i32 = 64;
pub const PROPERTY_DECOMPOSITION_TYPE: i32 = 0x1003;
pub const PROPERTY_EAST_ASIAN_WIDTH: i32 = 0x1004;
pub const PROPERTY_LINE_BREAK: i32 = 0x1008;

/// `UCharCategory` values.
pub mod category {
    pub const UNASSIGNED: i8 = 0;
    pub const NON_SPACING_MARK: i8 = 6;
    pub const COMBINING_SPACING_MARK: i8 = 8;
    pub const SPACE_SEPARATOR: i8 = 12;
    pub const LINE_SEPARATOR: i8 = 13;
    pub const PARAGRAPH_SEPARATOR: i8 = 14;
    pub const MATH_SYMBOL: i8 = 24;
    pub const INITIAL_PUNCTUATION: i8 = 28;
    pub const FINAL_PUNCTUATION: i8 = 29;
}

/// `UEastAsianWidth` values.
pub mod east_asian_width {
    pub const HALFWIDTH: i32 = 2;
    pub const FULLWIDTH: i32 = 3;
    pub const WIDE: i32 = 5;
}

/// `UDecompositionType`'s no-break.
pub const DECOMPOSITION_NOBREAK: i32 = 11;

/// `ULineBreak` values.
pub mod line_break {
    pub const BREAK_BOTH: i32 = 3;
    pub const BREAK_AFTER: i32 = 4;
    pub const BREAK_BEFORE: i32 = 5;
    pub const MANDATORY_BREAK: i32 = 6;
    pub const CONTINGENT_BREAK: i32 = 7;
    pub const CLOSE_PUNCTUATION: i32 = 8;
    pub const COMBINING_MARK: i32 = 9;
    pub const CARRIAGE_RETURN: i32 = 10;
    pub const EXCLAMATION: i32 = 11;
    pub const GLUE: i32 = 12;
    pub const HYPHEN: i32 = 13;
    pub const IDEOGRAPHIC: i32 = 14;
    pub const INSEPARABLE: i32 = 15;
    pub const INFIX_NUMERIC: i32 = 16;
    pub const LINE_FEED: i32 = 17;
    pub const NONSTARTER: i32 = 18;
    pub const NUMERIC: i32 = 19;
    pub const OPEN_PUNCTUATION: i32 = 20;
    pub const POSTFIX_NUMERIC: i32 = 21;
    pub const PREFIX_NUMERIC: i32 = 22;
    pub const QUOTATION: i32 = 23;
    pub const COMPLEX_CONTEXT: i32 = 24;
    pub const SURROGATE: i32 = 25;
    pub const SPACE: i32 = 26;
    pub const BREAK_SYMBOLS: i32 = 27;
    pub const ZWSPACE: i32 = 28;
    pub const NEXT_LINE: i32 = 29;
    pub const WORD_JOINER: i32 = 30;
    pub const H2: i32 = 31;
    pub const H3: i32 = 32;
    pub const JL: i32 = 33;
    pub const JT: i32 = 34;
    pub const JV: i32 = 35;
    pub const CLOSE_PARENTHESIS: i32 = 36;
    pub const CONDITIONAL_JAPANESE_STARTER: i32 = 37;
    pub const HEBREW_LETTER: i32 = 38;
    pub const REGIONAL_INDICATOR: i32 = 39;
    pub const E_BASE: i32 = 40;
    pub const E_MODIFIER: i32 = 41;
    pub const ZWJ: i32 = 42;
    pub const VIRAMA_FINAL: i32 = 46;
    pub const VIRAMA: i32 = 47;
}

type IntProperty = unsafe extern "C" fn(i32, i32) -> i32;
type CharType = unsafe extern "C" fn(i32) -> i8;
type BinaryProperty = unsafe extern "C" fn(i32, i32) -> i8;
type BreakOpen = unsafe extern "C" fn(i32, *const c_char, *const u16, i32, *mut i32) -> *mut c_void;
type BreakNext = unsafe extern "C" fn(*mut c_void) -> i32;
type BreakClose = unsafe extern "C" fn(*mut c_void);
type IsWhitespace = unsafe extern "C" fn(i32) -> i8;
// uloc_addLikelySubtags, uloc_getLanguage and uloc_getCountry.
type LocaleCall = unsafe extern "C" fn(*const c_char, *mut c_char, i32, *mut i32) -> i32;
// ubidi_openSized, ubidi_setPara, ubidi_getLevelAt and ubidi_close.
type BidiOpen = unsafe extern "C" fn(i32, i32, *mut i32) -> *mut c_void;
type BidiSetParagraph = unsafe extern "C" fn(*mut c_void, *const u16, i32, u8, *mut u8, *mut i32);
type BidiLevelAt = unsafe extern "C" fn(*const c_void, i32) -> u8;
type BidiClose = unsafe extern "C" fn(*mut c_void);

struct Functions {
    int_property: IntProperty,
    char_type: CharType,
    binary_property: BinaryProperty,
    break_open: BreakOpen,
    break_next: BreakNext,
    break_close: BreakClose,
    is_whitespace: IsWhitespace,
    add_likely_subtags: LocaleCall,
    get_language: LocaleCall,
    get_country: LocaleCall,
    bidi_open: BidiOpen,
    bidi_set_paragraph: BidiSetParagraph,
    bidi_level_at: BidiLevelAt,
    bidi_close: BidiClose,
}

const BREAK_CHARACTER: i32 = 0;
const BREAK_WORD: i32 = 1;
const BREAK_DONE: i32 = -1;

fn symbol(name: &str, suffix: &str) -> Option<*mut c_void> {
    let name = CString::new(format!("{name}{suffix}")).ok()?;
    // SAFETY: a lookup in the libraries already loaded.
    let found = unsafe { libc::dlsym(libc::RTLD_DEFAULT, name.as_ptr()) };
    (!found.is_null()).then_some(found)
}

fn load() -> Functions {
    // An unrenamed build first, then the newest release down.
    let suffix = std::iter::once(String::new())
        .chain((40..=200).rev().map(|version| format!("_{version}")))
        .find(|suffix| symbol("u_charType", suffix).is_some())
        .expect("ICU is not loaded");
    let find = |name: &str| symbol(name, &suffix).unwrap_or_else(|| panic!("ICU lacks {name}"));
    // SAFETY: each pointer is the ICU entry point of that name, whose C
    // signature the type spells.
    unsafe {
        Functions {
            int_property: std::mem::transmute::<*mut c_void, IntProperty>(find("u_getIntPropertyValue")),
            char_type: std::mem::transmute::<*mut c_void, CharType>(find("u_charType")),
            binary_property: std::mem::transmute::<*mut c_void, BinaryProperty>(find("u_hasBinaryProperty")),
            break_open: std::mem::transmute::<*mut c_void, BreakOpen>(find("ubrk_open")),
            break_next: std::mem::transmute::<*mut c_void, BreakNext>(find("ubrk_next")),
            break_close: std::mem::transmute::<*mut c_void, BreakClose>(find("ubrk_close")),
            is_whitespace: std::mem::transmute::<*mut c_void, IsWhitespace>(find("u_isWhitespace")),
            add_likely_subtags: std::mem::transmute::<*mut c_void, LocaleCall>(find("uloc_addLikelySubtags")),
            get_language: std::mem::transmute::<*mut c_void, LocaleCall>(find("uloc_getLanguage")),
            get_country: std::mem::transmute::<*mut c_void, LocaleCall>(find("uloc_getCountry")),
            bidi_open: std::mem::transmute::<*mut c_void, BidiOpen>(find("ubidi_openSized")),
            bidi_set_paragraph: std::mem::transmute::<*mut c_void, BidiSetParagraph>(find("ubidi_setPara")),
            bidi_level_at: std::mem::transmute::<*mut c_void, BidiLevelAt>(find("ubidi_getLevelAt")),
            bidi_close: std::mem::transmute::<*mut c_void, BidiClose>(find("ubidi_close")),
        }
    }
}

fn functions() -> &'static Functions {
    static FUNCTIONS: OnceLock<Functions> = OnceLock::new();
    FUNCTIONS.get_or_init(load)
}

pub fn int_property(c: u32, property: i32) -> i32 {
    // SAFETY: ICU's property lookups take any code point.
    unsafe { (functions().int_property)(c as i32, property) }
}

pub fn char_type(c: u32) -> i8 {
    // SAFETY: as above.
    unsafe { (functions().char_type)(c as i32) }
}

pub fn has_binary_property(c: u32, property: i32) -> bool {
    // SAFETY: as above.
    unsafe { (functions().binary_property)(c as i32, property) != 0 }
}

/// Whether ICU counts the code point as white space.
pub fn is_whitespace(c: u32) -> bool {
    // SAFETY: as above.
    unsafe { (functions().is_whitespace)(c as i32) != 0 }
}

/// The UTF-16 offsets of the text's grapheme boundaries after its start,
/// its end included.
pub fn grapheme_boundaries(utf16: &[u16]) -> Vec<usize> {
    boundaries(BREAK_CHARACTER, utf16)
}

/// The UTF-16 offsets of the text's word boundaries after its start, its
/// end included, as the default locale breaks words.
pub fn word_boundaries(utf16: &[u16]) -> Vec<usize> {
    boundaries(BREAK_WORD, utf16)
}

// Calls one of the locale functions that write a name into a buffer.
fn locale_call(call: LocaleCall, id: &CString) -> Option<String> {
    let mut buffer = [0 as c_char; 157];
    let mut status = 0;
    // SAFETY: ICU writes at most the capacity given into our buffer and
    // reads the NUL-terminated id.
    let length = unsafe { call(id.as_ptr(), buffer.as_mut_ptr(), buffer.len() as i32, &mut status) };
    if status > 0 || length < 0 {
        return None;
    }
    let bytes: Vec<u8> = buffer.iter().take_while(|&&c| c != 0).map(|&c| c as u8).collect();
    String::from_utf8(bytes).ok()
}

/// A locale's language and territory as ICU fills them in from its likely
/// subtags, joined by an underscore ("de" gives "de_DE", "zh_CN" stays):
/// the language alone when there is no territory.
pub fn likely_language_and_territory(id: &str) -> String {
    let functions = functions();
    let Ok(id) = CString::new(id) else { return String::new() };
    let likely = locale_call(functions.add_likely_subtags, &id).unwrap_or_else(|| id.to_string_lossy().into_owned());
    let Ok(likely) = CString::new(likely) else { return String::new() };
    let language = locale_call(functions.get_language, &likely).unwrap_or_default();
    let territory = locale_call(functions.get_country, &likely).unwrap_or_default();
    if territory.is_empty() { language } else { format!("{language}_{territory}") }
}

/// UBIDI_DEFAULT_LTR: the paragraph's direction from its first strong
/// character, left to right without one.
const BIDI_DEFAULT_LTR: u8 = 0xFE;

/// The bidirectional embedding level of each UTF-16 unit of the paragraph,
/// its direction found from its text (left to right when nothing says);
/// all 0 when ICU cannot tell.
pub fn bidi_levels(utf16: &[u16]) -> Vec<u8> {
    let mut levels = vec![0; utf16.len()];
    if utf16.is_empty() {
        return levels;
    }
    let functions = functions();
    let mut status = 0;
    // SAFETY: the object is ours from open to close; the text outlives it,
    // and levels are asked for within the text's length.
    unsafe {
        let bidi = (functions.bidi_open)(utf16.len() as i32, 0, &mut status);
        if bidi.is_null() || status > 0 {
            if !bidi.is_null() {
                (functions.bidi_close)(bidi);
            }
            return levels;
        }
        (functions.bidi_set_paragraph)(
            bidi,
            utf16.as_ptr(),
            utf16.len() as i32,
            BIDI_DEFAULT_LTR,
            std::ptr::null_mut(),
            &mut status,
        );
        if status <= 0 {
            for (i, level) in levels.iter_mut().enumerate() {
                *level = (functions.bidi_level_at)(bidi, i as i32);
            }
        }
        (functions.bidi_close)(bidi);
    }
    levels
}

fn boundaries(kind: i32, utf16: &[u16]) -> Vec<usize> {
    let mut boundaries = Vec::new();
    if utf16.is_empty() {
        return boundaries;
    }
    let functions = functions();
    let mut status = 0;
    // SAFETY: the iterator reads the text, which outlives it, and is closed
    // before returning; the default locale is asked for with a null name.
    unsafe {
        let iterator = (functions.break_open)(kind, std::ptr::null(), utf16.as_ptr(), utf16.len() as i32, &mut status);
        if iterator.is_null() || status > 0 {
            if !iterator.is_null() {
                (functions.break_close)(iterator);
            }
            return boundaries;
        }
        loop {
            let next = (functions.break_next)(iterator);
            if next == BREAK_DONE {
                break;
            }
            boundaries.push(next as usize);
        }
        (functions.break_close)(iterator);
    }
    boundaries
}

// u_strFoldCase.
type FoldCase = unsafe extern "C" fn(*mut u16, i32, *const u16, i32, u32, *mut i32) -> i32;

fn fold_case_function() -> Option<FoldCase> {
    static FOLD_CASE: OnceLock<Option<FoldCase>> = OnceLock::new();
    *FOLD_CASE.get_or_init(|| {
        let found = std::iter::once(String::new())
            .chain((40..=200).rev().map(|version| format!("_{version}")))
            .find_map(|suffix| symbol("u_strFoldCase", &suffix))?;
        // SAFETY: the pointer is ICU's u_strFoldCase, whose C signature the
        // type spells.
        Some(unsafe { std::mem::transmute::<*mut c_void, FoldCase>(found) })
    })
}

/// The UTF-16 text case-folded as ICU folds it by default (full folding,
/// so "ß" becomes "ss"); the text as it is should ICU lack the function.
pub fn fold_case(utf16: &[u16]) -> Vec<u16> {
    let Some(fold) = fold_case_function() else { return utf16.to_vec() };
    // Full folding at most triples a unit's length.
    let mut folded = vec![0u16; utf16.len() * 3 + 1];
    let mut status = 0;
    // SAFETY: ICU reads the source's length and writes at most the
    // capacity given into our buffer.
    let length = unsafe {
        fold(folded.as_mut_ptr(), folded.len() as i32, utf16.as_ptr(), utf16.len() as i32, 0, &mut status)
    };
    if status > 0 || length < 0 {
        return utf16.to_vec();
    }
    folded.truncate(length as usize);
    folded
}
