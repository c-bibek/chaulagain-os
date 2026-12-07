// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! A bubble: a rounded body with an arrow standing out of one edge,
//! pointing at what opened it. The same outline is what a popup paints and
//! what it hands to the compositor as its blur shape, so blur, outline and
//! shadow match. Logical pixels, the shape's own coordinates.

use crate::geometry::{PointF, RectF};
use crate::path::Path;

// Keeps a fillet off the corner rounding, so the edge next to the arrow is
// straight.
const CORNER_CLEARANCE: f64 = 2.0;

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum Edge {
    #[default]
    None,
    Top,
    Bottom,
    Left,
    Right,
}

#[derive(Copy, Clone, Debug, PartialEq)]
pub struct BubbleShape {
    pub width: f64,
    pub height: f64,
    pub radius: f64,
    pub continuous_corners: bool,
    pub arrow_edge: Edge,
    /// Where the tip points, along the edge: x for top and bottom, y
    /// otherwise.
    pub arrow_position: f64,
    pub arrow_width: f64,
    pub arrow_length: f64,
    pub arrow_tip_radius: f64,
    pub arrow_base_radius: f64,
}

impl Default for BubbleShape {
    fn default() -> Self {
        BubbleShape {
            width: 0.0,
            height: 0.0,
            radius: 0.0,
            continuous_corners: true,
            arrow_edge: Edge::None,
            arrow_position: 0.0,
            arrow_width: 12.0,
            arrow_length: 6.0,
            arrow_tip_radius: 1.8,
            arrow_base_radius: 4.0,
        }
    }
}

fn continuous_corner_extent(radius: f64, half_size: f64) -> f64 {
    (radius * 1.5).clamp(0.0, half_size.max(0.0))
}

// An affine map as translate(centre), scale(rx, ry), rotate(angle) compose
// it, sines and cosines exact at quarter turns.
struct CornerMap {
    m11: f64,
    m12: f64,
    m21: f64,
    m22: f64,
    dx: f64,
    dy: f64,
    rotated: bool,
}

impl CornerMap {
    fn new(centre: PointF, rx: f64, ry: f64, angle: f64) -> CornerMap {
        let (mut sin, mut cos) = (0.0, 0.0);
        if angle == 90.0 || angle == -270.0 {
            sin = 1.0;
        } else if angle == 270.0 || angle == -90.0 {
            sin = -1.0;
        } else if angle == 180.0 {
            cos = -1.0;
        } else {
            let radians = angle * (std::f64::consts::PI / 180.0);
            sin = radians.sin();
            cos = radians.cos();
        }
        if angle == 0.0 {
            return CornerMap { m11: rx, m12: 0.0, m21: 0.0, m22: ry, dx: centre.x, dy: centre.y, rotated: false };
        }
        CornerMap { m11: cos * rx, m12: sin * ry, m21: -sin * rx, m22: cos * ry, dx: centre.x, dy: centre.y, rotated: true }
    }

    fn map(&self, point: PointF) -> PointF {
        if !self.rotated {
            return PointF::new(self.m11 * point.x + self.dx, self.m22 * point.y + self.dy);
        }
        PointF::new(
            self.m11 * point.x + self.m21 * point.y + self.dx,
            self.m12 * point.x + self.m22 * point.y + self.dy,
        )
    }
}

// One corner of x^3 + y^3 = 1, scaled to rx by ry around the centre and
// turned by the angle, in step with the toolkit's continuous corners.
fn add_continuous_corner(path: &mut Path, centre: PointF, rx: f64, ry: f64, angle: f64) {
    let transform = CornerMap::new(centre, rx, ry, angle);
    let diagonal = 0.5f64.cbrt();
    let sample = |t: f64| {
        if t <= 1.0 {
            let x = diagonal * t;
            let y = (1.0 - x * x * x).cbrt();
            return (PointF::new(x, -y), PointF::new(diagonal, diagonal * x * x / (y * y)));
        }
        let y = diagonal * (2.0 - t);
        let x = (1.0 - y * y * y).cbrt();
        (PointF::new(x, -y), PointF::new(diagonal * y * y / (x * x), diagonal))
    };
    path.line_to(transform.map(sample(0.0).0));
    const SEGMENTS: i32 = 8;
    let step = 2.0 / f64::from(SEGMENTS);
    for i in 0..SEGMENTS {
        let (start, start_tangent) = sample(f64::from(i) * step);
        let (end, end_tangent) = sample(f64::from(i + 1) * step);
        let mut first = PointF::new(start.x + start_tangent.x * step / 3.0, start.y + start_tangent.y * step / 3.0);
        let mut second = PointF::new(end.x - end_tangent.x * step / 3.0, end.y - end_tangent.y * step / 3.0);
        // Collinear end controls keep zero curvature at the straight edges.
        if i == 0 {
            second.y = -1.0;
        }
        if i == SEGMENTS - 1 {
            first.x = 1.0;
        }
        path.cubic_to(transform.map(first), transform.map(second), transform.map(end));
    }
}

