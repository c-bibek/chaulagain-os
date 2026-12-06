// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Outlines of lines and curves kept in `f64`, and the linear gradients
//! that fill them. The painter draws a path in logical pixels, antialiased
//! and not snapped; Skia only sees it at the last moment, mapped to device
//! pixels in double precision first.

use std::f64::consts::PI;

use skia_safe as sk;

use crate::geometry::{Color, PointF, RectF};

/// How far along a quarter circle's tangents a cubic puts its control
/// points to follow it.
const KAPPA: f64 = 0.5522847498;

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum LineCap {
    Butt,
    Round,
    Square,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum LineJoin {
    Miter,
    Round,
    Bevel,
}

/// Which points a path's fill covers where its outline crosses itself.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Hash)]
pub enum FillRule {
    /// Covered where the outline winds around the point at all.
    #[default]
    Winding,
    /// Covered where the outline crosses an odd number of times.
    EvenOdd,
}

/// The kinds of [`Element`]: a cubic is one `CurveTo` holding its first
/// control point and two `CurveToData`, the second control point and the end.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum ElementKind {
    MoveTo,
    LineTo,
    CurveTo,
    CurveToData,
}

/// One entry of a path's flat element list ([`Path::elements`]), in which
/// quadratics are their equal cubics and a close is a line back to where
/// the subpath started.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct Element {
    pub kind: ElementKind,
    pub x: f64,
    pub y: f64,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum Verb {
    Move,
    Line,
    Quad,
    Cubic,
    Close,
}

impl Verb {
    fn point_count(self) -> usize {
        match self {
            Verb::Move | Verb::Line => 1,
            Verb::Quad => 2,
            Verb::Cubic => 3,
            Verb::Close => 0,
        }
    }
}

/// An outline of straight lines and quadratic and cubic curves, in
/// logical pixels.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Path {
    verbs: Vec<Verb>,
    points: Vec<PointF>,
    fill_rule: FillRule,
}

impl Path {
    pub fn new() -> Path {
        Path::default()
    }

    pub fn move_to(&mut self, point: PointF) {
        self.verbs.push(Verb::Move);
        self.points.push(point);
    }

    pub fn line_to(&mut self, point: PointF) {
        self.verbs.push(Verb::Line);
        self.points.push(point);
    }

    pub fn quad_to(&mut self, control: PointF, end: PointF) {
        self.verbs.push(Verb::Quad);
        self.points.extend([control, end]);
    }

    pub fn cubic_to(&mut self, control1: PointF, control2: PointF, end: PointF) {
        self.verbs.push(Verb::Cubic);
        self.points.extend([control1, control2, end]);
    }

    pub fn close(&mut self) {
        self.verbs.push(Verb::Close);
    }

    /// A line from the current point to the start of an arc (a move when
    /// nothing is open), then the arc: part of the ellipse inside `rect`,
    /// from `start_angle` over `sweep_length` degrees. Angles grow
    /// counter-clockwise on screen from three o'clock. Each quarter turn or
    /// less is one cubic. An empty rect adds nothing.
    pub fn arc_to(&mut self, rect: RectF, start_angle: f64, sweep_length: f64) {
        if rect.width <= 0.0 || rect.height <= 0.0 {
            return;
        }
        let (rx, ry) = (rect.width / 2.0, rect.height / 2.0);
        let (cx, cy) = (rect.x + rx, rect.y + ry);
        let radians = |degrees: f64| degrees * PI / 180.0;
        // y grows downwards, so a positive angle goes up.
        let on_ellipse = |angle: f64| PointF::new(cx + rx * angle.cos(), cy - ry * angle.sin());

        let start = radians(start_angle);
        let first = on_ellipse(start);
        match self.verbs.last() {
            None | Some(Verb::Close) => self.move_to(first),
            Some(_) if self.points.last() != Some(&first) => self.line_to(first),
            Some(_) => {}
        }

        let pieces = ((sweep_length.abs() / 90.0 - 1e-9).ceil() as i32).max(1);
        let step = radians(sweep_length) / pieces as f64;
        let handle = 4.0 / 3.0 * (step / 4.0).tan();
        for piece in 0..pieces {
            let from_angle = start + step * piece as f64;
            let to_angle = from_angle + step;
            let from = on_ellipse(from_angle);
            let to = on_ellipse(to_angle);
            let control1 = PointF::new(
                from.x - handle * rx * from_angle.sin(),
                from.y - handle * ry * from_angle.cos(),
            );
            let control2 =
                PointF::new(to.x + handle * rx * to_angle.sin(), to.y + handle * ry * to_angle.cos());
            self.cubic_to(control1, control2, to);
        }
    }

    /// A closed subpath of its own, clockwise from the top left.
    pub fn add_rect(&mut self, rect: RectF) {
        self.move_to(PointF::new(rect.x, rect.y));
        self.line_to(PointF::new(rect.right(), rect.y));
        self.line_to(PointF::new(rect.right(), rect.bottom()));
        self.line_to(PointF::new(rect.x, rect.bottom()));
        self.line_to(PointF::new(rect.x, rect.y));
        self.close();
    }

