// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Rounded rects on the pixel grid, the shape most controls are drawn
//! with. The straight edges fall on whole pixels and need no antialiasing,
//! so only the blocks around the corners are computed: each pixel's
//! coverage by the outline, and by the border's inner outline, from the
//! signed distance to the corner curve and the pixel's extent along its
//! normal (a quarter-pixel grid where the curve bends most). On the CPU the
//! coverage is computed here and cached by geometry; on the GPU a shader
//! computes the same per pixel.

use std::cell::RefCell;
use std::ops::{Add, Div, Mul, Sub};

use skia_safe as sk;

use super::{clamp, max, min};

/// A rounded rect in device pixels.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct RoundedShapeSpec {
    /// The pixels drawn into.
    pub quad: sk::IRect,
    pub radius: f32,
    /// The outline lies this far inside the quad; outside when negative.
    pub inset: f32,
    /// The border lies inside the outline.
    pub border_width: f32,
    pub continuous: bool,
    /// Premultiplied, with any opacity applied.
    pub fill: sk::Color4f,
    /// Premultiplied, with any opacity applied.
    pub border: sk::Color4f,
}

/// Draws the shape: the corner blocks from their coverage, the rest as
/// plain rects.
pub fn draw_rounded_shape(canvas: &sk::Canvas, spec: &RoundedShapeSpec) {
    let quad = spec.quad;
    if quad.is_empty() {
        return;
    }
    let block = corner_block(spec);
    let whole = 2 * block >= quad.width() || 2 * block >= quad.height();
    // The corner blocks in the quad: top left, top right, bottom left,
    // bottom right.
    let corners = [
        sk::IRect::from_xywh(0, 0, block, block),
        sk::IRect::from_xywh(quad.width() - block, 0, block, block),
        sk::IRect::from_xywh(0, quad.height() - block, block, block),
        sk::IRect::from_xywh(quad.width() - block, quad.height() - block, block, block),
    ];
    let placed = corners.map(|corner| corner.with_offset((quad.left, quad.top)));

    if canvas.recording_context().is_some() {
        draw_on_gpu(canvas, spec, whole, &placed);
    } else {
        draw_on_cpu(canvas, spec, block, whole, &corners, &placed);
    }
    if whole {
        return;
    }

    // Between the corners every edge is straight and crisp.
    let border = spec.border_width as i32;
    let inner_left = quad.left + block;
    let inner_right = quad.right - block;
    let inner_top = quad.top + block;
    let inner_bottom = quad.bottom - block;
    let flat = |left: i32, top: i32, right: i32, bottom: i32, color: &sk::Color4f| {
        fill_flat(canvas, sk::IRect::new(left, top, right, bottom), color)
    };
    flat(inner_left, quad.top, inner_right, quad.top + border, &spec.border);
    flat(inner_left, quad.top + border, inner_right, inner_top, &spec.fill);
    flat(inner_left, inner_bottom, inner_right, quad.bottom - border, &spec.fill);
    flat(inner_left, quad.bottom - border, inner_right, quad.bottom, &spec.border);
    flat(quad.left, inner_top, quad.left + border, inner_bottom, &spec.border);
    flat(quad.left + border, inner_top, quad.right - border, inner_bottom, &spec.fill);
    flat(quad.right - border, inner_top, quad.right, inner_bottom, &spec.border);
}

/// The side of the square at each corner that its curve, or the curve's
/// antialiasing, can reach.
fn corner_block(spec: &RoundedShapeSpec) -> i32 {
    let extent = if spec.continuous { spec.radius * 1.5 } else { spec.radius };
    ((extent - spec.inset).ceil() as i32 + 2).max(spec.border_width as i32).max(1)
}

