// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Points, sizes and rectangles in whole and fractional pixels, as the
//! compositor and image code work with them. Rectangles are half-open:
//! `right()` is `x() + width()`, and a rectangle never has a negative
//! width or height. The view tree keeps plainer structs of its own
//! (`danphe_ui::geometry`).

use std::fmt;
use std::ops::{Add, AddAssign, BitAnd, BitOr, Div, Mul, Neg, Sub, SubAssign};

use crate::strings::shortest;

/// Half away from zero, as truncating `value ± 0.5`: 0.49999999999999994
/// gives 1. Saturates at the i32 range; NaN gives 0.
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

/// True when the two differ by at most one part in 10^12 of the smaller.
pub fn fuzzy_compare(a: f64, b: f64) -> bool {
    (a - b).abs() * 1000000000000.0 <= a.abs().min(b.abs())
}

pub fn fuzzy_is_null(value: f64) -> bool {
    value.abs() <= 0.000000000001
}

/// Equality up to rounding error: by [`fuzzy_compare`], or by
/// [`fuzzy_is_null`] of the difference when either is 0.
pub fn fuzzy_compare_coordinate(a: f64, b: f64) -> bool {
    if a == 0.0 || b == 0.0 { fuzzy_is_null(a - b) } else { fuzzy_compare(a, b) }
}

fn clamp_to_int(value: i64) -> i32 {
    value.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32
}

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct Point {
    pub x: i32,
    pub y: i32,
}

impl Point {
    pub const fn new(x: i32, y: i32) -> Self {
        Point { x, y }
    }

    pub const fn is_origin(self) -> bool {
        self.x == 0 && self.y == 0
    }

    pub fn manhattan_length(self) -> i32 {
        self.x.abs() + self.y.abs()
    }

    pub const fn transposed(self) -> Point {
        Point::new(self.y, self.x)
    }
}

impl Add for Point {
    type Output = Point;
    fn add(self, other: Point) -> Point {
        Point::new(self.x + other.x, self.y + other.y)
    }
}

impl Sub for Point {
    type Output = Point;
    fn sub(self, other: Point) -> Point {
        Point::new(self.x - other.x, self.y - other.y)
    }
}

impl Neg for Point {
    type Output = Point;
    fn neg(self) -> Point {
        Point::new(-self.x, -self.y)
    }
}

impl AddAssign for Point {
    fn add_assign(&mut self, other: Point) {
        *self = *self + other;
    }
}

impl SubAssign for Point {
    fn sub_assign(&mut self, other: Point) {
        *self = *self - other;
    }
}

impl fmt::Display for Point {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{},{}", self.x, self.y)
    }
}

#[derive(Copy, Clone, Debug, Default, PartialEq)]
pub struct PointF {
    pub x: f64,
    pub y: f64,
}

impl PointF {
    pub const fn new(x: f64, y: f64) -> Self {
        PointF { x, y }
    }

    pub fn is_origin(self) -> bool {
        self.x == 0.0 && self.y == 0.0
    }

    pub fn manhattan_length(self) -> f64 {
        self.x.abs() + self.y.abs()
    }

    pub fn length(self) -> f64 {
        self.x.hypot(self.y)
    }

    pub fn transposed(self) -> PointF {
        PointF::new(self.y, self.x)
    }

    pub fn scaled(self, sx: f64, sy: f64) -> PointF {
        PointF::new(self.x * sx, self.y * sy)
    }

    pub fn to_point(self) -> Point {
        Point::new(round_to_int(self.x), round_to_int(self.y))
    }

    pub fn to_floored_point(self) -> Point {
        Point::new(floor_to_int(self.x), floor_to_int(self.y))
    }

    pub fn to_ceiled_point(self) -> Point {
        Point::new(ceil_to_int(self.x), ceil_to_int(self.y))
    }

    pub fn fuzzy_eq(self, other: PointF) -> bool {
        fuzzy_compare_coordinate(self.x, other.x) && fuzzy_compare_coordinate(self.y, other.y)
    }
}

