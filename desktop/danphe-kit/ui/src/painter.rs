// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Drawing in logical pixels onto a Skia canvas in device pixels. Every
//! edge is rounded to the device grid at its absolute position, each edge
//! on its own, so boxes that share a logical edge share a device edge and
//! nothing straddles a pixel; line widths are given in device pixels.
//! Paths, smooth rectangles and images are the exceptions: they are drawn
//! where they lie, antialiased.

use skia_safe::{self as sk, Canvas, Paint, Rect as SkRect};

use crate::geometry::{Color, PointF, Rect, RectF};
use crate::path::{LineCap, LineJoin, LinearGradient, Path, sk_cap, sk_join};
use crate::shapes::{self, RoundedShapeSpec, rounded_rect_path};
use crate::theme::Theme;

/// The shape of rounded corners.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Hash)]
pub enum Corners {
    /// Quarter circles: controls.
    #[default]
    Circular,
    /// Curving in smoothly from the edges, as the compositor rounds
    /// windows: large panels.
    Continuous,
}

/// The corners rounded shapes take unless something chooses: the theme's.
pub fn theme_corners() -> Corners {
    if Theme::with(|theme| theme.continuous_corners) { Corners::Continuous } else { Corners::Circular }
}

/// A rounded rect's shape. With an `inset` the outline is the parallel
/// curve of the rect's own shape that far inside it (outside when
/// negative), which keeps frames, focus rings and thumbnails concentric
/// even with continuous corners.
#[derive(Copy, Clone, Debug, Default, PartialEq)]
pub struct RoundedShape {
    pub radius: f64,
    pub inset: f64,
    pub corners: Corners,
}

impl RoundedShape {
    pub const fn new(radius: f64, inset: f64, corners: Corners) -> Self {
        RoundedShape { radius, inset, corners }
    }
}

#[derive(Copy, Clone)]
struct State {
    offset: PointF,
    opacity: f64,
}

pub struct Painter<'a> {
    canvas: &'a Canvas,
    scale: f64,
    offset: PointF,
    opacity: f64,
    saved: Vec<State>,
    damage: Option<&'a sk::Region>,
}

impl<'a> Painter<'a> {
    /// `scale` device pixels to a logical one.
    pub fn new(canvas: &'a Canvas, scale: f64) -> Self {
        Painter { canvas, scale, offset: PointF::default(), opacity: 1.0, saved: Vec::new(), damage: None }
    }

    /// The device pixels this frame repaints, untransformed, which
    /// [`clip_rects`](Painter::clip_rects) splits the clip by.
    pub(crate) fn set_damage(&mut self, damage: Option<&'a sk::Region>) {
        self.damage = damage;
    }

