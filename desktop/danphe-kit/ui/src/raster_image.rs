// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Pixels drawn frame after frame, such as rendered pages: taken over once,
//! so drawing neither copies nor compares them and the GPU keeps its
//! upload. Made on any thread; copies share the pixels.

use skia_safe::{AlphaType, ColorType, Data, Image, ImageInfo, images};

#[derive(Clone, Debug, Default)]
pub struct RasterImage {
    image: Option<Image>,
}

impl RasterImage {
    /// 0xAARRGGBB words, row by row, premultiplied or not; null unless there
    /// are exactly width × height of them.
    pub fn new(width: i32, height: i32, pixels: Vec<u32>, premultiplied: bool) -> RasterImage {
        if width <= 0 || height <= 0 || pixels.len() != width as usize * height as usize {
            return RasterImage::default();
        }
        // 0xAARRGGBB words are BGRA bytes on a little-endian machine.
        let info = ImageInfo::new(
            (width, height),
            ColorType::BGRA8888,
            if premultiplied { AlphaType::Premul } else { AlphaType::Unpremul },
            None,
        );
        let bytes: Vec<u8> = pixels.iter().flat_map(|word| word.to_ne_bytes()).collect();
        RasterImage { image: images::raster_from_data(&info, Data::new_copy(&bytes), width as usize * 4) }
    }

    pub fn is_null(&self) -> bool {
        self.image.is_none()
    }

    pub fn width(&self) -> i32 {
        self.image.as_ref().map_or(0, Image::width)
    }

    pub fn height(&self) -> i32 {
        self.image.as_ref().map_or(0, Image::height)
    }

    pub fn size_in_bytes(&self) -> usize {
        self.width() as usize * self.height() as usize * 4
    }

    /// For Painter::draw_image.
    pub fn sk_image(&self) -> Option<&Image> {
        self.image.as_ref()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geometry::RectF;
    use crate::painter::Painter;

    #[test]
    fn raster_images_draw_their_pixels_scaled() {
        // Red on the left half, blue on the right, 4 × 2.
        let pixels: Vec<u32> = (0..8).map(|i| if i % 4 < 2 { 0xffff0000 } else { 0xff0000ff }).collect();
        let image = RasterImage::new(4, 2, pixels, true);
        assert!(!image.is_null());
        assert_eq!(image.width(), 4);
        assert_eq!(image.size_in_bytes(), 32);
        let mut surface = skia_safe::surfaces::raster_n32_premul((120, 80)).unwrap();
        surface.canvas().clear(skia_safe::Color::WHITE);
        let mut painter = Painter::new(surface.canvas(), 2.0);
        painter.draw_image(image.sk_image().unwrap(), RectF::new(10.0, 10.0, 40.0, 20.0));
        let drawn = surface.image_snapshot();
        let pixmap = drawn.peek_pixels().unwrap();
        let near = |color: skia_safe::Color, r: u8, b: u8| {
            (i32::from(color.r()) - i32::from(r)).abs() <= 16 && (i32::from(color.b()) - i32::from(b)).abs() <= 16
        };
        assert!(near(pixmap.get_color((30, 40)), 255, 0));
        assert!(near(pixmap.get_color((90, 40)), 0, 255));
        assert!(RasterImage::new(4, 2, vec![0; 3], true).is_null());
    }
}
