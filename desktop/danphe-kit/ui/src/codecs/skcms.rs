// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Skia's colour management library, which Skia's prebuilt archive links
//! into every program as libskcms.a: what the decoders need of it to turn
//! a picture's colours into sRGB.

#![allow(non_camel_case_types, non_snake_case, dead_code)]

use std::ffi::c_void;

#[repr(C)]
#[derive(Copy, Clone, Debug, Default, PartialEq)]
pub struct skcms_TransferFunction {
    pub g: f32,
    pub a: f32,
    pub b: f32,
    pub c: f32,
    pub d: f32,
    pub e: f32,
    pub f: f32,
}

#[repr(C)]
#[derive(Copy, Clone, Debug, Default, PartialEq)]
pub struct skcms_Matrix3x3 {
    pub vals: [[f32; 3]; 3],
}

#[repr(C)]
#[derive(Copy, Clone, Debug, Default)]
pub struct skcms_Matrix3x4 {
    pub vals: [[f32; 4]; 3],
}

/// A curve: parametric when `table_entries` is 0. The table variant's two
/// pointers overlay `parametric`; the alignment is theirs.
#[repr(C, align(8))]
#[derive(Copy, Clone, Debug, Default)]
pub struct skcms_Curve {
    pub table_entries: u32,
    pub parametric: skcms_TransferFunction,
}

#[repr(C)]
#[derive(Copy, Clone)]
pub struct skcms_A2B {
    pub input_curves: [skcms_Curve; 4],
    pub grid_8: *const u8,
    pub grid_16: *const u8,
    pub input_channels: u32,
    pub grid_points: [u8; 4],
    pub matrix_curves: [skcms_Curve; 3],
    pub matrix: skcms_Matrix3x4,
    pub matrix_channels: u32,
    pub output_channels: u32,
    pub output_curves: [skcms_Curve; 3],
}

#[repr(C)]
#[derive(Copy, Clone)]
pub struct skcms_B2A {
    pub input_curves: [skcms_Curve; 3],
    pub input_channels: u32,
    pub matrix_channels: u32,
    pub matrix_curves: [skcms_Curve; 3],
    pub matrix: skcms_Matrix3x4,
    pub output_curves: [skcms_Curve; 4],
    pub grid_8: *const u8,
    pub grid_16: *const u8,
    pub grid_points: [u8; 4],
    pub output_channels: u32,
}

#[repr(C)]
#[derive(Copy, Clone, Debug, Default)]
pub struct skcms_CICP {
    pub color_primaries: u8,
    pub transfer_characteristics: u8,
    pub matrix_coefficients: u8,
    pub video_full_range_flag: u8,
}

#[repr(C)]
#[derive(Copy, Clone)]
pub struct skcms_ICCProfile {
    pub buffer: *const u8,
    pub size: u32,
    pub data_color_space: u32,
    pub pcs: u32,
    pub tag_count: u32,
    pub trc: [skcms_Curve; 3],
    pub toXYZD50: skcms_Matrix3x3,
    pub A2B: skcms_A2B,
    pub B2A: skcms_B2A,
    pub CICP: skcms_CICP,
    pub has_trc: bool,
    pub has_toXYZD50: bool,
    pub has_A2B: bool,
    pub has_B2A: bool,
    pub has_CICP: bool,
}

pub const SIGNATURE_RGB: u32 = 0x52474220;
pub const SIGNATURE_XYZ: u32 = 0x58595A20;
pub const SIGNATURE_GRAY: u32 = 0x47524159;
pub const SIGNATURE_CMYK: u32 = 0x434D594B;

pub type skcms_PixelFormat = u32;
pub const PIXEL_FORMAT_RGBA_8888: skcms_PixelFormat = 12;
pub const PIXEL_FORMAT_BGRA_8888: skcms_PixelFormat = 13;

