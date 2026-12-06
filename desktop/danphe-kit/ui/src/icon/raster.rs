// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Icon files made into pixels at the exact device size they are drawn at.
//! Nothing here touches the loader, so it runs on any thread.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use skia_safe::{
    CubicResampler, Data, FilterMode, IRect, Image, ImageInfo, Paint, Rect, SamplingOptions, Size,
    canvas::SrcRectConstraint, codec::Codec, image::CachingHint, surfaces,
};

use super::svg;

/// ICNS application icons put their plate 824 px wide on a 1024 px canvas;
/// the icon theme's plates are 56 of 64. The picture grows by the ratio,
/// around its centre, so both plates come out alike.
pub(super) const ICNS_SCALE: f64 = (56.0 / 64.0) / (824.0 / 1024.0);
/// Applications' own icons from outside the theme sit on its plate, their
/// visible part as wide as the theme's logos on it.
const PLATE_CONTENT: f64 = 44.0 / 64.0;
const PLATE_EXTENT: f64 = 56.0 / 64.0;
/// A solid part this square, solid along all four sides outside its
/// corners, is a plate of the icon's own, drawn as large as the theme's
/// plate instead of on it; round and shaped logos leave at least 6% of that
/// area clear.
const OWN_PLATE_ASPECT: f64 = 1.02;
const OWN_PLATE_CORNER: f64 = 0.25;
const OWN_PLATE_FILL: f64 = 0.99;
/// Coverage below this is a soft shadow or glow, not the visible part.
const INK_ALPHA: u8 = 16;
/// The size an SVG icon's visible part is measured at.
const INK_SIZE: i32 = 256;
/// Plates drawn at different sizes kept at once.
const PLATE_SIZES: usize = 32;

fn is_svg(path: &str) -> bool {
    path.ends_with(".svg")
}

fn is_icns(data: &[u8]) -> bool {
    data.len() >= 8 && data.starts_with(b"icns")
}

/// The PNG picture of an ICNS file for `pixels`: the smallest at least that
/// wide, else the largest; empty when it has none.
pub(super) fn icns_png(data: &[u8], pixels: i32) -> &[u8] {
    if !is_icns(data) {
        return &[];
    }
    let be32 = |bytes: &[u8], at: usize| u32::from_be_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]]);
    let (mut fitting, mut fitting_width): (&[u8], u32) = (&[], 0);
    let (mut largest, mut largest_width): (&[u8], u32) = (&[], 0);
    let mut position = 8;
    while position + 8 <= data.len() {
        let length = be32(data, position + 4) as usize;
        if length < 8 || length > data.len() - position {
            break;
        }
        let chunk = &data[position + 8..position + length];
        position += length;
        // The width is the first field of the IHDR chunk after the signature.
        if chunk.len() < 24 || !chunk.starts_with(b"\x89PNG\r\n\x1a\n") || &chunk[12..16] != b"IHDR" {
            continue;
        }
        let width = be32(chunk, 16);
        if width > largest_width {
            (largest, largest_width) = (chunk, width);
        }
        if pixels > 0 && width >= pixels as u32 && (fitting.is_empty() || width < fitting_width) {
            (fitting, fitting_width) = (chunk, width);
        }
    }
    if fitting.is_empty() { largest } else { fitting }
}

/// A file's bytes, or for an ICNS file its picture for `pixels`; and whether
/// it was ICNS.
fn icon_file_data(path: &str, pixels: i32) -> Option<(Vec<u8>, bool)> {
    let data = std::fs::read(path).ok()?;
    if !is_icns(&data) {
        return Some((data, false));
    }
    let png = icns_png(&data, (f64::from(pixels) * ICNS_SCALE).ceil() as i32);
    if png.is_empty() {
        return None;
    }
    Some((png.to_vec(), true))
}

/// A raster file's pixels as the file has them: a PNG with alpha stays
/// unpremultiplied, so scaling filters its colours apart from its alpha.
pub(super) fn decode(data: &[u8]) -> Option<Image> {
    let mut codec = Codec::from_data(Data::new_copy(data))?;
    codec.get_image(None, None).ok()
}

/// Whether the file decodes larger than `pixels` (an ICNS file always
/// counts), or the decoded picture when it fits; nothing when it can't be
/// read.
pub(super) enum Pixmap {
    Fits(Image),
    Larger,
}

