// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! A 2D affine transform with row vectors, laid out and composed as the
//! common 2D graphics transform: a point maps to
//! `x' = m11 x + m21 y + dx`, `y' = m12 x + m22 y + dy`; `a * b` applies
//! `a` first, then `b`, and `translate`, `scale` and `rotate` apply their
//! step before the transform's own. It remembers its kind lazily (a later
//! translate or scale keeps a rotation's kind even when the shear has
//! become negligible) and maps through the same fast paths with the same
//! 1e-12 tolerance, so results match the C++ programs bit for bit.

use std::fmt;
use std::ops::{Mul, MulAssign};

use crate::geometry::{Point, PointF, Rect, RectF, fuzzy_is_null, round_to_int};
use crate::region::Region;
use crate::strings::shortest;

#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum TransformType {
    Identity,
    Translate,
    Scale,
    Rotate,
    Shear,
}

#[derive(Copy, Clone, Debug)]
pub struct AffineTransform {
    m11: f64,
    m12: f64,
    m21: f64,
    m22: f64,
    dx: f64,
    dy: f64,
    // The kind last worked out, and the highest kind of change since.
    kind: TransformType,
    dirty: TransformType,
}

impl Default for AffineTransform {
    fn default() -> Self {
        AffineTransform {
            m11: 1.0,
            m12: 0.0,
            m21: 0.0,
            m22: 1.0,
            dx: 0.0,
            dy: 0.0,
            kind: TransformType::Identity,
            dirty: TransformType::Identity,
        }
    }
}

impl AffineTransform {
    pub fn new(m11: f64, m12: f64, m21: f64, m22: f64, dx: f64, dy: f64) -> Self {
        AffineTransform { m11, m12, m21, m22, dx, dy, kind: TransformType::Identity, dirty: TransformType::Shear }
    }

    pub fn identity() -> Self {
        AffineTransform::default()
    }

    pub fn from_translate(dx: f64, dy: f64) -> Self {
        let kind = if dx == 0.0 && dy == 0.0 { TransformType::Identity } else { TransformType::Translate };
        AffineTransform { dx, dy, kind, ..AffineTransform::default() }
    }

    pub fn from_scale(sx: f64, sy: f64) -> Self {
        let kind = if sx == 1.0 && sy == 1.0 { TransformType::Identity } else { TransformType::Scale };
        AffineTransform { m11: sx, m22: sy, kind, ..AffineTransform::default() }
    }

    /// Exact for multiples of 90 degrees; positive turns clockwise on a
    /// y-down screen.
    pub fn from_rotation(degrees: f64) -> Self {
        let mut transform = AffineTransform::default();
        transform.rotate(degrees);
        transform
    }

    pub fn m11(&self) -> f64 {
        self.m11
    }
    pub fn m12(&self) -> f64 {
        self.m12
    }
    pub fn m21(&self) -> f64 {
        self.m21
    }
    pub fn m22(&self) -> f64 {
        self.m22
    }
    pub fn dx(&self) -> f64 {
        self.dx
    }
    pub fn dy(&self) -> f64 {
        self.dy
    }

    /// The kind, ignoring differences up to 1e-12 where it was last worked
    /// out.
    pub fn transform_type(&self) -> TransformType {
        use TransformType::*;
        if self.dirty == Identity || self.dirty < self.kind {
            return self.kind;
        }
        // Only kinds up to the highest change are worked out again.
        let mut level = self.dirty;
        loop {
            match level {
                Shear | Rotate => {
                    if !fuzzy_is_null(self.m12) || !fuzzy_is_null(self.m21) {
                        let dot = self.m11 * self.m21 + self.m12 * self.m22;
                        return if fuzzy_is_null(dot) { Rotate } else { Shear };
                    }
                    level = Scale;
                }
                Scale => {
                    if !fuzzy_is_null(self.m11 - 1.0) || !fuzzy_is_null(self.m22 - 1.0) {
                        return Scale;
                    }
                    level = Translate;
                }
                Translate => {
                    if !fuzzy_is_null(self.dx) || !fuzzy_is_null(self.dy) {
                        return Translate;
                    }
                    return Identity;
                }
                Identity => return Identity,
            }
        }
    }

    // Takes the kind as worked out now, as the C++ type() kept it.
    fn settle(&mut self) -> TransformType {
        self.kind = self.transform_type();
        self.dirty = TransformType::Identity;
        self.kind
    }

