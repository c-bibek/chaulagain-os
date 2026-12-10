// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Pixels in memory for work off screen: decoding, scaling, painting and
//! encoding, with raw access for uploads.
//!
//! Copies of a [`Bitmap`] share its pixels until one of them is written to.

use std::fmt;
use std::sync::Arc;

use skia_safe::{
    AlphaType, BlendMode, Canvas, ColorType, CubicResampler, Data, FilterMode, Image, ImageInfo, MipmapMode,
    Paint, Pixmap, Rect as SkRect, SamplingOptions, images,
};

use danphe_base::geometry::{Rect, Size};
use crate::image_decoder::{ImageRequest, decode_image};

/// No bitmap past 256 MiB, as the decoders' limit.
const MAX_BYTES: usize = 256 << 20;

/// How a bitmap's pixels are laid out.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Hash)]
pub enum Format {
    /// 32-bit words 0xAARRGGBB, premultiplied; B, G, R, A bytes in memory.
    #[default]
    Argb32Premultiplied,
    /// R, G, B, A bytes, premultiplied.
    Rgba8888Premultiplied,
    /// One coverage byte per pixel.
    Alpha8,
}

/// How a picture goes into a box.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Hash)]
pub enum Scaling {
    /// The box exactly.
    Stretch,
    /// Inside the box, the aspect kept.
    #[default]
    Fit,
    /// Covering the box, the aspect kept.
    Cover,
}

/// Where the pixels live: in the bitmap's own memory, or in memory it was
/// given to use ([`Bitmap::wrap`]).
enum Storage {
    Owned(Vec<u8>),
    Wrapped(*mut u8, usize),
}

// SAFETY: wrapped memory is the caller's to keep valid and unshared while a
// bitmap uses it (see Bitmap::wrap); owned memory is a plain Vec.
unsafe impl Send for Storage {}
unsafe impl Sync for Storage {}

impl Storage {
    fn bytes(&self) -> &[u8] {
        match self {
            Storage::Owned(bytes) => bytes,
            // SAFETY: Bitmap::wrap's caller keeps `len` bytes at the pointer
            // valid for as long as the bitmap uses them.
            Storage::Wrapped(pointer, len) => unsafe { std::slice::from_raw_parts(*pointer, *len) },
        }
    }
}

/// Pixels in memory; null when it has none.
#[derive(Clone, Default)]
pub struct Bitmap {
    pixels: Option<Arc<Storage>>,
    width: i32,
    height: i32,
    stride: usize,
    format: Format,
}

/// The Skia colour type of a format's pixels, premultiplied.
pub fn sk_color_type(format: Format) -> ColorType {
    match format {
        Format::Argb32Premultiplied => ColorType::BGRA8888,
        Format::Rgba8888Premultiplied => ColorType::RGBA8888,
        Format::Alpha8 => ColorType::Alpha8,
    }
}

impl Bitmap {
    /// Transparent; null when the size is empty or too large.
    pub fn new(width: i32, height: i32, format: Format) -> Bitmap {
        let mut bitmap = Bitmap { format, ..Bitmap::default() };
        if width <= 0 || height <= 0 {
            return bitmap;
        }
        let bytes = Self::bytes_per_pixel(format) as usize;
        let stride = (width as usize * bytes + 3) & !3;
        if stride * height as usize > MAX_BYTES || stride / bytes < width as usize {
            return bitmap;
        }
        bitmap.pixels = Some(Arc::new(Storage::Owned(vec![0; stride * height as usize])));
        bitmap.width = width;
        bitmap.height = height;
        bitmap.stride = stride;
        bitmap
    }

    pub fn with_size(size: Size, format: Format) -> Bitmap {
        Self::new(size.width, size.height, format)
    }

    /// Uses the memory itself, without a copy: writes go to it while no copy
    /// shares it. Copies share the pixels until one of them is written to.
    ///
    /// # Safety
    /// `pixels` must point to `stride × height` bytes that stay valid, and
    /// that nothing else reads or writes while the bitmap writes them, for
    /// as long as the bitmap or a copy sharing them lives.
    pub unsafe fn wrap(pixels: *mut u8, width: i32, height: i32, stride: usize, format: Format) -> Bitmap {
        let mut bitmap = Bitmap { format, ..Bitmap::default() };
        if pixels.is_null() || width <= 0 || height <= 0 || stride < width as usize * Self::bytes_per_pixel(format) as usize {
            return bitmap;
        }
        bitmap.pixels = Some(Arc::new(Storage::Wrapped(pixels, stride * height as usize)));
        bitmap.width = width;
        bitmap.height = height;
        bitmap.stride = stride;
        bitmap
    }

