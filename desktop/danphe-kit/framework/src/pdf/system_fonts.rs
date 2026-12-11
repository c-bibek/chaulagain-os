// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! PDFium's source of fonts a document does not embed, answering each request
//! with fontconfig's match for the name, weight, slant and the language of the
//! character set, instead of PDFium's own walk through the font folders.

use std::ffi::{CStr, CString, c_char, c_int, c_uint, c_ulong, c_void};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};

use super::ffi::{
    FPDF_BOOL, FPDF_SYSFONTINFO, FXFONT_ANSI_CHARSET, FXFONT_ARABIC_CHARSET, FXFONT_CHINESEBIG5_CHARSET,
    FXFONT_CYRILLIC_CHARSET, FXFONT_DEFAULT_CHARSET, FXFONT_FF_FIXEDPITCH, FXFONT_FW_NORMAL, FXFONT_GB2312_CHARSET,
    FXFONT_GREEK_CHARSET, FXFONT_HANGEUL_CHARSET, FXFONT_HEBREW_CHARSET, FXFONT_SHIFTJIS_CHARSET,
    FXFONT_THAI_CHARSET, FXFONT_VIETNAMESE_CHARSET,
};

const TABLE_TTCF: u32 = 0x7474_6366;

const FC_FAMILY: &[u8] = b"family\0";
const FC_WEIGHT: &[u8] = b"weight\0";
const FC_SLANT: &[u8] = b"slant\0";
const FC_SPACING: &[u8] = b"spacing\0";
const FC_LANG: &[u8] = b"lang\0";
const FC_FILE: &[u8] = b"file\0";
const FC_INDEX: &[u8] = b"index\0";

const FC_SLANT_ROMAN: c_int = 0;
const FC_SLANT_ITALIC: c_int = 100;
const FC_MONO: c_int = 100;
const FC_MATCH_PATTERN: c_int = 0;
const FC_RESULT_MATCH: c_int = 0;
const FC_LANG_DIFFERENT_LANG: c_int = 2;

#[repr(C)]
struct FcPattern {
    _private: [u8; 0],
}
#[repr(C)]
struct FcLangSet {
    _private: [u8; 0],
}
#[repr(C)]
struct FcConfig {
    _private: [u8; 0],
}
#[repr(C)]
struct FcFontSet {
    nfont: c_int,
    sfont: c_int,
    fonts: *mut *mut FcPattern,
}

unsafe extern "C" {
    fn FcPatternCreate() -> *mut FcPattern;
    fn FcPatternDestroy(p: *mut FcPattern);
    fn FcPatternAddString(p: *mut FcPattern, object: *const c_char, s: *const u8) -> c_int;
    fn FcPatternAddInteger(p: *mut FcPattern, object: *const c_char, i: c_int) -> c_int;
    fn FcWeightFromOpenType(ot_weight: c_int) -> c_int;
    fn FcConfigSubstitute(config: *mut FcConfig, p: *mut FcPattern, kind: c_int) -> c_int;
    fn FcDefaultSubstitute(pattern: *mut FcPattern);
    fn FcFontSort(config: *mut FcConfig, p: *mut FcPattern, trim: c_int, csp: *mut *mut FcLangSet, result: *mut c_int) -> *mut FcFontSet;
    fn FcFontRenderPrepare(config: *mut FcConfig, pat: *mut FcPattern, font: *mut FcPattern) -> *mut FcPattern;
    fn FcFontMatch(config: *mut FcConfig, p: *mut FcPattern, result: *mut c_int) -> *mut FcPattern;
    fn FcPatternGetLangSet(p: *const FcPattern, object: *const c_char, n: c_int, ls: *mut *mut FcLangSet) -> c_int;
    fn FcPatternGetString(p: *const FcPattern, object: *const c_char, n: c_int, s: *mut *mut u8) -> c_int;
    fn FcPatternGetInteger(p: *const FcPattern, object: *const c_char, n: c_int, i: *mut c_int) -> c_int;
    fn FcLangSetHasLang(ls: *const FcLangSet, lang: *const u8) -> c_int;
    fn FcFontSetDestroy(s: *mut FcFontSet);
    fn FcStrCmpIgnoreCase(s1: *const u8, s2: *const u8) -> c_int;
}

