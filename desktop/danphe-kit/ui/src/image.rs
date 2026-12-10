// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Unpremultiplied 8-bit pixels as 0xAARRGGBB words, row by row: what a
//! window's grab gives and what programs read and write pixel by pixel.

use skia_safe::{AlphaType, ColorType, Data, ImageInfo, image::CachingHint, images};

use crate::geometry::Color;
use crate::image_decoder::{ImageRequest, decode_image};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Image {
    width: i32,
    height: i32,
    pixels: Vec<u32>,
}

/// 0xAARRGGBB words are BGRA bytes on little-endian machines.
fn pixel_info(width: i32, height: i32) -> ImageInfo {
    ImageInfo::new((width, height), ColorType::BGRA8888, AlphaType::Unpremul, None)
}

impl Image {
    /// Transparent black.
    pub fn new(width: i32, height: i32) -> Image {
        let (width, height) = (width.max(0), height.max(0));
        Image { width, height, pixels: vec![0; width as usize * height as usize] }
    }

    pub fn is_null(&self) -> bool {
        self.width == 0 || self.height == 0
    }

    pub fn width(&self) -> i32 {
        self.width
    }

    pub fn height(&self) -> i32 {
        self.height
    }

    pub fn pixel(&self, x: i32, y: i32) -> Color {
        Color::from_argb(self.pixels[y as usize * self.width as usize + x as usize])
    }

    pub fn set_pixel(&mut self, x: i32, y: i32, color: Color) {
        self.pixels[y as usize * self.width as usize + x as usize] = color.argb();
    }

    /// The 0xAARRGGBB words.
    pub fn bits(&self) -> &[u32] {
        &self.pixels
    }

    pub fn bits_mut(&mut self) -> &mut [u32] {
        &mut self.pixels
    }

    /// A picture file at its own size, turned as its EXIF orientation says;
    /// null when it cannot be read. On any thread.
    pub fn from_file(path: &str) -> Image {
        let request = ImageRequest { path: path.to_owned(), auto_transform: true, ..ImageRequest::default() };
        let Some(decoded) = decode_image(&request).image else { return Image::default() };
        let mut image = Image::new(decoded.width(), decoded.height());
        let row_bytes = image.width as usize * 4;
        // SAFETY: plain words viewed as their bytes.
        let bytes = unsafe { std::slice::from_raw_parts_mut(image.pixels.as_mut_ptr().cast::<u8>(), image.pixels.len() * 4) };
        let info = pixel_info(image.width, image.height);
        if !decoded.read_pixels(&info, bytes, row_bytes, (0, 0), CachingHint::Allow) {
            return Image::default();
        }
        image
    }

    /// A Skia image of a copy of the pixels, as a painter draws them.
    pub fn to_sk_image(&self) -> Option<skia_safe::Image> {
        if self.is_null() {
            return None;
        }
        // SAFETY: plain words viewed as their bytes, copied at once.
        let bytes = unsafe { std::slice::from_raw_parts(self.pixels.as_ptr().cast::<u8>(), self.pixels.len() * 4) };
        images::raster_from_data(&pixel_info(self.width, self.height), Data::new_copy(bytes), self.width as usize * 4)
    }

    pub fn save_png(&self, path: impl AsRef<std::path::Path>) -> bool {
        !self.is_null() && std::fs::write(path, self.encode_png()).is_ok()
    }

    /// The PNG file's bytes; empty for a null image.
    pub fn encode_png(&self) -> Vec<u8> {
        if self.is_null() {
            return Vec::new();
        }
        // SAFETY: plain words viewed as their bytes, borrowed by the image
        // below only while this runs.
        let bytes = unsafe { std::slice::from_raw_parts(self.pixels.as_ptr().cast::<u8>(), self.pixels.len() * 4) };
        // SAFETY: as above.
        let data = unsafe { Data::new_bytes(bytes) };
        let Some(image) = images::raster_from_data(&pixel_info(self.width, self.height), data, self.width as usize * 4)
        else {
            return Vec::new();
        };
        let Some(pixmap) = image.peek_pixels() else { return Vec::new() };
        let mut out = Vec::new();
        if !skia_safe::png_encoder::encode(&pixmap, &mut out, &Default::default()) {
            return Vec::new();
        }
        out
    }
}