    /// A copy of pixels rows `stride` bytes apart; null when there are too
    /// few of them.
    pub fn copy_of(pixels: &[u8], width: i32, height: i32, stride: usize, format: Format) -> Bitmap {
        let mut bitmap = Bitmap::new(width, height, format);
        let row = width.max(0) as usize * Self::bytes_per_pixel(format) as usize;
        if bitmap.is_null() || stride < row || pixels.len() < stride * (height as usize - 1) + row {
            return Bitmap::default();
        }
        for y in 0..height as usize {
            bitmap.scan_line_mut(y as i32)[..row].copy_from_slice(&pixels[y * stride..y * stride + row]);
        }
        bitmap
    }

    pub fn is_null(&self) -> bool {
        self.pixels.is_none()
    }

    pub fn width(&self) -> i32 {
        self.width
    }

    pub fn height(&self) -> i32 {
        self.height
    }

    pub fn size(&self) -> Size {
        Size::new(self.width, self.height)
    }

    pub fn rect(&self) -> Rect {
        Rect::new(0, 0, self.width, self.height)
    }

    pub fn format(&self) -> Format {
        self.format
    }

    /// Bytes from one row to the next.
    pub fn stride(&self) -> usize {
        self.stride
    }

    pub fn bytes_per_pixel(format: Format) -> i32 {
        if format == Format::Alpha8 { 1 } else { 4 }
    }

    pub fn size_in_bytes(&self) -> usize {
        self.stride * self.height as usize
    }

    /// The pixels, `stride` bytes a row; empty for a null bitmap.
    pub fn bits(&self) -> &[u8] {
        self.pixels.as_ref().map_or(&[], |pixels| pixels.bytes())
    }

    pub fn const_bits(&self) -> &[u8] {
        self.bits()
    }

    /// The pixels to write, apart from any copy that shared them.
    pub fn bits_mut(&mut self) -> &mut [u8] {
        self.detach();
        let Some(pixels) = self.pixels.as_mut() else { return &mut [] };
        match Arc::get_mut(pixels).expect("detached") {
            Storage::Owned(bytes) => bytes,
            // SAFETY: as Bitmap::wrap's caller promised, and no copy shares
            // the memory once detached.
            Storage::Wrapped(pointer, len) => unsafe { std::slice::from_raw_parts_mut(*pointer, *len) },
        }
    }

    /// Row `y`, `stride` bytes.
    pub fn scan_line(&self, y: i32) -> &[u8] {
        let start = y as usize * self.stride;
        &self.bits()[start..start + self.stride]
    }

    pub fn const_scan_line(&self, y: i32) -> &[u8] {
        self.scan_line(y)
    }

    pub fn scan_line_mut(&mut self, y: i32) -> &mut [u8] {
        let (start, stride) = (y as usize * self.stride, self.stride);
        &mut self.bits_mut()[start..start + stride]
    }

    /// Premultiplied 0xAARRGGBB in any format (Alpha8 gives black of that
    /// coverage); 0 outside.
    pub fn pixel(&self, x: i32, y: i32) -> u32 {
        if self.is_null() || x < 0 || y < 0 || x >= self.width || y >= self.height {
            return 0;
        }
        let at = x as usize * Self::bytes_per_pixel(self.format) as usize;
        let p = &self.scan_line(y)[at..];
        match self.format {
            Format::Argb32Premultiplied => u32::from_ne_bytes([p[0], p[1], p[2], p[3]]),
            Format::Rgba8888Premultiplied => {
                (p[3] as u32) << 24 | (p[0] as u32) << 16 | (p[1] as u32) << 8 | p[2] as u32
            }
            Format::Alpha8 => (p[0] as u32) << 24,
        }
    }

