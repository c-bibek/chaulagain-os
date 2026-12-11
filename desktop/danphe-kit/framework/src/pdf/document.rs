// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Reading PDF files, rendering tiles, extracting text/links/outlines, and
//! searching text via PDFium. Positions and sizes are in PDF points (1/72 inch)
//! on the page as shown (/Rotate applied, origin at top left).

use std::collections::VecDeque;
use std::ffi::{CStr, CString, c_int, c_void};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use danphe_base::geometry::{PointF, Rect, RectF, SizeF};

use super::ffi::*;
use super::system_fonts::system_fonts;

const CACHED_PAGES: usize = 6;
const OUTLINE_DEPTH: i32 = 32;
const OUTLINE_ITEMS: usize = 10_000;

static PDFIUM_LOCK: Mutex<()> = Mutex::new(());
static INITIALISED: Mutex<bool> = Mutex::new(false);

fn ensure_pdfium() {
    let mut done = INITIALISED.lock().unwrap_or_else(|e| e.into_inner());
    if *done {
        return;
    }
    let mut config = FPDF_LIBRARY_CONFIG::default();
    config.version = 2;
    // SAFETY: called once under `PDFIUM_LOCK` with a valid config struct.
    unsafe {
        FPDF_InitLibraryWithConfig(&config);
        FPDF_SetSystemFontInfo(system_fonts());
    }
    *done = true;
}

/// Pixels as `0xAARRGGBB` words, row by row, premultiplied.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Bitmap {
    pub width: i32,
    pub height: i32,
    pub pixels: Vec<u32>,
}

impl Bitmap {
    pub fn is_null(&self) -> bool {
        self.pixels.is_empty()
    }
}

/// A character of a page's text in reading order.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Character {
    pub code: u32,
    pub bounds: RectF,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct PageText {
    pub characters: Vec<Character>,
}