// The arrow as built under the bottom edge, its fillets clamped to what its
// sides leave room for; all zero for an arrow without width or length.
#[derive(Default)]
struct Arrow {
    tip_radius: f64,
    // How far below the edge the tip fillet's centre lies.
    tip_centre: f64,
    base_radius: f64,
    // Half the edge the arrow takes, out to where its fillets meet the edge.
    footprint: f64,
}

fn arrow_geometry(shape: &BubbleShape) -> Arrow {
    let mut arrow = Arrow::default();
    let hw = shape.arrow_width / 2.0;
    let h = shape.arrow_length;
    if hw <= 0.0 || h <= 0.0 {
        return arrow;
    }
    let slant = hw.hypot(h);
    arrow.tip_radius = shape.arrow_tip_radius.clamp(0.0, h * hw / slant);
    arrow.tip_centre = h - arrow.tip_radius * slant / hw;
    let tip_start = (hw * hw + arrow.tip_centre * h) / slant;
    arrow.base_radius = shape.arrow_base_radius.clamp(0.0, tip_start * h / (slant - hw));
    arrow.footprint = hw + arrow.base_radius * (slant - hw) / h;
    arrow
}

impl BubbleShape {
    /// The part that is not arrow; content belongs in here. The arrow's
    /// length is reserved on its edge even when the edge is too short to
    /// show it, so the content does not jump.
    pub fn body_rect(&self) -> RectF {
        let length = if self.arrow_edge != Edge::None { self.arrow_length.max(0.0) } else { 0.0 };
        match self.arrow_edge {
            Edge::Top => RectF::new(0.0, length, self.width, self.height - length),
            Edge::Bottom => RectF::new(0.0, 0.0, self.width, self.height - length),
            Edge::Left => RectF::new(length, 0.0, self.width - length, self.height),
            Edge::Right => RectF::new(0.0, 0.0, self.width - length, self.height),
            Edge::None => RectF::new(0.0, 0.0, self.width, self.height),
        }
    }

    /// The narrowest edge that still shows the arrow.
    pub fn minimum_edge_length(&self) -> f64 {
        2.0 * (self.radius.max(0.0) * if self.continuous_corners { 1.5 } else { 1.0 }
            + arrow_geometry(self).footprint
            + CORNER_CLEARANCE)
    }

    pub fn arrow_visible(&self) -> bool {
        if self.arrow_edge == Edge::None || self.arrow_width <= 0.0 || self.arrow_length <= 0.0 {
            return false;
        }
        let body = self.body_rect();
        let horizontal = matches!(self.arrow_edge, Edge::Top | Edge::Bottom);
        let edge = if horizontal { body.width } else { body.height };
        if body.width <= 0.0 || body.height <= 0.0 {
            return false;
        }
        let corner = if self.continuous_corners {
            continuous_corner_extent(self.radius, edge / 2.0)
        } else {
            self.radius.clamp(0.0, body.width.min(body.height) / 2.0)
        };
        edge >= 2.0 * (corner + arrow_geometry(self).footprint + CORNER_CLEARANCE)
    }