    pub fn alpha(&self, x: i32, y: i32) -> u8 {
        (self.pixel(x, y) >> 24) as u8
    }

    /// Premultiplied 0xAARRGGBB, stored in the bitmap's format.
    pub fn set_pixel(&mut self, x: i32, y: i32, argb: u32) {
        if self.is_null() || x < 0 || y < 0 || x >= self.width || y >= self.height {
            return;
        }
        let format = self.format;
        let at = x as usize * Self::bytes_per_pixel(format) as usize;
        let p = &mut self.scan_line_mut(y)[at..];
        match format {
            Format::Argb32Premultiplied => p[..4].copy_from_slice(&argb.to_ne_bytes()),
            Format::Rgba8888Premultiplied => {
                p[0] = (argb >> 16) as u8;
                p[1] = (argb >> 8) as u8;
                p[2] = argb as u8;
                p[3] = (argb >> 24) as u8;
            }
            Format::Alpha8 => p[0] = (argb >> 24) as u8,
        }
    }

    /// Every pixel to premultiplied 0xAARRGGBB; 0 is transparent.
    pub fn fill(&mut self, argb: u32) {
        if self.is_null() {
            return;
        }
        let row = self.width as usize * Self::bytes_per_pixel(self.format) as usize;
        if argb == 0 {
            for y in 0..self.height {
                self.scan_line_mut(y)[..row].fill(0);
            }
            return;
        }
        for x in 0..self.width {
            self.set_pixel(x, 0, argb);
        }
        let stride = self.stride;
        let bytes = self.bits_mut();
        for y in 1..bytes.len() / stride {
            bytes.copy_within(0..row, y * stride);
        }
    }

    /// The same pixels in another format.
    pub fn converted(&self, format: Format) -> Bitmap {
        if self.is_null() || format == self.format {
            return self.clone();
        }
        let mut result = Bitmap::new(self.width, self.height, format);
        if result.is_null() {
            return Bitmap::default();
        }
        if format == Format::Alpha8 || self.format == Format::Alpha8 {
            for y in 0..self.height {
                for x in 0..self.width {
                    result.set_pixel(x, y, self.pixel(x, y));
                }
            }
            return result;
        }
        // Swapping red and blue between the two 32-bit layouts.
        for y in 0..self.height {
            let source = self.scan_line(y);
            let target = result.scan_line_mut(y);
            for x in 0..self.width as usize {
                target[4 * x] = source[4 * x + 2];
                target[4 * x + 1] = source[4 * x + 1];
                target[4 * x + 2] = source[4 * x];
                target[4 * x + 3] = source[4 * x + 3];
            }
        }
        result
    }

    /// Smooth: averaged across mipmaps when shrinking, filtered when
    /// growing; otherwise the nearest pixel.
    pub fn scaled(&self, width: i32, height: i32, smooth: bool) -> Bitmap {
        if self.is_null() || width <= 0 || height <= 0 {
            return Bitmap::default();
        }
        if width == self.width && height == self.height {
            return self.clone();
        }
        let mut result = Bitmap::new(width, height, self.format);
        if result.is_null() {
            return Bitmap::default();
        }
        let shrinking = width < self.width || height < self.height;
        let sampling = if !smooth {
            SamplingOptions::default()
        } else if shrinking {
            SamplingOptions::new(FilterMode::Linear, MipmapMode::Linear)
        } else {
            SamplingOptions::from(CubicResampler::mitchell())
        };
        let info = result.sk_image_info();
        let stride = result.stride;
        if smooth && shrinking {
            // Mipmaps need an image.
            let mipmapped = self.to_sk_image().and_then(|image| image.with_default_mipmaps());
            let Some(canvas) = Canvas::from_raster_direct(&info, result.bits_mut(), stride, None) else {
                return Bitmap::default();
            };
            let mut paint = Paint::default();
            paint.set_blend_mode(BlendMode::Src);
            if let Some(mipmapped) = mipmapped {
                let target = SkRect::from_wh(width as f32, height as f32);
                canvas.draw_image_rect_with_sampling_options(&mipmapped, None, target, sampling, &paint);
            }
            drop(canvas);
            return result;
        }
        let scaled = self.with_sk_pixmap(|source| {
            let Some(mut target) = Pixmap::new(&info, result.bits_mut(), stride) else { return false };
            source.scale_pixels(&mut target, sampling)
        });
        if scaled == Some(true) { result } else { Bitmap::default() }
    }

