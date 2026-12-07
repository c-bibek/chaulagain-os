// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! VA-API (libva 2.22): importing DMA-BUFs as surfaces and converting them
//! with the video processing pipeline. The structures built here are whole,
//! as libva reads them; their layouts are checked against the headers (see
//! ffi.rs).

#![allow(non_camel_case_types, non_snake_case, non_upper_case_globals)]

use libc::{c_int, c_uint, c_void};

pub type VADisplay = *mut c_void;
pub type VAStatus = c_int;
pub type VAGenericID = c_uint;
pub type VASurfaceID = VAGenericID;
pub type VAConfigID = VAGenericID;
pub type VAContextID = VAGenericID;
pub type VABufferID = VAGenericID;

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct VADRMPRIMESurfaceObject {
    pub fd: c_int,
    pub size: u32,
    pub drm_format_modifier: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct VADRMPRIMESurfaceLayer {
    pub drm_format: u32,
    pub num_planes: u32,
    pub object_index: [u32; 4],
    pub offset: [u32; 4],
    pub pitch: [u32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct VADRMPRIMESurfaceDescriptor {
    pub fourcc: u32,
    pub width: u32,
    pub height: u32,
    pub num_objects: u32,
    pub objects: [VADRMPRIMESurfaceObject; 4],
    pub num_layers: u32,
    pub layers: [VADRMPRIMESurfaceLayer; 4],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub union VAGenericValueUnion {
    pub i: i32,
    pub f: f32,
    pub p: *mut c_void,
    pub function: Option<unsafe extern "C" fn()>,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VAGenericValue {
    pub kind: c_int,
    pub value: VAGenericValueUnion,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VASurfaceAttrib {
    pub kind: c_int,
    pub flags: u32,
    pub value: VAGenericValue,
}

impl VASurfaceAttrib {
    /// Every field zero, for libva to fill.
    pub fn zeroed() -> Self {
        // SAFETY: integers and a union of integers and pointers, for all of
        // which zero bytes are a valid value.
        unsafe { std::mem::zeroed() }
    }
}

/// An import of the older DRM PRIME kind: one descriptor per buffer.
#[repr(C)]
pub struct VASurfaceAttribExternalBuffers {
    pub pixel_format: u32,
    pub width: u32,
    pub height: u32,
    pub data_size: u32,
    pub num_planes: u32,
    pub pitches: [u32; 4],
    pub offsets: [u32; 4],
    pub buffers: *mut usize,
    pub num_buffers: u32,
    pub flags: u32,
    pub private_data: *mut c_void,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct VAImageFormat {
    pub fourcc: u32,
    pub byte_order: u32,
    pub bits_per_pixel: u32,
    pub depth: u32,
    pub red_mask: u32,
    pub green_mask: u32,
    pub blue_mask: u32,
    pub alpha_mask: u32,
    pub va_reserved: [u32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct VAImage {
    pub image_id: VAGenericID,
    pub format: VAImageFormat,
    pub buf: VABufferID,
    pub width: u16,
    pub height: u16,
    pub data_size: u32,
    pub num_planes: u32,
    pub pitches: [u32; 3],
    pub offsets: [u32; 3],
    pub num_palette_entries: i32,
    pub entry_bytes: i32,
    pub component_order: [i8; 4],
    pub va_reserved: [u32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct VARectangle {
    pub x: i16,
    pub y: i16,
    pub width: u16,
    pub height: u16,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct VAProcColorProperties {
    pub chroma_sample_location: u8,
    pub color_range: u8,
    pub colour_primaries: u8,
    pub transfer_characteristics: u8,
    pub matrix_coefficients: u8,
    pub reserved: [u8; 3],
}

#[repr(C)]
pub struct VAProcPipelineParameterBuffer {
    pub surface: VASurfaceID,
    pub surface_region: *const VARectangle,
    pub surface_color_standard: c_int,
    pub output_region: *const VARectangle,
    pub output_background_color: u32,
    pub output_color_standard: c_int,
    pub pipeline_flags: u32,
    pub filter_flags: u32,
    pub filters: *mut VABufferID,
    pub num_filters: u32,
    pub forward_references: *mut VASurfaceID,
    pub num_forward_references: u32,
    pub backward_references: *mut VASurfaceID,
    pub num_backward_references: u32,
    pub rotation_state: u32,
    pub blend_state: *const c_void,
    pub mirror_state: u32,
    pub additional_outputs: *mut VASurfaceID,
    pub num_additional_outputs: u32,
    pub input_surface_flag: u32,
    pub output_surface_flag: u32,
    pub input_color_properties: VAProcColorProperties,
    pub output_color_properties: VAProcColorProperties,
    pub processing_mode: c_int,
    pub output_hdr_metadata: *mut c_void,
    pub va_reserved: [u32; 16],
}

impl VAProcPipelineParameterBuffer {
    /// Every field zero, as `= {}` makes it in C.
    pub fn zeroed() -> Self {
        // SAFETY: integers, plain structures of integers and raw pointers,
        // for all of which zero bytes are a valid value (null for pointers).
        unsafe { std::mem::zeroed() }
    }
}

const fn fourcc(code: &[u8; 4]) -> u32 {
    code[0] as u32 | (code[1] as u32) << 8 | (code[2] as u32) << 16 | (code[3] as u32) << 24
}

pub const VA_FOURCC_BGRA: u32 = fourcc(b"BGRA");
pub const VA_FOURCC_BGRX: u32 = fourcc(b"BGRX");
pub const VA_FOURCC_NV12: u32 = fourcc(b"NV12");
pub const VA_LSB_FIRST: u32 = 1;
pub const VASurfaceAttribPixelFormat: c_int = 1;
pub const VASurfaceAttribMemoryType: c_int = 6;
pub const VASurfaceAttribExternalBufferDescriptor: c_int = 7;
pub const VA_SURFACE_ATTRIB_SETTABLE: u32 = 2;
pub const VAGenericValueTypeInteger: c_int = 1;
pub const VAGenericValueTypePointer: c_int = 3;
pub const VA_SURFACE_ATTRIB_MEM_TYPE_DRM_PRIME: i32 = 0x2000_0000;
pub const VA_SURFACE_ATTRIB_MEM_TYPE_DRM_PRIME_2: i32 = 0x4000_0000;
pub const VA_RT_FORMAT_RGB32: c_uint = 0x0002_0000;
pub const VAProfileNone: c_int = -1;
pub const VAEntrypointVideoProc: c_int = 10;
pub const VA_PROGRESSIVE: c_int = 1;
pub const VAProcPipelineParameterBufferType: c_int = 41;
pub const VAProcColorStandardBT709: c_int = 2;
pub const VA_SOURCE_RANGE_REDUCED: u8 = 1;
pub const VA_SOURCE_RANGE_FULL: u8 = 2;
pub const VA_FILTER_SCALING_HQ: u32 = 0x0000_0200;
pub const VA_INVALID_ID: VAGenericID = 0xffff_ffff;
pub const VA_INVALID_SURFACE: VASurfaceID = VA_INVALID_ID;
pub const VA_STATUS_SUCCESS: VAStatus = 0;
pub const VASurfaceReady: c_int = 4;

#[link(name = "va")]
unsafe extern "C" {
    pub fn vaCreateConfig(
        display: VADisplay,
        profile: c_int,
        entrypoint: c_int,
        attributes: *mut c_void,
        attribute_count: c_int,
        config: *mut VAConfigID,
    ) -> VAStatus;
    pub fn vaDestroyConfig(display: VADisplay, config: VAConfigID) -> VAStatus;
    pub fn vaCreateContext(
        display: VADisplay,
        config: VAConfigID,
        width: c_int,
        height: c_int,
        flag: c_int,
        render_targets: *mut VASurfaceID,
        render_target_count: c_int,
        context: *mut VAContextID,
    ) -> VAStatus;
    pub fn vaDestroyContext(display: VADisplay, context: VAContextID) -> VAStatus;
    pub fn vaCreateSurfaces(
        display: VADisplay,
        format: c_uint,
        width: c_uint,
        height: c_uint,
        surfaces: *mut VASurfaceID,
        surface_count: c_uint,
        attributes: *mut VASurfaceAttrib,
        attribute_count: c_uint,
    ) -> VAStatus;
    pub fn vaDestroySurfaces(display: VADisplay, surfaces: *mut VASurfaceID, surface_count: c_int) -> VAStatus;
    pub fn vaCreateBuffer(
        display: VADisplay,
        context: VAContextID,
        kind: c_int,
        size: c_uint,
        element_count: c_uint,
        data: *mut c_void,
        buffer: *mut VABufferID,
    ) -> VAStatus;
    pub fn vaDestroyBuffer(display: VADisplay, buffer: VABufferID) -> VAStatus;
    pub fn vaBeginPicture(display: VADisplay, context: VAContextID, target: VASurfaceID) -> VAStatus;
    pub fn vaRenderPicture(
        display: VADisplay,
        context: VAContextID,
        buffers: *mut VABufferID,
        count: c_int,
    ) -> VAStatus;
    pub fn vaEndPicture(display: VADisplay, context: VAContextID) -> VAStatus;
    pub fn vaSyncSurface(display: VADisplay, target: VASurfaceID) -> VAStatus;
    pub fn vaQuerySurfaceStatus(display: VADisplay, target: VASurfaceID, status: *mut c_int) -> VAStatus;
    pub fn vaQuerySurfaceAttributes(
        display: VADisplay,
        config: VAConfigID,
        attributes: *mut VASurfaceAttrib,
        attribute_count: *mut c_uint,
    ) -> VAStatus;
    pub fn vaDeriveImage(display: VADisplay, surface: VASurfaceID, image: *mut VAImage) -> VAStatus;
    pub fn vaCreateImage(
        display: VADisplay,
        format: *mut VAImageFormat,
        width: c_int,
        height: c_int,
        image: *mut VAImage,
    ) -> VAStatus;
    pub fn vaGetImage(
        display: VADisplay,
        surface: VASurfaceID,
        x: c_int,
        y: c_int,
        width: c_uint,
        height: c_uint,
        image: VAGenericID,
    ) -> VAStatus;
    pub fn vaMapBuffer(display: VADisplay, buffer: VABufferID, data: *mut *mut c_void) -> VAStatus;
    pub fn vaUnmapBuffer(display: VADisplay, buffer: VABufferID) -> VAStatus;
    pub fn vaDestroyImage(display: VADisplay, image: VAGenericID) -> VAStatus;
}