/// A straight part in the 8-bit colour the premultiplied one was made from,
/// so flat areas blend as every other fill does.
fn fill_flat(canvas: &sk::Canvas, rect: sk::IRect, color: &sk::Color4f) {
    if color.a <= 0.0 || rect.right <= rect.left || rect.bottom <= rect.top {
        return;
    }
    let mut paint = sk::Paint::default();
    paint.set_color(sk::Color::from_argb(
        channel(color.a),
        channel(color.r / color.a),
        channel(color.g / color.a),
        channel(color.b / color.a),
    ));
    canvas.draw_irect(rect, &paint);
}

/// A colour channel from 0 to 1 in eight bits, rounded.
fn channel(value: f32) -> u8 {
    (clamp(value, 0.0, 1.0) * 255.0).round() as u8
}

// The CPU path.

/// The coverage of a shape's corner blocks, or of all of a small shape, by
/// geometry alone, so a fade, which changes only the colours, reuses it.
struct CoverageEntry {
    /// The quad's size for a whole shape; -1 for corner blocks, which are
    /// the same for any size the corners do not meet in.
    width: i32,
    height: i32,
    radius: f32,
    inset: f32,
    border_width: f32,
    continuous: bool,
    outer: Vec<f32>,
    inner: Vec<f32>,
}

impl CoverageEntry {
    fn fits(&self, spec: &RoundedShapeSpec, width: i32, height: i32) -> bool {
        self.width == width
            && self.height == height
            && self.radius == spec.radius
            && self.inset == spec.inset
            && self.border_width == spec.border_width
            && self.continuous == spec.continuous
    }
}

/// How many shapes' coverage is kept.
const CACHED_SHAPES: usize = 64;

thread_local! {
    /// Most recently used first.
    static COVERAGE: RefCell<Vec<CoverageEntry>> = const { RefCell::new(Vec::new()) };
}

fn draw_on_cpu(
    canvas: &sk::Canvas,
    spec: &RoundedShapeSpec,
    block: i32,
    whole: bool,
    corners: &[sk::IRect; 4],
    placed: &[sk::IRect; 4],
) {
    let quad = spec.quad;
    let (width, height) = if whole { (quad.width(), quad.height()) } else { (2 * block, 2 * block) };
    let (key_width, key_height) = if whole { (quad.width(), quad.height()) } else { (-1, -1) };
    let pixels = COVERAGE.with(|cache| {
        let mut cache = cache.borrow_mut();
        match cache.iter().position(|entry| entry.fits(spec, key_width, key_height)) {
            Some(found) => {
                let entry = cache.remove(found);
                cache.insert(0, entry);
            }
            None => {
                let entry = compute_coverage(spec, block, whole, corners, (width, height), (key_width, key_height));
                if cache.len() == CACHED_SHAPES {
                    cache.pop();
                }
                cache.insert(0, entry);
            }
        }
        colored_pixels(spec, &cache[0])
    });

    let info = sk::ImageInfo::new((width, height), sk::ColorType::RGBA8888, sk::AlphaType::Premul, None);
    let row_bytes = width as usize * 4;
    let Some(image) = sk::images::raster_from_data(&info, sk::Data::new_copy(&pixels), row_bytes) else {
        return;
    };
    if whole {
        canvas.draw_image(&image, (quad.left as f32, quad.top as f32), None);
        return;
    }
    // Each corner's block from where it sits in the image.
    let sources = [(0, 0), (block, 0), (0, block), (block, block)];
    let paint = sk::Paint::default();
    for (source, target) in sources.iter().zip(placed) {
        let source = sk::Rect::from(sk::IRect::from_xywh(source.0, source.1, block, block));
        canvas.draw_image_rect_with_sampling_options(
            &image,
            Some((&source, sk::canvas::SrcRectConstraint::Strict)),
            sk::Rect::from(*target),
            sk::SamplingOptions::default(),
            &paint,
        );
    }
}