    pub fn scaled_to(&self, size: Size, smooth: bool) -> Bitmap {
        self.scaled(size.width, size.height, smooth)
    }

    /// The part inside `rect`; what lies outside the bitmap is transparent.
    pub fn copy(&self, rect: Rect) -> Bitmap {
        if self.is_null() || rect.width() == 0 || rect.height() == 0 {
            return Bitmap::default();
        }
        let mut result = Bitmap::new(rect.width(), rect.height(), self.format);
        if result.is_null() {
            return Bitmap::default();
        }
        let left = rect.x().max(0);
        let top = rect.y().max(0);
        let right = (rect.x() + rect.width()).min(self.width);
        let bottom = (rect.y() + rect.height()).min(self.height);
        if right <= left || bottom <= top {
            return result;
        }
        let bytes = Self::bytes_per_pixel(self.format) as usize;
        let length = (right - left) as usize * bytes;
        for y in top..bottom {
            let source = &self.scan_line(y)[left as usize * bytes..][..length];
            result.scan_line_mut(y - rect.y())[(left - rect.x()) as usize * bytes..][..length].copy_from_slice(source);
        }
        result
    }

    pub fn mirrored(&self, horizontal: bool, vertical: bool) -> Bitmap {
        if self.is_null() || (!horizontal && !vertical) {
            return self.clone();
        }
        let mut result = Bitmap::new(self.width, self.height, self.format);
        if result.is_null() {
            return Bitmap::default();
        }
        let bytes = Self::bytes_per_pixel(self.format) as usize;
        let row = self.width as usize * bytes;
        for y in 0..self.height {
            let source = self.scan_line(if vertical { self.height - 1 - y } else { y });
            let target = result.scan_line_mut(y);
            if !horizontal {
                target[..row].copy_from_slice(&source[..row]);
                continue;
            }
            for x in 0..self.width as usize {
                let from = (self.width as usize - 1 - x) * bytes;
                target[x * bytes..(x + 1) * bytes].copy_from_slice(&source[from..from + bytes]);
            }
        }
        result
    }

    pub fn save_png(&self, path: impl AsRef<std::path::Path>) -> bool {
        self.encode_png().is_some_and(|png| std::fs::write(path, png).is_ok())
    }

    /// The PNG file's bytes; none for a null bitmap.
    pub fn encode_png(&self) -> Option<Vec<u8>> {
        self.with_sk_pixmap(|pixmap| {
            let mut out = Vec::new();
            skia_safe::png_encoder::encode(pixmap, &mut out, &Default::default()).then_some(out)
        })?
    }

    /// The pixels as Skia describes them: the format's colour type,
    /// premultiplied, untagged.
    pub fn sk_image_info(&self) -> ImageInfo {
        ImageInfo::new((self.width, self.height), sk_color_type(self.format), AlphaType::Premul, None)
    }

    /// A Skia view of the pixels for reading, while `f` runs; none for a
    /// null bitmap.
    pub fn with_sk_pixmap<R>(&self, f: impl FnOnce(&Pixmap) -> R) -> Option<R> {
        if self.is_null() {
            return None;
        }
        // SAFETY: the image and its data are dropped before this returns,
        // while the pixels are borrowed.
        let data = unsafe { Data::new_bytes(self.bits()) };
        let image = images::raster_from_data(&self.sk_image_info(), data, self.stride)?;
        let pixmap = image.peek_pixels()?;
        Some(f(&pixmap))
    }

    /// A Skia view of the pixels for writing, apart from any copy that
    /// shared them; none for a null bitmap.
    pub fn sk_pixmap_mut(&mut self) -> Option<Pixmap<'_>> {
        if self.is_null() {
            return None;
        }
        let (info, stride) = (self.sk_image_info(), self.stride);
        Pixmap::new(&info, self.bits_mut(), stride)
    }

    /// A Skia image of a copy of the pixels.
    pub fn to_sk_image(&self) -> Option<Image> {
        if self.is_null() {
            return None;
        }
        images::raster_from_data(&self.sk_image_info(), Data::new_copy(self.bits()), self.stride)
    }

    fn detach(&mut self) {
        let Some(pixels) = self.pixels.as_mut() else { return };
        if Arc::get_mut(pixels).is_some() {
            return;
        }
        let copy = pixels.bytes().to_vec();
        *pixels = Arc::new(Storage::Owned(copy));
    }
}

