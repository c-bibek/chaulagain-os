// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The fast blur: the source and five ever smaller levels, each a four-tap
//! pass over the one before kept in eight bits, mixed by the radius. Text
//! halos on the desktop are made with it ([`FastBlurredCopy`]).

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use skia_safe::{self as sk, AlphaType, ColorType, ImageInfo};

use crate::bitmap::{Bitmap, Format};
use crate::geometry::{PointF, RectF, SizeF};
use crate::multi_effect_blur::{Taps, Texture, composite, read_texture, texture_length};
use crate::painter::Painter;
use crate::text::TextContext;
use crate::view::{Container, View, ViewCore, new_view};

/// The fast blur's weights of the source and its five halved levels for a
/// radius, normalised together.
pub fn fast_blur_weights(radius: f64) -> [f64; 6] {
    let lod = (radius / 64.0).sqrt() * 1.2 - 0.2;
    let mut weights = [0.0; 6];
    let mut sum = 0.0;
    for (i, weight) in weights.iter_mut().enumerate() {
        let distance = (lod - (0.1 + 0.2 * i as f64)).abs();
        *weight = if distance >= 0.5 { 0.0 } else { 1.0 - distance * 2.0 };
        sum += *weight;
    }
    for weight in &mut weights {
        *weight /= sum;
    }
    weights
}

/// One level: the item of the logical size samples the level before it
/// four times, a logical pixel away along one axis and 0.36 of one along the
/// other. The level holds eight bits.
fn fast_blur_pass(source: &Texture, logical_width: f64, logical_height: f64, scale: f64) -> Texture {
    let width = texture_length(logical_width, scale);
    let height = texture_length(logical_height, scale);
    let mut result = Texture { width, height, pixels: vec![0.0; width as usize * height as usize * 4] };
    let ox = 1.0 / logical_width;
    let oy = 1.0 / logical_height;
    let offsets = [(ox, oy * 0.36), (ox * 0.36, -oy), (-ox * 0.36, oy), (-ox, -oy * 0.36)];
    let columns: Vec<Taps> = offsets.iter().map(|offset| Taps::new(width, source.width, offset.0)).collect();
    let rows: Vec<Taps> = offsets.iter().map(|offset| Taps::new(height, source.height, offset.1)).collect();
    for y in 0..height as usize {
        for x in 0..width as usize {
            let out = &mut result.pixels[(y * width as usize + x) * 4..][..4];
            for k in 0..4 {
                source.blend(
                    columns[k].first[x],
                    columns[k].second[x],
                    columns[k].fraction[x],
                    rows[k].first[y],
                    rows[k].second[y],
                    rows[k].fraction[y],
                    0.25,
                    out,
                );
            }
            for value in out.iter_mut() {
                *value = (value.clamp(0.0, 1.0) * 255.0).round() / 255.0;
            }
        }
    }
    result
}

/// The fast blur over a premultiplied source covering an item of the
/// logical size at the scale: the levels are the source, then the item
/// rounded up to multiples of 32 and halved five times, each a four-tap
/// pass over the one before, kept in eight bits. The result has the
/// source's size, [`Format::Argb32Premultiplied`].
pub fn fast_blur(source: &Bitmap, logical_width: f64, logical_height: f64, radius: f64, scale: f64) -> Bitmap {
    let source = if source.format() == Format::Argb32Premultiplied {
        source.clone()
    } else {
        source.converted(Format::Argb32Premultiplied)
    };
    let Some(texture) = source.with_sk_pixmap(read_texture) else { return Bitmap::default() };
    let blurred = fast_blur_texture(&texture, logical_width, logical_height, radius, scale);
    let mut result = Bitmap::new(blurred.width(), blurred.height(), Format::Rgba8888Premultiplied);
    if result.is_null() {
        return result;
    }
    let pixmap = blurred.pixmap();
    let (bytes, row_bytes) = (pixmap.bytes().unwrap_or_default(), pixmap.row_bytes());
    let row = blurred.width() as usize * 4;
    for y in 0..blurred.height() {
        let from = y as usize * row_bytes;
        result.scan_line_mut(y)[..row].copy_from_slice(&bytes[from..from + row]);
    }
    result.converted(Format::Argb32Premultiplied)
}