    /// A closed subpath with elliptical corners of `rx` by `ry`, each kept
    /// to half the rect; a plain rect when either is nothing.
    pub fn add_rounded_rect(&mut self, rect: RectF, rx: f64, ry: f64) {
        let rx = clamp(rx, 0.0, rect.width / 2.0);
        let ry = clamp(ry, 0.0, rect.height / 2.0);
        if rx <= 0.0 || ry <= 0.0 {
            self.add_rect(rect);
            return;
        }
        let (hx, hy) = (rx * KAPPA, ry * KAPPA);
        let (left, top, right, bottom) = (rect.x, rect.y, rect.right(), rect.bottom());
        let p = PointF::new;
        // From the top of the right edge, round clockwise.
        self.move_to(p(right, top + ry));
        self.line_to(p(right, bottom - ry));
        self.cubic_to(p(right, bottom - ry + hy), p(right - rx + hx, bottom), p(right - rx, bottom));
        self.line_to(p(left + rx, bottom));
        self.cubic_to(p(left + rx - hx, bottom), p(left, bottom - ry + hy), p(left, bottom - ry));
        self.line_to(p(left, top + ry));
        self.cubic_to(p(left, top + ry - hy), p(left + rx - hx, top), p(left + rx, top));
        self.line_to(p(right - rx, top));
        self.cubic_to(p(right - rx + hx, top), p(right, top + ry - hy), p(right, top + ry));
        self.close();
    }

    /// The ellipse inside the rect as four cubics, a closed subpath starting
    /// at three o'clock.
    pub fn add_ellipse(&mut self, rect: RectF) {
        let (rx, ry) = (rect.width / 2.0, rect.height / 2.0);
        let (cx, cy) = (rect.x + rx, rect.y + ry);
        let (hx, hy) = (rx * KAPPA, ry * KAPPA);
        let p = PointF::new;
        self.move_to(p(cx + rx, cy));
        self.cubic_to(p(cx + rx, cy + hy), p(cx + hx, cy + ry), p(cx, cy + ry));
        self.cubic_to(p(cx - hx, cy + ry), p(cx - rx, cy + hy), p(cx - rx, cy));
        self.cubic_to(p(cx - rx, cy - hy), p(cx - hx, cy - ry), p(cx, cy - ry));
        self.cubic_to(p(cx + hx, cy - ry), p(cx + rx, cy - hy), p(cx + rx, cy));
        self.close();
    }

    pub fn add_polygon(&mut self, points: &[PointF], closed: bool) {
        let Some((first, rest)) = points.split_first() else {
            return;
        };
        self.move_to(*first);
        for point in rest {
            self.line_to(*point);
        }
        if closed {
            self.close();
        }
    }

    /// Appends the other path's subpaths; this path keeps its fill rule.
    pub fn add_path(&mut self, other: &Path) {
        self.verbs.extend_from_slice(&other.verbs);
        self.points.extend_from_slice(&other.points);
    }

    pub fn fill_rule(&self) -> FillRule {
        self.fill_rule
    }

    pub fn set_fill_rule(&mut self, rule: FillRule) {
        self.fill_rule = rule;
    }

    /// Nothing drawn: no elements, or a lone move.
    pub fn is_empty(&self) -> bool {
        matches!(self.verbs.as_slice(), [] | [Verb::Move])
    }

    pub fn clear(&mut self) {
        self.verbs.clear();
        self.points.clear();
    }

    /// The bounds of every point, control points included.
    pub fn control_point_rect(&self) -> RectF {
        let Some(first) = self.points.first() else {
            return RectF::default();
        };
        let mut bounds = Bounds::at(*first);
        for point in &self.points {
            bounds.include(*point);
        }
        bounds.rect()
    }

    /// The exact bounds of the outline: where its curves actually reach.
    pub fn bounding_rect(&self) -> RectF {
        let Some(first) = self.points.first() else {
            return RectF::default();
        };
        let mut bounds = Bounds::at(*first);
        let mut current = PointF::default();
        let mut start = PointF::default();
        let mut index = 0;
        for verb in &self.verbs {
            match verb {
                Verb::Move => {
                    current = self.points[index];
                    start = current;
                }
                Verb::Line => current = self.points[index],
                Verb::Quad => {
                    let (c1, c2) = quad_as_cubic(current, self.points[index], self.points[index + 1]);
                    let end = self.points[index + 1];
                    bounds.include_cubic(current, c1, c2, end);
                    current = end;
                }
                Verb::Cubic => {
                    let end = self.points[index + 2];
                    bounds.include_cubic(current, self.points[index], self.points[index + 1], end);
                    current = end;
                }
                Verb::Close => current = start,
            }
            if *verb != Verb::Close {
                bounds.include(current);
            }
            index += verb.point_count();
        }
        bounds.rect()
    }

    /// Whether the fill covers the point, by the fill rule.
    pub fn contains(&self, point: PointF) -> bool {
        self.to_sk_path().contains(sk::Point::new(point.x as f32, point.y as f32))
    }

