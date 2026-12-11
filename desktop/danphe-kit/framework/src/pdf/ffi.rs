// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! C ABI declarations for PDFium (pinned to revision 99da130a).

#![allow(non_camel_case_types, non_snake_case, dead_code)]

use std::ffi::{c_char, c_double, c_float, c_int, c_uint, c_ulong, c_ushort, c_void};
use std::mem::{offset_of, size_of};

pub type FPDF_DOCUMENT = *mut c_void;
pub type FPDF_PAGE = *mut c_void;
pub type FPDF_TEXTPAGE = *mut c_void;
pub type FPDF_BITMAP = *mut c_void;
pub type FPDF_FORMHANDLE = *mut c_void;
pub type FPDF_SCHHANDLE = *mut c_void;
pub type FPDF_LINK = *mut c_void;
pub type FPDF_DEST = *mut c_void;
pub type FPDF_ACTION = *mut c_void;
pub type FPDF_BOOKMARK = *mut c_void;
pub type FPDF_ANNOTATION = *mut c_void;
pub type FPDF_WIDGET = *mut c_void;
pub type FPDF_FILEHANDLER = c_void;

pub type FPDF_BOOL = c_int;
pub type FPDF_DWORD = c_ulong;
pub type FPDF_WCHAR = c_ushort;
pub type FPDF_WIDESTRING = *const FPDF_WCHAR;
pub type FPDF_STRING = *const c_char;
pub type FPDF_BYTESTRING = *const c_char;
pub type FS_FLOAT = c_float;

pub const FPDF_ERR_PASSWORD: c_ulong = 4;
pub const FPDF_BITMAP_BGRA: c_int = 4;
pub const FPDF_ANNOT: c_int = 0x01;

pub const FPDF_RENDER_READY: c_int = 0;
pub const FPDF_RENDER_TOBECONTINUED: c_int = 1;
pub const FPDF_RENDER_DONE: c_int = 2;
pub const FPDF_RENDER_FAILED: c_int = 3;

pub const FPDF_MATCHCASE: c_ulong = 0x0000_0001;

pub const PDFACTION_UNSUPPORTED: c_ulong = 0;
pub const PDFACTION_GOTO: c_ulong = 1;
pub const PDFACTION_REMOTEGOTO: c_ulong = 2;
pub const PDFACTION_URI: c_ulong = 3;