impl From<Point> for PointF {
    fn from(point: Point) -> PointF {
        PointF::new(f64::from(point.x), f64::from(point.y))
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

impl Neg for PointF {
    type Output = PointF;
    fn neg(self) -> PointF {
        PointF::new(-self.x, -self.y)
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

impl fmt::Display for PointF {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{},{}", shortest(self.x), shortest(self.y))
    }
}

/// A pair of extents; unlike [`Rect`] it keeps negative values, so it
/// doubles as a difference of sizes.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct Size {
    pub width: i32,
    pub height: i32,
}

impl Size {
    pub const fn new(width: i32, height: i32) -> Self {
        Size { width, height }
    }

    /// True when either extent is zero or negative.
    pub const fn is_empty(self) -> bool {
        self.width <= 0 || self.height <= 0
    }

    pub fn area(self) -> i64 {
        i64::from(self.width) * i64::from(self.height)
    }

    pub const fn transposed(self) -> Size {
        Size::new(self.height, self.width)
    }

    pub fn expanded_to(self, other: Size) -> Size {
        Size::new(self.width.max(other.width), self.height.max(other.height))
    }

    pub fn bounded_to(self, other: Size) -> Size {
        Size::new(self.width.min(other.width), self.height.min(other.height))
    }
}

impl Add for Size {
    type Output = Size;
    fn add(self, other: Size) -> Size {
        Size::new(self.width + other.width, self.height + other.height)
    }
}

impl Sub for Size {
    type Output = Size;
    fn sub(self, other: Size) -> Size {
        Size::new(self.width - other.width, self.height - other.height)
    }
}

impl fmt::Display for Size {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}x{}", self.width, self.height)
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

    /// True when either extent is not above zero, NaN included.
    pub fn is_empty(self) -> bool {
        !(self.width > 0.0) || !(self.height > 0.0)
    }

    pub fn transposed(self) -> SizeF {
        SizeF::new(self.height, self.width)
    }

    pub fn scaled(self, sx: f64, sy: f64) -> SizeF {
        SizeF::new(self.width * sx, self.height * sy)
    }

    pub fn expanded_to(self, other: SizeF) -> SizeF {
        SizeF::new(self.width.max(other.width), self.height.max(other.height))
    }

    pub fn bounded_to(self, other: SizeF) -> SizeF {
        SizeF::new(self.width.min(other.width), self.height.min(other.height))
    }

    pub fn to_size(self) -> Size {
        Size::new(round_to_int(self.width), round_to_int(self.height))
    }

    pub fn to_floored_size(self) -> Size {
        Size::new(floor_to_int(self.width), floor_to_int(self.height))
    }

    pub fn to_ceiled_size(self) -> Size {
        Size::new(ceil_to_int(self.width), ceil_to_int(self.height))
    }

    pub fn fuzzy_eq(self, other: SizeF) -> bool {
        fuzzy_compare_coordinate(self.width, other.width) && fuzzy_compare_coordinate(self.height, other.height)
    }
}

impl From<Size> for SizeF {
    fn from(size: Size) -> SizeF {
        SizeF::new(f64::from(size.width), f64::from(size.height))
    }
}

impl Add for SizeF {
    type Output = SizeF;
    fn add(self, other: SizeF) -> SizeF {
        SizeF::new(self.width + other.width, self.height + other.height)
    }
}

impl Sub for SizeF {
    type Output = SizeF;
    fn sub(self, other: SizeF) -> SizeF {
        SizeF::new(self.width - other.width, self.height - other.height)
    }
}

impl Mul<f64> for SizeF {
    type Output = SizeF;
    fn mul(self, factor: f64) -> SizeF {
        SizeF::new(self.width * factor, self.height * factor)
    }
}

impl Div<f64> for SizeF {
    type Output = SizeF;
    fn div(self, divisor: f64) -> SizeF {
        SizeF::new(self.width / divisor, self.height / divisor)
    }
}

impl fmt::Display for SizeF {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}x{}", shortest(self.width), shortest(self.height))
    }
}

/// Edge distances: left, top, right, bottom.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct Insets {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl Insets {
    pub const fn new(left: i32, top: i32, right: i32, bottom: i32) -> Self {
        Insets { left, top, right, bottom }
    }

    pub const fn uniform(value: i32) -> Self {
        Insets::new(value, value, value, value)
    }

    pub const fn horizontal(self) -> i32 {
        self.left + self.right
    }

    pub const fn vertical(self) -> i32 {
        self.top + self.bottom
    }

    pub const fn is_empty(self) -> bool {
        self.left == 0 && self.top == 0 && self.right == 0 && self.bottom == 0
    }
}

impl Add for Insets {
    type Output = Insets;
    fn add(self, o: Insets) -> Insets {
        Insets::new(self.left + o.left, self.top + o.top, self.right + o.right, self.bottom + o.bottom)
    }
}

impl Sub for Insets {
    type Output = Insets;
    fn sub(self, o: Insets) -> Insets {
        Insets::new(self.left - o.left, self.top - o.top, self.right - o.right, self.bottom - o.bottom)
    }
}

impl Neg for Insets {
    type Output = Insets;
    fn neg(self) -> Insets {
        Insets::new(-self.left, -self.top, -self.right, -self.bottom)
    }
}

impl fmt::Display for Insets {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "l={} t={} r={} b={}", self.left, self.top, self.right, self.bottom)
    }
}

#[derive(Copy, Clone, Debug, Default, PartialEq)]
pub struct InsetsF {
    pub left: f64,
    pub top: f64,
    pub right: f64,
    pub bottom: f64,
}

impl InsetsF {
    pub const fn new(left: f64, top: f64, right: f64, bottom: f64) -> Self {
        InsetsF { left, top, right, bottom }
    }

    pub const fn uniform(value: f64) -> Self {
        InsetsF::new(value, value, value, value)
    }

    pub fn horizontal(self) -> f64 {
        self.left + self.right
    }

    pub fn vertical(self) -> f64 {
        self.top + self.bottom
    }

    pub fn is_empty(self) -> bool {
        self.left == 0.0 && self.top == 0.0 && self.right == 0.0 && self.bottom == 0.0
    }

    pub fn scaled(self, scale: f64) -> InsetsF {
        InsetsF::new(self.left * scale, self.top * scale, self.right * scale, self.bottom * scale)
    }
}

impl From<Insets> for InsetsF {
    fn from(i: Insets) -> InsetsF {
        InsetsF::new(f64::from(i.left), f64::from(i.top), f64::from(i.right), f64::from(i.bottom))
    }
}