fn compute_coverage(
    spec: &RoundedShapeSpec,
    block: i32,
    whole: bool,
    corners: &[sk::IRect; 4],
    (width, height): (i32, i32),
    (key_width, key_height): (i32, i32),
) -> CoverageEntry {
    let count = width as usize * height as usize;
    let mut entry = CoverageEntry {
        width: key_width,
        height: key_height,
        radius: spec.radius,
        inset: spec.inset,
        border_width: spec.border_width,
        continuous: spec.continuous,
        outer: vec![0.0; count],
        inner: vec![0.0; count],
    };
    let shape_size = Vec2::new(
        max(spec.quad.width() as f32 + 2.0 * spec.inset, 0.0),
        max(spec.quad.height() as f32 + 2.0 * spec.inset, 0.0),
    );
    let coverage = Coverage::new(shape_size, spec.radius, spec.continuous);
    let stride = width as usize;
    if whole {
        cover(spec, &coverage, sk::IRect::from_wh(width, height), &mut entry, 0, stride);
    } else {
        let block = block as usize;
        let starts = [0, block, block * stride, block * stride + block];
        for (corner, start) in corners.iter().zip(starts) {
            cover(spec, &coverage, *corner, &mut entry, start, stride);
        }
    }
    entry
}

/// Fills in the coverage of the pixels of `block` (in quad coordinates),
/// row by row from `start` in the entry's arrays.
fn cover(
    spec: &RoundedShapeSpec,
    coverage: &Coverage,
    block: sk::IRect,
    entry: &mut CoverageEntry,
    start: usize,
    stride: usize,
) {
    for y in block.top..block.bottom {
        for x in block.left..block.right {
            let p = Vec2::new(x as f32 + 0.5 + spec.inset, y as f32 + 0.5 + spec.inset);
            let index = start + (y - block.top) as usize * stride + (x - block.left) as usize;
            let outer = coverage.at(p, spec.inset);
            entry.outer[index] = outer;
            entry.inner[index] =
                if spec.border_width > 0.0 { coverage.at(p, spec.inset + spec.border_width) } else { outer };
        }
    }
}

/// The coverage in the shape's colours, as premultiplied RGBA bytes.
fn colored_pixels(spec: &RoundedShapeSpec, entry: &CoverageEntry) -> Vec<u8> {
    let (fill, border) = (&spec.fill, &spec.border);
    let mut pixels = Vec::with_capacity(entry.outer.len() * 4);
    for (outer, inner) in entry.outer.iter().zip(&entry.inner) {
        let rim = outer - inner;
        pixels.extend([
            channel(fill.r * inner + border.r * rim),
            channel(fill.g * inner + border.g * rim),
            channel(fill.b * inner + border.b * rim),
            channel(fill.a * inner + border.a * rim),
        ]);
    }
    pixels
}

#[derive(Copy, Clone, Debug, PartialEq)]
struct Vec2 {
    x: f32,
    y: f32,
}

impl Vec2 {
    const fn new(x: f32, y: f32) -> Vec2 {
        Vec2 { x, y }
    }

    fn abs(self) -> Vec2 {
        Vec2::new(self.x.abs(), self.y.abs())
    }

    fn length(self) -> f32 {
        (self.x * self.x + self.y * self.y).sqrt()
    }

    fn normalized(self) -> Vec2 {
        self * (1.0 / self.length())
    }

    fn smaller(self) -> f32 {
        min(self.x, self.y)
    }

    fn larger(self) -> f32 {
        max(self.x, self.y)
    }
}

impl Add for Vec2 {
    type Output = Vec2;
    fn add(self, other: Vec2) -> Vec2 {
        Vec2::new(self.x + other.x, self.y + other.y)
    }
}

impl Sub for Vec2 {
    type Output = Vec2;
    fn sub(self, other: Vec2) -> Vec2 {
        Vec2::new(self.x - other.x, self.y - other.y)
    }
}

impl Mul for Vec2 {
    type Output = Vec2;
    fn mul(self, other: Vec2) -> Vec2 {
        Vec2::new(self.x * other.x, self.y * other.y)
    }
}

impl Mul<f32> for Vec2 {
    type Output = Vec2;
    fn mul(self, factor: f32) -> Vec2 {
        Vec2::new(self.x * factor, self.y * factor)
    }
}

