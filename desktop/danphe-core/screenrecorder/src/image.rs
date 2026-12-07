// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Captured frames on their way to the encoder: pixels in memory the CPU
//! reads, or a DMA-BUF the GPU reads.

use std::os::fd::RawFd;
use std::sync::Arc;

use crate::geometry::{Rect, Size};

/// Premultiplied ARGB32 pixels, one u32 each in native byte order. A view
/// of memory someone else owns, or pixels of its own that copies share.
#[derive(Clone)]
pub struct Image {
    bits: *const u8,
    pub width: i32,
    pub height: i32,
    pub stride: i32,
    storage: Option<Arc<Vec<u8>>>,
}

// SAFETY: a view is handed to the encoder's thread while its capture buffer
// stays held for it, and nothing writes the pixels meanwhile; owned pixels
// are never written once shared.
unsafe impl Send for Image {}

impl Default for Image {
    fn default() -> Self {
        Image { bits: std::ptr::null(), width: 0, height: 0, stride: 0, storage: None }
    }
}

impl Image {
    /// A view of `height` rows of `stride` bytes at `bits`.
    ///
    /// # Safety
    ///
    /// The memory must stay readable, and unchanged while it is read, as
    /// long as the image or a clone of it is used.
    pub unsafe fn view(bits: *const u8, width: i32, height: i32, stride: i32) -> Image {
        Image { bits, width, height, stride, storage: None }
    }

    /// Zeroed pixels of its own.
    pub fn allocate(width: i32, height: i32) -> Image {
        let width = width.max(0);
        let height = height.max(0);
        let stride = width * 4;
        let storage = Arc::new(vec![0u8; stride as usize * height as usize]);
        Image { bits: storage.as_ptr(), width, height, stride, storage: Some(storage) }
    }

    pub fn is_null(&self) -> bool {
        self.bits.is_null()
    }

    pub fn size(&self) -> Size {
        Size::new(self.width, self.height)
    }

    pub fn rect(&self) -> Rect {
        Rect::new(0, 0, self.width, self.height)
    }

    pub fn bits(&self) -> *const u8 {
        self.bits
    }

    /// The pixels, row after row, `stride` bytes each.
    pub fn bytes(&self) -> &[u8] {
        if self.bits.is_null() {
            return &[];
        }
        // SAFETY: a view's memory is valid as view() demands; owned pixels
        // are the storage itself.
        unsafe { std::slice::from_raw_parts(self.bits, self.stride as usize * self.height as usize) }
    }

    /// The pixels to write, for an image that owns them and has not been
    /// cloned since.
    pub fn bytes_mut(&mut self) -> Option<&mut [u8]> {
        let storage = Arc::get_mut(self.storage.as_mut()?)?;
        Some(storage.as_mut_slice())
    }
}

/// One single-plane DMA-BUF; the capture session keeps the descriptor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DmaBuf {
    pub fd: RawFd,
    pub format: u32,
    pub modifier: u64,
    pub offset: u32,
    pub stride: u32,
    pub size: Size,
}

impl Default for DmaBuf {
    fn default() -> Self {
        DmaBuf { fd: -1, format: 0, modifier: 0, offset: 0, stride: 0, size: Size::default() }
    }
}

impl DmaBuf {
    pub fn is_valid(&self) -> bool {
        self.fd >= 0
    }
}

// The rotation by 90 degrees times the low two bits, turning +x towards +y,
// then the mirror of bit 4 across the vertical axis.
fn mapped(mut point: (i64, i64), transform: u32) -> (i64, i64) {
    for _ in 0..(transform & 3) {
        point = (-point.1, point.0);
    }
    if transform & 4 != 0 {
        point.0 = -point.0;
    }
    point
}

/// `image`, which is in wl_output `transform`, the way it is shown.
pub fn upright(image: &Image, transform: u32) -> Image {
    if transform == 0 || image.is_null() {
        return image.clone();
    }

    // Coordinates are doubled so pixel centres stay whole.
    let (width, height) = (image.width as i64, image.height as i64);
    let corners = [
        mapped((0, 0), transform),
        mapped((2 * width, 0), transform),
        mapped((0, 2 * height), transform),
        mapped((2 * width, 2 * height), transform),
    ];
    let left = corners.iter().map(|corner| corner.0).min().unwrap();
    let top = corners.iter().map(|corner| corner.1).min().unwrap();

    let turned = transform & 1 != 0;
    let mut result = Image::allocate(
        if turned { image.height } else { image.width },
        if turned { image.width } else { image.height },
    );
    let target_stride = result.stride as i64;
    let source = image.bytes();
    let target = result.bytes_mut().expect("pixels of its own");
    for y in 0..height {
        let row = (y * image.stride as i64) as usize;
        for x in 0..width {
            let centre = mapped((2 * x + 1, 2 * y + 1), transform);
            let tx = (centre.0 - left - 1) / 2;
            let ty = (centre.1 - top - 1) / 2;
            let at = (ty * target_stride + tx * 4) as usize;
            let from = row + x as usize * 4;
            target[at..at + 4].copy_from_slice(&source[from..from + 4]);
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    // A 3x2 image whose pixels are numbered 0 to 5, row by row.
    fn numbered() -> Image {
        let mut image = Image::allocate(3, 2);
        let bytes = image.bytes_mut().unwrap();
        for (index, pixel) in bytes.chunks_mut(4).enumerate() {
            pixel.copy_from_slice(&(index as u32).to_ne_bytes());
        }
        image
    }

    fn pixels(image: &Image) -> Vec<Vec<u32>> {
        let bytes = image.bytes();
        (0..image.height as usize)
            .map(|y| {
                (0..image.width as usize)
                    .map(|x| {
                        let at = y * image.stride as usize + x * 4;
                        u32::from_ne_bytes(bytes[at..at + 4].try_into().unwrap())
                    })
                    .collect()
            })
            .collect()
    }

    #[test]
    fn the_normal_transform_keeps_the_image() {
        let image = numbered();
        let same = upright(&image, 0);
        assert_eq!(same.bits(), image.bits());
    }

    #[test]
    fn every_transform_turns_the_pixels_as_shown() {
        let image = numbered();
        // Each wl_output transform, worked out by hand: a quarter turn per
        // step of the low bits, then a mirror for the flipped ones.
        let cases: [(u32, Vec<Vec<u32>>); 7] = [
            (1, vec![vec![3, 0], vec![4, 1], vec![5, 2]]),
            (2, vec![vec![5, 4, 3], vec![2, 1, 0]]),
            (3, vec![vec![2, 5], vec![1, 4], vec![0, 3]]),
            (4, vec![vec![2, 1, 0], vec![5, 4, 3]]),
            (5, vec![vec![0, 3], vec![1, 4], vec![2, 5]]),
            (6, vec![vec![3, 4, 5], vec![0, 1, 2]]),
            (7, vec![vec![5, 2], vec![4, 1], vec![3, 0]]),
        ];
        for (transform, expected) in cases {
            let turned = upright(&image, transform);
            assert_eq!(pixels(&turned), expected, "transform {transform}");
        }
    }

    #[test]
    fn a_null_image_stays_null() {
        assert!(upright(&Image::default(), 1).is_null());
    }
}