impl PageText {
    /// UTF-8 of `count` characters starting at `first`.
    pub fn text(&self, first: usize, count: usize) -> String {
        let mut out = String::new();
        let end = self.characters.len().min(first.saturating_add(count));
        for ch in self.characters.get(first..end).into_iter().flatten() {
            if let Some(c) = char::from_u32(ch.code) {
                out.push(c);
            }
        }
        out
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Match {
    pub first: usize,
    pub count: usize,
    pub rects: Vec<RectF>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Destination {
    /// `-1` for none.
    pub page: i32,
    pub has_x: bool,
    pub has_y: bool,
    pub x: f64,
    pub y: f64,
}

impl Default for Destination {
    fn default() -> Self {
        Destination { page: -1, has_x: false, has_y: false, x: 0.0, y: 0.0 }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Link {
    pub area: RectF,
    pub destination: Destination,
    pub uri: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct OutlineItem {
    pub title: String,
    pub destination: Destination,
    pub children: Vec<OutlineItem>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DocumentStatus {
    Opened,
    PasswordRequired,
    PasswordWrong,
    Unreadable,
}

pub struct DocumentOpening {
    pub status: DocumentStatus,
    pub document: Option<Document>,
}

fn to_utf16_nul(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

fn from_utf16_nul(units: &[u16]) -> String {
    let end = units.iter().position(|&u| u == 0).unwrap_or(units.len());
    String::from_utf16_lossy(&units[..end])
}

struct Page {
    index: i32,
    page: FPDF_PAGE,
    form: FPDF_FORMHANDLE,
    text: FPDF_TEXTPAGE,
    left: f64,
    right: f64,
    top: f64,
    bottom: f64,
    rotation: i32,
}

impl Page {
    fn load(document: FPDF_DOCUMENT, form: FPDF_FORMHANDLE, index: i32) -> Option<Page> {
        // SAFETY: valid document handle under `PDFIUM_LOCK`.
        let page = unsafe { FPDF_LoadPage(document, index) };
        if page.is_null() {
            return None;
        }
        // SAFETY: `page` and optional `form` are valid under `PDFIUM_LOCK`.
        let (box_rect, rotation) = unsafe {
            if !form.is_null() {
                FORM_OnAfterLoadPage(page, form);
            }
            let mut rect = FS_RECTF::default();
            FPDF_GetPageBoundingBox(page, &mut rect);
            let rot = FPDFPage_GetRotation(page).clamp(0, 3);
            (rect, rot)
        };
        Some(Page {
            index,
            page,
            form,
            text: std::ptr::null_mut(),
            left: f64::from(box_rect.left),
            right: f64::from(box_rect.right),
            top: f64::from(box_rect.top),
            bottom: f64::from(box_rect.bottom),
            rotation,
        })
    }

    fn width(&self) -> f64 {
        // SAFETY: valid page handle under `PDFIUM_LOCK`.
        f64::from(unsafe { FPDF_GetPageWidthF(self.page) })
    }

    fn height(&self) -> f64 {
        // SAFETY: valid page handle under `PDFIUM_LOCK`.
        f64::from(unsafe { FPDF_GetPageHeightF(self.page) })
    }

    fn text_page(&mut self) -> FPDF_TEXTPAGE {
        if self.text.is_null() {
            // SAFETY: valid page handle under `PDFIUM_LOCK`.
            self.text = unsafe { FPDFText_LoadPage(self.page) };
        }
        self.text
    }

    fn to_shown(&self, x: f64, y: f64) -> PointF {
        match self.rotation {
            1 => PointF::new(y - self.bottom, x - self.left),
            2 => PointF::new(self.right - x, y - self.bottom),
            3 => PointF::new(self.top - y, self.right - x),
            _ => PointF::new(x - self.left, self.top - y),
        }
    }

    fn to_shown_rect(&self, left: f64, top: f64, right: f64, bottom: f64) -> RectF {
        RectF::bounding_rect(self.to_shown(left, top), self.to_shown(right, bottom))
    }
}

impl Drop for Page {
    fn drop(&mut self) {
        if self.page.is_null() {
            return;
        }
        // SAFETY: called with valid PDFium handles under `PDFIUM_LOCK`.
        unsafe {
            if !self.text.is_null() {
                FPDFText_ClosePage(self.text);
            }
            if !self.form.is_null() {
                FORM_OnBeforeClosePage(self.page, self.form);
            }
            FPDF_ClosePage(self.page);
        }
    }
}

#[repr(C)]
struct Pause {
    base: IFSDK_PAUSE,
    cancelled: *const AtomicBool,
}

unsafe extern "C" fn needs_to_pause(pause: *mut IFSDK_PAUSE) -> FPDF_BOOL {
    // SAFETY: `pause` is the first field of a `Pause` created in `Document::render`.
    let wrapper = unsafe { &*(pause as *const Pause) };
    if wrapper.cancelled.is_null() {
        0
    } else {
        // SAFETY: points to the caller's live `AtomicBool` for the duration of `render`.
        c_int::from(unsafe { &*wrapper.cancelled }.load(Ordering::Relaxed))
    }
}

struct Inner {
    document: FPDF_DOCUMENT,
    form: FPDF_FORMHANDLE,
    _form_info: Box<FPDF_FORMFILLINFO>,
    pages: VecDeque<Page>,
}

impl Inner {
    fn page(&mut self, index: i32) -> Option<&mut Page> {
        // SAFETY: valid document handle under `PDFIUM_LOCK`.
        let count = unsafe { FPDF_GetPageCount(self.document) };
        if index < 0 || index >= count {
            return None;
        }
        if let Some(pos) = self.pages.iter().position(|p| p.index == index) {
            let page = self.pages.remove(pos).unwrap();
            self.pages.push_front(page);
            return self.pages.front_mut();
        }
        let page = Page::load(self.document, self.form, index)?;
        self.pages.push_front(page);
        if self.pages.len() > CACHED_PAGES {
            self.pages.pop_back();
        }
        self.pages.front_mut()
    }
}

/// An opened PDF document backed by PDFium. Every call takes a process-wide
/// lock because PDFium maintains non-thread-safe global state.
pub struct Document {
    inner: Mutex<Inner>,
}

// SAFETY: Every PDFium operation inside `Document` serializes on `PDFIUM_LOCK`
// and raw pointers are never exposed outside the lock.
unsafe impl Send for Document {}
unsafe impl Sync for Document {}

impl Drop for Document {
    fn drop(&mut self) {
        let _lock = PDFIUM_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let inner = self.inner.get_mut().unwrap_or_else(|e| e.into_inner());
        inner.pages.clear();
        // SAFETY: pages cleared before form environment, both freed before document.
        unsafe {
            if !inner.form.is_null() {
                FPDFDOC_ExitFormFillEnvironment(inner.form);
            }
            if !inner.document.is_null() {
                FPDF_CloseDocument(inner.document);
            }
        }
    }
}

impl Document {
    pub fn open(path: &str, password: &str) -> DocumentOpening {
        let Ok(c_path) = CString::new(path) else {
            return DocumentOpening { status: DocumentStatus::Unreadable, document: None };
        };
        let c_pw = if password.is_empty() { None } else { CString::new(password).ok() };
        let pw_ptr = c_pw.as_ref().map_or(std::ptr::null(), |s| s.as_ptr());

        let _lock = PDFIUM_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        ensure_pdfium();
        // SAFETY: valid C strings under `PDFIUM_LOCK`.
        let document = unsafe { FPDF_LoadDocument(c_path.as_ptr(), pw_ptr) };
        if document.is_null() {
            // SAFETY: error retrieved immediately on the same thread under `PDFIUM_LOCK`.
            let err = unsafe { FPDF_GetLastError() };
            let status = if err == FPDF_ERR_PASSWORD {
                if password.is_empty() { DocumentStatus::PasswordRequired } else { DocumentStatus::PasswordWrong }
            } else {
                DocumentStatus::Unreadable
            };
            return DocumentOpening { status, document: None };
        }

        let mut form_info = Box::new(FPDF_FORMFILLINFO { version: 1, ..FPDF_FORMFILLINFO::default() });
        // SAFETY: `form_info` stays boxed and pinned for the lifetime of `Document`.
        let form = unsafe { FPDFDOC_InitFormFillEnvironment(document, &mut *form_info) };
        let doc = Document {
            inner: Mutex::new(Inner { document, form, _form_info: form_info, pages: VecDeque::new() }),
        };
        DocumentOpening { status: DocumentStatus::Opened, document: Some(doc) }
    }

    pub fn page_count(&self) -> i32 {
        let _lock = PDFIUM_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        // SAFETY: valid document handle under `PDFIUM_LOCK`.
        unsafe { FPDF_GetPageCount(inner.document) }
    }

    pub fn page_size(&self, page: i32) -> SizeF {
        let _lock = PDFIUM_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let mut size = FS_SIZEF::default();
        // SAFETY: valid document handle under `PDFIUM_LOCK`.
        if unsafe { FPDF_GetPageSizeByIndexF(inner.document, page, &mut size) } == 0 {
            SizeF::default()
        } else {
            SizeF::new(f64::from(size.width), f64::from(size.height))
        }
    }

    pub fn page_sizes(&self) -> Vec<SizeF> {
        let _lock = PDFIUM_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        // SAFETY: valid document handle under `PDFIUM_LOCK`.
        let count = unsafe { FPDF_GetPageCount(inner.document) }.max(0) as usize;
        let mut sizes = Vec::with_capacity(count);
        for page in 0..count as i32 {
            let mut size = FS_SIZEF::default();
            // SAFETY: valid document handle under `PDFIUM_LOCK`.
            if unsafe { FPDF_GetPageSizeByIndexF(inner.document, page, &mut size) } != 0 {
                sizes.push(SizeF::new(f64::from(size.width), f64::from(size.height)));
            } else {
                sizes.push(SizeF::default());
            }
        }
        sizes
    }

    pub fn render(&self, page_index: i32, scale: f64, region: Rect, cancelled: Option<&AtomicBool>) -> Bitmap {
        if region.is_empty() || cancelled.is_some_and(|c| c.load(Ordering::Relaxed)) {
            return Bitmap::default();
        }
        let _lock = PDFIUM_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let form = inner.form;
        let Some(page) = inner.page(page_index) else {
            return Bitmap::default();
        };
        if cancelled.is_some_and(|c| c.load(Ordering::Relaxed)) {
            return Bitmap::default();
        }
        let page_width = (page.width() * scale).round() as i32;
        let page_height = (page.height() * scale).round() as i32;
        let mut bitmap = Bitmap {
            width: region.width(),
            height: region.height(),
            pixels: vec![0u32; region.width() as usize * region.height() as usize],
        };
        // SAFETY: pixel buffer matches dimensions and stride (`width * 4`).
        let target = unsafe {
            FPDFBitmap_CreateEx(
                bitmap.width,
                bitmap.height,
                FPDF_BITMAP_BGRA,
                bitmap.pixels.as_mut_ptr().cast::<c_void>(),
                bitmap.width * 4,
            )
        };
        if target.is_null() {
            return Bitmap::default();
        }
        // SAFETY: valid PDFium bitmap and page handles under `PDFIUM_LOCK`.
        let done = unsafe {
            FPDFBitmap_FillRect(target, 0, 0, bitmap.width, bitmap.height, 0xffff_ffff);
            let mut pause = Pause {
                base: IFSDK_PAUSE {
                    version: 1,
                    NeedToPauseNow: Some(needs_to_pause),
                    user: std::ptr::null_mut(),
                },
                cancelled: cancelled.map_or(std::ptr::null(), |c| c as *const AtomicBool),
            };
            let mut status = FPDF_RenderPageBitmap_Start(
                target,
                page.page,
                -region.x(),
                -region.y(),
                page_width,
                page_height,
                0,
                FPDF_ANNOT,
                &mut pause.base,
            );
            while status == FPDF_RENDER_TOBECONTINUED && !cancelled.is_some_and(|c| c.load(Ordering::Relaxed)) {
                status = FPDF_RenderPage_Continue(page.page, &mut pause.base);
            }
            FPDF_RenderPage_Close(page.page);
            let ok = status == FPDF_RENDER_DONE;
            if ok && !form.is_null() {
                FPDF_FFLDraw(form, target, page.page, -region.x(), -region.y(), page_width, page_height, 0, FPDF_ANNOT);
            }
            FPDFBitmap_Destroy(target);
            ok
        };
        if done { bitmap } else { Bitmap::default() }
    }

    pub fn text(&self, page_index: i32) -> PageText {
        let _lock = PDFIUM_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let Some(page) = inner.page(page_index) else {
            return PageText::default();
        };
        let text_page = page.text_page();
        if text_page.is_null() {
            return PageText::default();
        }
        // SAFETY: valid text_page handle under `PDFIUM_LOCK`.
        let count = unsafe { FPDFText_CountChars(text_page) }.max(0) as usize;
        let mut characters = Vec::with_capacity(count);
        for i in 0..count as i32 {
            // SAFETY: `i` is within `0..count` under `PDFIUM_LOCK`.
            unsafe {
                let code = FPDFText_GetUnicode(text_page, i);
                let mut bounds = RectF::default();
                let mut left = 0.0;
                let mut right = 0.0;
                let mut bottom = 0.0;
                let mut top = 0.0;
                if FPDFText_IsGenerated(text_page, i) == 0
                    && FPDFText_GetCharBox(text_page, i, &mut left, &mut right, &mut bottom, &mut top) != 0
                {
                    bounds = page.to_shown_rect(left, top, right, bottom);
                }
                characters.push(Character { code, bounds });
            }
        }
        PageText { characters }
    }

    pub fn find(&self, page_index: i32, query: &str, match_case: bool) -> Vec<Match> {
        if query.is_empty() {
            return Vec::new();
        }
        let _lock = PDFIUM_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let Some(page) = inner.page(page_index) else {
            return Vec::new();
        };
        let text_page = page.text_page();
        if text_page.is_null() {
            return Vec::new();
        }
        let needle = to_utf16_nul(query);
        let flags = if match_case { FPDF_MATCHCASE } else { 0 };
        // SAFETY: valid NUL-terminated UTF-16LE buffer under `PDFIUM_LOCK`.
        let search = unsafe { FPDFText_FindStart(text_page, needle.as_ptr(), flags, 0) };
        if search.is_null() {
            return Vec::new();
        }
        let mut matches = Vec::new();
        // SAFETY: valid search handle until `FPDFText_FindClose`.
        unsafe {
            while FPDFText_FindNext(search) != 0 {
                let first = FPDFText_GetSchResultIndex(search).max(0) as usize;
                let count = FPDFText_GetSchCount(search).max(0) as usize;
                let rect_count = FPDFText_CountRects(text_page, first as i32, count as i32).max(0);
                let mut rects = Vec::with_capacity(rect_count as usize);
                for i in 0..rect_count {
                    let (mut left, mut top, mut right, mut bottom) = (0.0, 0.0, 0.0, 0.0);
                    if FPDFText_GetRect(text_page, i, &mut left, &mut top, &mut right, &mut bottom) != 0 {
                        rects.push(page.to_shown_rect(left, top, right, bottom));
                    }
                }
                matches.push(Match { first, count, rects });
            }
            FPDFText_FindClose(search);
        }
        matches
    }

    pub fn links(&self, page_index: i32) -> Vec<Link> {
        let _lock = PDFIUM_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let document = inner.document;
        let Some(page) = inner.page(page_index) else {
            return Vec::new();
        };
        let mut links = Vec::new();
        let mut position = 0;
        let mut link: FPDF_LINK = std::ptr::null_mut();
        // SAFETY: valid document and page handles under `PDFIUM_LOCK`.
        unsafe {
            while FPDFLink_Enumerate(page.page, &mut position, &mut link) != 0 {
                let mut raw_area = FS_RECTF::default();
                if FPDFLink_GetAnnotRect(link, &mut raw_area) == 0 {
                    continue;
                }
                let area = page.to_shown_rect(
                    f64::from(raw_area.left),
                    f64::from(raw_area.top),
                    f64::from(raw_area.right),
                    f64::from(raw_area.bottom),
                );
                let mut destination = Destination::default();
                let mut uri = String::new();
                let dest = FPDFLink_GetDest(document, link);
                if !dest.is_null() {
                    destination = destination_of(document, dest);
                } else {
                    let action = FPDFLink_GetAction(link);
                    if !action.is_null() {
                        follow(document, action, &mut destination, &mut uri);
                    }
                }
                if destination.page >= 0 || !uri.is_empty() {
                    links.push(Link { area, destination, uri });
                }
            }
        }
        links
    }

    pub fn outline(&self) -> Vec<OutlineItem> {
        let _lock = PDFIUM_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let mut items = 0usize;
        outline_below(inner.document, std::ptr::null_mut(), 0, &mut items)
    }

    pub fn position(&self, destination: &Destination) -> PointF {
        let _lock = PDFIUM_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let Some(page) = inner.page(destination.page) else {
            return PointF::default();
        };
        let x = if destination.has_x { destination.x } else { page.left };
        let y = if destination.has_y { destination.y } else { page.top };
        let point = page.to_shown(x, y);
        PointF::new(point.x.max(0.0), point.y.max(0.0))
    }
}

unsafe fn destination_of(document: FPDF_DOCUMENT, dest: FPDF_DEST) -> Destination {
    // SAFETY: valid document and dest handles under `PDFIUM_LOCK`.
    unsafe {
        let mut result = Destination { page: FPDFDest_GetDestPageIndex(document, dest), ..Destination::default() };
        let (mut has_x, mut has_y, mut has_zoom) = (0, 0, 0);
        let (mut x, mut y, mut zoom) = (0.0f32, 0.0f32, 0.0f32);
        if result.page >= 0
            && FPDFDest_GetLocationInPage(dest, &mut has_x, &mut has_y, &mut has_zoom, &mut x, &mut y, &mut zoom) != 0
        {
            result.has_x = has_x != 0;
            result.has_y = has_y != 0;
            result.x = f64::from(x);
            result.y = f64::from(y);
        }
        result
    }
}

unsafe fn follow(document: FPDF_DOCUMENT, action: FPDF_ACTION, destination: &mut Destination, uri: &mut String) {
    // SAFETY: valid document and action handles under `PDFIUM_LOCK`.
    unsafe {
        match FPDFAction_GetType(action) {
            PDFACTION_GOTO => {
                let dest = FPDFAction_GetDest(document, action);
                if !dest.is_null() {
                    *destination = destination_of(document, dest);
                }
            }
            PDFACTION_URI => {
                let length = FPDFAction_GetURIPath(document, action, std::ptr::null_mut(), 0);
                if length > 0 {
                    let mut buf = vec![0u8; length as usize];
                    FPDFAction_GetURIPath(document, action, buf.as_mut_ptr().cast(), length);
                    if let Ok(cstr) = CStr::from_bytes_until_nul(&buf) {
                        *uri = cstr.to_string_lossy().into_owned();
                    }
                }
            }
            _ => {}
        }
    }
}

fn outline_below(
    document: FPDF_DOCUMENT,
    parent: FPDF_BOOKMARK,
    depth: i32,
    items: &mut usize,
) -> Vec<OutlineItem> {
    if depth > OUTLINE_DEPTH {
        return Vec::new();
    }
    let mut result = Vec::new();
    // SAFETY: valid document handle under `PDFIUM_LOCK`.
    let mut bookmark = unsafe { FPDFBookmark_GetFirstChild(document, parent) };
    while !bookmark.is_null() && *items < OUTLINE_ITEMS {
        *items += 1;
        // SAFETY: valid bookmark handle under `PDFIUM_LOCK`.
        let title = unsafe {
            let bytes = FPDFBookmark_GetTitle(bookmark, std::ptr::null_mut(), 0);
            let mut buf = vec![0u16; (bytes as usize) / 2 + 1];
            FPDFBookmark_GetTitle(bookmark, buf.as_mut_ptr().cast(), bytes);
            from_utf16_nul(&buf)
        };
        let mut destination = Destination::default();
        let mut uri = String::new();
        // SAFETY: valid bookmark and document handles under `PDFIUM_LOCK`.
        unsafe {
            let dest = FPDFBookmark_GetDest(document, bookmark);
            if !dest.is_null() {
                destination = destination_of(document, dest);
            } else {
                let action = FPDFBookmark_GetAction(bookmark);
                if !action.is_null() {
                    follow(document, action, &mut destination, &mut uri);
                }
            }
        }
        let children = outline_below(document, bookmark, depth + 1, items);
        result.push(OutlineItem { title, destination, children });
        // SAFETY: valid bookmark handle under `PDFIUM_LOCK`.
        bookmark = unsafe { FPDFBookmark_GetNextSibling(document, bookmark) };
    }
    result
}