/// The same over a texture already read.
pub fn fast_blur_texture(
    source: &Texture,
    logical_width: f64,
    logical_height: f64,
    radius: f64,
    scale: f64,
) -> sk::Bitmap {
    let weights = fast_blur_weights(radius);
    let levels = weights.iter().rposition(|&weight| weight > 0.0).unwrap_or(0);
    // The first level item is the effect's size rounded up to multiples of
    // 32; its texture is the source's own, so the passes start at the
    // second.
    let mut item_width = (logical_width / 32.0 - 1e-9).ceil() * 32.0;
    let mut item_height = (logical_height / 32.0 - 1e-9).ceil() * 32.0;
    let mut blurs: Vec<Texture> = Vec::new();
    for i in 0..levels {
        item_width /= 2.0;
        item_height /= 2.0;
        let level = fast_blur_pass(if i == 0 { source } else { blurs.last().unwrap() }, item_width, item_height, scale);
        blurs.push(level);
    }
    composite(source, &blurs, &weights, 0, source.height)
}

/// The view and its children as they paint, flat: opacity, then the view's
/// own clip of its children around its own paint too, without transforms.
pub(crate) fn paint_flat(view: &Rc<dyn View>, painter: &mut Painter) {
    let core = view.core();
    if !core.is_visible() || core.opacity() <= 0.0 {
        return;
    }
    painter.save();
    painter.multiply_opacity(core.opacity());
    painter.translate(core.geometry().top_left());
    if core.clips_children() {
        painter.clip(core.local_rect());
    }
    view.paint(painter);
    for child in core.children() {
        paint_flat(&child, painter);
    }
    painter.restore();
}

/// The view and its children drawn alone, as for a drag image: device
/// pixels at the scale, transparent around them, moved by `shift` logical
/// pixels (a fraction of a device pixel lands text on the rows it takes in
/// place). Premultiplied BGRA.
pub(crate) fn grab_view(view: &Rc<dyn View>, scale: f64, shift: PointF) -> Option<sk::Image> {
    let geometry = view.core().geometry();
    let width = (geometry.width * scale).ceil() as i32;
    let height = (geometry.height * scale).ceil() as i32;
    if width <= 0 || height <= 0 {
        return None;
    }
    let info = ImageInfo::new((width, height), ColorType::BGRA8888, AlphaType::Premul, None);
    let properties = TextContext::current().surface_props(false);
    let mut surface = sk::surfaces::raster(&info, None, Some(&properties))?;
    surface.canvas().clear(sk::Color::TRANSPARENT);
    {
        let mut painter = Painter::new(surface.canvas(), scale);
        painter.translate(PointF::new(shift.x - geometry.x, shift.y - geometry.y));
        paint_flat(view, &mut painter);
    }
    Some(surface.image_snapshot())
}

/// The blurred image and what it was made for.
#[derive(Default)]
struct Cache {
    image: Option<sk::Image>,
    scale: f64,
    size: SizeF,
    phase: PointF,
    stale: bool,
}

/// A copy of a view blurred by the fast blur (radius in logical pixels,
/// without a transparent border): the content is drawn into a texture the
/// size of this view (whole logical pixels, then the device pixel ratio),
/// and the blur stays inside it, the edges clamped. Shown at this view's
/// opacity; the content itself is not shown: it lives in the tree under an
/// empty clip, so the window lays it out. Call
/// [`FastBlurredCopy::content_changed`] after changing it.
pub struct FastBlurredCopy {
    core: ViewCore,
    radius: Cell<f64>,
    holder: Rc<Container>,
    content: RefCell<Option<Rc<dyn View>>>,
    cache: RefCell<Cache>,
}

impl FastBlurredCopy {
    pub fn new(radius: f64) -> Rc<FastBlurredCopy> {
        let holder = Container::new();
        holder.core().set_clips_children(true);
        let view = new_view(|core| FastBlurredCopy {
            core,
            radius: Cell::new(radius),
            holder: holder.clone(),
            content: RefCell::new(None),
            cache: RefCell::new(Cache { stale: true, ..Cache::default() }),
        });
        view.core.add_child(holder);
        view
    }

    /// The content fills this view; give it children placed as the item's.
    pub fn set_content<T: View>(&self, content: Rc<T>) -> Rc<T> {
        self.set_content_view(Some(content.clone()));
        content
    }

    pub fn set_content_view(&self, content: Option<Rc<dyn View>>) {
        if let Some(old) = self.content.replace(content.clone()) {
            self.holder.core().take_child(&old);
        }
        if let Some(content) = content {
            self.holder.core().add_child(content);
        }
        self.content_changed();
        self.core.request_layout();
    }

    pub fn content(&self) -> Option<Rc<dyn View>> {
        self.content.borrow().clone()
    }

    pub fn content_changed(&self) {
        self.cache.borrow_mut().stale = true;
        self.core.request_paint();
    }

    pub fn radius(&self) -> f64 {
        self.radius.get()
    }

    pub fn set_radius(&self, radius: f64) {
        if self.radius.replace(radius) == radius {
            return;
        }
        self.content_changed();
    }
}