/// Picture files, decoded to [`Format::Argb32Premultiplied`]: PNG, JPEG,
/// WebP and the rest [`decode_image`](crate::image_decoder::decode_image)
/// reads.
impl Bitmap {
    /// At its own size; null when the file cannot be read.
    pub fn decode_file(path: &str) -> Bitmap {
        Self::decode_file_scaled(path, Size::default(), Scaling::Fit, false)
    }

    /// Scaled while decoding into `box_size` (device pixels) as `scaling`
    /// says; an empty box keeps the size. `auto_transform` turns the pixels
    /// as the file's EXIF orientation says.
    pub fn decode_file_scaled(path: &str, box_size: Size, scaling: Scaling, auto_transform: bool) -> Bitmap {
        let request = ImageRequest { path: path.to_owned(), ..ImageRequest::default() };
        decode_request(request, box_size, scaling, auto_transform)
    }

    /// The same from a file's bytes in memory.
    pub fn decode(bytes: &[u8]) -> Bitmap {
        Self::decode_scaled(bytes, Size::default(), Scaling::Fit, false)
    }

    pub fn decode_scaled(bytes: &[u8], box_size: Size, scaling: Scaling, auto_transform: bool) -> Bitmap {
        if bytes.is_empty() {
            return Bitmap::default();
        }
        let request = ImageRequest { data: bytes.to_vec(), ..ImageRequest::default() };
        decode_request(request, box_size, scaling, auto_transform)
    }

    /// The pixels of a Skia image, premultiplied 0xAARRGGBB.
    pub fn from_sk_image(image: &Image) -> Bitmap {
        let mut bitmap = Bitmap::new(image.width(), image.height(), Format::Argb32Premultiplied);
        if bitmap.is_null() {
            return Bitmap::default();
        }
        let (info, stride) = (bitmap.sk_image_info(), bitmap.stride);
        if !image.read_pixels(&info, bitmap.bits_mut(), stride, (0, 0), skia_safe::image::CachingHint::Allow) {
            return Bitmap::default();
        }
        bitmap
    }
}

fn decode_request(mut request: ImageRequest, box_size: Size, scaling: Scaling, auto_transform: bool) -> Bitmap {
    if !box_size.is_empty() {
        request.width = box_size.width;
        request.height = box_size.height;
        request.enlarge = true;
    }
    request.scaling = scaling;
    request.auto_transform = auto_transform;
    decode_image(&request).image.map_or_else(Bitmap::default, |image| Bitmap::from_sk_image(&image))
}

/// Same size, format and pixels.
impl PartialEq for Bitmap {
    fn eq(&self, other: &Bitmap) -> bool {
        if self.width != other.width || self.height != other.height || self.format != other.format {
            return false;
        }
        if self.is_null() || other.is_null() {
            return self.is_null() == other.is_null();
        }
        let row = self.width as usize * Self::bytes_per_pixel(self.format) as usize;
        (0..self.height).all(|y| self.scan_line(y)[..row] == other.scan_line(y)[..row])
    }
}

impl fmt::Debug for Bitmap {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.is_null() {
            return f.write_str("Bitmap(null)");
        }
        write!(f, "Bitmap({}x{} {:?})", self.width, self.height, self.format)
    }
}