pub(super) fn pixmap_file(path: &str, pixels: i32) -> Option<Pixmap> {
    let (data, icns) = icon_file_data(path, pixels)?;
    let decoded = decode(&data)?;
    Some(if icns || decoded.width() > pixels || decoded.height() > pixels { Pixmap::Larger } else { Pixmap::Fits(decoded) })
}

/// The icon file at `size` device pixels square. An SVG drawing fills it; a
/// larger picture is scaled down smoothly and a smaller one stretched, as
/// an item stretches it. With a plate, an application's own icon from
/// outside the theme sits on it.
pub(super) fn rasterise(path: &str, size: i32, plate: Option<&str>) -> Option<Image> {
    let (data, icns) = icon_file_data(path, size)?;
    if let Some(plate) = plate.filter(|_| !icns) {
        return render_on_plate(plate, &data, is_svg(path), size);
    }
    if is_svg(path) {
        return svg::render_svg_data(&data, size, 0, None);
    }
    let decoded = decode(&data)?;
    let mut surface = surfaces::raster_n32_premul((size, size))?;
    let canvas = surface.canvas();
    canvas.clear(skia_safe::Color::TRANSPARENT);
    let extent = if icns { f64::from(size) * ICNS_SCALE } else { f64::from(size) } as f32;
    let larger = decoded.width() as f32 > extent || decoded.height() as f32 > extent;
    let sampling = if larger { SamplingOptions::from(CubicResampler::mitchell()) } else { FilterMode::Linear.into() };
    let inset = (size as f32 - extent) / 2.0;
    canvas.draw_image_rect_with_sampling_options(
        &decoded,
        None,
        Rect::from_xywh(inset, inset, extent, extent),
        sampling,
        &Paint::default(),
    );
    Some(surface.image_snapshot())
}

/// A theme may keep, beside a directory, the same drawings fitted to the
/// pixel grid of one raster size: "20@30px" beside "20" holds them for 30
/// pixels. A drawing fitted to half the pixels, or a quarter, doubles onto
/// the grid too.
pub(super) fn fitted_drawing(path: &str, pixels: i32) -> String {
    let file = Path::new(path);
    let (Some(directory), Some(name)) = (file.parent(), file.file_name()) else { return path.to_owned() };
    let mut fit = pixels;
    while fit > 0 {
        let mut fitted = directory.as_os_str().to_owned();
        fitted.push(format!("@{fit}px"));
        let fitted = PathBuf::from(fitted).join(name);
        if fitted.is_file() {
            return fitted.to_string_lossy().into_owned();
        }
        if fit % 2 != 0 {
            break;
        }
        fit /= 2;
    }
    path.to_owned()
}

struct Ink {
    bounds: IRect,
    /// The pixels at half coverage or more, and their share of those bounds
    /// outside four corner squares of OWN_PLATE_CORNER of the shorter side.
    solid: Option<IRect>,
    side_fill: f64,
    /// The solid bounds to the partial coverage of their edge pixels across
    /// the middle, where a plate's sides are straight.
    edges: Rect,
}

impl Ink {
    fn has_own_plate(&self) -> bool {
        let Some(solid) = self.solid else { return false };
        let longer = solid.width().max(solid.height());
        let shorter = solid.width().min(solid.height());
        shorter > 0 && f64::from(longer) <= f64::from(shorter) * OWN_PLATE_ASPECT && self.side_fill >= OWN_PLATE_FILL
    }
}

/// Where a straight edge crosses from the outside pixel to the first solid
/// one.
fn edge_at(first: i32, inner: u8, outer: u8, inward: bool) -> f64 {
    let covered = if inner < 255 { f64::from(inner) / 255.0 } else { 1.0 + f64::from(outer) / 255.0 };
    if inward { f64::from(first) + 1.0 - covered } else { f64::from(first) + covered }
}