impl View for FastBlurredCopy {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    fn layout(&self) {
        self.holder.core().set_geometry(RectF::default());
        if let Some(content) = self.content() {
            content.core().set_geometry(self.core.local_rect());
        }
        self.cache.borrow_mut().stale = true;
    }

    fn paint(&self, painter: &mut Painter) {
        let Some(content) = self.content() else { return };
        let scale = painter.scale();
        let size = self.core.geometry().size();
        if size.width <= 0.0 || size.height <= 0.0 {
            return;
        }
        // The image lands on whole device pixels; the content is drawn into
        // it at the remainder, so its text rounds onto the rows it would in
        // place.
        let origin = painter.offset();
        let left = (origin.x * scale).round();
        let top = (origin.y * scale).round();
        let phase = PointF::new(origin.x - left / scale, origin.y - top / scale);
        let mut cache = self.cache.borrow_mut();
        if cache.stale || cache.image.is_none() || scale != cache.scale || size != cache.size || phase != cache.phase
        {
            cache.stale = false;
            cache.scale = scale;
            cache.size = size;
            cache.phase = phase;
            cache.image = None;
            // The texture is the item's: whole logical pixels, then the
            // scale.
            let width = texture_length(size.width, scale);
            let height = texture_length(size.height, scale);
            let mut texture = Bitmap::new(width, height, Format::Argb32Premultiplied);
            if let Some(grabbed) = grab_view(&content, scale, phase) {
                if let Some(pixmap) = grabbed.peek_pixels() {
                    let (bytes, row_bytes) = (pixmap.bytes().unwrap_or_default(), pixmap.row_bytes());
                    let columns = width.min(grabbed.width()) as usize * 4;
                    for y in 0..height.min(grabbed.height()) {
                        let from = y as usize * row_bytes;
                        texture.scan_line_mut(y)[..columns].copy_from_slice(&bytes[from..from + columns]);
                    }
                }
            }
            // Drawn from 0xAARRGGBB pixels, as the image the toolkit always
            // made: Skia blends another channel order through another
            // pipeline, a level off now and then.
            let blurred = fast_blur(&texture, size.width, size.height, self.radius.get(), scale);
            cache.image = blurred.to_sk_image();
        }
        let Some(image) = cache.image.as_ref() else { return };
        let mut paint = sk::Paint::default();
        paint.set_alpha_f(painter.opacity() as f32);
        painter.canvas().draw_image(image, (left as f32, top as f32), Some(&paint));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn weights_follow_the_radius() {
        let weights = fast_blur_weights(6.0);
        assert!((weights[0] - 0.447).abs() < 0.001);
        assert!((weights[1] - 0.380).abs() < 0.001);
        assert!((weights[2] - 0.173).abs() < 0.001);
        assert_eq!(weights[3], 0.0);
        // No radius: the source alone.
        assert_eq!(fast_blur_weights(0.0)[0], 1.0);
    }

    fn data_path(name: &str) -> String {
        format!("{}/tests/data/fast_blur/{name}", env!("CARGO_MANIFEST_DIR"))
    }

    // The references are the effect's own output on a 106 x 40 item, its
    // source black text, a bar and a dot, rendered on the GPU at each scale
    // and kept as the result's alpha (the source is black, so that is all
    // of it).
    #[test]
    fn matches_the_effect() {
        for scale in [1.0, 1.5, 2.0] {
            for radius in [6, 20, 48] {
                let source = Bitmap::decode_file(&data_path(&format!("source@{scale:.1}.png")));
                let reference = Bitmap::decode_file(&data_path(&format!("radius{radius}@{scale:.1}.png")));
                assert!(!source.is_null() && !reference.is_null());
                // Black at the grey's coverage.
                let mut texture = Bitmap::new(source.width(), source.height(), Format::Argb32Premultiplied);
                for y in 0..source.height() {
                    for x in 0..source.width() {
                        texture.set_pixel(x, y, (source.pixel(x, y) & 0xff) << 24);
                    }
                }
                let result = fast_blur(&texture, 106.0, 40.0, f64::from(radius), scale);
                assert_eq!((result.width(), result.height()), (reference.width(), reference.height()));
                // The GPU filters with a coarser fraction than the CPU: a
                // level now and then rounds to the next value, never
                // further.
                let mut differing = 0;
                let mut largest = 0;
                for y in 0..result.height() {
                    for x in 0..result.width() {
                        let difference =
                            (i32::from(result.alpha(x, y)) - (reference.pixel(x, y) & 0xff) as i32).abs();
                        largest = largest.max(difference);
                        differing += i32::from(difference > 0);
                    }
                }
                assert!(largest <= 1, "radius {radius} at {scale}: off by {largest}");
                assert!(
                    differing < result.width() * result.height() / 12,
                    "radius {radius} at {scale}: {differing} differ"
                );
            }
        }
    }
}