    pub fn canvas(&self) -> &'a Canvas {
        self.canvas
    }

    pub fn scale(&self) -> f64 {
        self.scale
    }

    /// Where logical (0, 0) is, in logical pixels from the canvas origin.
    pub fn offset(&self) -> PointF {
        self.offset
    }

    pub fn opacity(&self) -> f64 {
        self.opacity
    }

    /// Multiplies into everything drawn from here on.
    pub fn multiply_opacity(&mut self, opacity: f64) {
        self.opacity *= opacity;
    }

    /// Saves the offset, the opacity and the canvas's clip and matrix.
    pub fn save(&mut self) {
        self.saved.push(State { offset: self.offset, opacity: self.opacity });
        self.canvas.save();
    }

    pub fn restore(&mut self) {
        if let Some(state) = self.saved.pop() {
            self.offset = state.offset;
            self.opacity = state.opacity;
            self.canvas.restore();
        }
    }

    pub fn translate(&mut self, by: PointF) {
        self.offset += by;
    }

    /// Turns what is drawn from here on by `degrees` clockwise about
    /// `centre`, in logical pixels; between [`save`](Painter::save) and
    /// [`restore`](Painter::restore). Edges are still snapped before the
    /// turn, so turn only smooth content: images and paths.
    pub fn rotate(&mut self, degrees: f64, centre: PointF) {
        let pivot = sk::Point::new(
            ((self.offset.x + centre.x) * self.scale) as f32,
            ((self.offset.y + centre.y) * self.scale) as f32,
        );
        self.canvas.rotate(degrees as f32, Some(pivot));
    }

    /// A logical coordinate, already offset, on the device grid as a GPU
    /// fills a plain rectangle: a pixel is covered when its centre is, so an
    /// edge through a pixel centre goes to the lower side.
    pub fn to_device(&self, logical: f64) -> i32 {
        (logical * self.scale - 0.5).ceil() as i32
    }

    /// A logical rect, offset, in whole device pixels, each edge on its own.
    pub fn device_rect(&self, rect: RectF) -> Rect {
        let left = self.to_device(self.offset.x + rect.x);
        let top = self.to_device(self.offset.y + rect.y);
        let right = self.to_device(self.offset.x + rect.right());
        let bottom = self.to_device(self.offset.y + rect.bottom());
        Rect::new(left, top, right - left, bottom - top)
    }

    /// The whole device pixels a logical border width takes, at least one.
    pub fn border_width(&self, logical: f64) -> i32 {
        ((logical * self.scale).round() as i32).max(1)
    }

    /// A rect as rounded shapes and icons snap: the first edge on the next
    /// whole device pixel, and as many pixels as the rect encloses, at least
    /// one.
    pub fn snapped_rect(&self, rect: RectF) -> Rect {
        const SLACK: f64 = 1e-4;
        let snap = |begin: f64, extent: f64| {
            ((begin * self.scale - SLACK).ceil() as i32, ((extent * self.scale + SLACK).floor() as i32).max(1))
        };
        let (x, width) = snap(self.offset.x + rect.x, rect.width);
        let (y, height) = snap(self.offset.y + rect.y, rect.height);
        Rect::new(x, y, width, height)
    }

    /// Intersects the clip with the rect, its edges on device pixels.
    pub fn clip(&mut self, rect: RectF) {
        self.canvas.clip_rect(sk_rect(self.device_rect(rect)), None, false);
    }

    /// Intersects the clip with a rounded rect, antialiased, the rect
    /// snapped as shapes are: for content cut to a card's or a thumbnail's
    /// corners.
    pub fn clip_rounded_rect(&mut self, rect: RectF, radius: f64, corners: Corners) {
        let device = sk_rect(self.snapped_rect(rect));
        let r = (radius * self.scale) as f32;
        match corners {
            Corners::Continuous => {
                self.canvas.clip_path(&rounded_rect_path(&device, r as f64, true), sk::ClipOp::Intersect, true);
            }
            Corners::Circular => {
                self.canvas.clip_rrect(sk::RRect::new_rect_xy(device, r, r), sk::ClipOp::Intersect, true);
            }
        }
    }

    /// Where anything drawn can still show: the clip's bounds in logical
    /// pixels from the offset.
    pub fn clip_bounds(&self) -> RectF {
        let device = self.untransformed_clip();
        RectF::new(
            device.left as f64 / self.scale - self.offset.x,
            device.top as f64 / self.scale - self.offset.y,
            device.width() as f64 / self.scale,
            device.height() as f64 / self.scale,
        )
    }

    /// The separate parts of the clip a frame repaints, in the same
    /// coordinates as [`clip_bounds`](Painter::clip_bounds): the clip's
    /// bounds when it is one part.
    pub fn clip_rects(&self) -> Vec<RectF> {
        let Some(damage) = self.damage else {
            return vec![self.clip_bounds()];
        };
        let mut parts = damage.clone();
        parts.op_rect(self.untransformed_clip(), sk::region::RegionOp::Intersect);
        // A region keeps its rects in horizontal bands, cutting a column at every
        // band another part starts or ends; the columns are joined again.
        let mut columns: Vec<sk::IRect> = Vec::new();
        let mut it = sk::region::Iterator::new(&parts);
        while !it.is_done() {
            let rect = *it.rect();
            if let Some(above) = columns
                .iter_mut()
                .find(|column| column.left == rect.left && column.right == rect.right && column.bottom == rect.top)
            {
                above.bottom = rect.bottom;
            } else {
                columns.push(rect);
            }
            it.next();
        }
        columns
            .into_iter()
            .map(|device| {
                RectF::new(
                    device.left as f64 / self.scale - self.offset.x,
                    device.top as f64 / self.scale - self.offset.y,
                    device.width() as f64 / self.scale,
                    device.height() as f64 / self.scale,
                )
            })
            .collect()
    }

    /// The clip in the painter's device pixels, before any matrix the
    /// canvas itself carries.
    fn untransformed_clip(&self) -> sk::IRect {
        let device = self.canvas.device_clip_bounds().unwrap_or_default();
        match self.canvas.local_to_device_as_3x3().invert() {
            Some(inverse) => sk::RoundOut::round_out(&inverse.map_rect(SkRect::from_irect(device)).0),
            None => device,
        }
    }

    /// Fills the device pixels the rect covers, not antialiased.
    pub fn fill_rect(&mut self, rect: RectF, color: Color) {
        self.canvas.draw_rect(sk_rect(self.device_rect(rect)), &paint(color, self.opacity, false));
    }

    /// The rounded rect most controls are drawn with: the shape snapped,
    /// its inset and a border of `border_width` logical pixels in whole
    /// device pixels (at least one), and only the corners antialiased. The
    /// border lies inside the outline.
    pub fn draw_rounded_rect(
        &mut self,
        rect: RectF,
        shape: RoundedShape,
        fill: Color,
        border_width: f64,
        border: Color,
    ) {
        let paints_fill = fill.a > 0;
        let paints_border = border_width > 0.0 && border.a > 0;
        if rect.width <= 0.0 || rect.height <= 0.0 || (!paints_fill && !paints_border) {
            return;
        }
        // The outer shape snaps, so a ring around a field lands where the
        // field does; the inset and the border are whole pixels.
        let inset = (shape.inset * self.scale).round();
        let border_pixels = if border_width > 0.0 { (border_width * self.scale).round().max(1.0) } else { 0.0 };
        let outer = RectF::new(
            rect.x - shape.inset,
            rect.y - shape.inset,
            rect.width + 2.0 * shape.inset,
            rect.height + 2.0 * shape.inset,
        );
        let snapped = self.snapped_rect(outer);
        let quad = sk::IRect::from_xywh(snapped.x, snapped.y, snapped.width, snapped.height);
        let quad = sk::IRect::new(
            quad.left + inset as i32,
            quad.top + inset as i32,
            quad.right - inset as i32,
            quad.bottom - inset as i32,
        );
        let border = if paints_border { border } else { Color::TRANSPARENT };
        shapes::draw_rounded_shape(
            self.canvas,
            &RoundedShapeSpec {
                quad,
                radius: (shape.radius.max(0.0) * self.scale) as f32,
                inset: inset as f32,
                border_width: border_pixels as f32,
                continuous: shape.corners == Corners::Continuous,
                fill: premultiplied(fill, self.opacity),
                border: premultiplied(border, self.opacity),
            },
        );
    }

    pub fn fill_rounded_rect(&mut self, rect: RectF, radius: f64, color: Color, corners: Corners) {
        self.draw_rounded_rect(rect, RoundedShape::new(radius, 0.0, corners), color, 0.0, Color::TRANSPARENT);
    }

    /// The rect snapped as shapes are, filled with the gradient, its
    /// outline antialiased.
    pub fn fill_rounded_rect_with_gradient(
        &mut self,
        rect: RectF,
        radius: f64,
        gradient: &LinearGradient,
        corners: Corners,
    ) {
        let Some(paint) = self.gradient_paint(gradient) else {
            return;
        };
        let device = sk_rect(self.snapped_rect(rect));
        let r = (radius * self.scale) as f32;
        match corners {
            Corners::Continuous => {
                self.canvas.draw_path(&rounded_rect_path(&device, r as f64, true), &paint);
            }
            Corners::Circular => {
                self.canvas.draw_rrect(sk::RRect::new_rect_xy(device, r, r), &paint);
            }
        }
    }

    /// A rounded rect as the switch, the slider handle and the scroll bar
    /// draw it: antialiased where it lies, not snapped, with a border of
    /// `border_width` logical pixels inside its outline.
    pub fn draw_smooth_rectangle(&mut self, rect: RectF, radius: f64, fill: Color, border_width: f64, border: Color) {
        if rect.width <= 0.0 || rect.height <= 0.0 {
            return;
        }
        let shorter = rect.width.min(rect.height);
        // Half a pixel of radius or less draws square corners.
        if (shorter * 0.4999).min(radius) > 0.5 {
            shapes::draw_smooth_rounded_rectangle(
                self.canvas,
                rect.translated(self.offset),
                radius,
                self.scale,
                fill,
                if border.a > 0 { border_width } else { 0.0 },
                border,
                self.opacity as f32,
            );
            return;
        }
        let device = SkRect::from_xywh(
            ((self.offset.x + rect.x) * self.scale) as f32,
            ((self.offset.y + rect.y) * self.scale) as f32,
            (rect.width * self.scale) as f32,
            (rect.height * self.scale) as f32,
        );
        let r = (radius.clamp(0.0, shorter / 2.0) * self.scale) as f32;
        let outer = sk::RRect::new_rect_xy(device, r, r);
        let width = (border_width.max(0.0) * self.scale) as f32;
        if width <= 0.0 || border.a == 0 {
            self.canvas.draw_rrect(outer, &paint(fill, self.opacity, true));
            return;
        }
        let inner_radius = (r - width).max(0.0);
        let inner = sk::RRect::new_rect_xy(device.with_inset((width, width)), inner_radius, inner_radius);
        if fill.a > 0 {
            self.canvas.draw_rrect(inner, &paint(fill, self.opacity, true));
        }
        self.canvas.draw_drrect(outer, inner, &paint(border, self.opacity, true));
    }

    /// Exactly the device pixels given, for shapes centred by their own
    /// rules.
    pub fn fill_device_rounded_rect(&mut self, rect: Rect, radius_px: f64, color: Color) {
        let r = radius_px as f32;
        self.canvas.draw_rrect(sk::RRect::new_rect_xy(sk_rect(rect), r, r), &paint(color, self.opacity, true));
    }

    /// An antialiased border of any width inside exactly the device pixels
    /// given.
    pub fn stroke_device_rounded_rect(&mut self, rect: Rect, radius_px: f64, color: Color, width_px: f64) {
        let mut pen = paint(color, self.opacity, true);
        pen.set_style(sk::PaintStyle::Stroke);
        pen.set_stroke_width(width_px as f32);
        let half = (width_px / 2.0) as f32;
        let r = (radius_px as f32 - half).max(0.0);
        self.canvas.draw_rrect(sk::RRect::new_rect_xy(sk_rect(rect).with_inset((half, half)), r, r), &pen);
    }

    /// A border of `width_px` whole device pixels inside the rect, as
    /// [`draw_rounded_rect`](Painter::draw_rounded_rect) draws one.
    pub fn stroke_rounded_rect(&mut self, rect: RectF, radius: f64, color: Color, width_px: i32, corners: Corners) {
        let shape = RoundedShape::new(radius, 0.0, corners);
        self.draw_rounded_rect(rect, shape, Color::TRANSPARENT, width_px as f64 / self.scale, color);
    }

    /// The ellipse inside the device pixels the rect covers, antialiased.
    pub fn fill_ellipse(&mut self, rect: RectF, color: Color) {
        self.canvas.draw_oval(sk_rect(self.device_rect(rect)), &paint(color, self.opacity, true));
    }

    /// How far beyond its rect a shadow blurred by `sigma` shows.
    pub fn shadow_reach(sigma: f64) -> f64 {
        3.0 * sigma
    }

    /// A blurred copy of the rounded rect under what is drawn next, moved
    /// by `offset`; `sigma` in logical pixels.
    pub fn draw_shadow(&mut self, rect: RectF, radius: f64, sigma: f64, color: Color, offset: PointF) {
        let mut shadow = paint(color, self.opacity, true);
        shadow.set_mask_filter(sk::MaskFilter::blur(sk::BlurStyle::Normal, (sigma * self.scale) as f32, None));
        let r = (radius * self.scale) as f32;
        let device = sk_rect(self.device_rect(rect.translated(offset)));
        self.canvas.draw_rrect(sk::RRect::new_rect_xy(device, r, r), &shadow);
    }

    /// The shadow only outside the snapped rounded rect, so a translucent
    /// fill drawn over it keeps its own colour.
    pub fn draw_outer_shadow(
        &mut self,
        rect: RectF,
        radius: f64,
        corners: Corners,
        sigma: f64,
        color: Color,
        offset: PointF,
    ) {
        let continuous = corners == Corners::Continuous;
        let r = (radius * self.scale) as f32 as f64;
        let shape = sk_rect(self.snapped_rect(rect));
        let moved = shape.with_offset(((offset.x * self.scale) as f32, (offset.y * self.scale) as f32));
        let mut shadow = paint(color, self.opacity, true);
        shadow.set_mask_filter(sk::MaskFilter::blur(sk::BlurStyle::Normal, (sigma * self.scale) as f32, None));

        self.canvas.save();
        self.canvas.clip_path(&rounded_rect_path(&shape, r, continuous), sk::ClipOp::Difference, true);
        self.canvas.draw_path(&rounded_rect_path(&moved, r, continuous), &shadow);
        self.canvas.restore();
    }

    /// A line `width_px` device pixels thick below `y`, from `x` over
    /// `width`, its ends on device pixels.
    pub fn draw_horizontal_line(&mut self, x: f64, y: f64, width: f64, color: Color, width_px: i32) {
        let left = self.to_device(self.offset.x + x);
        let right = self.to_device(self.offset.x + x + width);
        let top = self.to_device(self.offset.y + y);
        let line = sk_rect(Rect::new(left, top, right - left, width_px));
        self.canvas.draw_rect(line, &paint(color, self.opacity, false));
    }

    /// A line `width_px` device pixels thick right of `x`, from `y` over
    /// `height`, its ends on device pixels.
    pub fn draw_vertical_line(&mut self, x: f64, y: f64, height: f64, color: Color, width_px: i32) {
        let left = self.to_device(self.offset.x + x);
        let top = self.to_device(self.offset.y + y);
        let bottom = self.to_device(self.offset.y + y + height);
        let line = sk_rect(Rect::new(left, top, width_px, bottom - top));
        self.canvas.draw_rect(line, &paint(color, self.opacity, false));
    }

    /// An antialiased line with round caps, not snapped, for glyph-like
    /// strokes.
    pub fn draw_line(&mut self, from: PointF, to: PointF, color: Color, width_px: f64) {
        let mut pen = paint(color, self.opacity, true);
        pen.set_style(sk::PaintStyle::Stroke);
        pen.set_stroke_width(width_px as f32);
        pen.set_stroke_cap(sk::PaintCap::Round);
        let device = |point: PointF| {
            sk::Point::new(
                ((self.offset.x + point.x) * self.scale) as f32,
                ((self.offset.y + point.y) * self.scale) as f32,
            )
        };
        self.canvas.draw_line(device(from), device(to), &pen);
    }

    /// The image pixel for pixel with its top left at device pixel (x, y).
    pub fn draw_image_at(&mut self, image: &sk::Image, x: i32, y: i32) {
        let mut faded = Paint::default();
        faded.set_alpha_f(self.opacity as f32);
        self.canvas.draw_image_with_sampling_options(
            image,
            (x as f32, y as f32),
            sk::SamplingOptions::default(),
            Some(&faded),
        );
    }

    /// The image scaled smoothly into the device pixels the rect covers;
    /// averaged across mipmaps when it shrinks.
    pub fn draw_image(&mut self, image: &sk::Image, rect: RectF) {
        let device = self.device_rect(rect);
        if device.width <= 0 || device.height <= 0 {
            return;
        }
        let mut faded = Paint::default();
        faded.set_alpha_f(self.opacity as f32);
        let shrinks = device.width < image.width() || device.height < image.height();
        let mipmaps = if shrinks { sk::MipmapMode::Linear } else { sk::MipmapMode::None };
        let sampling = sk::SamplingOptions::new(sk::FilterMode::Linear, mipmaps);
        self.canvas.draw_image_rect_with_sampling_options(image, None, sk_rect(device), sampling, &faded);
    }

    /// Fills the path, antialiased and not snapped.
    pub fn fill_path(&mut self, path: &Path, color: Color) {
        self.canvas.draw_path(&self.device_path(path), &paint(color, self.opacity, true));
    }

    pub fn fill_path_with_gradient(&mut self, path: &Path, gradient: &LinearGradient) {
        if let Some(paint) = self.gradient_paint(gradient) {
            self.canvas.draw_path(&self.device_path(path), &paint);
        }
    }

    /// Strokes the path with a pen `width` logical pixels wide,
    /// antialiased. The usual cap and join are round.
    pub fn stroke_path(&mut self, path: &Path, color: Color, width: f64, cap: LineCap, join: LineJoin) {
        let mut pen = paint(color, self.opacity, true);
        pen.set_style(sk::PaintStyle::Stroke);
        pen.set_stroke_width((width * self.scale) as f32);
        pen.set_stroke_cap(sk_cap(cap));
        pen.set_stroke_join(sk_join(join));
        self.canvas.draw_path(&self.device_path(path), &pen);
    }

    /// The SVG file drawn at the device size of the rect, which it fills,
    /// centred and keeping its aspect. With a tint, a single-colour
    /// drawing takes the tint wherever it has coverage.
    pub fn draw_svg(&mut self, file: impl AsRef<std::path::Path>, rect: RectF, tint: Option<Color>) {
        let device = self.device_rect(rect);
        if device.width <= 0 || device.height <= 0 {
            return;
        }
        let Some(path) = file.as_ref().to_str() else { return };
        let image = crate::icon::IconLoader::with(|icons| icons.svg(path, device.width, device.height, tint));
        if let Some(image) = image {
            self.draw_image_at(&image, device.x, device.y);
        }
    }

    /// The path in device pixels, mapped in double precision.
    fn device_path(&self, path: &Path) -> sk::Path {
        let (scale, offset) = (self.scale, self.offset);
        path.to_sk_path_mapped(|point| PointF::new((offset.x + point.x) * scale, (offset.y + point.y) * scale))
    }

    /// An antialiased fill with the gradient, placed in device pixels; none
    /// for a gradient without colours.
    fn gradient_paint(&self, gradient: &LinearGradient) -> Option<Paint> {
        if gradient.stops.is_empty() {
            return None;
        }
        let colors: Vec<sk::Color4f> = gradient
            .stops
            .iter()
            .map(|stop| {
                let mut color = sk::Color4f::from(sk::Color::new(stop.color.argb()));
                color.a *= self.opacity as f32;
                color
            })
            .collect();
        let positions: Vec<f32> = gradient.stops.iter().map(|stop| stop.position as f32).collect();
        let device = |point: PointF| {
            sk::Point::new(
                ((self.offset.x + point.x) * self.scale) as f32,
                ((self.offset.y + point.y) * self.scale) as f32,
            )
        };
        let spec = sk::gradient::Colors::new(&colors, Some(&positions), sk::TileMode::Clamp, None);
        let shader = sk::gradient::shaders::linear_gradient(
            (device(gradient.start), device(gradient.end)),
            &sk::gradient::Gradient::new(spec, sk::gradient::Interpolation::default()),
            None,
        );
        let mut paint = Paint::default();
        paint.set_anti_alias(true);
        paint.set_shader(shader);
        Some(paint)
    }
}