impl fmt::Display for InsetsF {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "l={} t={} r={} b={}",
            shortest(self.left),
            shortest(self.top),
            shortest(self.right),
            shortest(self.bottom)
        )
    }
}

/// A half-open whole-pixel rectangle. A negative width or height becomes
/// zero, and the size shrinks so that `right()` and `bottom()` stay
/// within i32.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct Rect {
    x: i32,
    y: i32,
    width: i32,
    height: i32,
}

impl Rect {
    pub fn new(x: i32, y: i32, width: i32, height: i32) -> Self {
        let mut rect = Rect { x, y, width: 0, height: 0 };
        rect.set_size(width, height);
        rect
    }

    pub fn from_size(size: Size) -> Self {
        Rect::new(0, 0, size.width, size.height)
    }

    pub fn from_origin_size(origin: Point, size: Size) -> Self {
        Rect::new(origin.x, origin.y, size.width, size.height)
    }

    /// From edges; empty when right < left or bottom < top.
    pub fn from_edges(left: i32, top: i32, right: i32, bottom: i32) -> Self {
        Rect::new(
            left,
            top,
            clamp_to_int(i64::from(right) - i64::from(left)),
            clamp_to_int(i64::from(bottom) - i64::from(top)),
        )
    }

    /// The smallest rectangle holding both points, as edges in either order.
    pub fn bounding_rect(a: Point, b: Point) -> Self {
        Rect::from_edges(a.x.min(b.x), a.y.min(b.y), a.x.max(b.x), a.y.max(b.y))
    }

    pub const fn x(&self) -> i32 {
        self.x
    }
    pub const fn y(&self) -> i32 {
        self.y
    }
    pub const fn width(&self) -> i32 {
        self.width
    }
    pub const fn height(&self) -> i32 {
        self.height
    }
    pub const fn left(&self) -> i32 {
        self.x
    }
    pub const fn top(&self) -> i32 {
        self.y
    }
    pub const fn right(&self) -> i32 {
        self.x + self.width
    }
    pub const fn bottom(&self) -> i32 {
        self.y + self.height
    }
    pub const fn origin(&self) -> Point {
        Point::new(self.x, self.y)
    }
    pub const fn top_left(&self) -> Point {
        Point::new(self.x, self.y)
    }
    pub const fn top_right(&self) -> Point {
        Point::new(self.right(), self.y)
    }
    pub const fn bottom_left(&self) -> Point {
        Point::new(self.x, self.bottom())
    }
    pub const fn bottom_right(&self) -> Point {
        Point::new(self.right(), self.bottom())
    }
    /// x + width / 2, rounded towards zero.
    pub const fn center(&self) -> Point {
        Point::new(self.x + self.width / 2, self.y + self.height / 2)
    }
    pub fn center_f(&self) -> PointF {
        PointF::new(f64::from(self.x) + f64::from(self.width) / 2.0, f64::from(self.y) + f64::from(self.height) / 2.0)
    }
    pub const fn size(&self) -> Size {
        Size::new(self.width, self.height)
    }

    pub fn set_x(&mut self, x: i32) {
        self.x = x;
        self.set_size(self.width, self.height);
    }
    pub fn set_y(&mut self, y: i32) {
        self.y = y;
        self.set_size(self.width, self.height);
    }
    pub fn set_width(&mut self, width: i32) {
        self.set_size(width, self.height);
    }
    pub fn set_height(&mut self, height: i32) {
        self.set_size(self.width, height);
    }
    pub fn set_size(&mut self, width: i32, height: i32) {
        self.width = i64::from(width).clamp(0, i64::from(i32::MAX) - i64::from(self.x)) as i32;
        self.height = i64::from(height).clamp(0, i64::from(i32::MAX) - i64::from(self.y)) as i32;
    }
    pub fn set_rect(&mut self, x: i32, y: i32, width: i32, height: i32) {
        *self = Rect::new(x, y, width, height);
    }

    /// Moves one edge, keeping the opposite edge in place.
    pub fn set_left(&mut self, left: i32) {
        *self = Rect::from_edges(left, self.top(), self.right(), self.bottom());
    }
    pub fn set_top(&mut self, top: i32) {
        *self = Rect::from_edges(self.left(), top, self.right(), self.bottom());
    }
    pub fn set_right(&mut self, right: i32) {
        self.set_width(right - self.x);
    }
    pub fn set_bottom(&mut self, bottom: i32) {
        self.set_height(bottom - self.y);
    }

    /// Moves the rectangle, keeping its size.
    pub fn move_to(&mut self, x: i32, y: i32) {
        self.set_rect(x, y, self.width, self.height);
    }
    pub fn move_left(&mut self, left: i32) {
        self.move_to(left, self.y);
    }
    pub fn move_top(&mut self, top: i32) {
        self.move_to(self.x, top);
    }
    pub fn move_right(&mut self, right: i32) {
        self.move_to(right - self.width, self.y);
    }
    pub fn move_bottom(&mut self, bottom: i32) {
        self.move_to(self.x, bottom - self.height);
    }
    pub fn move_center(&mut self, point: Point) {
        self.move_to(point.x - self.width / 2, point.y - self.height / 2);
    }

