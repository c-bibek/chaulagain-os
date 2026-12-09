// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Whole-pixel rectangles, for damage: half-open, a negative extent
//! becoming zero and the size shrinking so the far edges stay within an int.

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rect {
    x: i32,
    y: i32,
    width: i32,
    height: i32,
}

impl Rect {
    pub fn new(x: i32, y: i32, width: i32, height: i32) -> Rect {
        Rect {
            x,
            y,
            width: (width as i64).clamp(0, i32::MAX as i64 - x as i64) as i32,
            height: (height as i64).clamp(0, i32::MAX as i64 - y as i64) as i32,
        }
    }

    /// From edges; empty when right < left or bottom < top.
    pub fn from_edges(left: i32, top: i32, right: i32, bottom: i32) -> Rect {
        let clamp = |value: i64| value.clamp(i32::MIN as i64, i32::MAX as i64) as i32;
        Rect::new(left, top, clamp(right as i64 - left as i64), clamp(bottom as i64 - top as i64))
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

    fn right(&self) -> i32 {
        self.x + self.width
    }

    fn bottom(&self) -> i32 {
        self.y + self.height
    }

    /// True when either extent is zero.
    pub fn is_empty(&self) -> bool {
        self.width == 0 || self.height == 0
    }

    fn intersects(&self, other: &Rect) -> bool {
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

    /// The bounding rectangle; an empty operand is ignored.
    pub fn united(&self, other: &Rect) -> Rect {
        if other.is_empty() {
            return *self;
        }
        if self.is_empty() {
            return *other;
        }
        Rect::from_edges(
            self.x.min(other.x),
            self.y.min(other.y),
            self.right().max(other.right()),
            self.bottom().max(other.bottom()),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rectangles_clip_and_unite_as_damage_needs() {
        assert_eq!(Rect::new(1, 2, -3, 4), Rect::new(1, 2, 0, 4));
        assert!(Rect::new(1, 2, 0, 4).is_empty());
        assert_eq!(Rect::new(i32::MAX - 1, 0, 10, 1).width(), 1);
        let full = Rect::new(0, 0, 100, 50);
        assert_eq!(Rect::new(90, 40, 20, 20).intersected(&full), Rect::new(90, 40, 10, 10));
        assert_eq!(Rect::new(200, 0, 5, 5).intersected(&full), Rect::default());
        assert_eq!(Rect::default().united(&Rect::new(1, 1, 2, 2)), Rect::new(1, 1, 2, 2));
        assert_eq!(Rect::new(0, 0, 1, 1).united(&Rect::new(5, 5, 1, 1)), Rect::new(0, 0, 6, 6));
        assert_eq!(Rect::new(3, 3, 1, 1).united(&Rect::new(9, 9, 0, 0)), Rect::new(3, 3, 1, 1));
    }
}
