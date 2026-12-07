// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! GBM, for buffers on the compositor's GPU, and the DRM format codes.

#![allow(non_camel_case_types)]

use libc::{c_int, c_uint};

#[repr(C)]
pub struct gbm_device {
    _private: [u8; 0],
}

#[repr(C)]
pub struct gbm_bo {
    _private: [u8; 0],
}

pub const GBM_BO_USE_RENDERING: u32 = 1 << 2;
pub const GBM_BO_USE_LINEAR: u32 = 1 << 4;

const fn fourcc(code: &[u8; 4]) -> u32 {
    code[0] as u32 | (code[1] as u32) << 8 | (code[2] as u32) << 16 | (code[3] as u32) << 24
}

pub const DRM_FORMAT_XRGB8888: u32 = fourcc(b"XR24");
pub const DRM_FORMAT_ARGB8888: u32 = fourcc(b"AR24");
pub const DRM_FORMAT_MOD_LINEAR: u64 = 0;
pub const DRM_FORMAT_MOD_INVALID: u64 = 0x00ff_ffff_ffff_ffff;

// <linux/dma-buf.h>: the CPU's access to a mapped DMA-BUF, begun and ended.
pub const DMA_BUF_IOCTL_SYNC: libc::Ioctl = libc::_IOW::<u64>(b'b' as u32, 0);
pub const DMA_BUF_SYNC_WRITE: u64 = 2;
pub const DMA_BUF_SYNC_START: u64 = 0;
pub const DMA_BUF_SYNC_END: u64 = 4;

#[link(name = "gbm")]
unsafe extern "C" {
    pub fn gbm_create_device(fd: c_int) -> *mut gbm_device;
    pub fn gbm_device_destroy(device: *mut gbm_device);
    pub fn gbm_bo_create(device: *mut gbm_device, width: u32, height: u32, format: u32, flags: u32) -> *mut gbm_bo;
    pub fn gbm_bo_create_with_modifiers2(
        device: *mut gbm_device,
        width: u32,
        height: u32,
        format: u32,
        modifiers: *const u64,
        count: c_uint,
        flags: u32,
    ) -> *mut gbm_bo;
    pub fn gbm_bo_get_plane_count(bo: *mut gbm_bo) -> c_int;
    pub fn gbm_bo_get_fd(bo: *mut gbm_bo) -> c_int;
    pub fn gbm_bo_get_modifier(bo: *mut gbm_bo) -> u64;
    pub fn gbm_bo_get_offset(bo: *mut gbm_bo, plane: c_int) -> u32;
    pub fn gbm_bo_get_stride_for_plane(bo: *mut gbm_bo, plane: c_int) -> u32;
    pub fn gbm_bo_destroy(bo: *mut gbm_bo);
}