struct Font {
    path: String,
    family: String,
    charset: c_int,
    file_size: u32,
    face_offset: u32,
    tables: Vec<u8>,
}

fn be32(bytes: &[u8]) -> u32 {
    u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
}

fn read_at(file: &mut File, offset: u32, out: &mut [u8]) -> bool {
    file.seek(SeekFrom::Start(u64::from(offset))).is_ok() && file.read_exact(out).is_ok()
}

fn read_face(font: &mut Font, index: i32) -> bool {
    let Ok(mut file) = File::open(&font.path) else { return false };
    let Ok(len) = file.metadata().map(|m| m.len()) else { return false };
    font.file_size = u32::try_from(len).unwrap_or(u32::MAX);
    let mut header = [0u8; 12];
    if !read_at(&mut file, 0, &mut header) {
        return false;
    }
    if be32(&header) == TABLE_TTCF {
        let count = be32(&header[8..12]);
        let Ok(index) = u32::try_from(index) else { return false };
        if index >= count {
            return false;
        }
        let mut offset = [0u8; 4];
        if !read_at(&mut file, 12 + 4 * index, &mut offset) {
            return false;
        }
        font.face_offset = be32(&offset);
        if !read_at(&mut file, font.face_offset, &mut header) {
            return false;
        }
    }
    let table_count = usize::from(u16::from_be_bytes([header[4], header[5]]));
    font.tables.resize(table_count * 16, 0);
    read_at(&mut file, font.face_offset + 12, &mut font.tables)
}

fn language_of(charset: c_int) -> Option<&'static [u8]> {
    Some(match charset {
        FXFONT_SHIFTJIS_CHARSET => b"ja\0",
        FXFONT_HANGEUL_CHARSET => b"ko\0",
        FXFONT_GB2312_CHARSET => b"zh-cn\0",
        FXFONT_CHINESEBIG5_CHARSET => b"zh-tw\0",
        FXFONT_GREEK_CHARSET => b"el\0",
        FXFONT_HEBREW_CHARSET => b"he\0",
        FXFONT_ARABIC_CHARSET => b"ar\0",
        FXFONT_CYRILLIC_CHARSET => b"ru\0",
        FXFONT_THAI_CHARSET => b"th\0",
        FXFONT_VIETNAMESE_CHARSET => b"vi\0",
        _ => return None,
    })
}

fn serif_name(family: &str) -> bool {
    ["Song", "Ming", "Mincho", "Serif", "Times", "Roman", "Georgia", "Garamond"]
        .iter()
        .any(|part| family.contains(part))
}

unsafe fn covering_match(pattern: *mut FcPattern, language: &[u8]) -> *mut FcPattern {
    let mut result = 1;
    // SAFETY: fontconfig pointers checked for null before use.
    unsafe {
        let fonts = FcFontSort(std::ptr::null_mut(), pattern, 1, std::ptr::null_mut(), &mut result);
        if fonts.is_null() {
            return std::ptr::null_mut();
        }
        let mut matched = std::ptr::null_mut();
        let slice = std::slice::from_raw_parts((*fonts).fonts, (*fonts).nfont.max(0) as usize);
        for &candidate in slice {
            let mut languages = std::ptr::null_mut();
            if FcPatternGetLangSet(candidate, FC_LANG.as_ptr().cast(), 0, &mut languages) == FC_RESULT_MATCH
                && FcLangSetHasLang(languages, language.as_ptr()) != FC_LANG_DIFFERENT_LANG
            {
                matched = FcFontRenderPrepare(std::ptr::null_mut(), pattern, candidate);
                break;
            }
        }
        FcFontSetDestroy(fonts);
        matched
    }
}

