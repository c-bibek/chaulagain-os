// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! A DMA-BUF of known colours on a render node, allocated as the capture
//! session allocates its buffers: the encoder converts it on the GPU and
//! reads the result back before it trusts the GPU with frames.

use std::ffi::CString;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::ptr;

use crate::capture::allocate_bo;
use crate::ffi::gbm::*;
use crate::geometry::Size;
use crate::image::DmaBuf;

/// White, red and black, as ARGB: the levels, and the matrix, of a conversion.
pub const COLOURS: [u32; 3] = [0xffff_ffff, 0xffff_0000, 0xff00_0000];

/// Every pixel of a single-plane DMA-BUF `argb`, written through a mapping
/// of the whole buffer: one colour reads the same in any tiling.
pub fn fill(dmabuf: &DmaBuf, argb: u32) -> bool {
    // SAFETY: maps the buffer for as long as it is written, within its
    // length; the sync ioctl takes a u64 of flags.
    unsafe {
        let end = libc::lseek(dmabuf.fd, 0, libc::SEEK_END);
        let rows = dmabuf.offset as i64 + dmabuf.stride as i64 * dmabuf.size.height as i64;
        let length = if end > 0 { end } else { rows } as usize;
        let first = dmabuf.offset as usize / 4;
        if first >= length / 4 {
            return false;
        }
        let map =
            libc::mmap(ptr::null_mut(), length, libc::PROT_READ | libc::PROT_WRITE, libc::MAP_SHARED, dmabuf.fd, 0);
        if map == libc::MAP_FAILED {
            return false;
        }
        let mut flags = DMA_BUF_SYNC_START | DMA_BUF_SYNC_WRITE;
        libc::ioctl(dmabuf.fd, DMA_BUF_IOCTL_SYNC, &mut flags);
        // DRM's formats are little-endian.
        std::slice::from_raw_parts_mut(map.cast::<u32>(), length / 4)[first..].fill(argb.to_le());
        flags = DMA_BUF_SYNC_END | DMA_BUF_SYNC_WRITE;
        libc::ioctl(dmabuf.fd, DMA_BUF_IOCTL_SYNC, &mut flags);
        libc::munmap(map, length);
    }
    true
}

pub struct TestPattern {
    _node: OwnedFd,
    gbm: *mut gbm_device,
    bo: *mut gbm_bo,
    pub dmabuf: DmaBuf,
}

impl TestPattern {
    /// A buffer of `size` in DRM `format` and `modifier` on `node`; None
    /// when the node cannot allocate one of a single plane.
    pub fn new(node: &str, size: Size, format: u32, modifier: u64) -> Option<TestPattern> {
        let path = CString::new(node).ok()?;
        // SAFETY: plain system calls; what they make is freed on drop.
        unsafe {
            let fd = libc::open(path.as_ptr(), libc::O_RDWR | libc::O_CLOEXEC);
            if fd < 0 {
                return None;
            }
            let node = OwnedFd::from_raw_fd(fd);
            let gbm = gbm_create_device(node.as_raw_fd());
            if gbm.is_null() {
                return None;
            }
            let mut pattern = TestPattern {
                _node: node,
                gbm,
                bo: ptr::null_mut(),
                dmabuf: DmaBuf { size, format, ..DmaBuf::default() },
            };
            pattern.bo = allocate_bo(gbm, size, format, modifier);
            if pattern.bo.is_null() || gbm_bo_get_plane_count(pattern.bo) != 1 {
                return None;
            }
            pattern.dmabuf.fd = gbm_bo_get_fd(pattern.bo);
            if pattern.dmabuf.fd < 0 {
                return None;
            }
            pattern.dmabuf.modifier = gbm_bo_get_modifier(pattern.bo);
            pattern.dmabuf.offset = gbm_bo_get_offset(pattern.bo, 0);
            pattern.dmabuf.stride = gbm_bo_get_stride_for_plane(pattern.bo, 0);
            Some(pattern)
        }
    }

    pub fn fill(&self, argb: u32) -> bool {
        fill(&self.dmabuf, argb)
    }
}

impl Drop for TestPattern {
    fn drop(&mut self) {
        // SAFETY: what new() made, freed once.
        unsafe {
            if self.dmabuf.fd >= 0 {
                libc::close(self.dmabuf.fd);
            }
            if !self.bo.is_null() {
                gbm_bo_destroy(self.bo);
            }
            gbm_device_destroy(self.gbm);
        }
    }
}