    /// The common flat element list (see [`Element`]). A move right after a
    /// move replaces it; something drawn after a close starts again from
    /// where the closed subpath began.
    pub fn elements(&self) -> Vec<Element> {
        let mut list: Vec<Element> = Vec::new();
        let element = |kind, point: PointF| Element { kind, x: point.x, y: point.y };
        let mut start = PointF::default();
        let mut current = PointF::default();
        let mut needs_move = true;
        let mut index = 0;
        for verb in &self.verbs {
            if matches!(verb, Verb::Line | Verb::Quad | Verb::Cubic) && needs_move {
                list.push(element(ElementKind::MoveTo, start));
                current = start;
                needs_move = false;
            }
            match verb {
                Verb::Move => {
                    if list.last().is_some_and(|last| last.kind == ElementKind::MoveTo) {
                        list.pop();
                    }
                    current = self.points[index];
                    start = current;
                    list.push(element(ElementKind::MoveTo, current));
                    needs_move = false;
                }
                Verb::Line => {
                    current = self.points[index];
                    list.push(element(ElementKind::LineTo, current));
                }
                Verb::Quad => {
                    let end = self.points[index + 1];
                    let (c1, c2) = quad_as_cubic(current, self.points[index], end);
                    list.push(element(ElementKind::CurveTo, c1));
                    list.push(element(ElementKind::CurveToData, c2));
                    list.push(element(ElementKind::CurveToData, end));
                    current = end;
                }
                Verb::Cubic => {
                    list.push(element(ElementKind::CurveTo, self.points[index]));
                    list.push(element(ElementKind::CurveToData, self.points[index + 1]));
                    current = self.points[index + 2];
                    list.push(element(ElementKind::CurveToData, current));
                }
                Verb::Close => {
                    if !needs_move {
                        if current != start {
                            list.push(element(ElementKind::LineTo, start));
                        }
                        current = start;
                        needs_move = true;
                    }
                }
            }
            index += verb.point_count();
        }
        list
    }

    pub fn element_count(&self) -> usize {
        self.elements().len()
    }

    pub fn translate(&mut self, dx: f64, dy: f64) {
        for point in &mut self.points {
            point.x += dx;
            point.y += dy;
        }
    }

    pub fn translated(&self, dx: f64, dy: f64) -> Path {
        let mut path = self.clone();
        path.translate(dx, dy);
        path
    }

    /// Every point, control points included, through `map`: an affine
    /// map keeps the outline exact.
    pub fn transformed(&self, map: impl Fn(PointF) -> PointF) -> Path {
        let mut path = self.clone();
        for point in &mut path.points {
            *point = map(*point);
        }
        path
    }

    /// Each subpath as a polygon, curves cut into lines that stay within
    /// about `tolerance` of them. Subpaths of a single point are left out.
    pub fn to_subpath_polygons(&self, tolerance: f64) -> Vec<Vec<PointF>> {
        let mut polygons = Vec::new();
        let mut polygon: Vec<PointF> = Vec::new();
        let finish = |polygon: &mut Vec<PointF>, polygons: &mut Vec<Vec<PointF>>| {
            let done = std::mem::take(polygon);
            if done.len() > 1 {
                polygons.push(done);
            }
        };
        let list = self.elements();
        let mut i = 0;
        while i < list.len() {
            let at = PointF::new(list[i].x, list[i].y);
            match list[i].kind {
                ElementKind::MoveTo => {
                    finish(&mut polygon, &mut polygons);
                    polygon.push(at);
                }
                ElementKind::LineTo => polygon.push(at),
                ElementKind::CurveTo => {
                    let from = *polygon.last().expect("a curve follows a point");
                    let c2 = PointF::new(list[i + 1].x, list[i + 1].y);
                    let end = PointF::new(list[i + 2].x, list[i + 2].y);
                    flatten_cubic(&mut polygon, [from, at, c2, end], tolerance);
                    i += 2;
                }
                ElementKind::CurveToData => {}
            }
            i += 1;
        }
        finish(&mut polygon, &mut polygons);
        polygons
    }

    /// The area both fills cover together. Boolean results come back from
    /// Skia with curves in single precision.
    pub fn united(&self, other: &Path) -> Path {
        self.combined(other, sk::PathOp::Union)
    }

    pub fn intersected(&self, other: &Path) -> Path {
        self.combined(other, sk::PathOp::Intersect)
    }

    pub fn subtracted(&self, other: &Path) -> Path {
        self.combined(other, sk::PathOp::Difference)
    }

    fn combined(&self, other: &Path, op: sk::PathOp) -> Path {
        sk::op(&self.to_sk_path(), &other.to_sk_path(), op).map(|path| Path::from_sk_path(&path)).unwrap_or_default()
    }

    /// The area a pen of `width` covers going along the outline, as a
    /// winding fill. The usual defaults are a square cap, a bevel join and a
    /// miter limit of 2.
    pub fn stroked(&self, width: f64, cap: LineCap, join: LineJoin, miter_limit: f64) -> Path {
        let mut pen = sk::Paint::default();
        pen.set_style(sk::PaintStyle::Stroke);
        pen.set_stroke_width(width as f32);
        pen.set_stroke_miter(miter_limit as f32);
        pen.set_stroke_cap(sk_cap(cap));
        pen.set_stroke_join(sk_join(join));
        let mut outline = sk::PathBuilder::new();
        sk::path_utils::fill_path_with_paint(&self.to_sk_path(), &pen, &mut outline, None, None);
        let mut result = Path::from_sk_path(&outline.detach());
        result.fill_rule = FillRule::Winding;
        result
    }

