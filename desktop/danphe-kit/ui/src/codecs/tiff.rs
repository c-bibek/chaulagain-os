// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! libtiff: TIFF files read from memory or by path, as RGBA rasters.

#![allow(non_camel_case_types, dead_code)]

use std::ffi::{c_char, c_int, c_void};

use super::library;

pub type tmsize_t = isize;
pub type toff_t = u64;
pub type thandle_t = *mut c_void;

pub const TIFFTAG_IMAGEWIDTH: u32 = 256;
pub const TIFFTAG_IMAGELENGTH: u32 = 257;
pub const TIFFTAG_SAMPLESPERPIXEL: u32 = 277;
pub const TIFFTAG_EXTRASAMPLES: u32 = 338;
pub const TIFFTAG_ICCPROFILE: u32 = 34675;
pub const EXTRASAMPLE_ASSOCALPHA: u16 = 1;
pub const ORIENTATION_TOPLEFT: c_int = 1;

pub type ReadWriteProc = unsafe extern "C" fn(thandle_t, *mut c_void, tmsize_t) -> tmsize_t;
pub type SeekProc = unsafe extern "C" fn(thandle_t, toff_t, c_int) -> toff_t;
pub type CloseProc = unsafe extern "C" fn(thandle_t) -> c_int;
pub type SizeProc = unsafe extern "C" fn(thandle_t) -> toff_t;

library! {
    pub(crate) struct Tiff("libtiff.so.6") {
        // The handlers take a va_list; only null (none) is passed.
        fn TIFFSetWarningHandler(*mut c_void) -> *mut c_void;
        fn TIFFSetErrorHandler(*mut c_void) -> *mut c_void;
        fn TIFFClientOpen(
            *const c_char,
            *const c_char,
            thandle_t,
            Option<ReadWriteProc>,
            Option<ReadWriteProc>,
            Option<SeekProc>,
            Option<CloseProc>,
            Option<SizeProc>,
            *mut c_void,
            *mut c_void
        ) -> *mut c_void;
        fn TIFFOpen(*const c_char, *const c_char) -> *mut c_void;
        fn TIFFClose(*mut c_void);
        fn TIFFGetField(*mut c_void, u32; ...) -> c_int;
        fn TIFFGetFieldDefaulted(*mut c_void, u32; ...) -> c_int;
        fn TIFFReadRGBAImageOriented(*mut c_void, u32, u32, *mut u32, c_int, c_int) -> c_int;
    }
}

impl Tiff {
    /// No line on stderr for unknown tags and the like.
    pub fn silence(&self) {
        // SAFETY: null handlers are allowed and mean none.
        unsafe {
            (self.TIFFSetWarningHandler)(std::ptr::null_mut());
            (self.TIFFSetErrorHandler)(std::ptr::null_mut());
        }
    }
}

/// A TIFF handle closed when dropped.
pub(crate) struct Handle<'a> {
    pub library: &'a Tiff,
    pub tiff: *mut c_void,
}

impl Drop for Handle<'_> {
    fn drop(&mut self) {
        // SAFETY: opened by libtiff, closed once.
        unsafe { (self.library.TIFFClose)(self.tiff) }
    }
}

impl Handle<'_> {
    /// A 32-bit field; 0 when unset.
    pub fn u32_field(&self, tag: u32) -> u32 {
        let mut value: u32 = 0;
        // SAFETY: the tags asked for are 32-bit fields with one value.
        unsafe { (self.library.TIFFGetField)(self.tiff, tag, &mut value as *mut u32) };
        value
    }
}