/// The box scaled by `scaling` from `size`, with integer rounding as the
/// common image scaling has it: Fit keeps the aspect inside the box, Cover
/// keeps it covering the box, truncated to whole pixels.
pub fn scaled_size(size: Size, box_size: Size, scaling: Scaling) -> Size {
    let (width, height) = (size.width, size.height);
    if scaling == Scaling::Stretch || width <= 0 || height <= 0 {
        return box_size;
    }
    let rw = i64::from(box_size.height) * i64::from(width) / i64::from(height);
    let use_height =
        if scaling == Scaling::Fit { rw <= i64::from(box_size.width) } else { rw >= i64::from(box_size.width) };
    if use_height {
        Size::new(rw as i32, box_size.height)
    } else {
        Size::new(box_size.width, (i64::from(box_size.width) * i64::from(height) / i64::from(width)) as i32)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const OPAQUE_RED: u32 = 0xFFFF0000;
    const HALF_GREEN: u32 = 0x80008000;

    #[test]
    fn formats_and_pixels() {
        assert!(Bitmap::default().is_null());
        assert!(Bitmap::new(0, 5, Format::Alpha8).is_null());
        for format in [Format::Argb32Premultiplied, Format::Rgba8888Premultiplied] {
            let mut bitmap = Bitmap::new(3, 2, format);
            assert!(!bitmap.is_null());
            assert_eq!(bitmap.stride(), 12);
            assert_eq!(bitmap.pixel(1, 1), 0);
            bitmap.set_pixel(1, 1, HALF_GREEN);
            assert_eq!(bitmap.pixel(1, 1), HALF_GREEN);
            assert_eq!(bitmap.alpha(1, 1), 0x80);
            assert_eq!(bitmap.pixel(5, 5), 0);
        }
        let mut rgba = Bitmap::new(1, 1, Format::Rgba8888Premultiplied);
        rgba.set_pixel(0, 0, 0xFF112233);
        assert_eq!(&rgba.const_bits()[..4], &[0x11, 0x22, 0x33, 0xFF]);
        let argb = rgba.converted(Format::Argb32Premultiplied);
        assert_eq!(argb.pixel(0, 0), 0xFF112233);
        assert_eq!(argb.const_bits()[0], 0x33);

        let mut alpha = Bitmap::new(5, 1, Format::Alpha8);
        assert_eq!(alpha.stride(), 8);
        alpha.fill(HALF_GREEN);
        assert_eq!(alpha.pixel(4, 0), 0x80000000);
        assert_eq!(rgba.converted(Format::Alpha8).alpha(0, 0), 0xFF);
    }

    #[test]
    fn wrap_copy_on_write() {
        let mut memory: [u32; 4] = [OPAQUE_RED, 0, 0, 0];
        // SAFETY: the memory outlives the bitmaps, and the test reads it
        // only between their writes.
        let mut wrapped = unsafe { Bitmap::wrap(memory.as_mut_ptr().cast(), 2, 2, 8, Format::Argb32Premultiplied) };
        assert_eq!(wrapped.pixel(0, 0), OPAQUE_RED);
        // Alone, it writes into the memory itself.
        wrapped.set_pixel(1, 0, HALF_GREEN);
        // SAFETY: as above.
        assert_eq!(unsafe { std::ptr::read_volatile(memory.as_ptr().add(1)) }, HALF_GREEN);
        // A copy detaches on write.
        let mut copy = wrapped.clone();
        copy.set_pixel(0, 1, OPAQUE_RED);
        // SAFETY: as above.
        assert_eq!(unsafe { std::ptr::read_volatile(memory.as_ptr().add(2)) }, 0);
        assert_eq!(copy.pixel(0, 1), OPAQUE_RED);
        assert_eq!(copy.pixel(1, 0), HALF_GREEN);
        drop((wrapped, copy));

        let bytes: Vec<u8> = memory.iter().flat_map(|word| word.to_ne_bytes()).collect();
        let owned = Bitmap::copy_of(&bytes, 2, 2, 8, Format::Argb32Premultiplied);
        memory[0] = 0;
        assert_eq!(owned.pixel(0, 0), OPAQUE_RED);
        assert_eq!(memory[0], 0);
        assert!(Bitmap::copy_of(&bytes[..12], 2, 2, 8, Format::Argb32Premultiplied).is_null());
    }

    #[test]
    fn copy_mirror_scale() {
        let mut bitmap = Bitmap::new(4, 4, Format::Argb32Premultiplied);
        bitmap.fill(OPAQUE_RED);
        bitmap.set_pixel(0, 0, HALF_GREEN);

        let part = bitmap.copy(Rect::new(-1, -1, 3, 3));
        assert_eq!(part.size(), Size::new(3, 3));
        assert_eq!(part.pixel(0, 0), 0);
        assert_eq!(part.pixel(1, 1), HALF_GREEN);
        assert_eq!(part.pixel(2, 2), OPAQUE_RED);

        assert_eq!(bitmap.mirrored(false, true).pixel(0, 3), HALF_GREEN);
        assert_eq!(bitmap.mirrored(true, false).pixel(3, 0), HALF_GREEN);
        assert_eq!(bitmap.mirrored(true, true).pixel(3, 3), HALF_GREEN);

        let mut red = Bitmap::new(64, 32, Format::Rgba8888Premultiplied);
        red.fill(OPAQUE_RED);
        for smooth in [true, false] {
            let small = red.scaled_to(Size::new(13, 7), smooth);
            assert_eq!(small.size(), Size::new(13, 7));
            assert_eq!(small.format(), Format::Rgba8888Premultiplied);
            assert_eq!(small.pixel(6, 3), OPAQUE_RED);
            let large = red.scaled_to(Size::new(100, 50), smooth);
            assert_eq!(large.pixel(50, 25), OPAQUE_RED);
        }
    }

    #[test]
    fn png_round_trip() {
        let mut bitmap = Bitmap::new(5, 3, Format::Argb32Premultiplied);
        bitmap.fill(OPAQUE_RED);
        bitmap.set_pixel(2, 1, 0xFF00FF00);
        bitmap.set_pixel(4, 2, 0);
        let png = bitmap.encode_png().expect("a PNG");
        assert_eq!(&png[1..4], b"PNG");
        assert!(Bitmap::default().encode_png().is_none());
        assert_eq!(Bitmap::decode(&png), bitmap);

        let file = std::env::temp_dir().join(format!("bitmap-test-{}.png", std::process::id()));
        let file = file.to_str().unwrap();
        assert!(bitmap.converted(Format::Rgba8888Premultiplied).save_png(file));
        assert_eq!(Bitmap::decode_file(file), bitmap);
        let boxed = Bitmap::decode_file_scaled(file, Size::new(10, 10), Scaling::Fit, false);
        assert_eq!(boxed.size(), Size::new(10, 6));
        std::fs::remove_file(file).unwrap();
        assert!(Bitmap::decode(b"not an image").is_null());
        assert!(Bitmap::decode_file("/nonexistent.png").is_null());
        assert_eq!(
            scaled_size(Size::new(400, 300), Size::new(100, 100), Scaling::Cover),
            Size::new(133, 100)
        );
    }

    #[test]
    fn decodes_every_format_from_bytes() {
        // One red pixel.
        let gif = b"GIF89a\x01\x00\x01\x00\x80\x00\x00\xff\x00\x00\x00\x00\x00\x2c\x00\x00\x00\x00\x01\x00\x01\x00\x00\x02\x02\x44\x01\x00\x3b";
        let from_gif = Bitmap::decode(gif);
        assert_eq!(from_gif.size(), Size::new(1, 1));
        assert_eq!(from_gif.pixel(0, 0), OPAQUE_RED);

        // Drawn at the box it is decoded into.
        let svg = b"<svg xmlns='http://www.w3.org/2000/svg' width='10' height='5'><rect width='10' height='5' fill='#ff0000'/></svg>";
        assert_eq!(Bitmap::decode(svg).size(), Size::new(10, 5));
        let from_svg = Bitmap::decode_scaled(svg, Size::new(40, 40), Scaling::Fit, false);
        assert_eq!(from_svg.size(), Size::new(40, 20));
        assert_eq!(from_svg.pixel(20, 10), OPAQUE_RED);
    }

    #[test]
    fn equal_bitmaps_ignore_row_padding() {
        let mut a = Bitmap::new(3, 1, Format::Alpha8);
        let mut b = Bitmap::new(3, 1, Format::Alpha8);
        a.bits_mut()[3] = 7;
        assert_eq!(a, b);
        b.set_pixel(2, 0, 0xFF000000);
        assert_ne!(a, b);
        assert_ne!(a, Bitmap::new(3, 1, Format::Argb32Premultiplied));
        assert_eq!(Bitmap::default(), Bitmap::new(0, 0, Format::Argb32Premultiplied));
    }
}
