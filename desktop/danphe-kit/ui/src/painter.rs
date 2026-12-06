// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Drawing in logical pixels onto a Skia canvas in device pixels. Shapes
//! are snapped to whole device pixels the way the toolkit always has, so
//! edges stay crisp at any scale.

use skia_safe::{Canvas, Paint, Rect as SkRect};

use crate::geometry::{Color, PointF, Rect, RectF};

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
}

impl<'a> Painter<'a> {
    /// `scale` device pixels to a logical one.
    pub fn new(canvas: &'a Canvas, scale: f64) -> Self {
        Painter { canvas, scale, offset: PointF::default(), opacity: 1.0, saved: Vec::new() }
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

    pub fn multiply_opacity(&mut self, opacity: f64) {
        self.opacity *= opacity;
    }

    /// Saves the offset, the opacity and the canvas's clip.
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

    /// A logical length in whole device pixels.
    pub fn to_device(&self, logical: f64) -> i32 {
        (logical * self.scale - 0.5).ceil() as i32
    }

    /// A logical rect, offset, in whole device pixels.
    pub fn device_rect(&self, rect: RectF) -> Rect {
        let left = self.to_device(self.offset.x + rect.x);
        let top = self.to_device(self.offset.y + rect.y);
        let right = self.to_device(self.offset.x + rect.right());
        let bottom = self.to_device(self.offset.y + rect.bottom());
        Rect::new(left, top, right - left, bottom - top)
    }

    pub fn clip(&mut self, rect: RectF) {
        self.canvas.clip_rect(sk_rect(self.device_rect(rect)), None, false);
    }

    pub fn fill_rect(&mut self, rect: RectF, color: Color) {
        self.canvas.draw_rect(sk_rect(self.device_rect(rect)), &paint(color, self.opacity, false));
    }
}

pub(crate) fn sk_rect(rect: Rect) -> SkRect {
    SkRect::from_xywh(rect.x as f32, rect.y as f32, rect.width as f32, rect.height as f32)
}

/// A fill of `color` at `opacity`, antialiased or not.
pub(crate) fn paint(color: Color, opacity: f64, antialias: bool) -> Paint {
    let mut paint = Paint::default();
    paint.set_anti_alias(antialias);
    let alpha = (color.a as f64 * opacity).round().clamp(0.0, 255.0) as u8;
    paint.set_color(skia_safe::Color::from_argb(alpha, color.r, color.g, color.b));
    paint
}