pub(crate) fn sk_rect(rect: Rect) -> SkRect {
    SkRect::from_xywh(rect.x as f32, rect.y as f32, rect.width as f32, rect.height as f32)
}

/// A paint of `color` with its alpha times `opacity`, in eight bits as the
/// colour is, antialiased or not.
pub(crate) fn paint(color: Color, opacity: f64, antialias: bool) -> Paint {
    let mut paint = Paint::default();
    paint.set_color(sk::Color::new(color.with_alpha(color.a as f64 / 255.0 * opacity).argb()));
    paint.set_anti_alias(antialias);
    paint
}

/// The colour in floating point, premultiplied by its alpha times
/// `opacity`, as the rounded shapes take it.
pub(crate) fn premultiplied(color: Color, opacity: f64) -> sk::Color4f {
    let a = (color.a as f64 / 255.0 * opacity) as f32;
    let channel = |value: u8| (value as f64 / 255.0) as f32 * a;
    sk::Color4f::new(channel(color.r), channel(color.g), channel(color.b), a)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geometry::SizeF;

    const WHITE: Color = Color::rgb(0xFFFFFF);
    const RED: Color = Color::rgb(0xFF0000);
    const BLUE: Color = Color::rgb(0x0000FF);

    /// A drawing grabbed from a raster surface, as a window grabs itself.
    struct Grab {
        width: i32,
        height: i32,
        bytes: Vec<u8>,
    }

    impl Grab {
        /// Unpremultiplied; the background is opaque.
        fn pixel(&self, x: i32, y: i32) -> Color {
            let i = ((y * self.width + x) * 4) as usize;
            let b = &self.bytes[i..i + 4];
            Color::new(b[2], b[1], b[0], b[3])
        }
    }

    fn render(scale: f64, size: SizeF, background: Color, draw: impl FnOnce(&mut Painter)) -> Grab {
        let width = (size.width * scale).round() as i32;
        let height = (size.height * scale).round() as i32;
        let mut surface = sk::surfaces::raster_n32_premul((width, height)).expect("a raster surface");
        surface.canvas().clear(sk::Color::new(background.argb()));
        let mut painter = Painter::new(surface.canvas(), scale);
        draw(&mut painter);
        let info = surface.image_info();
        let mut bytes = vec![0u8; info.compute_min_byte_size()];
        assert!(surface.read_pixels(&info, &mut bytes, info.min_row_bytes(), (0, 0)));
        Grab { width, height, bytes }
    }

    fn render_square(scale: f64, draw: impl FnOnce(&mut Painter)) -> Grab {
        render(scale, SizeF::new(100.0, 100.0), WHITE, draw)
    }

    fn near(a: Color, b: Color, tolerance: i32) -> bool {
        (a.r as i32 - b.r as i32).abs() <= tolerance
            && (a.g as i32 - b.g as i32).abs() <= tolerance
            && (a.b as i32 - b.b as i32).abs() <= tolerance
    }

    #[test]
    fn fills_and_strokes_paths() {
        let image = render_square(1.0, |painter| {
            let mut triangle = Path::new();
            triangle.move_to(PointF::new(10.0, 10.0));
            triangle.line_to(PointF::new(60.0, 10.0));
            triangle.line_to(PointF::new(10.0, 60.0));
            triangle.close();
            painter.fill_path(&triangle, RED);
            let mut line = Path::new();
            line.move_to(PointF::new(20.0, 80.0));
            line.cubic_to(PointF::new(40.0, 70.0), PointF::new(60.0, 90.0), PointF::new(90.0, 80.0));
            painter.stroke_path(&line, BLUE, 4.0, LineCap::Round, LineJoin::Round);
        });
        assert!(near(image.pixel(20, 20), RED, 2));
        assert!(near(image.pixel(55, 55), WHITE, 2));
        assert!(near(image.pixel(20, 80), BLUE, 40));
        assert!(near(image.pixel(90, 95), WHITE, 2));
    }

    #[test]
    fn fills_with_a_vertical_gradient() {
        for scale in [1.0, 1.5] {
            let image = render_square(scale, |painter| {
                let rect = RectF::new(0.0, 0.0, 100.0, 100.0);
                let gradient = LinearGradient::vertical(rect, RED, BLUE);
                painter.fill_rounded_rect_with_gradient(rect, 0.0, &gradient, Corners::Circular);
            });
            let bottom = image.height - 1;
            assert!(near(image.pixel(50, 0), RED, 6));
            assert!(near(image.pixel(50, bottom), BLUE, 6));
            let middle = image.pixel(50, image.height / 2);
            assert!((middle.r as i32 - 128).abs() <= 6 && (middle.b as i32 - 128).abs() <= 6, "{middle:?}");
        }
    }

    #[test]
    fn clips_to_rounded_corners() {
        for corners in [Corners::Circular, Corners::Continuous] {
            let image = render_square(1.0, |painter| {
                painter.save();
                painter.clip_rounded_rect(RectF::new(10.0, 10.0, 80.0, 80.0), 20.0, corners);
                painter.fill_rect(RectF::new(0.0, 0.0, 100.0, 100.0), RED);
                painter.restore();
                // Restored: the clip is gone.
                painter.fill_rect(RectF::new(0.0, 95.0, 5.0, 5.0), BLUE);
            });
            assert!(near(image.pixel(11, 11), WHITE, 2));
            assert!(near(image.pixel(50, 11), RED, 2));
            assert!(near(image.pixel(50, 50), RED, 2));
            assert!(near(image.pixel(5, 50), WHITE, 2));
            assert!(near(image.pixel(2, 97), BLUE, 0));
        }
    }

    #[test]
    fn snaps_shapes_to_the_pixel_grid() {
        let mut surface = sk::surfaces::raster_n32_premul((10, 10)).expect("a raster surface");
        let painter = Painter::new(surface.canvas(), 1.5);
        // The first edge on the next whole pixel, as many pixels as the
        // rect encloses.
        assert_eq!(painter.snapped_rect(RectF::new(10.33, 10.5, 180.0, 42.0)), Rect::new(16, 16, 270, 63));
        assert_eq!(painter.snapped_rect(RectF::new(0.4, 0.0, 10.2, 0.2)), Rect::new(1, 0, 15, 1));
        // Plain rects: an edge through a pixel centre goes to the lower side.
        assert_eq!(painter.to_device(1.0), 1);
        assert_eq!(painter.device_rect(RectF::new(1.0, 0.0, 1.0, 3.0)), Rect::new(1, 0, 2, 4));
        assert_eq!(painter.border_width(0.2), 1);
        assert_eq!(painter.border_width(1.0), 2);
    }

    /// Top-left corners of white cards on #EEEEEE at 150%, as the toolkit
    /// has always drawn them.
    #[test]
    fn rounded_rect_corners_match_the_reference() {
        const CONTINUOUS: [[u8; 8]; 8] = [
            [238, 238, 238, 238, 238, 238, 238, 238],
            [238, 238, 238, 238, 238, 238, 238, 238],
            [238, 238, 238, 238, 238, 238, 238, 238],
            [238, 238, 238, 238, 238, 238, 238, 240],
            [238, 238, 238, 238, 238, 238, 243, 254],
            [238, 238, 238, 238, 238, 244, 255, 255],
            [238, 238, 238, 238, 243, 255, 255, 255],
            [238, 238, 238, 240, 254, 255, 255, 255],
        ];
        const CIRCULAR: [[u8; 8]; 8] = [
            [238, 238, 238, 238, 238, 238, 238, 238],
            [238, 238, 238, 238, 238, 238, 238, 238],
            [238, 238, 238, 238, 238, 238, 238, 238],
            [238, 238, 238, 238, 238, 238, 239, 248],
            [238, 238, 238, 238, 238, 240, 252, 255],
            [238, 238, 238, 238, 240, 252, 255, 255],
            [238, 238, 238, 239, 252, 255, 255, 255],
            [238, 238, 238, 248, 255, 255, 255, 255],
        ];
        let image = render(1.5, SizeF::new(400.0, 60.0), Color::rgb(0xEEEEEE), |painter| {
            let card = |radius| RoundedShape::new(radius, 0.0, Corners::Continuous);
            painter.draw_rounded_rect(RectF::new(10.33, 10.5, 180.0, 42.0), card(12.0), WHITE, 0.0, Color::TRANSPARENT);
            let card = RoundedShape::new(12.0, 0.0, Corners::Circular);
            painter.draw_rounded_rect(RectF::new(200.25, 10.5, 180.0, 42.0), card, WHITE, 0.0, Color::TRANSPARENT);
        });
        for y in 0..8 {
            for x in 0..8 {
                let continuous = image.pixel(16 + x, 16 + y).r as i32;
                let circular = image.pixel(301 + x, 16 + y).r as i32;
                assert!((continuous - CONTINUOUS[y as usize][x as usize] as i32).abs() <= 1, "continuous {x},{y}");
                assert!((circular - CIRCULAR[y as usize][x as usize] as i32).abs() <= 1, "circular {x},{y}");
            }
        }
    }

    /// A focus ring 3 outside a field: the inset and the border in whole
    /// pixels from where the field's own shape snaps.
    #[test]
    fn inset_rings_follow_the_snapped_shape() {
        let field = RectF::new(20.5, 30.25, 60.0, 30.0);
        let image = render(1.5, SizeF::new(120.0, 100.0), WHITE, |painter| {
            let field_shape = RoundedShape::new(6.0, 0.0, Corners::Circular);
            painter.draw_rounded_rect(field, field_shape, BLUE, 0.0, Color::TRANSPARENT);
            let ring = field.adjusted(-3.0, -3.0, 3.0, 3.0);
            let ring_shape = RoundedShape::new(6.0, -3.0, Corners::Circular);
            painter.draw_rounded_rect(ring, ring_shape, Color::TRANSPARENT, 2.0, RED);
        });
        // The field snaps to x 31, y 46; the ring lies 5 to 2 pixels
        // outside it.
        let middle = 46 + 22;
        assert!(near(image.pixel(30, middle), WHITE, 2));
        assert!(near(image.pixel(31, middle), BLUE, 2));
        assert!(near(image.pixel(25, middle), WHITE, 2));
        assert!(near(image.pixel(26, middle), RED, 2));
        assert!(near(image.pixel(28, middle), RED, 2));
    }

    struct TempSvg(std::path::PathBuf);

    impl TempSvg {
        fn new(name: &str, text: &str) -> TempSvg {
            let path = std::env::temp_dir().join(format!("danphe-painter-{}-{name}.svg", std::process::id()));
            std::fs::write(&path, text).expect("a temporary file");
            TempSvg(path)
        }
    }

    impl Drop for TempSvg {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }

    #[test]
    fn draws_svg_files_tinted_or_not() {
        let file = TempSvg::new(
            "half",
            r##"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="8" viewBox="0 0 16 8">
<rect x="0" y="0" width="8" height="8" fill="#00ff00"/></svg>"##,
        );
        let plain = render_square(1.5, |painter| painter.draw_svg(&file.0, RectF::new(0.0, 0.0, 32.0, 16.0), None));
        assert!(near(plain.pixel(10, 10), Color::rgb(0x00FF00), 2));
        assert!(near(plain.pixel(40, 10), WHITE, 2));
        let tinted =
            render_square(1.5, |painter| painter.draw_svg(&file.0, RectF::new(0.0, 0.0, 32.0, 16.0), Some(RED)));
        assert!(near(tinted.pixel(10, 10), RED, 2));
        assert!(near(tinted.pixel(40, 10), WHITE, 2));
    }

    #[test]
    fn draws_the_svg_features_skia_leaves_out() {
        let draw = |name: &str, text: &str| {
            let file = TempSvg::new(name, text);
            render(1.0, SizeF::new(32.0, 32.0), WHITE, |painter| {
                painter.draw_svg(&file.0, RectF::new(0.0, 0.0, 32.0, 32.0), None)
            })
        };

        // 16 units wide without a view box: the right half fills the right
        // half.
        let unboxed = draw(
            "unboxed",
            r##"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16">
<rect x="8" y="0" width="8" height="16" fill="#0000ff"/></svg>"##,
        );
        assert!(near(unboxed.pixel(28, 16), BLUE, 2));
        assert!(near(unboxed.pixel(4, 16), WHITE, 2));

        let styled = draw(
            "styled",
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16">
<defs><style type="text/css">
  .ink {
    color:#ff0000;
  }
</style></defs>
<rect width="16" height="16" style="fill:currentColor" class="ink"/></svg>"##,
        );
        assert!(near(styled.pixel(16, 16), RED, 2));

        // A 2-pixel image stretched over the rect: blue left, red right,
        // its data broken over lines.
        let png = concat!(
            "iVBORw0KGgoAAAANSUhEUgAAAAIAAAABCAYAAAD0In+KAAAAEElEQVR4nGNgYPj//z+QAA",
            "AP+QP9HTMzcAAAAABJRU5ErkJggg=="
        );
        let broken: String =
            png.as_bytes().chunks(16).map(|part| std::str::from_utf8(part).unwrap().to_string() + "\n    ").collect();
        let patterned = |filler: &str| {
            format!(
                r##"<svg xmlns="http://www.w3.org/2000/svg"
    xmlns:xlink="http://www.w3.org/1999/xlink" viewBox="0 0 16 16">
{filler}
<defs><pattern id="p" patternContentUnits="objectBoundingBox" width="1" height="1">
<use xlink:href="#i" transform="matrix(0.5 0 0 1 0 0)"/></pattern>
<image id="i" width="2" height="1" preserveAspectRatio="none" xlink:href="data:image/png;base64,{broken}"/>
</defs></svg>"##
            )
        };
        let image = draw("rect-pattern", &patterned(r##"<rect width="16" height="16" fill="url(#p)"/>"##));
        assert!(near(image.pixel(4, 16), BLUE, 8));
        assert!(near(image.pixel(28, 16), RED, 8));
        // The same filling a rectangle drawn as a path.
        let image = draw("path-pattern", &patterned(r##"<path fill="url(#p)" d="M0 0h16v16H0z"/>"##));
        assert!(near(image.pixel(4, 16), BLUE, 8));
        assert!(near(image.pixel(28, 16), RED, 8));
    }

    #[test]
    fn raster_images_draw_their_pixels_scaled() {
        // Red on the left half, blue on the right, 4 by 2, as 0xAARRGGBB
        // words.
        let words: Vec<u32> = (0..8).map(|i| if i % 4 < 2 { 0xFFFF0000 } else { 0xFF0000FF }).collect();
        let bytes: Vec<u8> = words.iter().flat_map(|word| word.to_le_bytes()).collect();
        let info = sk::ImageInfo::new((4, 2), sk::ColorType::BGRA8888, sk::AlphaType::Unpremul, None);
        let image = sk::images::raster_from_data(&info, sk::Data::new_copy(&bytes), 16).expect("an image");
        let drawn = render_square(2.0, |painter| painter.draw_image(&image, RectF::new(10.0, 10.0, 40.0, 20.0)));
        assert!(near(drawn.pixel(30, 40), RED, 2));
        assert!(near(drawn.pixel(90, 40), BLUE, 2));
        let at = render_square(1.0, |painter| {
            painter.multiply_opacity(0.5);
            painter.draw_image_at(&image, 3, 4);
        });
        assert!(near(at.pixel(3, 4), Color::rgb(0xFF8080), 1));
        assert!(near(at.pixel(7, 4), WHITE, 0));
    }

    /// Square shapes at fractional logical positions still land on whole
    /// device pixels: nothing but the three colours anywhere.
    #[test]
    fn edges_land_on_device_pixels() {
        let background = Color::rgb(0xF5F6FA);
        let line = Color::rgb(0xE3E4E8);
        let fill = Color::rgb(0x0176D3);
        for scale in [1.0, 1.25, 1.5, 1.75, 2.0] {
            for size in [SizeF::new(720.0, 480.0), SizeF::new(721.0, 481.0), SizeF::new(723.0, 483.0)] {
                let image = render(scale, size, background, |painter| {
                    painter.stroke_rounded_rect(RectF::new(10.3, 20.6, 100.45, 50.2), 0.0, line, 1, Corners::Circular);
                    painter.fill_rect(RectF::new(130.7, 20.2, 60.3, 40.9), fill);
                    painter.fill_rect(RectF::new(190.7 + 0.3, 20.2, 33.3, 40.9), fill);
                    painter.draw_horizontal_line(5.5, 90.5, 300.3, line, 1);
                    painter.draw_vertical_line(320.6, 5.2, size.height - 10.4, line, 1);
                    let frame = RectF::from_size(size).adjusted(2.5, size.height - 40.7, -2.5, -2.5);
                    painter.stroke_rounded_rect(frame, 0.0, line, 1, Corners::Circular);
                });
                let mut colors = std::collections::BTreeSet::new();
                for y in 0..image.height {
                    for x in 0..image.width {
                        colors.insert(image.pixel(x, y).argb());
                    }
                }
                let expected = std::collections::BTreeSet::from([background.argb(), line.argb(), fill.argb()]);
                assert_eq!(colors, expected, "at {scale} for {size:?}");
            }
        }
    }

    #[test]
    fn saves_restores_translates_and_fades() {
        let mut surface = sk::surfaces::raster_n32_premul((100, 100)).expect("a raster surface");
        let mut painter = Painter::new(surface.canvas(), 2.0);
        painter.save();
        painter.translate(PointF::new(10.0, 5.0));
        painter.multiply_opacity(0.5);
        painter.clip(RectF::new(0.0, 0.0, 20.0, 10.0));
        assert_eq!(painter.offset(), PointF::new(10.0, 5.0));
        assert_eq!(painter.opacity(), 0.5);
        assert_eq!(painter.clip_bounds(), RectF::new(0.0, 0.0, 20.0, 10.0));
        assert_eq!(painter.clip_rects(), vec![RectF::new(0.0, 0.0, 20.0, 10.0)]);
        painter.restore();
        assert_eq!(painter.offset(), PointF::default());
        assert_eq!(painter.opacity(), 1.0);
        assert_eq!(painter.clip_bounds(), RectF::new(0.0, 0.0, 50.0, 50.0));
        // More restores than saves do nothing.
        painter.restore();
        assert_eq!(Painter::shadow_reach(4.0), 12.0);
    }

    #[test]
    fn turns_about_a_logical_point() {
        let image = render_square(2.0, |painter| {
            painter.save();
            painter.translate(PointF::new(10.0, 10.0));
            painter.rotate(90.0, PointF::new(10.0, 10.0));
            let mut bar = Path::new();
            bar.add_rect(RectF::new(10.0, 0.0, 10.0, 4.0));
            painter.fill_path(&bar, RED);
            painter.restore();
        });
        // A bar above the centre and right of it, turned a quarter
        // clockwise: now right of the centre and below it.
        assert!(near(image.pixel(56, 50), RED, 2));
        assert!(near(image.pixel(50, 22), WHITE, 2));
    }

    #[test]
    fn shadows_show_outside_their_shapes_only_when_asked() {
        let image = render_square(1.0, |painter| {
            painter.draw_outer_shadow(
                RectF::new(20.0, 20.0, 40.0, 40.0),
                8.0,
                Corners::Continuous,
                4.0,
                Color::BLACK,
                PointF::new(0.0, 4.0),
            );
            painter.draw_shadow(RectF::new(70.0, 20.0, 20.0, 20.0), 4.0, 3.0, Color::BLACK, PointF::default());
        });
        // None inside the shape, some below it.
        assert_eq!(image.pixel(40, 40), WHITE);
        assert!(image.pixel(40, 62).r < 200);
        assert!(image.pixel(80, 30).r < 40);
        assert!(image.pixel(80, 44).r < 255 && image.pixel(80, 44).r > 200);
    }

    #[test]
    fn smooth_rectangles_square_off_under_half_a_pixel_of_radius() {
        let image = render_square(2.0, |painter| {
            painter.draw_smooth_rectangle(RectF::new(10.0, 10.0, 20.0, 10.0), 0.25, BLUE, 1.0, RED);
            painter.draw_smooth_rectangle(RectF::new(40.0, 10.0, 30.0, 12.0), 6.0, BLUE, 1.0, RED);
        });
        // Square: the pixels beside the corner are the border's.
        assert!(near(image.pixel(21, 20), RED, 0));
        assert!(near(image.pixel(20, 21), RED, 0));
        assert!(near(image.pixel(40, 30), BLUE, 2));
        // Round: the corner pixel is the background's.
        assert!(near(image.pixel(80, 20), WHITE, 2));
        assert!(near(image.pixel(110, 30), BLUE, 2));
    }

    #[test]
    fn lines_and_ellipses() {
        let image = render_square(2.0, |painter| {
            painter.draw_horizontal_line(5.25, 10.0, 20.0, RED, 2);
            painter.draw_vertical_line(40.0, 5.0, 20.0, BLUE, 1);
            painter.fill_ellipse(RectF::new(10.0, 30.0, 20.0, 10.0), RED);
            painter.draw_line(PointF::new(10.0, 45.0), PointF::new(40.0, 45.0), BLUE, 2.0);
            painter.fill_device_rounded_rect(Rect::new(100, 100, 40, 40), 8.0, BLUE);
            painter.stroke_device_rounded_rect(Rect::new(150, 100, 40, 40), 8.0, RED, 3.0);
        });
        assert!(near(image.pixel(11, 20), RED, 0));
        assert!(near(image.pixel(11, 21), RED, 0));
        assert!(near(image.pixel(11, 22), WHITE, 0));
        assert!(near(image.pixel(10, 20), RED, 0));
        assert!(near(image.pixel(9, 20), WHITE, 0));
        assert!(near(image.pixel(80, 30), BLUE, 0));
        assert!(near(image.pixel(81, 30), WHITE, 0));
        assert!(near(image.pixel(40, 70), RED, 0));
        assert!(near(image.pixel(21, 61), WHITE, 0));
        assert!(near(image.pixel(40, 90), BLUE, 0));
        assert!(near(image.pixel(120, 120), BLUE, 0));
        assert!(near(image.pixel(151, 120), RED, 0));
        assert!(near(image.pixel(170, 120), WHITE, 0));
    }

    #[test]
    fn paints_take_the_opacity_in_eight_bits() {
        let faded = paint(Color::new(10, 20, 30, 200), 0.5, true);
        assert_eq!(faded.color(), sk::Color::from_argb(100, 10, 20, 30));
        assert!(faded.is_anti_alias());
        let premul = premultiplied(Color::new(255, 0, 51, 255), 0.5);
        assert_eq!(premul, sk::Color4f::new(0.5, 0.0, 0.1, 0.5));
        assert_eq!(theme_corners(), Corners::Continuous);
    }
}