    pub fn is_identity(&self) -> bool {
        self.transform_type() == TransformType::Identity
    }
    pub fn is_translating(&self) -> bool {
        self.transform_type() >= TransformType::Translate
    }
    pub fn is_scaling(&self) -> bool {
        self.transform_type() >= TransformType::Scale
    }
    pub fn is_rotating(&self) -> bool {
        self.transform_type() >= TransformType::Rotate
    }
    pub fn determinant(&self) -> f64 {
        self.m11 * self.m22 - self.m12 * self.m21
    }

    /// The inverse, or nothing when the determinant (or a scale) is within
    /// 1e-12 of zero.
    pub fn inverted(&self) -> Option<AffineTransform> {
        use TransformType::*;
        let kind = self.transform_type();
        let mut result = AffineTransform::default();
        match kind {
            Identity => {}
            Translate => {
                result.dx = -self.dx;
                result.dy = -self.dy;
            }
            Scale => {
                if fuzzy_is_null(self.m11) || fuzzy_is_null(self.m22) {
                    return None;
                }
                result.m11 = 1.0 / self.m11;
                result.m22 = 1.0 / self.m22;
                result.dx = -self.dx * result.m11;
                result.dy = -self.dy * result.m22;
            }
            Rotate | Shear => {
                let det = self.determinant();
                if fuzzy_is_null(det) {
                    return None;
                }
                // The adjugate times the reciprocal, not divided: the last
                // bits follow the common implementation.
                let reciprocal = 1.0 / det;
                result = AffineTransform::new(
                    self.m22 * reciprocal,
                    -self.m12 * reciprocal,
                    -self.m21 * reciprocal,
                    self.m11 * reciprocal,
                    (self.m21 * self.dy - self.m22 * self.dx) * reciprocal,
                    (self.m12 * self.dx - self.m11 * self.dy) * reciprocal,
                );
            }
        }
        result.kind = kind;
        result.dirty = Identity;
        Some(result)
    }

    /// The inverse, or the identity when there is none, as the C++
    /// `inverted()` gave it.
    pub fn inverted_or_identity(&self) -> AffineTransform {
        self.inverted().unwrap_or_default()
    }

    pub fn translate(&mut self, dx: f64, dy: f64) -> &mut Self {
        use TransformType::*;
        if dx == 0.0 && dy == 0.0 {
            return self;
        }
        match self.settle() {
            Identity => {
                self.dx = dx;
                self.dy = dy;
            }
            Translate => {
                self.dx += dx;
                self.dy += dy;
            }
            Scale => {
                self.dx += dx * self.m11;
                self.dy += dy * self.m22;
            }
            Rotate | Shear => {
                self.dx += dx * self.m11 + dy * self.m21;
                self.dy += dy * self.m22 + dx * self.m12;
            }
        }
        self.dirty = self.dirty.max(Translate);
        self
    }

    pub fn scale(&mut self, sx: f64, sy: f64) -> &mut Self {
        use TransformType::*;
        if sx == 1.0 && sy == 1.0 {
            return self;
        }
        match self.settle() {
            Identity | Translate => {
                self.m11 = sx;
                self.m22 = sy;
            }
            Rotate | Shear => {
                self.m12 *= sx;
                self.m21 *= sy;
                self.m11 *= sx;
                self.m22 *= sy;
            }
            Scale => {
                self.m11 *= sx;
                self.m22 *= sy;
            }
        }
        self.dirty = self.dirty.max(Scale);
        self
    }

    pub fn rotate(&mut self, degrees: f64) -> &mut Self {
        use TransformType::*;
        if degrees == 0.0 {
            return self;
        }
        let (mut sina, mut cosa) = (0.0, 0.0);
        if degrees == 90.0 || degrees == -270.0 {
            sina = 1.0;
        } else if degrees == 270.0 || degrees == -90.0 {
            sina = -1.0;
        } else if degrees == 180.0 {
            cosa = -1.0;
        } else {
            let radians = degrees * (std::f64::consts::PI / 180.0);
            sina = radians.sin();
            cosa = radians.cos();
        }
        match self.settle() {
            Identity | Translate => {
                self.m11 = cosa;
                self.m12 = sina;
                self.m21 = -sina;
                self.m22 = cosa;
            }
            Scale => {
                let t11 = cosa * self.m11;
                let t12 = sina * self.m22;
                let t21 = -sina * self.m11;
                let t22 = cosa * self.m22;
                self.m11 = t11;
                self.m12 = t12;
                self.m21 = t21;
                self.m22 = t22;
            }
            Rotate | Shear => {
                let t11 = cosa * self.m11 + sina * self.m21;
                let t12 = cosa * self.m12 + sina * self.m22;
                let t21 = -sina * self.m11 + cosa * self.m21;
                let t22 = -sina * self.m12 + cosa * self.m22;
                self.m11 = t11;
                self.m12 = t12;
                self.m21 = t21;
                self.m22 = t22;
            }
        }
        self.dirty = self.dirty.max(Rotate);
        self
    }