impl Div for Vec2 {
    type Output = Vec2;
    fn div(self, other: Vec2) -> Vec2 {
        Vec2::new(self.x / other.x, self.y / other.y)
    }
}

/// How much of a pixel a rounded rect at the origin covers, in single
/// precision, the same arithmetic as the GPU shader below.
struct Coverage {
    half: Vec2,
    /// The corners' extent along each axis.
    radii: Vec2,
    continuous: bool,
}

impl Coverage {
    fn new(shape_size: Vec2, radius: f32, continuous: bool) -> Coverage {
        let half = shape_size * 0.5;
        let radii = if continuous {
            Vec2::new(clamp(radius * 1.5, 0.0, half.x), clamp(radius * 1.5, 0.0, half.y))
        } else {
            let r = clamp(radius, 0.0, min(half.x, half.y));
            Vec2::new(r, r)
        };
        Coverage { half, radii, continuous }
    }

    /// The coverage of the pixel centred on `p` by the outline moved
    /// `inset` inwards. Near a corner's curve the pixel is sampled as four.
    fn at(&self, p: Vec2, inset: f32) -> f32 {
        let distance = self.signed_distance(p) + inset;
        if distance < -1.0 {
            return 1.0;
        }
        if distance > 1.0 {
            return 0.0;
        }
        let corner = (p - self.half).abs() - self.half + self.radii;
        if self.radii.smaller() <= 0.0 || corner.smaller() < -0.5 {
            return self.tangent_coverage(p, inset, 1.0);
        }
        let quarter = |dx: f32, dy: f32| self.tangent_coverage(p + Vec2::new(dx, dy), inset, 0.5);
        0.25 * (quarter(-0.25, -0.25) + quarter(0.25, -0.25) + quarter(-0.25, 0.25) + quarter(0.25, 0.25))
    }

    /// The outward normal of the corner curve near a point `corner` from
    /// the corner's centre.
    fn corner_normal(&self, corner: Vec2) -> Vec2 {
        if !self.continuous {
            return corner.normalized();
        }
        let q = corner / self.radii;
        (q * q / self.radii).normalized()
    }

    /// Roughly how far outside the outline the point is (negative inside):
    /// exact along the edges and for circles, the first-order estimate for
    /// the superellipse.
    fn signed_distance(&self, p: Vec2) -> f32 {
        let edge = (p - self.half).abs() - self.half;
        let d = edge + self.radii;
        if self.radii.smaller() <= 0.0 || d.smaller() <= 0.0 {
            return edge.larger();
        }
        if !self.continuous {
            return d.length() - self.radii.x;
        }
        let q = d / self.radii;
        let q2 = q * q;
        let level = (q2.x * q.x + q2.y * q.y).powf(1.0 / 3.0);
        (level - 1.0) * level * level / (q2 / self.radii).length()
    }

    /// The area of a square pixel of `size` on the inner side of the
    /// outline's tangent line nearest to its centre.
    fn tangent_coverage(&self, p: Vec2, inset: f32, size: f32) -> f32 {
        let edge = (p - self.half).abs() - self.half;
        let corner = edge + self.radii;
        let mut normal = if edge.x > edge.y { Vec2::new(1.0, 0.0) } else { Vec2::new(0.0, 1.0) };
        if self.radii.smaller() > 0.0 && corner.smaller() > 0.0 {
            normal = self.corner_normal(corner);
        }
        let t = -self.signed_distance(p) - inset;
        let extent = normal.abs() * (0.5 * size);
        let (a, b) = (extent.larger(), extent.smaller());
        if b < 0.001 {
            return clamp(0.5 + t / (2.0 * a), 0.0, 1.0);
        }
        let u = t.abs();
        if u >= a + b {
            return if t > 0.0 { 1.0 } else { 0.0 };
        }
        if u <= a - b {
            return 0.5 + t / (2.0 * a);
        }
        // A corner of the pixel pokes across the line: a triangle.
        let tail = (a + b - u) * (a + b - u) / (8.0 * a * b);
        if t > 0.0 { 1.0 - tail } else { tail }
    }
}

