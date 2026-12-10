// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! libjxl's decoder and its thread runner: JPEG XL pictures. Opened only
//! once a JPEG XL file is read: linked, libjxl and its Highway, Brotli and
//! LCMS dependencies would load, and initialise, in every program.

#![allow(non_camel_case_types, dead_code)]

use std::ffi::{c_int, c_void};

use super::library;

pub type JxlDecoderStatus = c_int;
pub const JXL_DEC_SUCCESS: JxlDecoderStatus = 0;
pub const JXL_DEC_ERROR: JxlDecoderStatus = 1;
pub const JXL_DEC_NEED_IMAGE_OUT_BUFFER: JxlDecoderStatus = 5;
pub const JXL_DEC_BASIC_INFO: JxlDecoderStatus = 0x40;
pub const JXL_DEC_COLOR_ENCODING: JxlDecoderStatus = 0x100;
pub const JXL_DEC_FULL_IMAGE: JxlDecoderStatus = 0x1000;

pub const JXL_ORIENT_TRANSPOSE: c_int = 5;
pub const JXL_TYPE_UINT8: c_int = 2;
pub const JXL_NATIVE_ENDIAN: c_int = 0;
pub const JXL_COLOR_PROFILE_TARGET_DATA: c_int = 1;
pub const JXL_COLOR_SPACE_RGB: c_int = 0;
pub const JXL_WHITE_POINT_D65: c_int = 1;
pub const JXL_PRIMARIES_SRGB: c_int = 1;
pub const JXL_TRANSFER_FUNCTION_SRGB: c_int = 13;
pub const JXL_RENDERING_INTENT_PERCEPTUAL: c_int = 0;

#[repr(C)]
#[derive(Copy, Clone, Debug, Default)]
pub struct JxlPreviewHeader {
    pub xsize: u32,
    pub ysize: u32,
}

#[repr(C)]
#[derive(Copy, Clone, Debug, Default)]
pub struct JxlAnimationHeader {
    pub tps_numerator: u32,
    pub tps_denominator: u32,
    pub num_loops: u32,
    pub have_timecodes: c_int,
}

#[repr(C)]
#[derive(Copy, Clone, Debug)]
pub struct JxlBasicInfo {
    pub have_container: c_int,
    pub xsize: u32,
    pub ysize: u32,
    pub bits_per_sample: u32,
    pub exponent_bits_per_sample: u32,
    pub intensity_target: f32,
    pub min_nits: f32,
    pub relative_to_max_display: c_int,
    pub linear_below: f32,
    pub uses_original_profile: c_int,
    pub have_preview: c_int,
    pub have_animation: c_int,
    pub orientation: c_int,
    pub num_color_channels: u32,
    pub num_extra_channels: u32,
    pub alpha_bits: u32,
    pub alpha_exponent_bits: u32,
    pub alpha_premultiplied: c_int,
    pub preview: JxlPreviewHeader,
    pub animation: JxlAnimationHeader,
    pub intrinsic_xsize: u32,
    pub intrinsic_ysize: u32,
    pub padding: [u8; 100],
}

impl Default for JxlBasicInfo {
    fn default() -> Self {
        // SAFETY: plain data; all zeros is valid.
        unsafe { std::mem::zeroed() }
    }
}

#[repr(C)]
#[derive(Copy, Clone, Debug)]
pub struct JxlPixelFormat {
    pub num_channels: u32,
    pub data_type: c_int,
    pub endianness: c_int,
    pub align: usize,
}

#[repr(C)]
#[derive(Copy, Clone, Debug, Default)]
pub struct JxlColorEncoding {
    pub color_space: c_int,
    pub white_point: c_int,
    pub white_point_xy: [f64; 2],
    pub primaries: c_int,
    pub primaries_red_xy: [f64; 2],
    pub primaries_green_xy: [f64; 2],
    pub primaries_blue_xy: [f64; 2],
    pub transfer_function: c_int,
    pub gamma: f64,
    pub rendering_intent: c_int,
}