    pub fn path(&self) -> Path {
        let body = self.body_rect();
        if body.width <= 0.0 || body.height <= 0.0 {
            return Path::new();
        }

        // Built with the arrow under the bottom edge, then turned onto its
        // edge.
        let horizontal = !matches!(self.arrow_edge, Edge::Left | Edge::Right);
        let w = if horizontal { body.width } else { body.height };
        let b = if horizontal { body.height } else { body.width };
        let r = self.radius.clamp(0.0, w.min(b) / 2.0);
        let rx = if self.continuous_corners { continuous_corner_extent(self.radius, w / 2.0) } else { r };
        let ry = if self.continuous_corners { continuous_corner_extent(self.radius, b / 2.0) } else { r };

        let mut path = Path::new();
        path.move_to(PointF::new(rx, 0.0));
        if self.continuous_corners {
            add_continuous_corner(&mut path, PointF::new(w - rx, ry), rx, ry, 0.0);
            add_continuous_corner(&mut path, PointF::new(w - rx, b - ry), rx, ry, 90.0);
        } else {
            path.arc_to(RectF::new(w - 2.0 * r, 0.0, 2.0 * r, 2.0 * r), 90.0, -90.0);
            path.arc_to(RectF::new(w - 2.0 * r, b - 2.0 * r, 2.0 * r, 2.0 * r), 0.0, -90.0);
        }
        if self.arrow_visible() {
            let arrow = arrow_geometry(self);
            let reach = arrow.footprint;
            let reserved = rx + reach + CORNER_CLEARANCE;
            let c = self.arrow_position.clamp(reserved, w - reserved);
            // The side's angle from the edge normal, in the degrees arc_to
            // takes.
            let side = (self.arrow_width / 2.0).atan2(self.arrow_length) * 180.0 / std::f64::consts::PI;
            let circle = |x: f64, y: f64, radius: f64| RectF::new(x - radius, y - radius, 2.0 * radius, 2.0 * radius);
            path.arc_to(circle(c + reach, b + arrow.base_radius, arrow.base_radius), 90.0, 90.0 - side);
            // arc_to adds nothing for an empty rect, which would cut the tip
            // off.
            if arrow.tip_radius > 0.0 {
                path.arc_to(circle(c, b + arrow.tip_centre, arrow.tip_radius), -side, 2.0 * side - 180.0);
            } else {
                path.line_to(PointF::new(c, b + self.arrow_length));
            }
            path.arc_to(circle(c - reach, b + arrow.base_radius, arrow.base_radius), side, 90.0 - side);
        }
        if self.continuous_corners {
            add_continuous_corner(&mut path, PointF::new(rx, b - ry), rx, ry, 180.0);
            add_continuous_corner(&mut path, PointF::new(rx, ry), rx, ry, 270.0);
        } else {
            path.arc_to(RectF::new(0.0, b - 2.0 * r, 2.0 * r, 2.0 * r), 270.0, -90.0);
            path.arc_to(RectF::new(0.0, 0.0, 2.0 * r, 2.0 * r), 180.0, -90.0);
        }
        path.close();

        let height = self.height;
        let width = self.width;
        match self.arrow_edge {
            Edge::Top => path.transformed(|p| PointF::new(p.x, -p.y + height)),
            Edge::Left => path.transformed(|p| PointF::new(-p.y + width, p.x)),
            Edge::Right => path.transformed(|p| PointF::new(p.y, p.x)),
            Edge::Bottom | Edge::None => path,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_arrow_takes_its_length_off_the_body() {
        let shape = BubbleShape { width: 200.0, height: 100.0, radius: 14.0, arrow_edge: Edge::Top, ..BubbleShape::default() };
        assert_eq!(shape.body_rect(), RectF::new(0.0, 6.0, 200.0, 94.0));
        assert!(shape.arrow_visible());
        let bounds = shape.path().bounding_rect();
        // The rounded tip stands out of the body, short of the full length.
        assert!(bounds.y >= 0.0 && bounds.y < 6.0, "{bounds:?}");
        assert!((bounds.bottom() - 100.0).abs() < 1e-6, "{bounds:?}");
        let narrow = BubbleShape { width: 30.0, ..shape };
        assert!(!narrow.arrow_visible());
        let plain = BubbleShape { width: 200.0, height: 100.0, radius: 14.0, continuous_corners: false, ..BubbleShape::default() };
        assert_eq!(plain.body_rect(), RectF::new(0.0, 0.0, 200.0, 100.0));
        assert_eq!(plain.minimum_edge_length(), 2.0 * (14.0 + arrow_geometry(&plain).footprint + 2.0));
    }
}