// The GPU path.

/// The coverage above as a shader, lengths in device pixels; fragment
/// coordinates are pixel centres already.
const COVERAGE_SHADER: &str = r#"
uniform float2 origin;
uniform float2 quadSize;
uniform float radius;
uniform float shapeInset;
uniform float borderWidth;
uniform float continuous;
uniform half4 fillColor;
uniform half4 borderColor;

float2 halfShape() {
    return max(quadSize + 2.0 * shapeInset, float2(0.0)) * 0.5;
}

float2 cornerRadii(float2 halfSize) {
    if (continuous > 0.5) {
        return clamp(float2(radius * 1.5), float2(0.0), halfSize);
    }
    return float2(clamp(radius, 0.0, min(halfSize.x, halfSize.y)));
}

float2 cornerNormal(float2 corner, float2 radii) {
    if (continuous > 0.5) {
        return normalize((corner / radii) * (corner / radii) / radii);
    }
    return normalize(corner);
}

float signedDistance(float2 p) {
    float2 halfSize = halfShape();
    float2 radii = cornerRadii(halfSize);
    float2 edge = abs(p - halfSize) - halfSize;
    float2 d = edge + radii;
    if (min(radii.x, radii.y) <= 0.0 || min(d.x, d.y) <= 0.0) {
        return max(edge.x, edge.y);
    }
    if (continuous < 0.5) {
        return length(d) - radii.x;
    }
    float2 q = d / radii;
    float level = pow(dot(q * q, q), 1.0 / 3.0);
    return (level - 1.0) * level * level / length(q * q / radii);
}

float tangentCoverage(float2 p, float inset, float size) {
    float2 halfSize = halfShape();
    float2 radii = cornerRadii(halfSize);
    float2 edge = abs(p - halfSize) - halfSize;
    float2 corner = edge + radii;
    float2 normal = edge.x > edge.y ? float2(1.0, 0.0) : float2(0.0, 1.0);
    if (min(radii.x, radii.y) > 0.0 && min(corner.x, corner.y) > 0.0) {
        normal = cornerNormal(corner, radii);
    }
    float t = -signedDistance(p) - inset;
    float2 extent = abs(normal) * (0.5 * size);
    float a = max(extent.x, extent.y);
    float b = min(extent.x, extent.y);
    if (b < 0.001) {
        return clamp(0.5 + t / (2.0 * a), 0.0, 1.0);
    }
    float u = abs(t);
    if (u >= a + b) {
        return t > 0.0 ? 1.0 : 0.0;
    }
    if (u <= a - b) {
        return 0.5 + t / (2.0 * a);
    }
    float tail = (a + b - u) * (a + b - u) / (8.0 * a * b);
    return t > 0.0 ? 1.0 - tail : tail;
}

float coverage(float2 p, float inset) {
    float distance = signedDistance(p) + inset;
    if (distance < -1.0) {
        return 1.0;
    }
    if (distance > 1.0) {
        return 0.0;
    }
    float2 halfSize = halfShape();
    float2 radii = cornerRadii(halfSize);
    float2 corner = abs(p - halfSize) - halfSize + radii;
    if (min(radii.x, radii.y) <= 0.0 || min(corner.x, corner.y) < -0.5) {
        return tangentCoverage(p, inset, 1.0);
    }
    return 0.25 * (
        tangentCoverage(p + float2(-0.25, -0.25), inset, 0.5) +
        tangentCoverage(p + float2(0.25, -0.25), inset, 0.5) +
        tangentCoverage(p + float2(-0.25, 0.25), inset, 0.5) +
        tangentCoverage(p + float2(0.25, 0.25), inset, 0.5));
}

half4 main(float2 position) {
    float2 p = position - origin + float2(shapeInset);
    float outer = coverage(p, shapeInset);
    float inner = borderWidth > 0.0 ? coverage(p, shapeInset + borderWidth) : outer;
    return fillColor * half(inner) + borderColor * half(outer - inner);
}
"#;