    pub fn translate(&mut self, dx: i32, dy: i32) {
        self.move_to(self.x + dx, self.y + dy);
    }
    pub fn translated(&self, dx: i32, dy: i32) -> Rect {
        let mut rect = *self;
        rect.translate(dx, dy);
        rect
    }
    pub fn transposed(&self) -> Rect {
        Rect::new(self.x, self.y, self.height, self.width)
    }

    /// Adds the deltas to the left, top, right and bottom edges.
    pub fn adjusted(&self, dx1: i32, dy1: i32, dx2: i32, dy2: i32) -> Rect {
        Rect::from_edges(self.left() + dx1, self.top() + dy1, self.right() + dx2, self.bottom() + dy2)
    }
    pub fn margins_added(&self, insets: Insets) -> Rect {
        self.adjusted(-insets.left, -insets.top, insets.right, insets.bottom)
    }
    pub fn margins_removed(&self, insets: Insets) -> Rect {
        self.adjusted(insets.left, insets.top, -insets.right, -insets.bottom)
    }

    /// True when either extent is zero.
    pub const fn is_empty(&self) -> bool {
        self.width == 0 || self.height == 0
    }
    pub fn area(&self) -> i64 {
        i64::from(self.width) * i64::from(self.height)
    }

    pub fn contains_xy(&self, x: i32, y: i32) -> bool {
        x >= self.x && x < self.right() && y >= self.y && y < self.bottom()
    }
    pub fn contains_point(&self, point: Point) -> bool {
        self.contains_xy(point.x, point.y)
    }
    /// True when `rect` lies wholly inside; an empty `rect` counts when its
    /// origin and far corner fall within the edges.
    pub fn contains(&self, rect: &Rect) -> bool {
        rect.x >= self.x && rect.right() <= self.right() && rect.y >= self.y && rect.bottom() <= self.bottom()
    }
    /// False when either is empty.
    pub fn intersects(&self, rect: &Rect) -> bool {
        !self.is_empty()
            && !rect.is_empty()
            && rect.x < self.right()
            && rect.right() > self.x
            && rect.y < self.bottom()
            && rect.bottom() > self.y
    }
    /// Empty, at the origin, when they do not overlap.
    pub fn intersected(&self, rect: &Rect) -> Rect {
        if !self.intersects(rect) {
            return Rect::default();
        }
        Rect::from_edges(
            self.x.max(rect.x),
            self.y.max(rect.y),
            self.right().min(rect.right()),
            self.bottom().min(rect.bottom()),
        )
    }
    /// The bounding rectangle; an empty operand is ignored.
    pub fn united(&self, rect: &Rect) -> Rect {
        if rect.is_empty() {
            return *self;
        }
        if self.is_empty() {
            return *rect;
        }
        Rect::from_edges(
            self.x.min(rect.x),
            self.y.min(rect.y),
            self.right().max(rect.right()),
            self.bottom().max(rect.bottom()),
        )
    }

    /// Scaled into whole pixels, every pixel touched.
    pub fn scale_to_enclosing_rect(&self, scale: f64) -> Rect {
        RectF::from(*self).scaled(scale, scale).to_enclosing_rect()
    }
    /// Scaled into whole pixels, only whole ones.
    pub fn scale_to_enclosed_rect(&self, scale: f64) -> Rect {
        RectF::from(*self).scaled(scale, scale).to_enclosed_rect()
    }
    /// Scaled, each edge rounded.
    pub fn scale_to_rounded_rect(&self, scale: f64) -> Rect {
        RectF::from(*self).scaled(scale, scale).to_rounded_rect()
    }
}

impl BitAnd for Rect {
    type Output = Rect;
    fn bitand(self, other: Rect) -> Rect {
        self.intersected(&other)
    }
}

impl BitOr for Rect {
    type Output = Rect;
    fn bitor(self, other: Rect) -> Rect {
        self.united(&other)
    }
}

impl fmt::Display for Rect {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{},{} {}x{}", self.x, self.y, self.width, self.height)
    }
}

/// A half-open fractional rectangle; a negative or NaN width or height
/// becomes zero.
#[derive(Copy, Clone, Debug, Default, PartialEq)]
pub struct RectF {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

impl RectF {
    pub fn new(x: f64, y: f64, width: f64, height: f64) -> Self {
        let mut rect = RectF { x, y, width: 0.0, height: 0.0 };
        rect.set_size(width, height);
        rect
    }

    pub fn from_size(size: SizeF) -> Self {
        RectF::new(0.0, 0.0, size.width, size.height)
    }

    pub fn from_origin_size(origin: PointF, size: SizeF) -> Self {
        RectF::new(origin.x, origin.y, size.width, size.height)
    }

    pub fn from_edges(left: f64, top: f64, right: f64, bottom: f64) -> Self {
        RectF::new(left, top, right - left, bottom - top)
    }

    pub fn bounding_rect(a: PointF, b: PointF) -> Self {
        RectF::from_edges(a.x.min(b.x), a.y.min(b.y), a.x.max(b.x), a.y.max(b.y))
    }

