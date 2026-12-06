// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Rounded rects drawn as triangle strips, antialiased wherever they lie,
//! for the controls that move smoothly: switches, slider handles and
//! scroll bars. Each corner is a fan of ceil(r·π/6) chords (3 to 18). Every
//! outline is doubled by a ring of vertices pushed apart by up to half a
//! device pixel each way, the outer one transparent, so the colour ramps
//! across about a pixel; triangles then fill the pixels whose centres they
//! cover.

use skia_safe as sk;

use super::{clamp, max, min};
use crate::geometry::{Color, RectF};

/// Draws the rounded rect: `rect` in logical pixels, already offset, `scale`
/// device pixels to a logical one, a border of `border_width` inside the
/// outline, all at `opacity`.
#[allow(clippy::too_many_arguments)]
pub fn draw_smooth_rounded_rectangle(
    canvas: &sk::Canvas,
    rect: RectF,
    radius: f64,
    scale: f64,
    fill: Color,
    border_width: f64,
    border: Color,
    opacity: f32,
) {
    let rows = rows(rect.width as f32, rect.height as f32, radius as f32, border_width as f32, fill, border);
    let has_border = rows.pen_width > 0.0;
    let rows = rows.rows;
    let draw = |strip: Vec<Vertex>| draw_strip(canvas, &strip, rect.x, rect.y, scale, opacity);

    if fill.a > 0 {
        let mut strip = Vec::with_capacity(rows.len() * 2);
        for row in &rows {
            strip.push(row.right[Ring::Fill as usize]);
            strip.push(row.left[Ring::Fill as usize]);
        }
        draw(strip);
    }
    if has_border {
        draw(band(&rows, Ring::Fill, Ring::Inner));
        draw(band(&rows, Ring::Inner, Ring::Outer));
        draw(band(&rows, Ring::Outer, Ring::Edge));
    } else {
        draw(band(&rows, Ring::Fill, Ring::Edge));
    }
}

/// A point of the geometry in logical pixels, its colour, and how far it
/// is pushed in device pixels (see [`pushed`]).
#[derive(Copy, Clone, Debug, Default)]
struct Vertex {
    x: f32,
    y: f32,
    color: Color,
    dx: f32,
    dy: f32,
}

/// The outlines each row has a vertex of on each side, from the inside out.
#[derive(Copy, Clone)]
enum Ring {
    /// The fill's outline: inside the border when there is one.
    Fill,
    /// The border's inner outline, in its colour.
    Inner,
    /// The border's outer outline, in its colour.
    Outer,
    /// The transparent outline the colour fades to.
    Edge,
}

/// One horizontal slice of the shape: a vertex of each outline on each
/// side.
#[derive(Copy, Clone, Default)]
struct Row {
    right: [Vertex; 4],
    left: [Vertex; 4],
}

struct Rows {
    rows: Vec<Row>,
    pen_width: f32,
}

/// The rows from top to bottom, one at each step of the corners' arcs.
fn rows(width: f32, height: f32, radius: f32, border_width: f32, fill: Color, border: Color) -> Rows {
    let shorter = min(width, height);
    let pen_width = min(shorter * 0.5, border_width);
    // Never more than half the shorter side.
    let outer_radius = min(shorter * 0.4999, radius);
    let inner_radius = max(outer_radius - pen_width, 0.01);
    let delta = shorter * 0.5;
    let segments = clamp((outer_radius as f64 * (std::f64::consts::PI / 6.0)).ceil() as i32, 3, 18);
    // The transparent edge has the colour beside it, so only its alpha
    // ramps.
    let faded = if pen_width > 0.0 { border } else { fill }.with_alpha(0.0);

    let mut rows = Vec::with_capacity(2 * (segments as usize + 1));
    for part in 0..2 {
        let top = part == 0;
        let inner_centre_y = if top { inner_radius + pen_width } else { height - inner_radius - pen_width };
        let outer_centre_y = if top { outer_radius } else { height - outer_radius };
        let inner_left = inner_radius + pen_width;
        let inner_right = width - inner_radius - pen_width;
        let outer_left = outer_radius;
        let outer_right = width - outer_radius;
        for i in 0..=segments {
            // The top half turns from straight up to the side; the bottom
            // half on to straight down.
            let angle = (part as f64 + i as f64 / segments as f64) * std::f64::consts::PI / 2.0;
            let cos = angle.cos() as f32;
            let sin = angle.sin() as f32;
            let y = inner_centre_y - inner_radius * cos;
            let x_left = inner_left - inner_radius * sin;
            let x_right = inner_right + inner_radius * sin;
            let outer_y = outer_centre_y - outer_radius * cos;
            let outer_x_left = outer_left - outer_radius * sin;
            let outer_x_right = outer_right + outer_radius * sin;

            let vertex = |x, y, color, dx, dy| Vertex { x, y, color, dx, dy };
            let mut row = Row::default();
            // The fill pushes towards the middle until it is a pixel across.
            let dy = if top { max(0.0, delta - y) } else { min(0.0, height - y - delta) };
            row.right[Ring::Fill as usize] = vertex(x_right, y, fill, width - x_right - delta, dy);
            row.left[Ring::Fill as usize] = vertex(x_left, y, fill, delta - x_left, dy);
            let edge = if top { -delta } else { delta };
            if pen_width > 0.0 {
                let reach = 0.49 * pen_width;
                row.right[Ring::Inner as usize] = vertex(x_right, y, border, reach * sin, -reach * cos);
                row.left[Ring::Inner as usize] = vertex(x_left, y, border, -reach * sin, -reach * cos);
                row.right[Ring::Outer as usize] = vertex(outer_x_right, outer_y, border, -reach * sin, reach * cos);
                row.left[Ring::Outer as usize] = vertex(outer_x_left, outer_y, border, reach * sin, reach * cos);
                row.right[Ring::Edge as usize] = vertex(outer_x_right, outer_y, faded, delta, edge);
                row.left[Ring::Edge as usize] = vertex(outer_x_left, outer_y, faded, -delta, edge);
            } else {
                row.right[Ring::Edge as usize] = vertex(x_right, y, faded, delta, edge);
                row.left[Ring::Edge as usize] = vertex(x_left, y, faded, -delta, edge);
            }
            rows.push(row);
        }
    }
    Rows { rows, pen_width }
}