thread_local! {
    static EFFECT: Option<sk::RuntimeEffect> = match sk::RuntimeEffect::make_for_shader(COVERAGE_SHADER, None) {
        Ok(effect) => Some(effect),
        Err(error) => {
            eprintln!("danphe-ui: the rounded shape shader: {error}");
            None
        }
    };
}

/// The shader for the spec, its uniforms laid out as the effect says.
fn coverage_shader(spec: &RoundedShapeSpec) -> Option<sk::Shader> {
    EFFECT.with(|effect| {
        let effect = effect.as_ref()?;
        let mut uniforms = vec![0u8; effect.uniform_size()];
        let mut set = |name: &str, values: &[f32]| {
            let Some(uniform) = effect.uniforms().iter().find(|uniform| uniform.name() == name) else {
                return;
            };
            for (i, value) in values.iter().enumerate() {
                let at = uniform.offset() + 4 * i;
                uniforms[at..at + 4].copy_from_slice(&value.to_ne_bytes());
            }
        };
        let (fill, border) = (spec.fill, spec.border);
        set("origin", &[spec.quad.left as f32, spec.quad.top as f32]);
        set("quadSize", &[spec.quad.width() as f32, spec.quad.height() as f32]);
        set("radius", &[spec.radius]);
        set("shapeInset", &[spec.inset]);
        set("borderWidth", &[spec.border_width]);
        set("continuous", &[if spec.continuous { 1.0 } else { 0.0 }]);
        set("fillColor", &[fill.r, fill.g, fill.b, fill.a]);
        set("borderColor", &[border.r, border.g, border.b, border.a]);
        effect.make_shader(sk::Data::new_copy(&uniforms), &[], None)
    })
}