    /// The path for Skia as it is.
    pub fn to_sk_path(&self) -> sk::Path {
        self.to_sk_path_mapped(|point| point)
    }

    /// The path for Skia, each point through `map` in double precision
    /// before it is rounded to single. An outline that is a rounded
    /// rectangle goes to Skia as one, which it fills and clips exactly
    /// without a coverage mask.
    pub fn to_sk_path_mapped(&self, map: impl Fn(PointF) -> PointF) -> sk::Path {
        let mut builder = sk::PathBuilder::new();
        builder.set_fill_type(match self.fill_rule {
            FillRule::Winding => sk::PathFillType::Winding,
            FillRule::EvenOdd => sk::PathFillType::EvenOdd,
        });
        if let Some((rrect, direction, start)) = self.rounded_rect(&map) {
            builder.add_rrect(rrect, direction, start);
            return builder.detach();
        }
        let point = |p: PointF| {
            let mapped = map(p);
            sk::Point::new(mapped.x as f32, mapped.y as f32)
        };
        let mut index = 0;
        for verb in &self.verbs {
            let at = &self.points[index..index + verb.point_count()];
            match verb {
                Verb::Move => builder.move_to(point(at[0])),
                Verb::Line => builder.line_to(point(at[0])),
                Verb::Quad => builder.quad_to(point(at[0]), point(at[1])),
                Verb::Cubic => builder.cubic_to(point(at[0]), point(at[1]), point(at[2])),
                Verb::Close => builder.close(),
            };
            index += verb.point_count();
        }
        builder.detach()
    }

    /// A Skia path back in `f64`; conics, which round joins, caps and
    /// rounded rectangles come as, become four quadratics each.
    pub fn from_sk_path(source: &sk::Path) -> Path {
        let mut path = Path::new();
        path.fill_rule = match source.fill_type() {
            sk::PathFillType::EvenOdd | sk::PathFillType::InverseEvenOdd => FillRule::EvenOdd,
            _ => FillRule::Winding,
        };
        let at = |p: sk::Point| PointF::new(p.x as f64, p.y as f64);
        let points = source.points();
        let weights = source.conic_weights();
        let (mut index, mut weight) = (0, 0);
        let mut last = sk::Point::default();
        for verb in source.verbs() {
            match verb {
                sk::PathVerb::Move => {
                    last = points[index];
                    path.move_to(at(last));
                    index += 1;
                }
                sk::PathVerb::Line => {
                    last = points[index];
                    path.line_to(at(last));
                    index += 1;
                }
                sk::PathVerb::Quad => {
                    path.quad_to(at(points[index]), at(points[index + 1]));
                    last = points[index + 1];
                    index += 2;
                }
                sk::PathVerb::Conic => {
                    let mut quads = [sk::Point::default(); 1 + 2 * 4];
                    let count = sk::Path::convert_conic_to_quads(
                        last,
                        points[index],
                        points[index + 1],
                        weights[weight],
                        &mut quads,
                        2,
                    )
                    .unwrap_or(0);
                    for quad in 0..count {
                        path.quad_to(at(quads[1 + 2 * quad]), at(quads[2 + 2 * quad]));
                    }
                    last = points[index + 1];
                    index += 2;
                    weight += 1;
                }
                sk::PathVerb::Cubic => {
                    path.cubic_to(at(points[index]), at(points[index + 1]), at(points[index + 2]));
                    last = points[index + 2];
                    index += 3;
                }
                sk::PathVerb::Close => path.close(),
            }
        }
        path
    }

