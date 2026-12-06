// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Rounded rect outlines. Continuous corners follow the superellipse
//! x³ + y³ = 1 over one and a half times the nominal radius, so the
//! curvature grows from nothing where the straight edges end instead of
//! jumping to a circle's. The compositor rounds window silhouettes with the
//! same curve; the two must stay alike.

use skia_safe as sk;

use super::{clamp, max};

/// The outline of `rect` with corners of `radius`, both in device pixels.
/// Circular corners are a Skia rounded rect; continuous ones are cubics.
pub fn rounded_rect_path(rect: &sk::Rect, radius: f64, continuous: bool) -> sk::Path {
    if rect.is_empty() {
        return sk::Path::new();
    }
    if !continuous {
        let shorter = super::min(rect.width(), rect.height());
        let r = clamp(radius, 0.0, shorter as f64 / 2.0) as f32;
        return sk::Path::rrect(sk::RRect::new_rect_xy(rect, r, r), None);
    }

    let rx = corner_extent(radius, rect.width() as f64 / 2.0);
    let ry = corner_extent(radius, rect.height() as f64 / 2.0);
    if rx <= 0.0 || ry <= 0.0 {
        return sk::Path::rect(rect, None);
    }
    let (w, h) = (rect.width() as f64, rect.height() as f64);
    let at = |x: f64, y: f64| sk::Point::new(x as f32, y as f32);
    let mut outline = sk::PathBuilder::new();
    // Clockwise from the end of the top left corner: each corner turned a
    // further quarter.
    outline.move_to(at(rx, 0.0));
    add_corner(&mut outline, at(w - rx, ry), rx, ry, 0.0);
    add_corner(&mut outline, at(w - rx, h - ry), rx, ry, 90.0);
    add_corner(&mut outline, at(rx, h - ry), rx, ry, 180.0);
    add_corner(&mut outline, at(rx, ry), rx, ry, 270.0);
    outline.close();
    outline.detach().with_offset((rect.left, rect.top))
}

/// How far along each edge a continuous corner reaches.
fn corner_extent(radius: f64, half_side: f64) -> f64 {
    clamp(radius * 1.5, 0.0, max(half_side, 0.0))
}

/// A line to the corner's start, then the corner as eight cubics: the top
/// right quarter of the superellipse around `centre`, `rx` by `ry`, turned
/// clockwise by `degrees`.
fn add_corner(outline: &mut sk::PathBuilder, centre: sk::Point, rx: f64, ry: f64, degrees: f32) {
    let mut placement = sk::Matrix::translate(centre);
    placement.pre_scale((rx as f32, ry as f32), None);
    placement.pre_rotate(degrees, None);
    let place = |point: sk::Point| placement.map_point(point);

    const PIECES: i32 = 8;
    // The corner is walked by a parameter from 0 to 2, half each side of the
    // diagonal, so neither end's infinite slope is ever computed.
    let step = 2.0 / PIECES as f64;
    let handle = (step / 3.0) as f32;
    outline.line_to(place(superellipse_at(0.0).0));
    for piece in 0..PIECES {
        let (start, start_tangent) = superellipse_at(piece as f64 * step);
        let (end, end_tangent) = superellipse_at((piece + 1) as f64 * step);
        let mut control1 = start + start_tangent * handle;
        let mut control2 = end - end_tangent * handle;
        // The end handles lie along the straight edges, so the curvature
        // there is nothing, as on the edges.
        if piece == 0 {
            control2.y = -1.0;
        }
        if piece == PIECES - 1 {
            control1.x = 1.0;
        }
        outline.cubic_to(place(control1), place(control2), place(end));
    }
}

/// The point at parameter `t` of the unit corner, from straight above the
/// centre (t = 0) to straight right of it (t = 2), y pointing up as
/// negative; and a tangent there, scaled to the parameter.
fn superellipse_at(t: f64) -> (sk::Point, sk::Point) {
    let diagonal = 0.5f64.cbrt();
    if t <= 1.0 {
        let x = diagonal * t;
        let y = (1.0 - x * x * x).cbrt();
        let tangent = sk::Point::new(diagonal as f32, (diagonal * x * x / (y * y)) as f32);
        (sk::Point::new(x as f32, -y as f32), tangent)
    } else {
        let y = diagonal * (2.0 - t);
        let x = (1.0 - y * y * y).cbrt();
        let tangent = sk::Point::new((diagonal * y * y / (x * x)) as f32, diagonal as f32);
        (sk::Point::new(x as f32, -y as f32), tangent)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn circular_corners_are_skia_rounded_rects_kept_to_half_the_side() {
        let rect = sk::Rect::from_xywh(10.0, 20.0, 40.0, 16.0);
        let path = rounded_rect_path(&rect, 12.0, false);
        let rrect = path.is_rrect().expect("a rounded rect");
        assert_eq!(*rrect.rect(), rect);
        assert_eq!(rrect.radii(sk::rrect::Corner::UpperLeft), sk::Vector::new(8.0, 8.0));
        assert!(rounded_rect_path(&sk::Rect::from_xywh(0.0, 0.0, 0.0, 10.0), 4.0, true).is_empty());
    }

    #[test]
    fn continuous_corners_reach_further_and_stay_near_the_circle() {
        let rect = sk::Rect::from_xywh(0.0, 0.0, 100.0, 60.0);
        let continuous = rounded_rect_path(&rect, 10.0, true);
        assert_eq!(*continuous.bounds(), rect);
        // The curve starts one and a half radii along each edge, leaving it
        // very gently: a circle of the radius would leave it at 10.
        assert!(continuous.contains((14.0, 0.05)));
        assert!(!continuous.contains((5.0, 0.5)));
        let circular = rounded_rect_path(&rect, 10.0, false);
        assert!(circular.contains((11.0, 0.05)));
        // Across the diagonal it runs just inside the circle's arc.
        assert!(circular.contains((3.0, 3.0)));
        assert!(!continuous.contains((3.0, 3.0)));
        assert!(continuous.contains((3.2, 3.2)));
        // Mirrored in every corner.
        for (x, y) in [(96.8, 3.2), (96.8, 56.8), (3.2, 56.8)] {
            assert!(continuous.contains((x, y)));
        }
        assert!(!continuous.contains((0.5, 0.5)));
    }

    #[test]
    fn continuous_corners_shrink_with_the_rect_and_square_off_without_a_radius() {
        let small = sk::Rect::from_xywh(5.0, 5.0, 10.0, 30.0);
        let path = rounded_rect_path(&small, 20.0, true);
        assert_eq!(*path.bounds(), small);
        // Each corner reaches halfway along its side, so the ends are fully
        // round.
        assert!(!path.contains((5.2, 5.2)));
        assert!(path.contains((10.0, 5.1)));
        let square = rounded_rect_path(&small, 0.0, true);
        assert!(square.is_rect().is_some());
    }
}