pub type skcms_AlphaFormat = u32;
pub const ALPHA_FORMAT_OPAQUE: skcms_AlphaFormat = 0;
pub const ALPHA_FORMAT_UNPREMUL: skcms_AlphaFormat = 1;
pub const ALPHA_FORMAT_PREMUL_AS_ENCODED: skcms_AlphaFormat = 2;

// Linked from libskcms.a in Skia's prebuilt archive, as the bindings link it.
unsafe extern "C" {
    pub fn skcms_ParseWithA2BPriority(
        buffer: *const c_void,
        length: usize,
        priority: *const i32,
        priorities: i32,
        profile: *mut skcms_ICCProfile,
    ) -> bool;
    pub fn skcms_ApproximatelyEqualProfiles(a: *const skcms_ICCProfile, b: *const skcms_ICCProfile) -> bool;
    pub fn skcms_sRGB_profile() -> *const skcms_ICCProfile;
    pub fn skcms_sRGB_TransferFunction() -> *const skcms_TransferFunction;
    pub fn skcms_PrimariesToXYZD50(
        rx: f32,
        ry: f32,
        gx: f32,
        gy: f32,
        bx: f32,
        by: f32,
        wx: f32,
        wy: f32,
        to_xyzd50: *mut skcms_Matrix3x3,
    ) -> bool;
    pub fn skcms_Transform(
        src: *const c_void,
        src_format: skcms_PixelFormat,
        src_alpha: skcms_AlphaFormat,
        src_profile: *const skcms_ICCProfile,
        dst: *mut c_void,
        dst_format: skcms_PixelFormat,
        dst_alpha: skcms_AlphaFormat,
        dst_profile: *const skcms_ICCProfile,
        pixels: usize,
    ) -> bool;
}

impl skcms_ICCProfile {
    /// skcms_Init: an empty RGB profile with an XYZ connection space.
    pub fn new() -> Self {
        // SAFETY: the profile is plain data, for which all zeros is valid
        // (null pointers, false, 0).
        let mut profile: skcms_ICCProfile = unsafe { std::mem::zeroed() };
        profile.data_color_space = SIGNATURE_RGB;
        profile.pcs = SIGNATURE_XYZ;
        profile
    }

    /// skcms_Parse: the A2B0 (perceptual) table before A2B1, never A2B2.
    /// The profile points into `bytes`, which must outlive it.
    pub fn parse(bytes: &[u8]) -> Option<Self> {
        let mut profile = Self::new();
        let priority = [0, 1];
        // SAFETY: the buffer and its length match; the profile is written.
        let parsed = unsafe {
            skcms_ParseWithA2BPriority(bytes.as_ptr().cast(), bytes.len(), priority.as_ptr(), 2, &mut profile)
        };
        parsed.then_some(profile)
    }

    /// skcms_SetTransferFunction.
    pub fn set_transfer_function(&mut self, function: &skcms_TransferFunction) {
        self.has_trc = true;
        for curve in &mut self.trc {
            curve.table_entries = 0;
            curve.parametric = *function;
        }
    }

    /// skcms_SetXYZD50.
    pub fn set_xyzd50(&mut self, matrix: &skcms_Matrix3x3) {
        self.has_toXYZD50 = true;
        self.toXYZD50 = *matrix;
    }

    pub fn srgb() -> &'static skcms_ICCProfile {
        // SAFETY: skcms keeps the profile for the life of the program.
        unsafe { &*skcms_sRGB_profile() }
    }

    pub fn approximately_equal(&self, other: &skcms_ICCProfile) -> bool {
        // SAFETY: both are valid profiles.
        unsafe { skcms_ApproximatelyEqualProfiles(self, other) }
    }
}

impl Default for skcms_ICCProfile {
    fn default() -> Self {
        Self::new()
    }
}

// SAFETY: a profile only reads the bytes it was parsed from, which its
// owner keeps beside it.
unsafe impl Send for skcms_ICCProfile {}
unsafe impl Sync for skcms_ICCProfile {}