/// The pixels with at least INK_ALPHA coverage; nothing for a blank picture.
fn measure_ink(image: &Image) -> Option<Ink> {
    let (width, height) = (image.width(), image.height());
    let mut alpha = vec![0u8; width as usize * height as usize];
    let info = ImageInfo::new_a8((width, height));
    if !image.read_pixels(&info, &mut alpha, width as usize, (0, 0), CachingHint::Allow) {
        return None;
    }
    let at = |x: i32, y: i32| -> u8 {
        if x < 0 || y < 0 || x >= width || y >= height { 0 } else { alpha[(y * width + x) as usize] }
    };
    let extent = |threshold: u8, area: IRect| {
        let mut found: Option<IRect> = None;
        for y in area.top..area.bottom {
            for x in area.left..area.right {
                if at(x, y) < threshold {
                    continue;
                }
                found = Some(match found {
                    None => IRect::new(x, y, x + 1, y + 1),
                    Some(r) => IRect::new(r.left.min(x), r.top.min(y), r.right.max(x + 1), r.bottom.max(y + 1)),
                });
            }
        }
        found
    };
    let bounds = extent(INK_ALPHA, IRect::new(0, 0, width, height))?;
    let mut ink = Ink { bounds, solid: None, side_fill: 0.0, edges: Rect::default() };
    let Some(solid) = extent(128, bounds) else { return Some(ink) };
    ink.solid = Some(solid);

    let corner = (f64::from(solid.width().min(solid.height())) * OWN_PLATE_CORNER).round() as i32;
    let (mut area, mut filled) = (0usize, 0usize);
    for y in solid.top..solid.bottom {
        let corner_row = y < solid.top + corner || y >= solid.bottom - corner;
        for x in solid.left..solid.right {
            if corner_row && (x < solid.left + corner || x >= solid.right - corner) {
                continue;
            }
            area += 1;
            if at(x, y) >= 128 {
                filled += 1;
            }
        }
    }
    ink.side_fill = if area > 0 { filled as f64 / area as f64 } else { 0.0 };

    let middle_x = (solid.left + solid.right) / 2;
    let middle_y = (solid.top + solid.bottom) / 2;
    ink.edges = Rect::new(
        edge_at(solid.left, at(solid.left, middle_y), at(solid.left - 1, middle_y), true) as f32,
        edge_at(solid.top, at(middle_x, solid.top), at(middle_x, solid.top - 1), true) as f32,
        edge_at(solid.right - 1, at(solid.right - 1, middle_y), at(solid.right, middle_y), false) as f32,
        edge_at(solid.bottom - 1, at(middle_x, solid.bottom - 1), at(middle_x, solid.bottom), false) as f32,
    );
    Some(ink)
}

/// The theme's plate at a size, drawn once: every icon on it at that size
/// shares the drawing.
fn plate_image(plate: &str, size: i32) -> Option<Image> {
    static PLATES: Mutex<Option<HashMap<String, Image>>> = Mutex::new(None);
    let key = format!("{plate}@{size}");
    if let Some(image) = PLATES.lock().unwrap_or_else(PoisonError::into_inner).as_ref().and_then(|plates| plates.get(&key)) {
        return Some(image.clone());
    }
    let data = std::fs::read(plate).ok()?;
    let image = svg::render_svg_data(&data, size, 0, None)?;
    let mut plates = PLATES.lock().unwrap_or_else(PoisonError::into_inner);
    let plates = plates.get_or_insert_with(HashMap::new);
    if plates.len() >= PLATE_SIZES {
        plates.clear();
    }
    plates.insert(key, image.clone());
    Some(image)
}

