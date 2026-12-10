// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Points, sizes and rectangles in logical pixels (`f64`), whole device
//! pixels ([`Rect`]), and colours.

use std::ops::{Add, AddAssign, Div, Mul, Sub, SubAssign};

#[derive(Copy, Clone, Debug, Default, PartialEq)]
pub struct PointF {
    pub x: f64,
    pub y: f64,
}

impl PointF {
    pub const fn new(x: f64, y: f64) -> Self {
        PointF { x, y }
    }

    pub fn is_null(self) -> bool {
        self.x == 0.0 && self.y == 0.0
    }
}

impl Add for PointF {
    type Output = PointF;
    fn add(self, other: PointF) -> PointF {
        PointF::new(self.x + other.x, self.y + other.y)
    }
}

impl Sub for PointF {
    type Output = PointF;
    fn sub(self, other: PointF) -> PointF {
        PointF::new(self.x - other.x, self.y - other.y)
    }
}

impl Mul<f64> for PointF {
    type Output = PointF;
    fn mul(self, factor: f64) -> PointF {
        PointF::new(self.x * factor, self.y * factor)
    }
}

impl Div<f64> for PointF {
    type Output = PointF;
    fn div(self, divisor: f64) -> PointF {
        PointF::new(self.x / divisor, self.y / divisor)
    }
}

impl AddAssign for PointF {
    fn add_assign(&mut self, other: PointF) {
        *self = *self + other;
    }
}

impl SubAssign for PointF {
    fn sub_assign(&mut self, other: PointF) {
        *self = *self - other;
    }
}

#[derive(Copy, Clone, Debug, Default, PartialEq)]
pub struct SizeF {
    pub width: f64,
    pub height: f64,
}

impl SizeF {
    pub const fn new(width: f64, height: f64) -> Self {
        SizeF { width, height }
    }

    pub fn is_empty(self) -> bool {
        self.width <= 0.0 || self.height <= 0.0
    }
}

#[derive(Copy, Clone, Debug, Default, PartialEq)]
pub struct Margins {
    pub left: f64,
    pub top: f64,
    pub right: f64,
    pub bottom: f64,
}

impl Margins {
    pub const fn new(left: f64, top: f64, right: f64, bottom: f64) -> Self {
        Margins { left, top, right, bottom }
    }

    pub const fn all(margin: f64) -> Self {
        Margins::new(margin, margin, margin, margin)
    }

    pub fn horizontal(self) -> f64 {
        self.left + self.right
    }

    pub fn vertical(self) -> f64 {
        self.top + self.bottom
    }
}

#[derive(Copy, Clone, Debug, Default, PartialEq)]
pub struct RectF {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl RectF {
    pub const fn new(x: f64, y: f64, width: f64, height: f64) -> Self {
        RectF { x, y, width, height }
    }

    pub fn from_size(size: SizeF) -> Self {
        RectF::new(0.0, 0.0, size.width, size.height)
    }

    pub fn right(self) -> f64 {
        self.x + self.width
    }

    pub fn bottom(self) -> f64 {
        self.y + self.height
    }

    pub fn top_left(self) -> PointF {
        PointF::new(self.x, self.y)
    }

    pub fn center(self) -> PointF {
        PointF::new(self.x + self.width / 2.0, self.y + self.height / 2.0)
    }

    pub fn size(self) -> SizeF {
        SizeF::new(self.width, self.height)
    }

    pub fn is_empty(self) -> bool {
        self.width <= 0.0 || self.height <= 0.0
    }

    /// Half-open: the right and bottom edges are outside.
    pub fn contains(self, point: PointF) -> bool {
        point.x >= self.x && point.x < self.right() && point.y >= self.y && point.y < self.bottom()
    }

    /// Each edge moved by its amount; positive moves right or down.
    pub fn adjusted(self, left: f64, top: f64, right: f64, bottom: f64) -> RectF {
        RectF::new(self.x + left, self.y + top, self.width - left + right, self.height - top + bottom)
    }

    pub fn shrunk(self, margins: Margins) -> RectF {
        self.adjusted(margins.left, margins.top, -margins.right, -margins.bottom)
    }

    pub fn translated(self, offset: PointF) -> RectF {
        RectF::new(self.x + offset.x, self.y + offset.y, self.width, self.height)
    }

    pub fn intersected(self, other: RectF) -> RectF {
        let (x, y) = (self.x.max(other.x), self.y.max(other.y));
        let (right, bottom) = (self.right().min(other.right()), self.bottom().min(other.bottom()));
        RectF::new(x, y, (right - x).max(0.0), (bottom - y).max(0.0))
    }

    pub fn united(self, other: RectF) -> RectF {
        if self.is_empty() {
            return other;
        }
        if other.is_empty() {
            return self;
        }
        let (x, y) = (self.x.min(other.x), self.y.min(other.y));
        RectF::new(x, y, self.right().max(other.right()) - x, self.bottom().max(other.bottom()) - y)
    }
}

/// A move and a uniform scale about a view's centre, in logical pixels.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct Transform {
    pub translation: PointF,
    pub scale: f64,
}

impl Default for Transform {
    fn default() -> Self {
        Transform { translation: PointF::default(), scale: 1.0 }
    }
}

impl Transform {
    pub fn is_identity(self) -> bool {
        self.translation.is_null() && self.scale == 1.0
    }
}

/// Whole device pixels.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl Rect {
    pub const fn new(x: i32, y: i32, width: i32, height: i32) -> Self {
        Rect { x, y, width, height }
    }
}