    pub const fn x(&self) -> f64 {
        self.x
    }
    pub const fn y(&self) -> f64 {
        self.y
    }
    pub const fn width(&self) -> f64 {
        self.width
    }
    pub const fn height(&self) -> f64 {
        self.height
    }
    pub const fn left(&self) -> f64 {
        self.x
    }
    pub const fn top(&self) -> f64 {
        self.y
    }
    pub fn right(&self) -> f64 {
        self.x + self.width
    }
    pub fn bottom(&self) -> f64 {
        self.y + self.height
    }
    pub const fn origin(&self) -> PointF {
        PointF::new(self.x, self.y)
    }
    pub const fn top_left(&self) -> PointF {
        PointF::new(self.x, self.y)
    }
    pub fn top_right(&self) -> PointF {
        PointF::new(self.right(), self.y)
    }
    pub fn bottom_left(&self) -> PointF {
        PointF::new(self.x, self.bottom())
    }
    pub fn bottom_right(&self) -> PointF {
        PointF::new(self.right(), self.bottom())
    }
    pub fn center(&self) -> PointF {
        PointF::new(self.x + self.width / 2.0, self.y + self.height / 2.0)
    }
    pub const fn size(&self) -> SizeF {
        SizeF::new(self.width, self.height)
    }

    pub fn set_x(&mut self, x: f64) {
        self.x = x;
    }
    pub fn set_y(&mut self, y: f64) {
        self.y = y;
    }
    pub fn set_width(&mut self, width: f64) {
        self.set_size(width, self.height);
    }
    pub fn set_height(&mut self, height: f64) {
        self.set_size(self.width, height);
    }
    pub fn set_size(&mut self, width: f64, height: f64) {
        self.width = if width > 0.0 { width } else { 0.0 };
        self.height = if height > 0.0 { height } else { 0.0 };
    }
    pub fn set_rect(&mut self, x: f64, y: f64, width: f64, height: f64) {
        *self = RectF::new(x, y, width, height);
    }

    pub fn set_left(&mut self, left: f64) {
        *self = RectF::from_edges(left, self.top(), self.right(), self.bottom());
    }
    pub fn set_top(&mut self, top: f64) {
        *self = RectF::from_edges(self.left(), top, self.right(), self.bottom());
    }
    pub fn set_right(&mut self, right: f64) {
        self.set_width(right - self.x);
    }
    pub fn set_bottom(&mut self, bottom: f64) {
        self.set_height(bottom - self.y);
    }

    pub fn move_to(&mut self, x: f64, y: f64) {
        self.x = x;
        self.y = y;
    }
    pub fn move_left(&mut self, left: f64) {
        self.x = left;
    }
    pub fn move_top(&mut self, top: f64) {
        self.y = top;
    }
    pub fn move_right(&mut self, right: f64) {
        self.x = right - self.width;
    }
    pub fn move_bottom(&mut self, bottom: f64) {
        self.y = bottom - self.height;
    }
    pub fn move_center(&mut self, point: PointF) {
        self.move_to(point.x - self.width / 2.0, point.y - self.height / 2.0);
    }

    pub fn translate(&mut self, dx: f64, dy: f64) {
        self.x += dx;
        self.y += dy;
    }
    pub fn translated(&self, dx: f64, dy: f64) -> RectF {
        let mut rect = *self;
        rect.translate(dx, dy);
        rect
    }
    pub fn transposed(&self) -> RectF {
        RectF::new(self.x, self.y, self.height, self.width)
    }
    /// Origin and size both multiplied.
    pub fn scaled(&self, sx: f64, sy: f64) -> RectF {
        RectF::new(self.x * sx, self.y * sy, self.width * sx, self.height * sy)
    }

    pub fn adjusted(&self, dx1: f64, dy1: f64, dx2: f64, dy2: f64) -> RectF {
        RectF::from_edges(self.left() + dx1, self.top() + dy1, self.right() + dx2, self.bottom() + dy2)
    }
    pub fn margins_added(&self, insets: InsetsF) -> RectF {
        self.adjusted(-insets.left, -insets.top, insets.right, insets.bottom)
    }
    pub fn margins_removed(&self, insets: InsetsF) -> RectF {
        self.adjusted(insets.left, insets.top, -insets.right, -insets.bottom)
    }

    pub fn is_empty(&self) -> bool {
        self.width == 0.0 || self.height == 0.0
    }

    /// Half-open: a point on the right or bottom edge is outside.
    pub fn contains_xy(&self, x: f64, y: f64) -> bool {
        x >= self.x && x < self.right() && y >= self.y && y < self.bottom()
    }
    pub fn contains_point(&self, point: PointF) -> bool {
        self.contains_xy(point.x, point.y)
    }
    pub fn contains(&self, rect: &RectF) -> bool {
        rect.x >= self.x && rect.right() <= self.right() && rect.y >= self.y && rect.bottom() <= self.bottom()
    }
    pub fn intersects(&self, rect: &RectF) -> bool {
        !self.is_empty()
            && !rect.is_empty()
            && rect.x < self.right()
            && rect.right() > self.x
            && rect.y < self.bottom()
            && rect.bottom() > self.y
    }
    pub fn intersected(&self, rect: &RectF) -> RectF {
        if !self.intersects(rect) {
            return RectF::default();
        }
        RectF::from_edges(
            self.x.max(rect.x),
            self.y.max(rect.y),
            self.right().min(rect.right()),
            self.bottom().min(rect.bottom()),
        )
    }
    pub fn united(&self, rect: &RectF) -> RectF {
        if rect.is_empty() {
            return *self;
        }
        if self.is_empty() {
            return *rect;
        }
        RectF::from_edges(
            self.x.min(rect.x),
            self.y.min(rect.y),
            self.right().max(rect.right()),
            self.bottom().max(rect.bottom()),
        )
    }