    /// Recognises one closed contour of edge-aligned lines with a
    /// quarter-ellipse cubic at some or all corners, as [`add_rounded_rect`],
    /// [`add_ellipse`] and arc-cornered outlines make, and gives it as a
    /// rounded rect with Skia's direction and start point for it.
    ///
    /// [`add_rounded_rect`]: Path::add_rounded_rect
    /// [`add_ellipse`]: Path::add_ellipse
    fn rounded_rect(&self, map: &impl Fn(PointF) -> PointF) -> Option<(sk::RRect, sk::PathDirection, usize)> {
        const MOST_SEGMENTS: usize = 10;
        let count = self.verbs.len();
        if !(6..=MOST_SEGMENTS + 2).contains(&count)
            || self.verbs[0] != Verb::Move
            || self.verbs[count - 1] != Verb::Close
        {
            return None;
        }

        struct Segment {
            curve: Option<(PointF, PointF)>,
            from: PointF,
            to: PointF,
        }
        let first = map(self.points[0]);
        let mut segments = Vec::with_capacity(MOST_SEGMENTS + 1);
        let mut current = first;
        let mut bounds = Bounds::at(first);
        let mut index = 1;
        let mut curves = 0;
        for verb in &self.verbs[1..count - 1] {
            let segment = match verb {
                Verb::Line => {
                    index += 1;
                    Segment { curve: None, from: current, to: map(self.points[index - 1]) }
                }
                Verb::Cubic => {
                    index += 3;
                    curves += 1;
                    Segment {
                        curve: Some((map(self.points[index - 3]), map(self.points[index - 2]))),
                        from: current,
                        to: map(self.points[index - 1]),
                    }
                }
                _ => return None,
            };
            current = segment.to;
            bounds.include(current);
            segments.push(segment);
        }
        if curves == 0 || curves > 4 {
            return None;
        }
        segments.push(Segment { curve: None, from: current, to: first });

        let (left, top, right, bottom) = (bounds.left, bounds.top, bounds.right, bounds.bottom);
        let (width, height) = (right - left, bottom - top);
        if !(width > 0.0) || !(height > 0.0) || !width.is_finite() || !height.is_finite() {
            return None;
        }
        let tolerance = width.max(height) * 1e-5 + 1e-6;
        let near = |a: f64, b: f64| (a - b).abs() <= tolerance;

        // Top left, top right, bottom right, bottom left.
        let mut radii = [(0.0f64, 0.0f64); 4];
        let mut rounded = [false; 4];
        let mut travelled = 0.0;
        let mut area = 0.0;
        for segment in &segments {
            let (from, to) = (segment.from, segment.to);
            let (dx, dy) = (to.x - from.x, to.y - from.y);
            area += from.x * to.y - to.x * from.y;
            travelled += dx.abs() + dy.abs();
            let Some((c1, c2)) = segment.curve else {
                let along_row = near(dy, 0.0) && (near(from.y, top) || near(from.y, bottom));
                let along_column = near(dx, 0.0) && (near(from.x, left) || near(from.x, right));
                if !along_row && !along_column {
                    return None;
                }
                continue;
            };

            if near(dx, 0.0) || near(dy, 0.0) {
                return None;
            }
            // The corner the curve turns around: where its two edges meet.
            let leaves_along_row = (c1.y - from.y).abs() <= (c1.x - from.x).abs();
            let corner =
                if leaves_along_row { PointF::new(to.x, from.y) } else { PointF::new(from.x, to.y) };
            let at_left = near(corner.x, left);
            let at_top = near(corner.y, top);
            if (!at_left && !near(corner.x, right)) || (!at_top && !near(corner.y, bottom)) {
                return None;
            }
            let which = match (at_top, at_left) {
                (true, true) => 0,
                (true, false) => 1,
                (false, false) => 2,
                (false, true) => 3,
            };
            if rounded[which] {
                return None;
            }
            rounded[which] = true;
            radii[which] = (dx.abs(), dy.abs());

            let slack = (dx.abs() + dy.abs()) * 0.005 + tolerance;
            let toward_corner =
                |p: PointF| PointF::new(p.x + (corner.x - p.x) * KAPPA, p.y + (corner.y - p.y) * KAPPA);
            let (e1, e2) = (toward_corner(from), toward_corner(to));
            if (c1.x - e1.x).abs() > slack
                || (c1.y - e1.y).abs() > slack
                || (c2.x - e2.x).abs() > slack
                || (c2.y - e2.y).abs() > slack
            {
                return None;
            }
        }
        // Round once, no edge walked twice.
        if (travelled - 2.0 * (width + height)).abs() > 8.0 * tolerance {
            return None;
        }
        if radii[0].0 + radii[1].0 > width + tolerance
            || radii[3].0 + radii[2].0 > width + tolerance
            || radii[0].1 + radii[3].1 > height + tolerance
            || radii[1].1 + radii[2].1 > height + tolerance
        {
            return None;
        }

        // Where the edges meet the corners, clockwise from the top left
        // corner's end on the top edge: Skia's numbering of a rounded rect's
        // possible start points.
        let joints = [
            (left + radii[0].0, top),
            (right - radii[1].0, top),
            (right, top + radii[1].1),
            (right, bottom - radii[2].1),
            (right - radii[2].0, bottom),
            (left + radii[3].0, bottom),
            (left, bottom - radii[3].1),
            (left, top + radii[0].1),
        ];
        let mut start = 0;
        let mut nearest = f64::MAX;
        for (i, (x, y)) in joints.iter().enumerate() {
            let distance = (x - first.x).abs() + (y - first.y).abs();
            if distance < nearest {
                nearest = distance;
                start = i;
            }
        }
        if nearest > 2.0 * tolerance {
            return None;
        }

        let corners = radii.map(|(x, y)| sk::Vector::new(x as f32, y as f32));
        let mut rrect = sk::RRect::default();
        rrect.set_rect_radii(sk::Rect::new(left as f32, top as f32, right as f32, bottom as f32), &corners);
        let direction = if area >= 0.0 { sk::PathDirection::CW } else { sk::PathDirection::CCW };
        Some((rrect, direction, start))
    }
}

/// Where a colour sits along a gradient.
#[derive(Copy, Clone, Debug, Default, PartialEq)]
pub struct GradientStop {
    /// 0 at the start, 1 at the end.
    pub position: f64,
    pub color: Color,
}