/// An application's own icon on the theme's plate, its visible part
/// PLATE_CONTENT of the size at the longer side and centred; one with a
/// plate of its own takes the theme plate's place and size instead.
fn render_on_plate(plate: &str, data: &[u8], is_svg: bool, size: i32) -> Option<Image> {
    let mut drawing = None;
    let mut picture = if is_svg {
        drawing = svg::load_svg(data);
        svg::render_svg(drawing.as_mut(), INK_SIZE, 0, None)
    } else {
        decode(data)
    }?;

    let mut surface = surfaces::raster_n32_premul((size, size))?;
    let canvas = surface.canvas();
    canvas.clear(skia_safe::Color::TRANSPARENT);
    let measured = measure_ink(&picture);
    let own_plate = measured.as_ref().is_some_and(Ink::has_own_plate);
    if !own_plate {
        let base = plate_image(plate, size)?;
        canvas.draw_image(&base, (0, 0), None);
    }
    let Some(measured) = measured else { return Some(surface.image_snapshot()) };

    // An own plate's soft edge and shadow stay outside the theme plate's size.
    let ink = if own_plate { measured.edges } else { Rect::from_irect(measured.bounds) };
    let extent = if own_plate { PLATE_EXTENT } else { PLATE_CONTENT };
    let factor = f64::from(size) * extent / f64::from(ink.width().max(ink.height()));
    let centre = f64::from(size) / 2.0;
    if let Some(drawing) = drawing.as_mut() {
        // Drawn again at the size that gives the visible part its extent, so
        // its edges stay sharp.
        let drawn = f64::from(INK_SIZE) * factor;
        canvas.translate((
            (centre - (f64::from(ink.left) + f64::from(ink.width()) / 2.0) * factor) as f32,
            (centre - (f64::from(ink.top) + f64::from(ink.height()) / 2.0) * factor) as f32,
        ));
        drawing.set_container_size(Size::new(drawn as f32, drawn as f32));
        drawing.render(canvas);
    } else {
        // The cubic filter reads 4 × 4 pixels, too few for a picture several
        // times larger: it is halved first, each pixel the mean of four.
        let mut source = ink;
        let mut remaining = factor;
        while remaining < 0.5 {
            let width = (picture.width() / 2).max(1);
            let height = (picture.height() / 2).max(1);
            let mut half = surfaces::raster_n32_premul((width, height))?;
            half.canvas().clear(skia_safe::Color::TRANSPARENT);
            half.canvas().draw_image_rect_with_sampling_options(
                &picture,
                None,
                Rect::from_iwh(width, height),
                FilterMode::Linear,
                &Paint::default(),
            );
            let (from_width, from_height) = (picture.width() as f32, picture.height() as f32);
            source = Rect::new(
                source.left * width as f32 / from_width,
                source.top * height as f32 / from_height,
                source.right * width as f32 / from_width,
                source.bottom * height as f32 / from_height,
            );
            remaining *= f64::from(picture.width()) / f64::from(width);
            picture = half.image_snapshot();
        }
        let target = Rect::from_xywh(
            (centre - f64::from(ink.width()) * factor / 2.0) as f32,
            (centre - f64::from(ink.height()) * factor / 2.0) as f32,
            (f64::from(ink.width()) * factor) as f32,
            (f64::from(ink.height()) * factor) as f32,
        );
        let sampling =
            if remaining < 1.0 { SamplingOptions::from(CubicResampler::mitchell()) } else { FilterMode::Linear.into() };
        // Antialiased, or the target's edges snap to whole pixels.
        let mut paint = Paint::default();
        paint.set_anti_alias(true);
        canvas.draw_image_rect_with_sampling_options(
            &picture,
            Some((&source, SrcRectConstraint::Strict)),
            target,
            sampling,
            &paint,
        );
    }
    Some(surface.image_snapshot())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chunk(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut out = kind.to_vec();
        out.extend_from_slice(&(body.len() as u32 + 8).to_be_bytes());
        out.extend_from_slice(body);
        out
    }

    fn png_header(width: u32) -> Vec<u8> {
        let mut png = b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR".to_vec();
        png.extend_from_slice(&width.to_be_bytes());
        png.extend_from_slice(&width.to_be_bytes());
        png
    }

    #[test]
    fn icns_files_give_the_picture_for_the_size() {
        let mut file = b"icns\0\0\0\0".to_vec();
        for width in [32, 256, 64] {
            file.extend(chunk(b"ic07", &png_header(width)));
        }
        file.extend(chunk(b"TOC ", b"not a picture"));
        let width = |png: &[u8]| u32::from_be_bytes([png[16], png[17], png[18], png[19]]);
        assert_eq!(width(icns_png(&file, 40)), 64);
        assert_eq!(width(icns_png(&file, 32)), 32);
        assert_eq!(width(icns_png(&file, 512)), 256);
        assert_eq!(width(icns_png(&file, 0)), 256);
        assert!(icns_png(b"\x89PNG", 16).is_empty());
    }

    #[test]
    fn edges_take_partial_coverage() {
        assert_eq!(edge_at(4, 128, 0, true), 4.0 + 1.0 - 128.0 / 255.0);
        assert_eq!(edge_at(4, 255, 51, true), 4.0 - 0.2);
        assert_eq!(edge_at(9, 255, 0, false), 10.0);
    }
}