/// JxlParallelRunner: the runner the threads library exports.
pub type JxlParallelRunner = unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void, *mut c_void, u32, u32) -> c_int;

library! {
    pub(crate) struct Jxl("libjxl.so.0.11") {
        fn JxlDecoderCreate(*const c_void) -> *mut c_void;
        fn JxlDecoderDestroy(*mut c_void);
        fn JxlDecoderSubscribeEvents(*mut c_void, c_int) -> JxlDecoderStatus;
        fn JxlDecoderSetParallelRunner(*mut c_void, Option<JxlParallelRunner>, *mut c_void) -> JxlDecoderStatus;
        fn JxlDecoderSetUnpremultiplyAlpha(*mut c_void, c_int) -> JxlDecoderStatus;
        fn JxlDecoderSetInput(*mut c_void, *const u8, usize) -> JxlDecoderStatus;
        fn JxlDecoderCloseInput(*mut c_void);
        fn JxlDecoderProcessInput(*mut c_void) -> JxlDecoderStatus;
        fn JxlDecoderGetBasicInfo(*const c_void, *mut JxlBasicInfo) -> JxlDecoderStatus;
        fn JxlDecoderImageOutBufferSize(*const c_void, *const JxlPixelFormat, *mut usize) -> JxlDecoderStatus;
        fn JxlDecoderSetImageOutBuffer(*mut c_void, *const JxlPixelFormat, *mut c_void, usize) -> JxlDecoderStatus;
        fn JxlDecoderSetPreferredColorProfile(*mut c_void, *const JxlColorEncoding) -> JxlDecoderStatus;
        fn JxlDecoderGetICCProfileSize(*const c_void, c_int, *mut usize) -> JxlDecoderStatus;
        fn JxlDecoderGetColorAsICCProfile(*const c_void, c_int, *mut u8, usize) -> JxlDecoderStatus;
    }
}

library! {
    pub(crate) struct JxlThreads("libjxl_threads.so.0.11") {
        fn JxlResizableParallelRunner(*mut c_void, *mut c_void, *mut c_void, *mut c_void, u32, u32) -> c_int;
        fn JxlResizableParallelRunnerCreate(*const c_void) -> *mut c_void;
        fn JxlResizableParallelRunnerDestroy(*mut c_void);
        fn JxlResizableParallelRunnerSetThreads(*mut c_void, usize);
        fn JxlResizableParallelRunnerSuggestThreads(u64, u64) -> u32;
    }
}

/// A decoder, destroyed when dropped.
pub(crate) struct Decoder<'a> {
    pub library: &'a Jxl,
    pub decoder: *mut c_void,
}

impl Drop for Decoder<'_> {
    fn drop(&mut self) {
        // SAFETY: created by libjxl, destroyed once.
        unsafe { (self.library.JxlDecoderDestroy)(self.decoder) }
    }
}

impl<'a> Decoder<'a> {
    pub fn new(library: &'a Jxl) -> Option<Decoder<'a>> {
        // SAFETY: the default memory manager.
        let decoder = unsafe { (library.JxlDecoderCreate)(std::ptr::null()) };
        (!decoder.is_null()).then_some(Decoder { library, decoder })
    }
}

/// A thread runner, destroyed when dropped.
pub(crate) struct Runner<'a> {
    pub library: &'a JxlThreads,
    pub runner: *mut c_void,
}

impl Drop for Runner<'_> {
    fn drop(&mut self) {
        // SAFETY: created by libjxl_threads, destroyed once.
        unsafe { (self.library.JxlResizableParallelRunnerDestroy)(self.runner) }
    }
}

impl<'a> Runner<'a> {
    pub fn new(library: &'a JxlThreads) -> Option<Runner<'a>> {
        // SAFETY: the default memory manager.
        let runner = unsafe { (library.JxlResizableParallelRunnerCreate)(std::ptr::null()) };
        (!runner.is_null()).then_some(Runner { library, runner })
    }
}