/// Colours along a line, in the same logical coordinates as what is filled.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LinearGradient {
    pub start: PointF,
    pub end: PointF,
    pub stops: Vec<GradientStop>,
}

impl LinearGradient {
    /// From `top` at the rect's top edge to `bottom` at its bottom edge.
    pub fn vertical(rect: RectF, top: Color, bottom: Color) -> LinearGradient {
        LinearGradient {
            start: PointF::new(rect.x, rect.y),
            end: PointF::new(rect.x, rect.bottom()),
            stops: vec![GradientStop { position: 0.0, color: top }, GradientStop { position: 1.0, color: bottom }],
        }
    }
}

pub(crate) fn sk_cap(cap: LineCap) -> sk::PaintCap {
    match cap {
        LineCap::Butt => sk::PaintCap::Butt,
        LineCap::Round => sk::PaintCap::Round,
        LineCap::Square => sk::PaintCap::Square,
    }
}

pub(crate) fn sk_join(join: LineJoin) -> sk::PaintJoin {
    match join {
        LineJoin::Miter => sk::PaintJoin::Miter,
        LineJoin::Round => sk::PaintJoin::Round,
        LineJoin::Bevel => sk::PaintJoin::Bevel,
    }
}

/// As the standard library's clamp, without its panic on bounds that cross.
fn clamp(value: f64, low: f64, high: f64) -> f64 {
    if value < low {
        low
    } else if high < value {
        high
    } else {
        value
    }
}

/// The control points of the cubic equal to a quadratic.
fn quad_as_cubic(from: PointF, control: PointF, end: PointF) -> (PointF, PointF) {
    (
        PointF::new(from.x + 2.0 / 3.0 * (control.x - from.x), from.y + 2.0 / 3.0 * (control.y - from.y)),
        PointF::new(end.x + 2.0 / 3.0 * (control.x - end.x), end.y + 2.0 / 3.0 * (control.y - end.y)),
    )
}

/// Points along the cubic after its first, enough that the chords stay
/// close to the curve.
fn flatten_cubic(polygon: &mut Vec<PointF>, [p0, p1, p2, p3]: [PointF; 4], tolerance: f64) {
    let distance = |a: PointF, b: PointF| (b.x - a.x).hypot(b.y - a.y);
    let length = distance(p0, p1) + distance(p1, p2) + distance(p2, p3);
    let steps = ((length / tolerance.max(1e-3)).sqrt().ceil() as i32).clamp(1, 1000);
    for step in 1..=steps {
        let t = step as f64 / steps as f64;
        let u = 1.0 - t;
        let along = |a: f64, b: f64, c: f64, d: f64| {
            u * u * u * a + 3.0 * u * u * t * b + 3.0 * u * t * t * c + t * t * t * d
        };
        polygon.push(PointF::new(along(p0.x, p1.x, p2.x, p3.x), along(p0.y, p1.y, p2.y, p3.y)));
    }
}

/// A running box around points.
struct Bounds {
    left: f64,
    top: f64,
    right: f64,
    bottom: f64,
}

impl Bounds {
    fn at(point: PointF) -> Bounds {
        Bounds { left: point.x, top: point.y, right: point.x, bottom: point.y }
    }

    fn include(&mut self, point: PointF) {
        self.left = self.left.min(point.x);
        self.right = self.right.max(point.x);
        self.top = self.top.min(point.y);
        self.bottom = self.bottom.max(point.y);
    }

    /// The cubic's turning points; its ends are included on their own.
    fn include_cubic(&mut self, p0: PointF, p1: PointF, p2: PointF, p3: PointF) {
        for t in turning_points(p0.x, p1.x, p2.x, p3.x) {
            let x = cubic_at(p0.x, p1.x, p2.x, p3.x, t);
            self.left = self.left.min(x);
            self.right = self.right.max(x);
        }
        for t in turning_points(p0.y, p1.y, p2.y, p3.y) {
            let y = cubic_at(p0.y, p1.y, p2.y, p3.y, t);
            self.top = self.top.min(y);
            self.bottom = self.bottom.max(y);
        }
    }

    fn rect(&self) -> RectF {
        RectF::new(self.left, self.top, self.right - self.left, self.bottom - self.top)
    }
}

fn cubic_at(p0: f64, p1: f64, p2: f64, p3: f64, t: f64) -> f64 {
    let u = 1.0 - t;
    u * u * u * p0 + 3.0 * u * u * t * p1 + 3.0 * u * t * t * p2 + t * t * t * p3
}