pub const FXFONT_ANSI_CHARSET: c_int = 0;
pub const FXFONT_DEFAULT_CHARSET: c_int = 1;
pub const FXFONT_SHIFTJIS_CHARSET: c_int = 128;
pub const FXFONT_HANGEUL_CHARSET: c_int = 129;
pub const FXFONT_GB2312_CHARSET: c_int = 134;
pub const FXFONT_CHINESEBIG5_CHARSET: c_int = 136;
pub const FXFONT_GREEK_CHARSET: c_int = 161;
pub const FXFONT_VIETNAMESE_CHARSET: c_int = 163;
pub const FXFONT_HEBREW_CHARSET: c_int = 177;
pub const FXFONT_ARABIC_CHARSET: c_int = 178;
pub const FXFONT_CYRILLIC_CHARSET: c_int = 204;
pub const FXFONT_THAI_CHARSET: c_int = 222;
pub const FXFONT_FF_FIXEDPITCH: c_int = 1;
pub const FXFONT_FW_NORMAL: c_int = 400;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct FS_RECTF {
    pub left: c_float,
    pub top: c_float,
    pub right: c_float,
    pub bottom: c_float,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct FS_SIZEF {
    pub width: c_float,
    pub height: c_float,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct FPDF_LIBRARY_CONFIG {
    pub version: c_int,
    pub m_pUserFontPaths: *const *const c_char,
    pub m_pIsolate: *mut c_void,
    pub m_v8EmbedderSlot: c_uint,
    pub m_pPlatform: *mut c_void,
    pub m_RendererType: c_int,
    pub m_FontLibraryType: c_int,
    pub m_BrotliEnabled: FPDF_BOOL,
    pub m_IsolatePerDocument: FPDF_BOOL,
}

impl Default for FPDF_LIBRARY_CONFIG {
    fn default() -> Self {
        // SAFETY: zero-initialized POD struct.
        unsafe { std::mem::zeroed() }
    }
}

#[repr(C)]
pub struct IFSDK_PAUSE {
    pub version: c_int,
    pub NeedToPauseNow: Option<unsafe extern "C" fn(*mut IFSDK_PAUSE) -> FPDF_BOOL>,
    pub user: *mut c_void,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct FPDF_SYSTEMTIME {
    pub wYear: c_ushort,
    pub wMonth: c_ushort,
    pub wDayOfWeek: c_ushort,
    pub wDay: c_ushort,
    pub wHour: c_ushort,
    pub wMinute: c_ushort,
    pub wSecond: c_ushort,
    pub wMilliseconds: c_ushort,
}

#[repr(C)]
pub struct FPDF_FORMFILLINFO {
    pub version: c_int,
    pub Release: Option<unsafe extern "C" fn(*mut FPDF_FORMFILLINFO)>,
    pub FFI_Invalidate: Option<unsafe extern "C" fn(*mut FPDF_FORMFILLINFO, FPDF_PAGE, c_double, c_double, c_double, c_double)>,
    pub FFI_OutputSelectedRect: Option<unsafe extern "C" fn(*mut FPDF_FORMFILLINFO, FPDF_PAGE, c_double, c_double, c_double, c_double)>,
    pub FFI_SetCursor: Option<unsafe extern "C" fn(*mut FPDF_FORMFILLINFO, c_int)>,
    pub FFI_SetTimer: Option<unsafe extern "C" fn(*mut FPDF_FORMFILLINFO, c_int, Option<unsafe extern "C" fn(c_int)>) -> c_int>,
    pub FFI_KillTimer: Option<unsafe extern "C" fn(*mut FPDF_FORMFILLINFO, c_int)>,
    pub FFI_GetLocalTime: Option<unsafe extern "C" fn(*mut FPDF_FORMFILLINFO) -> FPDF_SYSTEMTIME>,
    pub FFI_OnChange: Option<unsafe extern "C" fn(*mut FPDF_FORMFILLINFO)>,
    pub FFI_GetPage: Option<unsafe extern "C" fn(*mut FPDF_FORMFILLINFO, FPDF_DOCUMENT, c_int) -> FPDF_PAGE>,
    pub FFI_GetCurrentPage: Option<unsafe extern "C" fn(*mut FPDF_FORMFILLINFO, FPDF_DOCUMENT) -> FPDF_PAGE>,
    pub FFI_GetRotation: Option<unsafe extern "C" fn(*mut FPDF_FORMFILLINFO, FPDF_PAGE) -> c_int>,
    pub FFI_ExecuteNamedAction: Option<unsafe extern "C" fn(*mut FPDF_FORMFILLINFO, FPDF_BYTESTRING)>,
    pub FFI_SetTextFieldFocus: Option<unsafe extern "C" fn(*mut FPDF_FORMFILLINFO, FPDF_WIDESTRING, FPDF_DWORD, FPDF_BOOL)>,
    pub FFI_DoURIAction: Option<unsafe extern "C" fn(*mut FPDF_FORMFILLINFO, FPDF_BYTESTRING)>,
    pub FFI_DoGoToAction: Option<unsafe extern "C" fn(*mut FPDF_FORMFILLINFO, c_int, c_int, *mut c_float, c_int)>,
    pub m_pJsPlatform: *mut c_void,
    pub xfa_disabled: FPDF_BOOL,
    pub FFI_DisplayCaret: Option<unsafe extern "C" fn(*mut FPDF_FORMFILLINFO, FPDF_PAGE, FPDF_BOOL, c_double, c_double, c_double, c_double)>,
    pub FFI_GetCurrentPageIndex: Option<unsafe extern "C" fn(*mut FPDF_FORMFILLINFO, FPDF_DOCUMENT) -> c_int>,
    pub FFI_SetCurrentPage: Option<unsafe extern "C" fn(*mut FPDF_FORMFILLINFO, FPDF_DOCUMENT, c_int)>,
    pub FFI_GotoURL: Option<unsafe extern "C" fn(*mut FPDF_FORMFILLINFO, FPDF_DOCUMENT, FPDF_WIDESTRING)>,
    pub FFI_GetPageViewRect: Option<unsafe extern "C" fn(*mut FPDF_FORMFILLINFO, FPDF_PAGE, *mut c_double, *mut c_double, *mut c_double, *mut c_double)>,
    pub FFI_PageEvent: Option<unsafe extern "C" fn(*mut FPDF_FORMFILLINFO, c_int, FPDF_DWORD)>,
    pub FFI_PopupMenu: Option<unsafe extern "C" fn(*mut FPDF_FORMFILLINFO, FPDF_PAGE, FPDF_WIDGET, c_int, c_float, c_float) -> FPDF_BOOL>,
    pub FFI_OpenFile: Option<unsafe extern "C" fn(*mut FPDF_FORMFILLINFO, c_int, FPDF_WIDESTRING, *const c_char) -> *mut FPDF_FILEHANDLER>,
    pub FFI_EmailTo: Option<unsafe extern "C" fn(*mut FPDF_FORMFILLINFO, *mut FPDF_FILEHANDLER, FPDF_WIDESTRING, FPDF_WIDESTRING, FPDF_WIDESTRING, FPDF_WIDESTRING, FPDF_WIDESTRING)>,
    pub FFI_UploadTo: Option<unsafe extern "C" fn(*mut FPDF_FORMFILLINFO, *mut FPDF_FILEHANDLER, c_int, FPDF_WIDESTRING)>,
    pub FFI_GetPlatform: Option<unsafe extern "C" fn(*mut FPDF_FORMFILLINFO, *mut c_void, c_int) -> c_int>,
    pub FFI_GetLanguage: Option<unsafe extern "C" fn(*mut FPDF_FORMFILLINFO, *mut c_void, c_int) -> c_int>,
    pub FFI_DownloadFromURL: Option<unsafe extern "C" fn(*mut FPDF_FORMFILLINFO, FPDF_WIDESTRING) -> *mut FPDF_FILEHANDLER>,
    pub FFI_PostRequestURL: Option<unsafe extern "C" fn(*mut FPDF_FORMFILLINFO, FPDF_WIDESTRING, FPDF_WIDESTRING, FPDF_WIDESTRING, FPDF_WIDESTRING, FPDF_WIDESTRING, *mut c_void) -> FPDF_BOOL>,
    pub FFI_PutRequestURL: Option<unsafe extern "C" fn(*mut FPDF_FORMFILLINFO, FPDF_WIDESTRING, FPDF_WIDESTRING, FPDF_WIDESTRING) -> FPDF_BOOL>,
    pub FFI_OnFocusChange: Option<unsafe extern "C" fn(*mut FPDF_FORMFILLINFO, FPDF_ANNOTATION, c_int)>,
    pub FFI_DoURIActionWithKeyboardModifier: Option<unsafe extern "C" fn(*mut FPDF_FORMFILLINFO, FPDF_BYTESTRING, c_int)>,
}

impl Default for FPDF_FORMFILLINFO {
    fn default() -> Self {
        // SAFETY: zero-initialized POD struct.
        unsafe { std::mem::zeroed() }
    }
}

#[repr(C)]
pub struct FPDF_SYSFONTINFO {
    pub version: c_int,
    pub Release: Option<unsafe extern "C" fn(*mut FPDF_SYSFONTINFO)>,
    pub EnumFonts: Option<unsafe extern "C" fn(*mut FPDF_SYSFONTINFO, *mut c_void)>,
    pub MapFont: Option<unsafe extern "C" fn(*mut FPDF_SYSFONTINFO, c_int, FPDF_BOOL, c_int, c_int, *const c_char, *mut FPDF_BOOL) -> *mut c_void>,
    pub GetFont: Option<unsafe extern "C" fn(*mut FPDF_SYSFONTINFO, *const c_char) -> *mut c_void>,
    pub GetFontData: Option<unsafe extern "C" fn(*mut FPDF_SYSFONTINFO, *mut c_void, c_uint, *mut u8, c_ulong) -> c_ulong>,
    pub GetFaceName: Option<unsafe extern "C" fn(*mut FPDF_SYSFONTINFO, *mut c_void, *mut c_char, c_ulong) -> c_ulong>,
    pub GetFontCharset: Option<unsafe extern "C" fn(*mut FPDF_SYSFONTINFO, *mut c_void) -> c_int>,
    pub DeleteFont: Option<unsafe extern "C" fn(*mut FPDF_SYSFONTINFO, *mut c_void)>,
}

// Compile-time ABI layout check against the pinned PDFium C headers
// (measured on x86_64 Linux LP64).
#[cfg(target_pointer_width = "64")]
const _: () = {
    assert!(size_of::<FS_RECTF>() == 16);
    assert!(offset_of!(FS_RECTF, left) == 0);
    assert!(offset_of!(FS_RECTF, top) == 4);
    assert!(offset_of!(FS_RECTF, right) == 8);
    assert!(offset_of!(FS_RECTF, bottom) == 12);

    assert!(size_of::<FS_SIZEF>() == 8);
    assert!(offset_of!(FS_SIZEF, width) == 0);
    assert!(offset_of!(FS_SIZEF, height) == 4);

    assert!(size_of::<FPDF_LIBRARY_CONFIG>() == 56);
    assert!(offset_of!(FPDF_LIBRARY_CONFIG, version) == 0);
    assert!(offset_of!(FPDF_LIBRARY_CONFIG, m_pUserFontPaths) == 8);
    assert!(offset_of!(FPDF_LIBRARY_CONFIG, m_pIsolate) == 16);
    assert!(offset_of!(FPDF_LIBRARY_CONFIG, m_v8EmbedderSlot) == 24);
    assert!(offset_of!(FPDF_LIBRARY_CONFIG, m_pPlatform) == 32);
    assert!(offset_of!(FPDF_LIBRARY_CONFIG, m_RendererType) == 40);
    assert!(offset_of!(FPDF_LIBRARY_CONFIG, m_FontLibraryType) == 44);
    assert!(offset_of!(FPDF_LIBRARY_CONFIG, m_BrotliEnabled) == 48);
    assert!(offset_of!(FPDF_LIBRARY_CONFIG, m_IsolatePerDocument) == 52);

    assert!(size_of::<IFSDK_PAUSE>() == 24);
    assert!(offset_of!(IFSDK_PAUSE, version) == 0);
    assert!(offset_of!(IFSDK_PAUSE, NeedToPauseNow) == 8);
    assert!(offset_of!(IFSDK_PAUSE, user) == 16);

    assert!(size_of::<FPDF_FORMFILLINFO>() == 280);
    assert!(offset_of!(FPDF_FORMFILLINFO, version) == 0);
    assert!(offset_of!(FPDF_FORMFILLINFO, xfa_disabled) == 136);
    assert!(offset_of!(FPDF_FORMFILLINFO, FFI_DoURIActionWithKeyboardModifier) == 272);

    assert!(size_of::<FPDF_SYSFONTINFO>() == 72);
    assert!(offset_of!(FPDF_SYSFONTINFO, version) == 0);
    assert!(offset_of!(FPDF_SYSFONTINFO, Release) == 8);
    assert!(offset_of!(FPDF_SYSFONTINFO, EnumFonts) == 16);
    assert!(offset_of!(FPDF_SYSFONTINFO, MapFont) == 24);
    assert!(offset_of!(FPDF_SYSFONTINFO, GetFont) == 32);
    assert!(offset_of!(FPDF_SYSFONTINFO, GetFontData) == 40);
    assert!(offset_of!(FPDF_SYSFONTINFO, GetFaceName) == 48);
    assert!(offset_of!(FPDF_SYSFONTINFO, GetFontCharset) == 56);
    assert!(offset_of!(FPDF_SYSFONTINFO, DeleteFont) == 64);

    assert!(size_of::<FPDF_FORMFILLINFO>() == 280);
    assert!(offset_of!(FPDF_FORMFILLINFO, version) == 0);
    assert!(offset_of!(FPDF_FORMFILLINFO, Release) == 8);
    assert!(offset_of!(FPDF_FORMFILLINFO, m_pJsPlatform) == 128);
    assert!(offset_of!(FPDF_FORMFILLINFO, xfa_disabled) == 136);
    assert!(offset_of!(FPDF_FORMFILLINFO, FFI_GetLanguage) == 232);
};

unsafe extern "C" {
    pub fn FPDF_InitLibraryWithConfig(config: *const FPDF_LIBRARY_CONFIG);
    pub fn FPDF_LoadDocument(file_path: FPDF_STRING, password: FPDF_BYTESTRING) -> FPDF_DOCUMENT;
    pub fn FPDF_GetLastError() -> c_ulong;
    pub fn FPDF_CloseDocument(document: FPDF_DOCUMENT);
    pub fn FPDF_GetPageCount(document: FPDF_DOCUMENT) -> c_int;
    pub fn FPDF_GetPageSizeByIndexF(document: FPDF_DOCUMENT, page_index: c_int, size: *mut FS_SIZEF) -> FPDF_BOOL;
    pub fn FPDF_LoadPage(document: FPDF_DOCUMENT, page_index: c_int) -> FPDF_PAGE;
    pub fn FPDF_ClosePage(page: FPDF_PAGE);
    pub fn FPDF_GetPageWidthF(page: FPDF_PAGE) -> c_float;
    pub fn FPDF_GetPageHeightF(page: FPDF_PAGE) -> c_float;
    pub fn FPDF_GetPageBoundingBox(page: FPDF_PAGE, rect: *mut FS_RECTF) -> FPDF_BOOL;
    pub fn FPDFPage_GetRotation(page: FPDF_PAGE) -> c_int;
    pub fn FPDFBitmap_CreateEx(width: c_int, height: c_int, format: c_int, first_scan: *mut c_void, stride: c_int) -> FPDF_BITMAP;
    pub fn FPDFBitmap_FillRect(bitmap: FPDF_BITMAP, left: c_int, top: c_int, width: c_int, height: c_int, color: FPDF_DWORD) -> FPDF_BOOL;
    pub fn FPDFBitmap_Destroy(bitmap: FPDF_BITMAP);
    pub fn FPDF_RenderPageBitmap_Start(bitmap: FPDF_BITMAP, page: FPDF_PAGE, start_x: c_int, start_y: c_int, size_x: c_int, size_y: c_int, rotate: c_int, flags: c_int, pause: *mut IFSDK_PAUSE) -> c_int;
    pub fn FPDF_RenderPage_Continue(page: FPDF_PAGE, pause: *mut IFSDK_PAUSE) -> c_int;
    pub fn FPDF_RenderPage_Close(page: FPDF_PAGE);
    pub fn FPDFDOC_InitFormFillEnvironment(document: FPDF_DOCUMENT, formInfo: *mut FPDF_FORMFILLINFO) -> FPDF_FORMHANDLE;
    pub fn FPDFDOC_ExitFormFillEnvironment(hHandle: FPDF_FORMHANDLE);
    pub fn FORM_OnAfterLoadPage(page: FPDF_PAGE, hHandle: FPDF_FORMHANDLE);
    pub fn FORM_OnBeforeClosePage(page: FPDF_PAGE, hHandle: FPDF_FORMHANDLE);
    pub fn FPDF_FFLDraw(hHandle: FPDF_FORMHANDLE, bitmap: FPDF_BITMAP, page: FPDF_PAGE, start_x: c_int, start_y: c_int, size_x: c_int, size_y: c_int, rotate: c_int, flags: c_int);
    pub fn FPDFText_LoadPage(page: FPDF_PAGE) -> FPDF_TEXTPAGE;
    pub fn FPDFText_ClosePage(text_page: FPDF_TEXTPAGE);
    pub fn FPDFText_CountChars(text_page: FPDF_TEXTPAGE) -> c_int;
    pub fn FPDFText_GetUnicode(text_page: FPDF_TEXTPAGE, index: c_int) -> c_uint;
    pub fn FPDFText_IsGenerated(text_page: FPDF_TEXTPAGE, index: c_int) -> c_int;
    pub fn FPDFText_GetCharBox(text_page: FPDF_TEXTPAGE, index: c_int, left: *mut c_double, right: *mut c_double, bottom: *mut c_double, top: *mut c_double) -> FPDF_BOOL;
    pub fn FPDFText_FindStart(text_page: FPDF_TEXTPAGE, findwhat: FPDF_WIDESTRING, flags: c_ulong, start_index: c_int) -> FPDF_SCHHANDLE;
    pub fn FPDFText_FindNext(handle: FPDF_SCHHANDLE) -> FPDF_BOOL;
    pub fn FPDFText_GetSchResultIndex(handle: FPDF_SCHHANDLE) -> c_int;
    pub fn FPDFText_GetSchCount(handle: FPDF_SCHHANDLE) -> c_int;
    pub fn FPDFText_CountRects(text_page: FPDF_TEXTPAGE, start_index: c_int, count: c_int) -> c_int;
    pub fn FPDFText_GetRect(text_page: FPDF_TEXTPAGE, rect_index: c_int, left: *mut c_double, top: *mut c_double, right: *mut c_double, bottom: *mut c_double) -> FPDF_BOOL;
    pub fn FPDFText_FindClose(handle: FPDF_SCHHANDLE);
    pub fn FPDFDest_GetDestPageIndex(document: FPDF_DOCUMENT, dest: FPDF_DEST) -> c_int;
    pub fn FPDFDest_GetLocationInPage(dest: FPDF_DEST, hasXVal: *mut FPDF_BOOL, hasYVal: *mut FPDF_BOOL, hasZoomVal: *mut FPDF_BOOL, x: *mut FS_FLOAT, y: *mut FS_FLOAT, zoom: *mut FS_FLOAT) -> FPDF_BOOL;
    pub fn FPDFAction_GetType(action: FPDF_ACTION) -> c_ulong;
    pub fn FPDFAction_GetDest(document: FPDF_DOCUMENT, action: FPDF_ACTION) -> FPDF_DEST;
    pub fn FPDFAction_GetURIPath(document: FPDF_DOCUMENT, action: FPDF_ACTION, buffer: *mut c_void, buflen: c_ulong) -> c_ulong;
    pub fn FPDFLink_Enumerate(page: FPDF_PAGE, start_pos: *mut c_int, link_annot: *mut FPDF_LINK) -> FPDF_BOOL;
    pub fn FPDFLink_GetAnnotRect(link_annot: FPDF_LINK, rect: *mut FS_RECTF) -> FPDF_BOOL;
    pub fn FPDFLink_GetDest(document: FPDF_DOCUMENT, link: FPDF_LINK) -> FPDF_DEST;
    pub fn FPDFLink_GetAction(link: FPDF_LINK) -> FPDF_ACTION;
    pub fn FPDFBookmark_GetFirstChild(document: FPDF_DOCUMENT, bookmark: FPDF_BOOKMARK) -> FPDF_BOOKMARK;
    pub fn FPDFBookmark_GetNextSibling(document: FPDF_DOCUMENT, bookmark: FPDF_BOOKMARK) -> FPDF_BOOKMARK;
    pub fn FPDFBookmark_GetTitle(bookmark: FPDF_BOOKMARK, buffer: *mut c_void, buflen: c_ulong) -> c_ulong;
    pub fn FPDFBookmark_GetDest(document: FPDF_DOCUMENT, bookmark: FPDF_BOOKMARK) -> FPDF_DEST;
    pub fn FPDFBookmark_GetAction(bookmark: FPDF_BOOKMARK) -> FPDF_ACTION;
    pub fn FPDF_SetSystemFontInfo(font_info: *mut FPDF_SYSFONTINFO);
}