/// A closed band between two outlines: up the right side from the bottom,
/// down the left side from the top, each step inner then outer, the left
/// side's bottom pair also in front to close it.
fn band(rows: &[Row], inner: Ring, outer: Ring) -> Vec<Vertex> {
    let (inner, outer) = (inner as usize, outer as usize);
    let mut strip = Vec::with_capacity(rows.len() * 4 + 2);
    if let Some(last) = rows.last() {
        strip.extend([last.left[inner], last.left[outer]]);
    }
    for row in rows.iter().rev() {
        strip.extend([row.right[inner], row.right[outer]]);
    }
    for row in rows {
        strip.extend([row.left[inner], row.left[outer]]);
    }
    strip
}

/// Where a vertex pushed by `offset` device pixels along an axis ends up
/// relative to where it was: all the way under half a pixel, then
/// tapering so the ramp stays about a pixel wide.
fn pushed(offset: f32, scale: f64) -> f32 {
    if offset == 0.0 {
        return 0.0;
    }
    let d = offset.abs() as f64 * scale;
    let numerator = (d - 0.5) * 0.5;
    let factor = if numerator < 0.0 {
        1.0
    } else if d == 0.5 {
        0.0
    } else {
        min(1.0, numerator / ((d - 0.5) * (d - 0.5)))
    };
    (d * factor).copysign(offset as f64) as f32
}

