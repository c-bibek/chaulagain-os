// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Whole-pixel sizes and rectangles, as Danphe's base library has them: a
//! rectangle is half-open, a negative extent becomes zero, and an extent
//! shrinks so that the right and bottom edges stay within i32.

/// Half away from zero, saturating at the i32 range; NaN gives 0.
pub fn round_to_int(value: f64) -> i32 {
    if value.is_nan() {
        return 0;
    }
    let shifted = value + 0.5f64.copysign(value);
    if shifted >= 2147483648.0 {
        return i32::MAX;
    }
    if shifted <= -2147483649.0 {
        return i32::MIN;
    }
    shifted as i32
}

pub fn floor_to_int(value: f64) -> i32 {
    round_to_int(value.floor())
}

pub fn ceil_to_int(value: f64) -> i32 {
    round_to_int(value.ceil())
}

fn clamp_to_int(value: i64) -> i32 {
    value.clamp(i32::MIN as i64, i32::MAX as i64) as i32
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Size {
    pub width: i32,
    pub height: i32,
}

impl Size {
    pub const fn new(width: i32, height: i32) -> Size {
        Size { width, height }
    }

    /// True when either extent is zero or negative.
    pub fn is_empty(&self) -> bool {
        self.width <= 0 || self.height <= 0
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rect {
    x: i32,
    y: i32,
    width: i32,
    height: i32,
}

impl Rect {
    pub fn new(x: i32, y: i32, width: i32, height: i32) -> Rect {
        let mut rect = Rect { x, y, width: 0, height: 0 };
        rect.set_size(width, height);
        rect
    }

    pub fn from_size(size: Size) -> Rect {
        Rect::new(0, 0, size.width, size.height)
    }

    /// From edges; empty when right < left or bottom < top.
    pub fn from_edges(left: i32, top: i32, right: i32, bottom: i32) -> Rect {
        Rect::new(left, top, clamp_to_int(right as i64 - left as i64), clamp_to_int(bottom as i64 - top as i64))
    }

    pub fn x(&self) -> i32 {
        self.x
    }

    pub fn y(&self) -> i32 {
        self.y
    }

    pub fn width(&self) -> i32 {
        self.width
    }

    pub fn height(&self) -> i32 {
        self.height
    }

    pub fn right(&self) -> i32 {
        self.x + self.width
    }

    pub fn bottom(&self) -> i32 {
        self.y + self.height
    }

    pub fn size(&self) -> Size {
        Size::new(self.width, self.height)
    }

    pub fn set_size(&mut self, width: i32, height: i32) {
        self.width = (width as i64).clamp(0, i32::MAX as i64 - self.x as i64) as i32;
        self.height = (height as i64).clamp(0, i32::MAX as i64 - self.y as i64) as i32;
    }

    pub fn move_to(&mut self, x: i32, y: i32) {
        let (width, height) = (self.width, self.height);
        self.x = x;
        self.y = y;
        self.set_size(width, height);
    }

    pub fn translated(&self, dx: i32, dy: i32) -> Rect {
        let mut rect = *self;
        rect.move_to(self.x.wrapping_add(dx), self.y.wrapping_add(dy));
        rect
    }

    /// True when either extent is zero.
    pub fn is_empty(&self) -> bool {
        self.width == 0 || self.height == 0
    }

    /// False when either is empty.
    pub fn intersects(&self, other: &Rect) -> bool {
        !self.is_empty()
            && !other.is_empty()
            && other.x < self.right()
            && other.right() > self.x
            && other.y < self.bottom()
            && other.bottom() > self.y
    }

    /// Empty, at the origin, when they do not overlap.
    pub fn intersected(&self, other: &Rect) -> Rect {
        if !self.intersects(other) {
            return Rect::default();
        }
        Rect::from_edges(
            self.x.max(other.x),
            self.y.max(other.y),
            self.right().min(other.right()),
            self.bottom().min(other.bottom()),
        )
    }
}

/// Half-open fractional rectangle; a negative or NaN extent becomes zero.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct RectF {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

impl RectF {
    pub fn new(x: f64, y: f64, width: f64, height: f64) -> RectF {
        RectF { x, y, width: if width > 0.0 { width } else { 0.0 }, height: if height > 0.0 { height } else { 0.0 } }
    }

    /// The smallest whole-pixel rectangle holding this one.
    pub fn to_enclosing_rect(&self) -> Rect {
        Rect::from_edges(
            floor_to_int(self.x),
            floor_to_int(self.y),
            ceil_to_int(self.x + self.width),
            ceil_to_int(self.y + self.height),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rounding_is_half_away_from_zero_and_saturates() {
        assert_eq!(round_to_int(0.5), 1);
        assert_eq!(round_to_int(-0.5), -1);
        assert_eq!(round_to_int(0.49999999999999994), 1);
        assert_eq!(round_to_int(1e12), i32::MAX);
        assert_eq!(round_to_int(-1e12), i32::MIN);
        assert_eq!(round_to_int(f64::NAN), 0);
        assert_eq!(floor_to_int(-0.25), -1);
        assert_eq!(floor_to_int(1.75), 1);
        assert_eq!(ceil_to_int(1.0001), 2);
    }

    #[test]
    fn negative_extents_become_zero() {
        let rect = Rect::new(5, 5, -3, 4);
        assert_eq!(rect.size(), Size::new(0, 4));
        assert!(rect.is_empty());
        // A size of negative extents is empty; a rectangle of zero is too.
        assert!(Size::new(-1, 3).is_empty());
        assert!(!Rect::new(0, 0, 1, 1).is_empty());
    }

    #[test]
    fn extents_shrink_to_keep_the_edges_within_range() {
        let rect = Rect::new(i32::MAX - 10, 0, 100, 5);
        assert_eq!(rect.width(), 10);
        assert_eq!(rect.right(), i32::MAX);
    }

    #[test]
    fn intersections() {
        let a = Rect::new(0, 0, 100, 50);
        assert_eq!(a.intersected(&Rect::new(90, 40, 20, 20)), Rect::new(90, 40, 10, 10));
        assert_eq!(a.intersected(&Rect::new(100, 0, 5, 5)), Rect::default());
        assert_eq!(a.intersected(&Rect::new(10, 10, 0, 5)), Rect::default());
        assert_eq!(a.intersected(&Rect::new(-5, -5, 10, 10)), Rect::new(0, 0, 5, 5));
    }

    #[test]
    fn enclosing_rectangles_cover_every_touched_pixel() {
        assert_eq!(RectF::new(0.5, 1.25, 10.0, 2.0).to_enclosing_rect(), Rect::new(0, 1, 11, 3));
        assert_eq!(RectF::new(-0.5, 0.0, 1.0, -2.0).to_enclosing_rect(), Rect::new(-1, 0, 2, 0));
    }

    #[test]
    fn translation_keeps_the_size() {
        assert_eq!(Rect::new(10, 20, 30, 40).translated(-10, -25), Rect::new(0, -5, 30, 40));
    }
}