/// The parameters strictly inside (0, 1) where one coordinate of a cubic
/// stops growing or shrinking: the roots of its derivative.
fn turning_points(p0: f64, p1: f64, p2: f64, p3: f64) -> impl Iterator<Item = f64> {
    // The derivative is 3(a t² + b t + c).
    let a = -p0 + 3.0 * p1 - 3.0 * p2 + p3;
    let b = 2.0 * (p0 - 2.0 * p1 + p2);
    let c = p1 - p0;
    let mut roots = [None, None];
    if a.abs() < 1e-12 {
        if b.abs() > 1e-12 {
            roots[0] = Some(-c / b);
        }
    } else {
        let discriminant = b * b - 4.0 * a * c;
        if discriminant >= 0.0 {
            let root = discriminant.sqrt();
            roots = [Some((-b + root) / (2.0 * a)), Some((-b - root) / (2.0 * a))];
        }
    }
    roots.into_iter().flatten().filter(|t| *t > 0.0 && *t < 1.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(x: f64, y: f64) -> PointF {
        PointF::new(x, y)
    }

    fn assert_near(actual: f64, expected: f64, tolerance: f64) {
        assert!((actual - expected).abs() <= tolerance, "{actual} is not within {tolerance} of {expected}");
    }

    #[test]
    fn elements_follow_the_common_layout() {
        let mut path = Path::new();
        assert!(path.is_empty());
        path.move_to(p(5.0, 5.0));
        assert!(path.is_empty());
        path.move_to(p(0.0, 0.0));
        path.line_to(p(10.0, 0.0));
        path.cubic_to(p(10.0, 5.0), p(5.0, 10.0), p(0.0, 10.0));
        path.close();
        path.line_to(p(3.0, 3.0));
        let e = |kind, x, y| Element { kind, x, y };
        use ElementKind::*;
        let expected = vec![
            e(MoveTo, 0.0, 0.0),
            e(LineTo, 10.0, 0.0),
            e(CurveTo, 10.0, 5.0),
            e(CurveToData, 5.0, 10.0),
            e(CurveToData, 0.0, 10.0),
            e(LineTo, 0.0, 0.0),
            e(MoveTo, 0.0, 0.0),
            e(LineTo, 3.0, 3.0),
        ];
        assert_eq!(path.elements(), expected);
        assert_eq!(path.element_count(), expected.len());

        let mut quad = Path::new();
        quad.move_to(p(0.0, 0.0));
        quad.quad_to(p(3.0, 3.0), p(6.0, 0.0));
        let elements = quad.elements();
        assert_eq!(elements.len(), 4);
        assert_eq!((elements[1].x, elements[1].y), (2.0, 2.0));
        assert_eq!((elements[2].x, elements[2].y), (4.0, 2.0));
    }

    #[test]
    fn bounds_and_contains() {
        let mut ellipse = Path::new();
        ellipse.add_ellipse(RectF::new(10.0, 20.0, 40.0, 20.0));
        let bounds = ellipse.bounding_rect();
        assert_near(bounds.x, 10.0, 1e-9);
        assert_near(bounds.y, 20.0, 1e-9);
        assert_near(bounds.width, 40.0, 1e-9);
        assert_near(bounds.height, 20.0, 1e-9);
        assert!(ellipse.contains(p(30.0, 30.0)));
        assert!(!ellipse.contains(p(11.0, 21.0)));

        let mut curve = Path::new();
        curve.move_to(p(0.0, 0.0));
        curve.cubic_to(p(0.0, 10.0), p(10.0, 10.0), p(10.0, 0.0));
        assert_near(curve.bounding_rect().height, 7.5, 1e-9);
        assert_eq!(curve.control_point_rect(), RectF::new(0.0, 0.0, 10.0, 10.0));

        // Nested squares: filled under winding, a hole under even-odd.
        let mut nested = Path::new();
        nested.add_rect(RectF::new(0.0, 0.0, 10.0, 10.0));
        nested.add_rect(RectF::new(2.0, 2.0, 6.0, 6.0));
        assert!(nested.contains(p(5.0, 5.0)));
        nested.set_fill_rule(FillRule::EvenOdd);
        assert!(!nested.contains(p(5.0, 5.0)));
        assert!(nested.contains(p(1.0, 1.0)));

        let mut rounded = Path::new();
        rounded.add_rounded_rect(RectF::new(0.0, 0.0, 20.0, 10.0), 30.0, 2.0);
        assert_near(rounded.bounding_rect().width, 20.0, 1e-9);
        assert!(!rounded.contains(p(0.2, 0.2)));
        assert!(rounded.contains(p(10.0, 0.2)));
    }

    #[test]
    fn transforms_polygons_and_operations() {
        let mut square = Path::new();
        square.add_rect(RectF::new(0.0, 0.0, 10.0, 10.0));
        assert_eq!(square.translated(5.0, 1.0).bounding_rect(), RectF::new(5.0, 1.0, 10.0, 10.0));
        // A quarter turn clockwise on screen, then twice the size.
        let turned = square.transformed(|point| p(-2.0 * point.y, 2.0 * point.x));
        assert_eq!(turned.bounding_rect(), RectF::new(-20.0, 0.0, 20.0, 20.0));

        let polygons = square.to_subpath_polygons(0.25);
        assert_eq!(polygons.len(), 1);
        assert_eq!(polygons[0].len(), 5);

        let mut circle = Path::new();
        circle.add_ellipse(RectF::new(0.0, 0.0, 100.0, 100.0));
        let flattened = circle.to_subpath_polygons(0.25);
        assert_eq!(flattened.len(), 1);
        for point in &flattened[0] {
            assert_near((point.x - 50.0).hypot(point.y - 50.0), 50.0, 0.1);
        }

        let mut other = Path::new();
        other.add_rect(RectF::new(5.0, 5.0, 10.0, 10.0));
        let both = square.intersected(&other).bounding_rect();
        assert_near(both.x, 5.0, 1e-4);
        assert_near(both.width, 5.0, 1e-4);
        assert_near(square.united(&other).bounding_rect().width, 15.0, 1e-4);
        assert!(!square.subtracted(&other).contains(p(7.0, 7.0)));
        assert!(square.subtracted(&other).contains(p(2.0, 2.0)));
        assert!(square.intersected(&Path::new()).is_empty());

        let mut line = Path::new();
        line.move_to(p(0.0, 0.0));
        line.line_to(p(10.0, 0.0));
        let band = line.stroked(4.0, LineCap::Butt, LineJoin::Bevel, 2.0).bounding_rect();
        assert_near(band.y, -2.0, 1e-4);
        assert_near(band.height, 4.0, 1e-4);
        assert_near(band.width, 10.0, 1e-4);
        assert_near(line.stroked(4.0, LineCap::Square, LineJoin::Bevel, 2.0).bounding_rect().width, 14.0, 1e-4);
    }

    #[test]
    fn arcs_turn_as_the_common_path_does() {
        let mut path = Path::new();
        path.move_to(p(0.0, 0.0));
        path.arc_to(RectF::new(0.0, 0.0, 20.0, 20.0), 90.0, -90.0);
        let bounds = path.bounding_rect();
        assert_near(bounds.right(), 20.0, 1e-9);
        assert_near(bounds.y, 0.0, 1e-9);
        // A line to the arc's start, then a quarter turn clockwise on screen.
        let elements = path.elements();
        assert_eq!(elements.len(), 5);
        assert_eq!(elements[1].kind, ElementKind::LineTo);
        assert_near(elements[1].x, 10.0, 1e-9);
        assert_near(elements[4].x, 20.0, 1e-9);
        assert_near(elements[4].y, 10.0, 1e-9);
        // Nothing for an empty rect.
        path.arc_to(RectF::new(0.0, 0.0, 0.0, 0.0), 0.0, 90.0);
        assert_eq!(path.elements().len(), 5);
    }

    #[test]
    fn rounded_outlines_go_to_skia_as_rounded_rects() {
        let mut rounded = Path::new();
        rounded.add_rounded_rect(RectF::new(6.0, 2.0, 28.0, 16.0), 6.0, 6.0);
        let sk_path = rounded.to_sk_path();
        let rrect = sk_path.is_rrect().expect("a rounded rect");
        assert_eq!(*rrect.rect(), sk::Rect::new(6.0, 2.0, 34.0, 18.0));
        assert_eq!(rrect.radii(sk::rrect::Corner::UpperLeft), sk::Vector::new(6.0, 6.0));

        // Mapped to device pixels first.
        let mapped = rounded.to_sk_path_mapped(|point| p((point.x + 0.5) * 1.5, (point.y + 0.5) * 1.5));
        let rrect = mapped.is_rrect().expect("a rounded rect");
        assert_eq!(*rrect.rect(), sk::Rect::new(9.75, 3.75, 51.75, 27.75));

        let mut ellipse = Path::new();
        ellipse.add_ellipse(RectF::new(0.0, 0.0, 30.0, 20.0));
        assert!(ellipse.to_sk_path().is_oval().is_some());

        // An outline with one corner cut straight is no rounded rect.
        let mut cut = Path::new();
        cut.move_to(p(0.0, 0.0));
        cut.line_to(p(20.0, 0.0));
        cut.line_to(p(20.0, 10.0));
        cut.line_to(p(5.0, 10.0));
        cut.cubic_to(p(2.0, 10.0), p(0.0, 8.0), p(0.0, 5.0));
        cut.line_to(p(0.0, 0.0));
        cut.close();
        assert!(cut.to_sk_path().is_rrect().is_none());
        assert!(cut.contains(p(10.0, 5.0)));
    }

    #[test]
    fn skia_paths_come_back_with_conics_as_quadratics() {
        let circle = sk::Path::circle((10.0, 10.0), 5.0, None);
        let path = Path::from_sk_path(&circle);
        let bounds = path.bounding_rect();
        assert_near(bounds.x, 5.0, 1e-3);
        assert_near(bounds.width, 10.0, 1e-3);
        // Four conics of four quadratics each.
        let curves = path.elements().iter().filter(|e| e.kind == ElementKind::CurveTo).count();
        assert_eq!(curves, 16);
        assert!(path.contains(p(10.0, 10.0)));
        assert!(!path.contains(p(5.5, 5.5)));
    }

    #[test]
    fn vertical_gradients_run_down_the_rect() {
        let gradient = LinearGradient::vertical(RectF::new(1.0, 2.0, 3.0, 4.0), Color::WHITE, Color::BLACK);
        assert_eq!(gradient.start, p(1.0, 2.0));
        assert_eq!(gradient.end, p(1.0, 6.0));
        assert_eq!(gradient.stops.len(), 2);
        assert_eq!(gradient.stops[1], GradientStop { position: 1.0, color: Color::BLACK });
    }
}