    /// Floors the near edges and ceils the far ones: every touched pixel.
    pub fn to_enclosing_rect(&self) -> Rect {
        Rect::from_edges(floor_to_int(self.left()), floor_to_int(self.top()), ceil_to_int(self.right()), ceil_to_int(self.bottom()))
    }
    /// Ceils the near edges and floors the far ones: only whole pixels.
    pub fn to_enclosed_rect(&self) -> Rect {
        Rect::from_edges(ceil_to_int(self.left()), ceil_to_int(self.top()), floor_to_int(self.right()), floor_to_int(self.bottom()))
    }
    /// Rounds each edge.
    pub fn to_rounded_rect(&self) -> Rect {
        Rect::from_edges(round_to_int(self.left()), round_to_int(self.top()), round_to_int(self.right()), round_to_int(self.bottom()))
    }
    /// Rounds the origin, and the size with half the origin's rounding
    /// error added, so the size is off by at most 0.75 and the origin by 0.5.
    pub fn to_nearest_rect(&self) -> Rect {
        let x = round_to_int(self.x);
        let y = round_to_int(self.y);
        Rect::new(
            x,
            y,
            round_to_int(self.width + (self.x - f64::from(x)) / 2.0),
            round_to_int(self.height + (self.y - f64::from(y)) / 2.0),
        )
    }

    /// Origin and size compared up to rounding error.
    pub fn fuzzy_eq(&self, other: &RectF) -> bool {
        self.top_left().fuzzy_eq(other.top_left()) && self.size().fuzzy_eq(other.size())
    }
    /// Origin and far corner compared up to rounding error.
    pub fn fuzzy_eq_corners(&self, other: &RectF) -> bool {
        self.top_left().fuzzy_eq(other.top_left()) && self.bottom_right().fuzzy_eq(other.bottom_right())
    }
}

impl From<Rect> for RectF {
    fn from(rect: Rect) -> RectF {
        RectF {
            x: f64::from(rect.x),
            y: f64::from(rect.y),
            width: f64::from(rect.width),
            height: f64::from(rect.height),
        }
    }
}

impl BitAnd for RectF {
    type Output = RectF;
    fn bitand(self, other: RectF) -> RectF {
        self.intersected(&other)
    }
}

impl BitOr for RectF {
    type Output = RectF;
    fn bitor(self, other: RectF) -> RectF {
        self.united(&other)
    }
}

impl fmt::Display for RectF {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{},{} {}x{}", shortest(self.x), shortest(self.y), shortest(self.width), shortest(self.height))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rounding() {
        assert_eq!(round_to_int(0.5), 1);
        assert_eq!(round_to_int(-0.5), -1);
        assert_eq!(round_to_int(1.49), 1);
        assert_eq!(round_to_int(-2.5), -3);
        assert_eq!(round_to_int(0.49999999999999994), 1);
        assert_eq!(round_to_int(-0.4), 0);
        assert_eq!(round_to_int(1e300), i32::MAX);
        assert_eq!(round_to_int(-1e300), i32::MIN);
        assert_eq!(round_to_int(f64::NAN), 0);
        assert_eq!(floor_to_int(-0.1), -1);
        assert_eq!(ceil_to_int(0.1), 1);
        assert!(fuzzy_compare(1.0, 1.0 + 1e-14));
        assert!(!fuzzy_compare(1.0, 1.001));
        assert!(fuzzy_is_null(1e-13));
    }

    #[test]
    fn point_arithmetic() {
        let mut a = Point::new(3, 4);
        assert_eq!(a + Point::new(1, 1), Point::new(4, 5));
        assert_eq!(a - Point::new(1, 1), Point::new(2, 3));
        assert_eq!(-a, Point::new(-3, -4));
        assert_eq!(a.manhattan_length(), 7);
        assert_eq!(a.transposed(), Point::new(4, 3));
        a += Point::new(1, 2);
        assert_eq!(a, Point::new(4, 6));
        assert!(Point::default().is_origin());

        let f = PointF::new(1.5, -2.5);
        assert_eq!(f.to_point(), Point::new(2, -3));
        assert_eq!(f.to_floored_point(), Point::new(1, -3));
        assert_eq!(f.to_ceiled_point(), Point::new(2, -2));
        assert_eq!(f * 2.0, PointF::new(3.0, -5.0));
        assert_eq!(f / 2.0, PointF::new(0.75, -1.25));
        assert_eq!(PointF::from(Point::new(1, 2)), PointF::new(1.0, 2.0));
        assert_eq!(PointF::new(3.0, 4.0).length(), 5.0);
    }