    // `self` then `o`, into a fresh identity: entries the kind leaves out
    // stay exact.
    fn multiplied(&self, o: &AffineTransform) -> AffineTransform {
        use TransformType::*;
        let other_kind = o.transform_type();
        if other_kind == Identity {
            return *self;
        }
        let this_kind = self.transform_type();
        if this_kind == Identity {
            return *o;
        }
        let t = this_kind.max(other_kind);
        let mut result = AffineTransform::default();
        match t {
            Identity => {}
            Translate => {
                result.dx = self.dx + o.dx;
                result.dy = self.dy + o.dy;
            }
            Scale => {
                result.m11 = self.m11 * o.m11;
                result.m22 = self.m22 * o.m22;
                result.dx = self.dx * o.m11 + o.dx;
                result.dy = self.dy * o.m22 + o.dy;
            }
            Rotate | Shear => {
                result.m11 = self.m11 * o.m11 + self.m12 * o.m21;
                result.m12 = self.m11 * o.m12 + self.m12 * o.m22;
                result.m21 = self.m21 * o.m11 + self.m22 * o.m21;
                result.m22 = self.m21 * o.m12 + self.m22 * o.m22;
                result.dx = self.dx * o.m11 + self.dy * o.m21 + o.dx;
                result.dy = self.dx * o.m12 + self.dy * o.m22 + o.dy;
            }
        }
        result.kind = t;
        result.dirty = t;
        result
    }

    pub fn map_xy(&self, x: f64, y: f64) -> (f64, f64) {
        use TransformType::*;
        match self.transform_type() {
            Identity => (x, y),
            Translate => (x + self.dx, y + self.dy),
            Scale => (self.m11 * x + self.dx, self.m22 * y + self.dy),
            Rotate | Shear => (self.m11 * x + self.m21 * y + self.dx, self.m12 * x + self.m22 * y + self.dy),
        }
    }

    pub fn map(&self, point: PointF) -> PointF {
        let (x, y) = self.map_xy(point.x, point.y);
        PointF::new(x, y)
    }

    /// Rounded to the nearest pixel.
    pub fn map_point(&self, point: Point) -> Point {
        self.map(PointF::from(point)).to_point()
    }

    /// The bounding rectangle of the mapped corners.
    pub fn map_rect_f(&self, rect: &RectF) -> RectF {
        use TransformType::*;
        let t = self.transform_type();
        if t <= Translate {
            return rect.translated(self.dx, self.dy);
        }
        if t == Scale {
            let mut x = self.m11 * rect.x() + self.dx;
            let mut y = self.m22 * rect.y() + self.dy;
            let mut w = self.m11 * rect.width();
            let mut h = self.m22 * rect.height();
            if w < 0.0 {
                w = -w;
                x -= w;
            }
            if h < 0.0 {
                h = -h;
                y -= h;
            }
            return RectF::new(x, y, w, h);
        }
        let (x, y) = self.map_xy(rect.x(), rect.y());
        let (mut xmin, mut ymin, mut xmax, mut ymax) = (x, y, x, y);
        for (px, py) in [
            (rect.x() + rect.width(), rect.y()),
            (rect.x() + rect.width(), rect.y() + rect.height()),
            (rect.x(), rect.y() + rect.height()),
        ] {
            let (x, y) = self.map_xy(px, py);
            xmin = xmin.min(x);
            ymin = ymin.min(y);
            xmax = xmax.max(x);
            ymax = ymax.max(y);
        }
        RectF::new(xmin, ymin, xmax - xmin, ymax - ymin)
    }

