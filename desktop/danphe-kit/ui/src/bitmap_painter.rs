// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Drawing into a [`Bitmap`] on the CPU, in coordinates the transform maps
//! to the bitmap's pixels. Antialiasing starts off, as the common 2D
//! painter has it. Fills map their outline in double precision; strokes
//! and images go through a single-precision matrix.

use danphe_base::geometry::{PointF as BasePointF, RectF as BaseRectF};
use danphe_base::transform::AffineTransform;
use skia_safe::{
    BlendMode, Canvas, FilterMode, Matrix, Paint, Rect as SkRect, SamplingOptions, canvas::OwnedCanvas, paint,
};

use crate::bitmap::Bitmap;
use crate::geometry::{Color, PointF, RectF};
use crate::path::{LineCap, LineJoin, Path};

/// How a drawing combines with what the bitmap holds.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Hash)]
pub enum CompositionMode {
    #[default]
    SourceOver,
    Source,
    SourceIn,
    DestinationIn,
    DestinationOut,
    Clear,
    Plus,
}

#[derive(Copy, Clone)]
struct State {
    transform: AffineTransform,
    mode: CompositionMode,
    antialiasing: bool,
    opacity: f64,
}

impl Default for State {
    fn default() -> Self {
        State { transform: AffineTransform::identity(), mode: CompositionMode::SourceOver, antialiasing: false, opacity: 1.0 }
    }
}

/// Paints into a bitmap, which it borrows while it lives.
pub struct BitmapPainter<'a> {
    state: State,
    saved: Vec<State>,
    canvas: Option<OwnedCanvas<'a>>,
}

fn sk_matrix(t: &AffineTransform) -> Matrix {
    Matrix::new_all(t.m11() as f32, t.m21() as f32, t.dx() as f32, t.m12() as f32, t.m22() as f32, t.dy() as f32, 0.0, 0.0, 1.0)
}

fn sk_blend_mode(mode: CompositionMode) -> BlendMode {
    match mode {
        CompositionMode::SourceOver => BlendMode::SrcOver,
        CompositionMode::Source => BlendMode::Src,
        CompositionMode::SourceIn => BlendMode::SrcIn,
        CompositionMode::DestinationIn => BlendMode::DstIn,
        CompositionMode::DestinationOut => BlendMode::DstOut,
        CompositionMode::Clear => BlendMode::Clear,
        CompositionMode::Plus => BlendMode::Plus,
    }
}

fn make_paint(color: Color, opacity: f64, antialiasing: bool, mode: CompositionMode) -> Paint {
    let color = color.with_alpha(f64::from(color.a) / 255.0 * opacity.clamp(0.0, 1.0));
    let mut paint = Paint::default();
    paint.set_color(skia_safe::Color::new(color.argb()));
    paint.set_anti_alias(antialiasing);
    paint.set_blend_mode(sk_blend_mode(mode));
    paint
}