fn draw_on_gpu(canvas: &sk::Canvas, spec: &RoundedShapeSpec, whole: bool, placed: &[sk::IRect; 4]) {
    let mut paint = sk::Paint::default();
    paint.set_shader(coverage_shader(spec));
    if whole {
        canvas.draw_irect(spec.quad, &paint);
        return;
    }
    // The four corners in one draw, which sets the shader up once.
    let mut region = sk::Region::new();
    region.set_rects(placed);
    canvas.draw_region(&region, &paint);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(quad: sk::IRect, radius: f32, continuous: bool) -> RoundedShapeSpec {
        RoundedShapeSpec {
            quad,
            radius,
            inset: 0.0,
            border_width: 0.0,
            continuous,
            fill: sk::Color4f::new(1.0, 1.0, 1.0, 1.0),
            border: sk::Color4f::new(0.0, 0.0, 0.0, 0.0),
        }
    }

    fn surface(width: i32, height: i32) -> sk::Surface {
        let mut surface = sk::surfaces::raster_n32_premul((width, height)).expect("a raster surface");
        surface.canvas().clear(sk::Color::TRANSPARENT);
        surface
    }

    fn pixels(surface: &mut sk::Surface) -> Vec<u8> {
        let info = surface.image_info();
        let mut bytes = vec![0u8; info.compute_min_byte_size()];
        let row_bytes = info.min_row_bytes();
        assert!(surface.read_pixels(&info, &mut bytes, row_bytes, (0, 0)));
        bytes
    }

    #[test]
    fn coverage_is_full_inside_empty_outside_and_half_on_an_edge() {
        let coverage = Coverage::new(Vec2::new(20.0, 10.0), 4.0, false);
        assert_eq!(coverage.at(Vec2::new(10.0, 5.0), 0.0), 1.0);
        assert_eq!(coverage.at(Vec2::new(-3.0, 5.0), 0.0), 0.0);
        // A pixel straddling the left edge.
        assert_eq!(coverage.at(Vec2::new(0.0, 5.0), 0.0), 0.5);
        // The corner's tip is cut away; the diagonal through it is half way.
        assert!(coverage.at(Vec2::new(0.5, 0.5), 0.0) < 0.05);
        let diagonal = 4.0 - 4.0 / 2.0f32.sqrt();
        let half = coverage.at(Vec2::new(diagonal, diagonal), 0.0);
        assert!((half - 0.5).abs() < 0.05, "{half}");
        // Insetting the outline by a pixel takes the edge pixel away.
        assert_eq!(coverage.at(Vec2::new(0.5, 5.0), 1.0), 0.0);
    }

    #[test]
    fn continuous_corners_start_further_along_and_stay_near_the_circle() {
        let circular = Coverage::new(Vec2::new(40.0, 40.0), 8.0, false);
        let continuous = Coverage::new(Vec2::new(40.0, 40.0), 8.0, true);
        // Past a circle's reach the continuous corner still bends a little.
        let on_edge = Vec2::new(9.5, 0.5);
        assert_eq!(circular.at(on_edge, 0.0), 1.0);
        assert!(continuous.at(on_edge, 0.0) < 1.0);
        // Across the diagonal the two are close.
        let diagonal = Vec2::new(2.5, 2.5);
        assert!((continuous.at(diagonal, 0.0) - circular.at(diagonal, 0.0)).abs() < 0.3);
    }

    #[test]
    fn large_shapes_draw_corner_blocks_and_crisp_edges() {
        let mut target = surface(60, 40);
        let mut shape = spec(sk::IRect::from_xywh(5, 5, 50, 30), 6.0, true);
        shape.border_width = 2.0;
        shape.fill = sk::Color4f::new(0.0, 0.0, 1.0, 1.0);
        shape.border = sk::Color4f::new(1.0, 0.0, 0.0, 1.0);
        draw_rounded_shape(target.canvas(), &shape);
        let bytes = pixels(&mut target);
        let at = |x: usize, y: usize| {
            let i = (y * 60 + x) * 4;
            // BGRA in memory.
            [bytes[i + 2], bytes[i + 1], bytes[i], bytes[i + 3]]
        };
        assert_eq!(at(30, 5), [255, 0, 0, 255]);
        assert_eq!(at(30, 6), [255, 0, 0, 255]);
        assert_eq!(at(30, 7), [0, 0, 255, 255]);
        assert_eq!(at(5, 20), [255, 0, 0, 255]);
        assert_eq!(at(54, 20), [255, 0, 0, 255]);
        assert_eq!(at(55, 20), [0, 0, 0, 0]);
        assert_eq!(at(30, 4), [0, 0, 0, 0]);
        assert_eq!(at(5, 5), [0, 0, 0, 0]);
        // Drawn again from the cache, the same.
        let mut again = surface(60, 40);
        draw_rounded_shape(again.canvas(), &shape);
        assert_eq!(pixels(&mut again), bytes);
    }

    #[test]
    fn the_shader_computes_the_same_coverage() {
        for (radius, continuous, inset, border) in
            [(6.0, false, 0.0, 0.0), (9.0, true, 0.0, 2.0), (4.5, true, -3.0, 1.0), (12.0, false, 2.0, 3.0)]
        {
            let mut shape = spec(sk::IRect::from_xywh(3, 4, 44, 31), radius, continuous);
            shape.inset = inset;
            shape.border_width = border;
            shape.fill = sk::Color4f::new(0.2, 0.4, 0.6, 1.0);
            shape.border = sk::Color4f::new(0.5, 0.0, 0.0, 0.5);
            let mut cpu = surface(50, 40);
            draw_rounded_shape(cpu.canvas(), &shape);
            let mut gpu_like = surface(50, 40);
            let mut paint = sk::Paint::default();
            paint.set_shader(coverage_shader(&shape).expect("the shader compiles"));
            gpu_like.canvas().draw_irect(shape.quad, &paint);
            let (a, b) = (pixels(&mut cpu), pixels(&mut gpu_like));
            let worst = a.iter().zip(&b).map(|(x, y)| x.abs_diff(*y)).max().unwrap();
            assert!(worst <= 1, "radius {radius} continuous {continuous}: off by {worst}");
        }
    }
}