/// A width and a height in whole pixels, such as a bitmap's.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct Size {
    pub width: i32,
    pub height: i32,
}

impl Size {
    pub const fn new(width: i32, height: i32) -> Self {
        Size { width, height }
    }

    /// No pixels: a side of 0 or less.
    pub const fn is_empty(self) -> bool {
        self.width <= 0 || self.height <= 0
    }
}

/// Eight bits a channel, not premultiplied.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub struct Color {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Default for Color {
    fn default() -> Self {
        Color::TRANSPARENT
    }
}

impl Color {
    pub const TRANSPARENT: Color = Color { r: 0, g: 0, b: 0, a: 0 };
    pub const BLACK: Color = Color::rgb(0x000000);
    pub const WHITE: Color = Color::rgb(0xFFFFFF);

    pub const fn new(r: u8, g: u8, b: u8, a: u8) -> Self {
        Color { r, g, b, a }
    }

    /// Opaque, from 0xRRGGBB.
    pub const fn rgb(value: u32) -> Self {
        Color { r: (value >> 16) as u8, g: (value >> 8) as u8, b: value as u8, a: 255 }
    }

    /// From 0xAARRGGBB.
    pub const fn from_argb(value: u32) -> Self {
        Color { r: (value >> 16) as u8, g: (value >> 8) as u8, b: value as u8, a: (value >> 24) as u8 }
    }

    /// The same colour with `alpha` (0 to 1) instead of its own.
    pub const fn with_alpha(self, alpha: f64) -> Self {
        Color { a: (alpha * 255.0 + 0.5) as u8, ..self }
    }

    pub const fn argb(self) -> u32 {
        (self.a as u32) << 24 | (self.r as u32) << 16 | (self.g as u32) << 8 | self.b as u32
    }

    /// The HSV value divided by `factor`; a factor under 1 lightens.
    pub fn darker(self, factor: f64) -> Color {
        if factor <= 0.0 {
            return self;
        }
        if factor < 1.0 {
            return self.lighter(1.0 / factor);
        }
        let mut hsv = Hsv::from(self);
        hsv.v /= factor;
        hsv.to_color(self.a)
    }

    /// The HSV value multiplied by `factor`; past full value the colour
    /// turns towards white instead. A factor under 1 darkens.
    pub fn lighter(self, factor: f64) -> Color {
        if factor <= 0.0 {
            return self;
        }
        if factor < 1.0 {
            return self.darker(1.0 / factor);
        }
        let mut hsv = Hsv::from(self);
        hsv.v *= factor;
        if hsv.v > 1.0 {
            hsv.s = (hsv.s - (hsv.v - 1.0)).max(0.0);
            hsv.v = 1.0;
        }
        hsv.to_color(self.a)
    }
}

struct Hsv {
    h: f64,
    s: f64,
    v: f64,
}

impl From<Color> for Hsv {
    fn from(color: Color) -> Hsv {
        let (r, g, b) = (color.r as f64 / 255.0, color.g as f64 / 255.0, color.b as f64 / 255.0);
        let max = r.max(g).max(b);
        let delta = max - r.min(g).min(b);
        let mut h = 0.0;
        if delta > 0.0 {
            h = if max == r {
                ((g - b) / delta) % 6.0
            } else if max == g {
                (b - r) / delta + 2.0
            } else {
                (r - g) / delta + 4.0
            } * 60.0;
            if h < 0.0 {
                h += 360.0;
            }
        }
        Hsv { h, s: if max > 0.0 { delta / max } else { 0.0 }, v: max }
    }
}

impl Hsv {
    fn to_color(&self, alpha: u8) -> Color {
        let c = self.v * self.s;
        let x = c * (1.0 - ((self.h / 60.0) % 2.0 - 1.0).abs());
        let m = self.v - c;
        let (r, g, b) = match (self.h / 60.0) as i32 % 6 {
            0 => (c, x, 0.0),
            1 => (x, c, 0.0),
            2 => (0.0, c, x),
            3 => (0.0, x, c),
            4 => (x, 0.0, c),
            _ => (c, 0.0, x),
        };
        let channel = |value: f64| ((value + m) * 255.0).round().clamp(0.0, 255.0) as u8;
        Color::new(channel(r), channel(g), channel(b), alpha)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rects_contain_their_top_left_but_not_their_far_edges() {
        let rect = RectF::new(10.0, 20.0, 30.0, 40.0);
        assert!(rect.contains(PointF::new(10.0, 20.0)));
        assert!(!rect.contains(PointF::new(40.0, 30.0)));
        assert!(!rect.contains(PointF::new(20.0, 60.0)));
        assert_eq!(rect.shrunk(Margins::all(5.0)), RectF::new(15.0, 25.0, 20.0, 30.0));
    }

    #[test]
    fn colors_take_alpha_and_lighten_towards_white() {
        assert_eq!(Color::rgb(0x3385FF).with_alpha(0.5), Color::new(0x33, 0x85, 0xFF, 128));
        assert_eq!(Color::from_argb(0x80102030).argb(), 0x80102030);
        assert_eq!(Color::rgb(0x808080).lighter(2.0), Color::rgb(0xFFFFFF));
        assert_eq!(Color::rgb(0x808080).darker(2.0), Color::rgb(0x404040));
        // Lightening full red twice over runs past full value, into white.
        assert_eq!(Color::rgb(0xFF0000).darker(0.5), Color::WHITE);
    }
}
