// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! libheif: HEIF and AVIF pictures, decoded to interleaved RGB(A).

#![allow(non_camel_case_types, dead_code)]

use std::ffi::{c_char, c_int, c_void};

use super::library;

#[repr(C)]
#[derive(Copy, Clone, Debug)]
pub struct heif_error {
    pub code: c_int,
    pub subcode: c_int,
    pub message: *const c_char,
}

impl heif_error {
    pub fn ok(&self) -> bool {
        self.code == HEIF_ERROR_OK
    }
}

#[repr(C)]
#[derive(Copy, Clone, Debug, Default)]
pub struct heif_color_profile_nclx {
    pub version: u8,
    pub color_primaries: c_int,
    pub transfer_characteristics: c_int,
    pub matrix_coefficients: c_int,
    pub full_range_flag: u8,
    pub color_primary_red_x: f32,
    pub color_primary_red_y: f32,
    pub color_primary_green_x: f32,
    pub color_primary_green_y: f32,
    pub color_primary_blue_x: f32,
    pub color_primary_blue_y: f32,
    pub color_primary_white_x: f32,
    pub color_primary_white_y: f32,
}

pub const HEIF_ERROR_OK: c_int = 0;
pub const HEIF_FILETYPE_YES_SUPPORTED: c_int = 1;
pub const HEIF_COLORSPACE_RGB: c_int = 1;
pub const HEIF_CHROMA_INTERLEAVED_RGB: c_int = 10;
pub const HEIF_CHROMA_INTERLEAVED_RGBA: c_int = 11;
pub const HEIF_CHANNEL_INTERLEAVED: c_int = 10;
pub const HEIF_COLOR_PRIMARIES_ITU_R_BT_709_5: c_int = 1;
pub const HEIF_COLOR_PRIMARIES_UNSPECIFIED: c_int = 2;

const fn fourcc(code: &[u8; 4]) -> u32 {
    (code[0] as u32) << 24 | (code[1] as u32) << 16 | (code[2] as u32) << 8 | code[3] as u32
}

pub const HEIF_COLOR_PROFILE_TYPE_NCLX: u32 = fourcc(b"nclx");
pub const HEIF_COLOR_PROFILE_TYPE_RICC: u32 = fourcc(b"rICC");
pub const HEIF_COLOR_PROFILE_TYPE_PROF: u32 = fourcc(b"prof");

library! {
    pub(crate) struct Heif("libheif.so.1") {
        fn heif_check_filetype(*const u8, c_int) -> c_int;
        fn heif_context_alloc() -> *mut c_void;
        fn heif_context_free(*mut c_void);
        fn heif_context_read_from_memory_without_copy(*mut c_void, *const c_void, usize, *const c_void) -> heif_error;
        fn heif_context_read_from_file(*mut c_void, *const c_char, *const c_void) -> heif_error;
        fn heif_context_get_primary_image_handle(*mut c_void, *mut *mut c_void) -> heif_error;
        fn heif_image_handle_release(*const c_void);
        fn heif_image_handle_get_width(*const c_void) -> c_int;
        fn heif_image_handle_get_height(*const c_void) -> c_int;
        fn heif_image_handle_has_alpha_channel(*const c_void) -> c_int;
        fn heif_image_handle_get_color_profile_type(*const c_void) -> u32;
        fn heif_image_handle_get_raw_color_profile_size(*const c_void) -> usize;
        fn heif_image_handle_get_raw_color_profile(*const c_void, *mut c_void) -> heif_error;
        fn heif_image_handle_get_nclx_color_profile(*const c_void, *mut *mut heif_color_profile_nclx) -> heif_error;
        fn heif_nclx_color_profile_free(*mut heif_color_profile_nclx);
        fn heif_decode_image(*const c_void, *mut *mut c_void, c_int, c_int, *const c_void) -> heif_error;
        fn heif_image_release(*const c_void);
        fn heif_image_get_width(*const c_void, c_int) -> c_int;
        fn heif_image_get_height(*const c_void, c_int) -> c_int;
        fn heif_image_get_plane(*mut c_void, c_int, *mut c_int) -> *mut u8;
    }
}

/// A context, its primary image's handle and a decoded image, each freed
/// when dropped.
pub(crate) struct Context<'a> {
    pub library: &'a Heif,
    pub context: *mut c_void,
}

impl Drop for Context<'_> {
    fn drop(&mut self) {
        // SAFETY: allocated by libheif, freed once.
        unsafe { (self.library.heif_context_free)(self.context) }
    }
}

pub(crate) struct ImageHandle<'a> {
    pub library: &'a Heif,
    pub handle: *mut c_void,
}

impl Drop for ImageHandle<'_> {
    fn drop(&mut self) {
        // SAFETY: as above.
        unsafe { (self.library.heif_image_handle_release)(self.handle) }
    }
}

pub(crate) struct Image<'a> {
    pub library: &'a Heif,
    pub image: *mut c_void,
}

impl Drop for Image<'_> {
    fn drop(&mut self) {
        // SAFETY: as above.
        unsafe { (self.library.heif_image_release)(self.image) }
    }
}

impl<'a> Context<'a> {
    pub fn new(library: &'a Heif) -> Option<Context<'a>> {
        // SAFETY: plain allocation.
        let context = unsafe { (library.heif_context_alloc)() };
        (!context.is_null()).then_some(Context { library, context })
    }

    pub fn primary_image(&self) -> Option<ImageHandle<'a>> {
        let mut handle = std::ptr::null_mut();
        // SAFETY: the context is valid; the handle is written.
        let error = unsafe { (self.library.heif_context_get_primary_image_handle)(self.context, &mut handle) };
        let handle = (!handle.is_null()).then_some(ImageHandle { library: self.library, handle });
        if error.ok() { handle } else { None }
    }
}