unsafe extern "C" fn map_font(
    _: *mut FPDF_SYSFONTINFO,
    weight: c_int,
    italic: FPDF_BOOL,
    charset: c_int,
    pitch_family: c_int,
    face: *const c_char,
    exact: *mut FPDF_BOOL,
) -> *mut c_void {
    // SAFETY: `face` is checked for null; all fontconfig handles are freed before returning.
    unsafe {
        let raw_face = if face.is_null() { "" } else { CStr::from_ptr(face).to_str().unwrap_or("") };
        let family = raw_face.split(',').next().unwrap_or("");
        let pattern = FcPatternCreate();
        if pattern.is_null() {
            return std::ptr::null_mut();
        }
        if let Ok(c_family) = CString::new(family) {
            if !family.is_empty() {
                FcPatternAddString(pattern, FC_FAMILY.as_ptr().cast(), c_family.as_bytes_with_nul().as_ptr());
            }
        }
        FcPatternAddInteger(
            pattern,
            FC_WEIGHT.as_ptr().cast(),
            FcWeightFromOpenType(if weight > 0 { weight } else { FXFONT_FW_NORMAL }),
        );
        FcPatternAddInteger(
            pattern,
            FC_SLANT.as_ptr().cast(),
            if italic != 0 { FC_SLANT_ITALIC } else { FC_SLANT_ROMAN },
        );
        if pitch_family & FXFONT_FF_FIXEDPITCH != 0 {
            FcPatternAddInteger(pattern, FC_SPACING.as_ptr().cast(), FC_MONO);
        }
        let fallback: &[u8] = if serif_name(family) { b"serif\0" } else { b"sans-serif\0" };
        FcPatternAddString(pattern, FC_FAMILY.as_ptr().cast(), fallback.as_ptr());
        let language = language_of(charset);
        if let Some(lang) = language {
            FcPatternAddString(pattern, FC_LANG.as_ptr().cast(), lang.as_ptr());
        }
        FcConfigSubstitute(std::ptr::null_mut(), pattern, FC_MATCH_PATTERN);
        FcDefaultSubstitute(pattern);

        let mut matched = match language {
            Some(lang) => covering_match(pattern, lang),
            None => std::ptr::null_mut(),
        };
        let mut result = 1;
        if matched.is_null() {
            matched = FcFontMatch(std::ptr::null_mut(), pattern, &mut result);
        }
        FcPatternDestroy(pattern);
        if matched.is_null() {
            return std::ptr::null_mut();
        }

        let mut path_ptr: *mut u8 = std::ptr::null_mut();
        let mut family_ptr: *mut u8 = std::ptr::null_mut();
        let mut index: c_int = 0;
        let mut font: Option<Box<Font>> = None;
        if FcPatternGetString(matched, FC_FILE.as_ptr().cast(), 0, &mut path_ptr) == FC_RESULT_MATCH
            && !path_ptr.is_null()
        {
            FcPatternGetInteger(matched, FC_INDEX.as_ptr().cast(), 0, &mut index);
            let matched_family = if FcPatternGetString(matched, FC_FAMILY.as_ptr().cast(), 0, &mut family_ptr) == FC_RESULT_MATCH
                && !family_ptr.is_null()
            {
                CStr::from_ptr(family_ptr.cast()).to_string_lossy().into_owned()
            } else {
                String::new()
            };
            let mut candidate = Box::new(Font {
                path: CStr::from_ptr(path_ptr.cast()).to_string_lossy().into_owned(),
                family: matched_family,
                charset,
                file_size: 0,
                face_offset: 0,
                tables: Vec::new(),
            });
            if read_face(&mut candidate, index) {
                font = Some(candidate);
            }
        }
        FcPatternDestroy(matched);

        let Some(font) = font else {
            return std::ptr::null_mut();
        };
        if !exact.is_null() {
            let same = if !family.is_empty() {
                if let (Ok(a), Ok(b)) = (CString::new(family), CString::new(font.family.as_str())) {
                    FcStrCmpIgnoreCase(a.as_bytes_with_nul().as_ptr(), b.as_bytes_with_nul().as_ptr()) == 0
                } else {
                    false
                }
            } else {
                false
            };
            *exact = c_int::from(same);
        }
        Box::into_raw(font).cast()
    }
}