    /// As [`Self::map_rect_f`] for whole pixels: translations and scales
    /// round the mapped origin and size, other transforms take
    /// `to_nearest_rect()` of the mapped bounds.
    pub fn map_rect(&self, rect: &Rect) -> Rect {
        use TransformType::*;
        let t = self.transform_type();
        if t <= Translate {
            return rect.translated(round_to_int(self.dx), round_to_int(self.dy));
        }
        if t == Scale {
            let mut x = round_to_int(self.m11 * f64::from(rect.x()) + self.dx);
            let mut y = round_to_int(self.m22 * f64::from(rect.y()) + self.dy);
            let mut w = round_to_int(self.m11 * f64::from(rect.width()));
            let mut h = round_to_int(self.m22 * f64::from(rect.height()));
            if w < 0 {
                w = -w;
                x -= w;
            }
            if h < 0 {
                h = -h;
                y -= h;
            }
            return Rect::new(x, y, w, h);
        }
        self.map_rect_f(&RectF::from(*rect)).to_nearest_rect()
    }

    /// Each rectangle mapped and enclosed in whole pixels.
    pub fn map_to_enclosing_region(&self, region: &Region) -> Region {
        if self.transform_type() == TransformType::Identity {
            return region.clone();
        }
        let rects: Vec<Rect> =
            region.iter().map(|rect| self.map_rect_f(&RectF::from(*rect)).to_enclosing_rect()).collect();
        Region::from_rects(&rects)
    }
}

/// Compares the matrices only.
impl PartialEq for AffineTransform {
    fn eq(&self, o: &AffineTransform) -> bool {
        self.m11 == o.m11 && self.m12 == o.m12 && self.m21 == o.m21 && self.m22 == o.m22 && self.dx == o.dx && self.dy == o.dy
    }
}

impl Mul for AffineTransform {
    type Output = AffineTransform;
    fn mul(self, other: AffineTransform) -> AffineTransform {
        self.multiplied(&other)
    }
}

impl MulAssign for AffineTransform {
    fn mul_assign(&mut self, other: AffineTransform) {
        *self = self.multiplied(&other);
    }
}

impl fmt::Display for AffineTransform {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "[{} {} {} {} {} {}]",
            shortest(self.m11),
            shortest(self.m12),
            shortest(self.m21),
            shortest(self.m22),
            shortest(self.dx),
            shortest(self.dy)
        )
    }
}

#[cfg(test)]
mod tests {
    use super::TransformType::*;
    use super::*;

    #[test]
    fn types() {
        assert_eq!(AffineTransform::default().transform_type(), Identity);
        assert_eq!(AffineTransform::from_translate(1.0, 0.0).transform_type(), Translate);
        assert_eq!(AffineTransform::from_scale(2.0, 1.0).transform_type(), Scale);
        assert_eq!(AffineTransform::from_rotation(90.0).transform_type(), Rotate);
        assert_eq!(AffineTransform::new(1.0, 0.5, 0.0, 1.0, 0.0, 0.0).transform_type(), Shear);
        assert_eq!(AffineTransform::new(1.0, 1e-13, 0.0, 1.0, 1e-13, 0.0).transform_type(), Identity);
        assert!(AffineTransform::default().is_identity());
        assert!(AffineTransform::from_rotation(30.0).is_rotating());
        // A later scale keeps a rotation's kind.
        let mut kept = AffineTransform::from_rotation(30.0);
        kept.scale(1e-20, 1.0);
        assert_eq!(kept.transform_type(), Rotate);
    }

    #[test]
    fn right_angles_are_exact() {
        let quarter = AffineTransform::from_rotation(90.0);
        assert_eq!(quarter, AffineTransform::new(0.0, 1.0, -1.0, 0.0, 0.0, 0.0));
        assert_eq!(quarter.map(PointF::new(1.0, 0.0)), PointF::new(0.0, 1.0));
        assert_eq!(AffineTransform::from_rotation(180.0), AffineTransform::new(-1.0, 0.0, 0.0, -1.0, 0.0, 0.0));
        assert_eq!(AffineTransform::from_rotation(-90.0), AffineTransform::new(0.0, -1.0, 1.0, 0.0, 0.0, 0.0));
        assert_eq!(AffineTransform::from_rotation(270.0), AffineTransform::from_rotation(-90.0));
    }