impl<'a> BitmapPainter<'a> {
    /// Inactive for a null bitmap.
    pub fn new(target: &'a mut Bitmap) -> BitmapPainter<'a> {
        let mut painter = BitmapPainter { state: State::default(), saved: Vec::new(), canvas: None };
        if target.is_null() {
            return painter;
        }
        let (info, stride) = (target.sk_image_info(), target.stride());
        painter.canvas = Canvas::from_raster_direct(&info, target.bits_mut(), stride, None);
        painter
    }

    pub fn is_active(&self) -> bool {
        self.canvas.is_some()
    }

    pub fn set_antialiasing(&mut self, antialiasing: bool) {
        self.state.antialiasing = antialiasing;
    }

    pub fn antialiasing(&self) -> bool {
        self.state.antialiasing
    }

    pub fn transform(&self) -> &AffineTransform {
        &self.state.transform
    }

    pub fn set_transform(&mut self, transform: AffineTransform) {
        self.state.transform = transform;
    }

    /// Each applies before the current transform.
    pub fn translate(&mut self, dx: f64, dy: f64) {
        self.state.transform.translate(dx, dy);
    }

    pub fn scale(&mut self, sx: f64, sy: f64) {
        self.state.transform.scale(sx, sy);
    }

    pub fn rotate(&mut self, degrees: f64) {
        self.state.transform.rotate(degrees);
    }

    pub fn set_composition_mode(&mut self, mode: CompositionMode) {
        self.state.mode = mode;
    }

    pub fn composition_mode(&self) -> CompositionMode {
        self.state.mode
    }

    /// Multiplies every colour's and image's alpha.
    pub fn set_opacity(&mut self, opacity: f64) {
        self.state.opacity = opacity;
    }

    pub fn opacity(&self) -> f64 {
        self.state.opacity
    }

    /// Transform, composition mode, antialiasing, opacity and clip.
    pub fn save(&mut self) {
        self.saved.push(self.state);
        if let Some(canvas) = &self.canvas {
            canvas.save();
        }
    }

    pub fn restore(&mut self) {
        let Some(state) = self.saved.pop() else { return };
        self.state = state;
        if let Some(canvas) = &self.canvas {
            canvas.restore();
        }
    }

    fn mapped(&self, path: &Path) -> skia_safe::Path {
        let transform = self.state.transform;
        path.to_sk_path_mapped(move |point| {
            let (x, y) = transform.map_xy(point.x, point.y);
            PointF::new(x, y)
        })
    }

    /// Intersects the clip with the rectangle, in current coordinates.
    pub fn clip_rect(&mut self, rect: BaseRectF) {
        let mut path = Path::new();
        path.add_rect(RectF::new(rect.x(), rect.y(), rect.width(), rect.height()));
        self.clip_path(&path);
    }

    pub fn clip_path(&mut self, path: &Path) {
        let Some(canvas) = &self.canvas else { return };
        canvas.clip_path(&self.mapped(path), None, self.state.antialiasing);
    }

    /// Every pixel, in the composition mode.
    pub fn fill(&mut self, color: Color) {
        let Some(canvas) = &self.canvas else { return };
        canvas.draw_paint(&make_paint(color, self.state.opacity, false, self.state.mode));
    }

    pub fn fill_rect(&mut self, rect: BaseRectF, color: Color) {
        let mut path = Path::new();
        path.add_rect(RectF::new(rect.x(), rect.y(), rect.width(), rect.height()));
        self.fill_path(&path, color);
    }

    pub fn fill_ellipse(&mut self, rect: BaseRectF, color: Color) {
        let mut path = Path::new();
        path.add_ellipse(RectF::new(rect.x(), rect.y(), rect.width(), rect.height()));
        self.fill_path(&path, color);
    }

    pub fn fill_path(&mut self, path: &Path, color: Color) {
        if self.canvas.is_none() || path.is_empty() {
            return;
        }
        let sk_path = self.mapped(path);
        let paint = make_paint(color, self.state.opacity, self.state.antialiasing, self.state.mode);
        if let Some(canvas) = &self.canvas {
            canvas.draw_path(&sk_path, &paint);
        }
    }

    pub fn stroke_path(&mut self, path: &Path, color: Color, width: f64, cap: LineCap, join: LineJoin, miter_limit: f64) {
        let Some(canvas) = &self.canvas else { return };
        if path.is_empty() {
            return;
        }
        let mut paint = make_paint(color, self.state.opacity, self.state.antialiasing, self.state.mode);
        paint.set_style(paint::Style::Stroke);
        paint.set_stroke_width(width as f32);
        paint.set_stroke_miter(miter_limit as f32);
        paint.set_stroke_cap(match cap {
            LineCap::Butt => paint::Cap::Butt,
            LineCap::Round => paint::Cap::Round,
            LineCap::Square => paint::Cap::Square,
        });
        paint.set_stroke_join(match join {
            LineJoin::Miter => paint::Join::Miter,
            LineJoin::Round => paint::Join::Round,
            LineJoin::Bevel => paint::Join::Bevel,
        });
        canvas.save();
        canvas.concat(&sk_matrix(&self.state.transform));
        canvas.draw_path(&path.to_sk_path(), &paint);
        canvas.restore();
    }

    pub fn draw_line(&mut self, from: BasePointF, to: BasePointF, color: Color, width: f64, cap: LineCap) {
        let mut path = Path::new();
        path.move_to(PointF::new(from.x, from.y));
        path.line_to(PointF::new(to.x, to.y));
        self.stroke_path(&path, color, width, cap, LineJoin::Bevel, 2.0);
    }

    /// A closed polygon filled and outlined, either optional.
    pub fn draw_polygon(
        &mut self,
        points: &[BasePointF],
        fill: Option<Color>,
        stroke: Option<Color>,
        stroke_width: f64,
        join: LineJoin,
    ) {
        if points.len() < 2 {
            return;
        }
        let mut path = Path::new();
        path.move_to(PointF::new(points[0].x, points[0].y));
        for point in &points[1..] {
            path.line_to(PointF::new(point.x, point.y));
        }
        path.close();
        if let Some(fill) = fill {
            self.fill_path(&path, fill);
        }
        if let Some(stroke) = stroke {
            self.stroke_path(&path, stroke, stroke_width, LineCap::Square, join, 2.0);
        }
    }

    /// The bitmap pixel for pixel with its top left at the point.
    pub fn draw_bitmap_at(&mut self, top_left: BasePointF, bitmap: &Bitmap) {
        let target = BaseRectF::new(top_left.x, top_left.y, f64::from(bitmap.width()), f64::from(bitmap.height()));
        self.draw_bitmap(target, bitmap, false);
    }

    /// Scaled into the rectangle; smooth filters, otherwise the nearest
    /// pixel.
    pub fn draw_bitmap(&mut self, target: BaseRectF, bitmap: &Bitmap, smooth: bool) {
        let Some(canvas) = &self.canvas else { return };
        if bitmap.is_null() || target.is_empty() {
            return;
        }
        let Some(image) = bitmap.to_sk_image() else { return };
        let mut paint = Paint::default();
        paint.set_alpha_f(self.state.opacity.clamp(0.0, 1.0) as f32);
        paint.set_blend_mode(sk_blend_mode(self.state.mode));
        paint.set_anti_alias(self.state.antialiasing);
        let sampling = if smooth { SamplingOptions::from(FilterMode::Linear) } else { SamplingOptions::default() };
        canvas.save();
        canvas.concat(&sk_matrix(&self.state.transform));
        let rect = SkRect::from_xywh(target.x() as f32, target.y() as f32, target.width() as f32, target.height() as f32);
        canvas.draw_image_rect_with_sampling_options(&image, None, rect, sampling, &paint);
        canvas.restore();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bitmap::Format;

    const OPAQUE_RED: u32 = 0xFFFF0000;
    const HALF_GREEN: u32 = 0x80008000;

    #[test]
    fn fills_with_transform_and_modes() {
        let mut bitmap = Bitmap::new(20, 20, Format::Argb32Premultiplied);
        {
            let mut painter = BitmapPainter::new(&mut bitmap);
            assert!(painter.is_active());
            painter.scale(2.0, 2.0);
            painter.fill_rect(BaseRectF::new(1.0, 1.0, 3.0, 3.0), Color::from_argb(OPAQUE_RED));
        }
        assert_eq!(bitmap.pixel(2, 2), OPAQUE_RED);
        assert_eq!(bitmap.pixel(7, 7), OPAQUE_RED);
        assert_eq!(bitmap.pixel(8, 8), 0);
        assert_eq!(bitmap.pixel(1, 2), 0);

        {
            let mut painter = BitmapPainter::new(&mut bitmap);
            painter.set_composition_mode(CompositionMode::DestinationOut);
            painter.fill_rect(BaseRectF::new(2.0, 2.0, 2.0, 2.0), Color::from_argb(0xFFFFFFFF));
        }
        assert_eq!(bitmap.pixel(3, 3), 0);
        assert_eq!(bitmap.pixel(5, 5), OPAQUE_RED);

        let mut mask = Bitmap::new(16, 16, Format::Alpha8);
        {
            let mut painter = BitmapPainter::new(&mut mask);
            painter.set_antialiasing(true);
            painter.fill_ellipse(BaseRectF::new(0.0, 0.0, 16.0, 16.0), Color::from_argb(0xFFFFFFFF));
        }
        assert_eq!(mask.alpha(8, 8), 255);
        assert_eq!(mask.alpha(0, 0), 0);
        assert!(mask.alpha(8, 0) > 0);
    }

    #[test]
    fn polygons_lines_and_bitmaps() {
        let mut bitmap = Bitmap::new(10, 10, Format::Rgba8888Premultiplied);
        {
            let mut painter = BitmapPainter::new(&mut bitmap);
            let points = [(1.0, 1.0), (8.0, 1.0), (8.0, 8.0), (1.0, 8.0)].map(|(x, y)| BasePointF::new(x, y));
            painter.draw_polygon(
                &points,
                Some(Color::from_argb(0xFF000000)),
                Some(Color::from_argb(0xFFFFFFFF)),
                1.0,
                LineJoin::Bevel,
            );
        }
        assert_eq!(bitmap.pixel(4, 4), 0xFF000000);
        assert_eq!(bitmap.pixel(1, 4), 0xFFFFFFFF);

        let mut source = Bitmap::new(2, 2, Format::Argb32Premultiplied);
        source.fill(HALF_GREEN);
        let mut target = Bitmap::new(6, 6, Format::Argb32Premultiplied);
        {
            let mut painter = BitmapPainter::new(&mut target);
            painter.draw_bitmap_at(BasePointF::new(3.0, 3.0), &source);
            painter.set_opacity(1.0);
            painter.draw_line(BasePointF::new(0.0, 0.5), BasePointF::new(6.0, 0.5), Color::from_argb(OPAQUE_RED), 1.0, LineCap::Butt);
        }
        assert_eq!(target.pixel(3, 3), HALF_GREEN);
        assert_eq!(target.pixel(4, 4), HALF_GREEN);
        assert_eq!(target.pixel(2, 2), 0);
        assert_eq!(target.pixel(3, 0), OPAQUE_RED);

        let mut empty = Bitmap::default();
        let mut inactive = BitmapPainter::new(&mut empty);
        assert!(!inactive.is_active());
        inactive.fill_rect(BaseRectF::new(0.0, 0.0, 1.0, 1.0), Color::default());
    }
}