    #[test]
    fn sizes() {
        assert!(Size::default().is_empty());
        assert!(Size::new(5, 0).is_empty());
        assert!(Size::new(-1, 5).is_empty());
        assert!(!Size::new(1, 1).is_empty());
        assert_eq!(Size::new(4, 2) - Size::new(5, 1), Size::new(-1, 1));
        assert_eq!(Size::new(4, 2).expanded_to(Size::new(1, 3)), Size::new(4, 3));
        assert_eq!(Size::new(4, 2).bounded_to(Size::new(1, 3)), Size::new(1, 2));
        assert_eq!(Size::new(4, 2).transposed(), Size::new(2, 4));
        assert_eq!(Size::new(70000, 70000).area(), 4900000000);

        assert_eq!(SizeF::new(1.5, 2.4).to_size(), Size::new(2, 2));
        assert_eq!(SizeF::new(1.5, 2.4).to_ceiled_size(), Size::new(2, 3));
        assert_eq!(SizeF::new(1.5, 2.4).to_floored_size(), Size::new(1, 2));
        assert_eq!(SizeF::new(2.0, 3.0) * 1.5, SizeF::new(3.0, 4.5));
        assert!(SizeF::new(f64::NAN, 1.0).is_empty());
    }

    #[test]
    fn rect_edges_are_exclusive() {
        let rect = Rect::new(10, 20, 30, 40);
        assert_eq!(rect.right(), 40);
        assert_eq!(rect.bottom(), 60);
        assert_eq!(rect.top_right(), Point::new(40, 20));
        assert_eq!(rect.bottom_right(), Point::new(40, 60));
        assert_eq!(rect.bottom_left(), Point::new(10, 60));
        assert_eq!(rect.center(), Point::new(25, 40));
        assert_eq!(Rect::new(0, 0, 5, 5).center(), Point::new(2, 2));
        assert_eq!(Rect::new(0, 0, 5, 5).center_f(), PointF::new(2.5, 2.5));
        assert!(rect.contains_point(Point::new(10, 20)));
        assert!(rect.contains_point(Point::new(39, 59)));
        assert!(!rect.contains_point(Point::new(40, 59)));
        assert!(!rect.contains_point(Point::new(39, 60)));
    }

    #[test]
    fn rect_clamps_negative_and_overflowing_sizes() {
        assert_eq!(Rect::new(5, 5, -3, 4).width(), 0);
        assert!(Rect::new(5, 5, -3, 4).is_empty());
        let huge = Rect::new(10, 0, i32::MAX, i32::MAX);
        assert_eq!(huge.right(), i32::MAX);
        assert_eq!(huge.width(), i32::MAX - 10);
        let negative = Rect::new(-10, -10, i32::MAX, i32::MAX);
        assert_eq!(negative.width(), i32::MAX);
        assert_eq!(Rect::from_edges(i32::MIN, 0, i32::MAX, 1).width(), i32::MAX);
        assert_eq!(Rect::from_edges(10, 10, 5, 20), Rect::new(10, 10, 0, 10));
    }

    #[test]
    fn rect_setters_and_moves() {
        let mut rect = Rect::new(10, 10, 20, 20);
        rect.set_left(5);
        assert_eq!(rect, Rect::new(5, 10, 25, 20));
        rect.set_right(40);
        assert_eq!(rect, Rect::new(5, 10, 35, 20));
        rect.set_top(0);
        assert_eq!(rect, Rect::new(5, 0, 35, 30));
        rect.set_bottom(10);
        assert_eq!(rect, Rect::new(5, 0, 35, 10));
        rect.move_right(100);
        assert_eq!(rect, Rect::new(65, 0, 35, 10));
        rect.move_bottom(50);
        assert_eq!(rect, Rect::new(65, 40, 35, 10));
        rect.move_center(Point::new(0, 0));
        assert_eq!(rect, Rect::new(-17, -5, 35, 10));
        rect.move_to(1, 2);
        assert_eq!(rect, Rect::new(1, 2, 35, 10));
        assert_eq!(rect.translated(1, 1), Rect::new(2, 3, 35, 10));
        assert_eq!(rect.adjusted(1, 1, -1, -1), Rect::new(2, 3, 33, 8));
        assert_eq!(rect.margins_added(Insets::new(1, 2, 3, 4)), Rect::new(0, 0, 39, 16));
        assert_eq!(rect.margins_removed(Insets::uniform(1)), Rect::new(2, 3, 33, 8));
        assert_eq!(rect.transposed(), Rect::new(1, 2, 10, 35));
        assert_eq!(Rect::from_size(Size::new(3, 4)), Rect::new(0, 0, 3, 4));
        assert_eq!(Rect::bounding_rect(Point::new(5, 1), Point::new(1, 5)), Rect::new(1, 1, 4, 4));
    }

    #[test]
    fn rect_set_operations() {
        let a = Rect::new(0, 0, 10, 10);
        let b = Rect::new(5, 5, 10, 10);
        assert!(a.intersects(&b));
        assert_eq!(a.intersected(&b), Rect::new(5, 5, 5, 5));
        assert_eq!(a & b, Rect::new(5, 5, 5, 5));
        assert_eq!(a.united(&b), Rect::new(0, 0, 15, 15));
        assert!(!a.intersects(&Rect::new(10, 0, 5, 5)));
        assert_eq!(a.intersected(&Rect::new(10, 0, 5, 5)), Rect::default());
        assert_eq!(a.united(&Rect::new(100, 100, 0, 5)), a);
        assert_eq!(Rect::default().united(&b), b);
        assert!(!a.intersects(&Rect::new(5, 5, 0, 0)));
        assert!(a.contains(&Rect::new(0, 0, 10, 10)));
        assert!(!a.contains(&Rect::new(0, 0, 11, 10)));
        assert!(a.contains(&Rect::new(10, 10, 0, 0)));
    }