    #[test]
    fn steps_apply_before_the_transform() {
        let mut transform = AffineTransform::from_scale(2.0, 3.0);
        transform.translate(10.0, 20.0);
        assert_eq!(transform.map(PointF::new(0.0, 0.0)), PointF::new(20.0, 60.0));
        assert_eq!(transform, AffineTransform::from_translate(10.0, 20.0) * AffineTransform::from_scale(2.0, 3.0));

        let mut turned = AffineTransform::from_translate(100.0, 0.0);
        turned.rotate(90.0);
        assert_eq!(turned.map(PointF::new(1.0, 0.0)), PointF::new(100.0, 1.0));
        turned.scale(2.0, 1.0);
        assert_eq!(turned.map(PointF::new(1.0, 0.0)), PointF::new(100.0, 2.0));
    }

    #[test]
    fn composition_order() {
        let a = AffineTransform::from_translate(5.0, 0.0);
        let b = AffineTransform::from_scale(2.0, 2.0);
        assert_eq!((a * b).map(PointF::new(1.0, 1.0)), PointF::new(12.0, 2.0));
        assert_eq!((b * a).map(PointF::new(1.0, 1.0)), PointF::new(7.0, 2.0));
        let r = AffineTransform::from_rotation(90.0);
        assert_eq!((a * r).map(PointF::new(0.0, 0.0)), PointF::new(0.0, 5.0));
        let mut c = a;
        c *= r;
        assert_eq!(c, a * r);
    }

    #[test]
    fn inverse() {
        let scale = AffineTransform::new(2.0, 0.0, 0.0, 4.0, 6.0, 8.0);
        assert_eq!(scale.inverted(), Some(AffineTransform::new(0.5, 0.0, 0.0, 0.25, -3.0, -2.0)));

        let mut general = AffineTransform::from_translate(3.0, 4.0);
        general.rotate(30.0);
        general.scale(2.0, 0.5);
        let inverse = general.inverted().unwrap();
        let back = inverse.map(general.map(PointF::new(7.0, -3.0)));
        assert!((back.x - 7.0).abs() <= 1e-12);
        assert!((back.y + 3.0).abs() <= 1e-12);

        assert_eq!(AffineTransform::new(1.0, 1.0, 1.0, 1.0, 0.0, 0.0).inverted(), None);
        assert_eq!(AffineTransform::from_scale(0.0, 1.0).inverted_or_identity(), AffineTransform::default());
        assert_eq!(
            AffineTransform::from_translate(1.0, 2.0).inverted_or_identity(),
            AffineTransform::from_translate(-1.0, -2.0)
        );
    }

    #[test]
    fn map_rects() {
        let flip = AffineTransform::new(-1.0, 0.0, 0.0, 1.0, 10.0, 0.0);
        assert_eq!(flip.map_rect_f(&RectF::new(1.0, 2.0, 3.0, 4.0)), RectF::new(6.0, 2.0, 3.0, 4.0));
        assert_eq!(flip.map_rect(&Rect::new(1, 2, 3, 4)), Rect::new(6, 2, 3, 4));
        let quarter = AffineTransform::new(0.0, 1.0, -1.0, 0.0, 100.0, 0.0);
        assert_eq!(quarter.map_rect_f(&RectF::new(0.0, 0.0, 10.0, 20.0)), RectF::new(80.0, 0.0, 20.0, 10.0));
        assert_eq!(quarter.map_rect(&Rect::new(0, 0, 10, 20)), Rect::new(80, 0, 20, 10));
        assert_eq!(AffineTransform::from_scale(1.5, 1.5).map_rect(&Rect::new(1, 1, 3, 3)), Rect::new(2, 2, 5, 5));
        assert_eq!(AffineTransform::from_translate(0.5, -0.5).map_rect(&Rect::new(0, 0, 2, 2)), Rect::new(1, -1, 2, 2));
        assert_eq!(AffineTransform::from_scale(2.0, 2.0).map_point(Point::new(1, 2)), Point::new(2, 4));

        let region = Region::from_rects(&[Rect::new(0, 0, 2, 2), Rect::new(4, 0, 2, 2)]);
        assert_eq!(
            AffineTransform::from_scale(1.5, 1.5).map_to_enclosing_region(&region),
            Region::from_rects(&[Rect::new(0, 0, 3, 3), Rect::new(6, 0, 3, 3)])
        );
        assert_eq!(
            quarter.map_to_enclosing_region(&region),
            Region::from_rects(&[Rect::new(98, 0, 2, 2), Rect::new(98, 4, 2, 2)])
        );
        assert_eq!(AffineTransform::from_scale(2.0, 0.5).to_string(), "[2 0 0 0.5 0 0]");
    }
}