/// Draws a triangle strip with its vertex colours interpolated
/// premultiplied. Skia interpolates them unpremultiplied, so each colour of
/// the strip is drawn on its own with only its alpha ramping, and the
/// passes are added up in a layer.
fn draw_strip(canvas: &sk::Canvas, strip: &[Vertex], origin_x: f64, origin_y: f64, scale: f64, opacity: f32) {
    if strip.len() < 3 {
        return;
    }
    let points: Vec<sk::Point> = strip
        .iter()
        .map(|vertex| {
            sk::Point::new(
                ((origin_x + vertex.x as f64) * scale) as f32 + pushed(vertex.dx, scale),
                ((origin_y + vertex.y as f64) * scale) as f32 + pushed(vertex.dy, scale),
            )
        })
        .collect();
    let rgb_of = |color: Color| color.argb() & 0xFF_FFFF;
    let mut rgbs: Vec<u32> = Vec::new();
    for vertex in strip {
        let rgb = rgb_of(vertex.color);
        if vertex.color.a > 0 && !rgbs.contains(&rgb) {
            rgbs.push(rgb);
        }
    }

    let pass = |rgb: u32, mode: sk::BlendMode, alpha: f32| {
        let strip_mode = sk::vertices::VertexMode::TriangleStrip;
        let mut vertices = sk::vertices::Builder::new(strip_mode, points.len(), 0, sk::vertices::BuilderFlags::HAS_COLORS);
        vertices.positions().copy_from_slice(&points);
        let colors = vertices.colors().expect("asked for colours");
        for (color, vertex) in colors.iter_mut().zip(strip) {
            let alpha = if rgb_of(vertex.color) == rgb { vertex.color.a as u32 } else { 0 };
            *color = sk::Color::new(alpha << 24 | rgb);
        }
        let mut paint = sk::Paint::default();
        paint.set_alpha_f(alpha);
        paint.set_blend_mode(mode);
        canvas.draw_vertices(&vertices.detach(), sk::BlendMode::Dst, &paint);
    };
    match rgbs.as_slice() {
        [] => {}
        [only] => pass(*only, sk::BlendMode::SrcOver, opacity),
        [first, rest @ ..] => {
            let bounds = sk::Rect::bounds_or_empty(&points).with_outset((1.0, 1.0));
            let mut layer = sk::Paint::default();
            layer.set_alpha_f(opacity);
            canvas.save_layer(&sk::canvas::SaveLayerRec::default().bounds(&bounds).paint(&layer));
            pass(*first, sk::BlendMode::Src, 1.0);
            for rgb in rest {
                pass(*rgb, sk::BlendMode::Plus, 1.0);
            }
            canvas.restore();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn draw(rect: RectF, radius: f64, fill: Color, border_width: f64, border: Color) -> (Vec<u8>, i32) {
        let width = 40;
        let mut surface = sk::surfaces::raster_n32_premul((width, 30)).expect("a raster surface");
        surface.canvas().clear(sk::Color::WHITE);
        draw_smooth_rounded_rectangle(surface.canvas(), rect, radius, 1.0, fill, border_width, border, 1.0);
        let info = surface.image_info();
        let mut bytes = vec![0u8; info.compute_min_byte_size()];
        assert!(surface.read_pixels(&info, &mut bytes, info.min_row_bytes(), (0, 0)));
        (bytes, width)
    }

    fn bgra(bytes: &[u8], width: i32, x: i32, y: i32) -> [u8; 4] {
        let i = ((y * width + x) * 4) as usize;
        [bytes[i], bytes[i + 1], bytes[i + 2], bytes[i + 3]]
    }

    #[test]
    fn pushes_vertices_at_most_half_a_pixel_beyond_the_first() {
        assert_eq!(pushed(0.0, 2.0), 0.0);
        assert_eq!(pushed(0.2, 1.0), 0.2);
        assert_eq!(pushed(-0.2, 2.0), -0.4);
        // Further out the push tapers off, to about half a pixel.
        assert!((pushed(10.0, 1.0) - 10.0 * 4.75 / 90.25).abs() < 1e-6);
        assert!(pushed(-40.0, 1.0) > -0.6);
    }

    #[test]
    fn corners_have_as_many_chords_as_the_radius_needs() {
        let small = rows(20.0, 10.0, 2.0, 0.0, Color::BLACK, Color::BLACK);
        assert_eq!(small.rows.len(), 2 * (3 + 1));
        let large = rows(200.0, 100.0, 40.0, 0.0, Color::BLACK, Color::BLACK);
        assert_eq!(large.rows.len(), 2 * (18 + 1));
        // A pill: the radius kept to half the height.
        let pill = rows(60.0, 20.0, 30.0, 1.0, Color::BLACK, Color::BLACK);
        assert_eq!(pill.rows.len(), 2 * (6 + 1));
        assert_eq!(pill.pen_width, 1.0);
    }

    #[test]
    fn fills_inside_and_fades_out_across_the_edge() {
        let blue = Color::rgb(0x0000FF);
        let (bytes, width) = draw(RectF::new(5.0, 5.0, 30.0, 20.0), 6.0, blue, 0.0, Color::TRANSPARENT);
        assert_eq!(bgra(&bytes, width, 20, 15), [255, 0, 0, 255]);
        assert_eq!(bgra(&bytes, width, 20, 2), [255, 255, 255, 255]);
        assert_eq!(bgra(&bytes, width, 5, 5), [255, 255, 255, 255]);
        // The straight left edge on a pixel boundary: the pixel inside is
        // mostly blue, the one outside mostly white.
        assert!(bgra(&bytes, width, 5, 15)[1] < 128);
        assert!(bgra(&bytes, width, 4, 15)[1] > 128);
    }

    #[test]
    fn borders_draw_in_their_own_colour_inside_the_outline() {
        let (bytes, width) =
            draw(RectF::new(5.0, 5.0, 30.0, 20.0), 6.0, Color::rgb(0x0000FF), 3.0, Color::rgb(0xFF0000));
        // Across the bottom edge: border, then fill.
        assert_eq!(bgra(&bytes, width, 20, 23), [0, 0, 255, 255]);
        assert_eq!(bgra(&bytes, width, 20, 15), [255, 0, 0, 255]);
    }
}