    #[test]
    fn rect_f_conversions() {
        let rect = RectF::new(0.4, 0.6, 10.2, 10.3);
        assert_eq!(rect.to_enclosing_rect(), Rect::new(0, 0, 11, 11));
        assert_eq!(rect.to_enclosed_rect(), Rect::new(1, 1, 9, 9));
        assert_eq!(rect.to_rounded_rect(), Rect::new(0, 1, 11, 10));
        assert_eq!(rect.to_nearest_rect(), Rect::new(0, 1, 10, 10));
        assert_eq!(RectF::new(0.5, 0.5, 1.5, 1.5).to_nearest_rect(), Rect::new(1, 1, 1, 1));
        assert_eq!(RectF::new(-0.5, -0.5, 1.0, 1.0).to_enclosing_rect(), Rect::new(-1, -1, 2, 2));
        assert_eq!(RectF::from(Rect::new(1, 2, 3, 4)), RectF::new(1.0, 2.0, 3.0, 4.0));
        assert_eq!(Rect::new(1, 1, 3, 3).scale_to_enclosing_rect(1.5), Rect::new(1, 1, 5, 5));
        assert_eq!(Rect::new(1, 1, 3, 3).scale_to_enclosed_rect(1.5), Rect::new(2, 2, 4, 4));
        assert_eq!(Rect::new(1, 1, 3, 3).scale_to_rounded_rect(1.5), Rect::new(2, 2, 4, 4));
    }

    #[test]
    fn rect_f_operations() {
        let mut rect = RectF::new(0.0, 0.0, 10.0, 10.0);
        assert!(rect.contains_point(PointF::new(9.99, 0.0)));
        assert!(!rect.contains_point(PointF::new(10.0, 0.0)));
        assert_eq!(rect.intersected(&RectF::new(5.0, 5.0, 10.0, 10.0)), RectF::new(5.0, 5.0, 5.0, 5.0));
        assert_eq!(rect.united(&RectF::new(5.0, 5.0, 10.0, 10.0)), RectF::new(0.0, 0.0, 15.0, 15.0));
        assert_eq!(rect.scaled(1.5, 1.5), RectF::new(0.0, 0.0, 15.0, 15.0));
        assert_eq!(RectF::new(1.0, 1.0, 2.0, 2.0).scaled(2.0, 3.0), RectF::new(2.0, 3.0, 4.0, 6.0));
        assert_eq!(RectF::new(1.0, 1.0, -2.0, 2.0).width(), 0.0);
        assert_eq!(RectF::bounding_rect(PointF::new(3.0, 0.0), PointF::new(1.0, 2.0)), RectF::new(1.0, 0.0, 2.0, 2.0));
        assert_eq!(rect.margins_removed(InsetsF::uniform(0.5)), RectF::new(0.5, 0.5, 9.0, 9.0));
        assert_eq!(rect.center(), PointF::new(5.0, 5.0));
        rect.move_center(PointF::new(0.0, 0.0));
        assert_eq!(rect, RectF::new(-5.0, -5.0, 10.0, 10.0));
    }

    #[test]
    fn printing() {
        let text = format!("{} {} {}", Rect::new(1, 2, 3, 4), PointF::new(0.5, 1.0), Size::new(3, 4));
        assert_eq!(text, "1,2 3x4 0.5,1 3x4");
        assert_eq!(Insets::new(1, 2, 3, 4).to_string(), "l=1 t=2 r=3 b=4");
        assert_eq!(RectF::new(0.0, 1e5, 2.5, 3.0).to_string(), "0,1e+05 2.5x3");
    }

    #[test]
    fn fuzzy_equality() {
        assert!(PointF::new(1.0, 2.0).fuzzy_eq(PointF::new(1.0 + 1e-14, 2.0)));
        assert!(!PointF::new(1.0, 2.0).fuzzy_eq(PointF::new(1.0001, 2.0)));
        assert!(PointF::new(0.0, 0.0).fuzzy_eq(PointF::new(1e-13, -1e-13)));
        assert!(!PointF::new(0.0, 0.0).fuzzy_eq(PointF::new(1e-11, 0.0)));
        assert!(SizeF::new(0.1 + 0.2, 4.0).fuzzy_eq(SizeF::new(0.3, 4.0)));
        assert!(!SizeF::new(3.0, 4.0).fuzzy_eq(SizeF::new(3.0, 4.5)));
        assert!(RectF::new(1e6, 0.0, 10.0, 10.0).fuzzy_eq(&RectF::new(1e6 + 1e-7, 0.0, 10.0, 10.0)));
        assert!(!RectF::new(1e6, 0.0, 10.0, 10.0).fuzzy_eq(&RectF::new(1e6, 0.0, 10.0 + 1e-7, 10.0)));
        assert!(RectF::new(1e6, 0.0, 10.0, 10.0).fuzzy_eq_corners(&RectF::new(1e6, 0.0, 10.0 + 1e-7, 10.0)));
    }
}