unsafe extern "C" fn get_font(info: *mut FPDF_SYSFONTINFO, face: *const c_char) -> *mut c_void {
    // SAFETY: delegates to map_font with normal weight/upright/default charset.
    unsafe { map_font(info, FXFONT_FW_NORMAL, 0, FXFONT_DEFAULT_CHARSET, 0, face, std::ptr::null_mut()) }
}

unsafe extern "C" fn get_font_data(
    _: *mut FPDF_SYSFONTINFO,
    handle: *mut c_void,
    table: c_uint,
    buffer: *mut u8,
    size: c_ulong,
) -> c_ulong {
    if handle.is_null() {
        return 0;
    }
    // SAFETY: `handle` comes from `map_font` (`Box::into_raw`).
    let font = unsafe { &*(handle as *const Font) };
    let (offset, length) = if table == 0 {
        (0u32, if font.face_offset != 0 { 0 } else { font.file_size })
    } else if table == TABLE_TTCF {
        (0u32, if font.face_offset != 0 { font.file_size } else { 0 })
    } else {
        let mut found = (0u32, 0u32);
        for entry in font.tables.chunks_exact(16) {
            if be32(&entry[0..4]) == table {
                found = (be32(&entry[8..12]), be32(&entry[12..16]));
                break;
            }
        }
        found
    };
    if length == 0 || buffer.is_null() || size < c_ulong::from(length) {
        return c_ulong::from(length);
    }
    let Ok(mut file) = File::open(&font.path) else { return 0 };
    // SAFETY: PDFium guarantees `buffer` has at least `size >= length` bytes.
    let slice = unsafe { std::slice::from_raw_parts_mut(buffer, length as usize) };
    if read_at(&mut file, offset, slice) { c_ulong::from(length) } else { 0 }
}

unsafe extern "C" fn get_face_name(
    _: *mut FPDF_SYSFONTINFO,
    handle: *mut c_void,
    buffer: *mut c_char,
    size: c_ulong,
) -> c_ulong {
    if handle.is_null() {
        return 0;
    }
    // SAFETY: `handle` comes from `map_font`.
    let font = unsafe { &*(handle as *const Font) };
    let bytes = font.family.as_bytes();
    let needed = bytes.len() + 1;
    if !buffer.is_null() && size >= needed as c_ulong {
        // SAFETY: `buffer` has `size >= bytes.len() + 1` bytes.
        unsafe {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), buffer.cast::<u8>(), bytes.len());
            *buffer.add(bytes.len()) = 0;
        }
    }
    needed as c_ulong
}

unsafe extern "C" fn get_font_charset(_: *mut FPDF_SYSFONTINFO, handle: *mut c_void) -> c_int {
    if handle.is_null() {
        return FXFONT_ANSI_CHARSET;
    }
    // SAFETY: `handle` comes from `map_font`.
    unsafe { (&*(handle as *const Font)).charset }
}

unsafe extern "C" fn delete_font(_: *mut FPDF_SYSFONTINFO, handle: *mut c_void) {
    if !handle.is_null() {
        // SAFETY: frees the `Box<Font>` created in `map_font`.
        unsafe { drop(Box::from_raw(handle as *mut Font)) };
    }
}

unsafe extern "C" fn enum_fonts(_: *mut FPDF_SYSFONTINFO, _: *mut c_void) {}
unsafe extern "C" fn release(_: *mut FPDF_SYSFONTINFO) {}

static mut INFO: FPDF_SYSFONTINFO = FPDF_SYSFONTINFO {
    version: 1,
    Release: Some(release),
    EnumFonts: Some(enum_fonts),
    MapFont: Some(map_font),
    GetFont: Some(get_font),
    GetFontData: Some(get_font_data),
    GetFaceName: Some(get_face_name),
    GetFontCharset: Some(get_font_charset),
    DeleteFont: Some(delete_font),
};

/// PDFium's system font hook backed by fontconfig.
pub(crate) fn system_fonts() -> *mut FPDF_SYSFONTINFO {
    std::ptr::addr_of_mut!(INFO)
}
