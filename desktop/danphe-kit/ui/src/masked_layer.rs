// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! A picture cut to a rounded rectangle through two layers, as a GPU scene
//! graph renders it: the picture drawn into a layer texture of
//! ceil(size) × dpr pixels, the mask's rounded rectangle snapped and drawn
//! into one of its own, and the effect sampling both linearly where the
//! item's quad covers pixel centres, at its exact position.

use skia_safe::{
    AlphaType, BlendMode, Canvas, ColorType, Data, FilterMode, Image, ImageInfo, Matrix, Paint, Rect as SkRect,
    SamplingOptions, TileMode, image::CachingHint, images, shaders,
};

/// How the picture fills the item.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Hash)]
pub enum FillMode {
    #[default]
    Stretch,
    PreserveAspectFit,
    PreserveAspectCrop,
}

/// The picture's item in logical window coordinates, unsnapped.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct MaskedLayerItem {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    pub scale: f64,
    pub fill_mode: FillMode,
    pub smooth: bool,
    pub mipmap: bool,
    /// The mask's rounded rectangle.
    pub radius: f64,
    pub continuous_corners: bool,
}

impl Default for MaskedLayerItem {
    fn default() -> Self {
        MaskedLayerItem {
            x: 0.0,
            y: 0.0,
            width: 0.0,
            height: 0.0,
            scale: 1.0,
            fill_mode: FillMode::Stretch,
            smooth: true,
            mipmap: false,
            radius: 0.0,
            continuous_corners: false,
        }
    }
}

/// The layer and the mask as textures; they do not depend on where the
/// item is.
#[derive(Clone, Debug)]
pub struct MaskedLayerTextures {
    pub layer: Option<Image>,
    pub mask: Option<Image>,
    pub width: f64,
    pub height: f64,
    pub scale: f64,
}

impl Default for MaskedLayerTextures {
    fn default() -> Self {
        MaskedLayerTextures { layer: None, mask: None, width: 0.0, height: 0.0, scale: 1.0 }
    }
}

type Pixel = [f32; 4];

/// Premultiplied RGBA, 0 to 255, as a GPU texture holds it.
#[derive(Default)]
struct Texture {
    width: i32,
    height: i32,
    texels: Vec<Pixel>,
}

impl Texture {
    fn at(&self, x: i32, y: i32) -> &Pixel {
        let y = y.clamp(0, self.height - 1) as usize;
        let x = x.clamp(0, self.width - 1) as usize;
        &self.texels[y * self.width as usize + x]
    }
}

/// The shape a rounded rectangle covers, in device pixels from its corner;
/// its shader's coverage without border or inset.
struct RoundedShape {
    width: f32,
    height: f32,
    radius: f32,
    continuous: bool,
}

fn mix(a: &Pixel, b: &Pixel, t: f32) -> Pixel {
    [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t, a[2] + (b[2] - a[2]) * t, a[3] + (b[3] - a[3]) * t]
}

/// Texel space, centres at half texels, clamped to the edge.
fn bilinear(texture: &Texture, x: f32, y: f32) -> Pixel {
    let fx = x - 0.5;
    let fy = y - 0.5;
    let x0 = fx.floor() as i32;
    let y0 = fy.floor() as i32;
    let ax = fx - x0 as f32;
    let ay = fy - y0 as f32;
    let top = mix(texture.at(x0, y0), texture.at(x0 + 1, y0), ax);
    let bottom = mix(texture.at(x0, y0 + 1), texture.at(x0 + 1, y0 + 1), ax);
    mix(&top, &bottom, ay)
}

fn nearest(texture: &Texture, x: f32, y: f32) -> Pixel {
    *texture.at(x.floor() as i32, y.floor() as i32)
}

fn rounded(mut pixel: Pixel) -> Pixel {
    for channel in &mut pixel {
        *channel = channel.clamp(0.0, 255.0).round();
    }
    pixel
}

fn from_image(image: &Image) -> Texture {
    let (width, height) = (image.width(), image.height());
    let info = ImageInfo::new((width, height), ColorType::RGBA8888, AlphaType::Premul, None);
    let mut bytes = vec![0u8; width as usize * height as usize * 4];
    if !image.read_pixels(&info, &mut bytes, width as usize * 4, (0, 0), CachingHint::Allow) {
        return Texture::default();
    }
    let texels = bytes.chunks_exact(4).map(|p| [f32::from(p[0]), f32::from(p[1]), f32::from(p[2]), f32::from(p[3])]).collect();
    Texture { width, height, texels }
}

/// Each level halves the one before, sampling it at the new texels'
/// centres, as the GPU's mipmap generation does.
fn mipmaps(base: Texture) -> Vec<Texture> {
    let mut levels = vec![base];
    loop {
        let previous = levels.last().unwrap();
        if previous.width <= 1 && previous.height <= 1 {
            break;
        }
        let width = (previous.width / 2).max(1);
        let height = (previous.height / 2).max(1);
        let sx = previous.width as f32 / width as f32;
        let sy = previous.height as f32 / height as f32;
        let mut texels = Vec::with_capacity(width as usize * height as usize);
        for y in 0..height {
            for x in 0..width {
                texels.push(rounded(bilinear(previous, (x as f32 + 0.5) * sx, (y as f32 + 0.5) * sy)));
            }
        }
        levels.push(Texture { width, height, texels });
    }
    levels
}

fn corner_extent(shape: &RoundedShape, half_width: f32, half_height: f32) -> (f32, f32) {
    if shape.continuous {
        return ((shape.radius * 1.5).clamp(0.0, half_width), (shape.radius * 1.5).clamp(0.0, half_height));
    }
    let r = shape.radius.clamp(0.0, half_width.min(half_height));
    (r, r)
}

fn rounded_distance(shape: &RoundedShape, px: f32, py: f32) -> f32 {
    let hx = shape.width * 0.5;
    let hy = shape.height * 0.5;
    let (rx, ry) = corner_extent(shape, hx, hy);
    let ex = (px - hx).abs() - hx;
    let ey = (py - hy).abs() - hy;
    let dx = ex + rx;
    let dy = ey + ry;
    if rx.min(ry) <= 0.0 || dx.min(dy) <= 0.0 {
        return ex.max(ey);
    }
    if !shape.continuous {
        return dx.hypot(dy) - rx;
    }
    let qx = dx / rx;
    let qy = dy / ry;
    let l = (qx * qx * qx + qy * qy * qy).cbrt();
    (l - 1.0) * l * l / (qx * qx / rx).hypot(qy * qy / ry)
}

fn tangent_coverage(shape: &RoundedShape, px: f32, py: f32, pixel_size: f32) -> f32 {
    let hx = shape.width * 0.5;
    let hy = shape.height * 0.5;
    let (rx, ry) = corner_extent(shape, hx, hy);
    let ex = (px - hx).abs() - hx;
    let ey = (py - hy).abs() - hy;
    let cx = ex + rx;
    let cy = ey + ry;
    let mut nx = if ex > ey { 1.0 } else { 0.0 };
    let mut ny = if ex > ey { 0.0 } else { 1.0 };
    if rx.min(ry) > 0.0 && cx.min(cy) > 0.0 {
        nx = if shape.continuous { (cx / rx) * (cx / rx) / rx } else { cx };
        ny = if shape.continuous { (cy / ry) * (cy / ry) / ry } else { cy };
        let length = nx.hypot(ny);
        nx /= length;
        ny /= length;
    }
    let t = -rounded_distance(shape, px, py);
    let a = nx.abs().max(ny.abs()) * 0.5 * pixel_size;
    let b = nx.abs().min(ny.abs()) * 0.5 * pixel_size;
    if b < 0.001 {
        return (0.5 + t / (2.0 * a)).clamp(0.0, 1.0);
    }
    let u = t.abs();
    if u >= a + b {
        return if t > 0.0 { 1.0 } else { 0.0 };
    }
    if u <= a - b {
        return 0.5 + t / (2.0 * a);
    }
    let tail = (a + b - u) * (a + b - u) / (8.0 * a * b);
    if t > 0.0 { 1.0 - tail } else { tail }
}

fn rounded_coverage(shape: &RoundedShape, px: f32, py: f32) -> f32 {
    let distance = rounded_distance(shape, px, py);
    if distance < -1.0 {
        return 1.0;
    }
    if distance > 1.0 {
        return 0.0;
    }
    let hx = shape.width * 0.5;
    let hy = shape.height * 0.5;
    let (rx, ry) = corner_extent(shape, hx, hy);
    let cx = (px - hx).abs() - hx + rx;
    let cy = (py - hy).abs() - hy + ry;
    if rx.min(ry) <= 0.0 || cx.min(cy) < -0.5 {
        return tangent_coverage(shape, px, py, 1.0);
    }
    // Four subpixel tangents follow the curve within the pixel.
    0.25 * (tangent_coverage(shape, px - 0.25, py - 0.25, 0.5)
        + tangent_coverage(shape, px + 0.25, py - 0.25, 0.5)
        + tangent_coverage(shape, px - 0.25, py + 0.25, 0.5)
        + tangent_coverage(shape, px + 0.25, py + 0.25, 0.5))
}

/// A size times a scale rounds halves up.
fn round_half_up(value: f64) -> i32 {
    (value + 0.5).floor() as i32
}

fn image_from_texture(texture: &Texture) -> Option<Image> {
    let info = ImageInfo::new((texture.width, texture.height), ColorType::RGBA8888, AlphaType::Premul, None);
    let bytes: Vec<u8> = texture.texels.iter().flat_map(|pixel| pixel.map(|channel| channel as u8)).collect();
    images::raster_from_data(&info, Data::new_copy(&bytes), texture.width as usize * 4)
}

/// The layer and the mask for the picture shown as the item.
pub fn render_masked_layer_textures(picture: &Image, item: &MaskedLayerItem) -> MaskedLayerTextures {
    let s = item.scale;
    let (w, h) = (item.width, item.height);
    if w <= 0.0 || h <= 0.0 || picture.width() <= 0 || picture.height() <= 0 {
        return MaskedLayerTextures::default();
    }

    // The fill mode: where the picture lands in the item, and which texels.
    let pw = f64::from(picture.width());
    let ph = f64::from(picture.height());
    let (mut tx, mut ty, mut tw, mut th) = (0.0, 0.0, w, h);
    let (mut sx, mut sy, mut sw, mut sh) = (0.0, 0.0, pw, ph);
    match item.fill_mode {
        FillMode::PreserveAspectFit => {
            if w / pw <= h / ph {
                tw = w;
                th = w / pw * ph;
            } else {
                tw = h / ph * pw;
                th = h;
            }
            tx = f64::from(((w - tw) / 2.0) as i32);
            ty = f64::from(((h - th) / 2.0) as i32);
        }
        FillMode::PreserveAspectCrop => {
            let wscale = w / pw;
            let hscale = h / ph;
            if wscale > hscale {
                let source = ((hscale / wscale) * ph) as i32;
                sy = ((ph - f64::from(source)) / 2.0).ceil();
                sh = f64::from(source);
            } else {
                let source = ((wscale / hscale) * pw) as i32;
                sx = ((pw - f64::from(source)) / 2.0).ceil();
                sw = f64::from(source);
            }
        }
        FillMode::Stretch => {}
    }

    // The layer: ceil(size) × dpr texels showing the item's whole rect.
    let mut layer = Texture { width: round_half_up(w.ceil() * s), height: round_half_up(h.ceil() * s), texels: Vec::new() };
    layer.texels = vec![[0.0; 4]; layer.width as usize * layer.height as usize];
    let levels = if item.mipmap { mipmaps(from_image(picture)) } else { vec![from_image(picture)] };
    if levels[0].texels.is_empty() {
        return MaskedLayerTextures::default();
    }
    let texels_per_pixel =
        (sw / (tw * f64::from(layer.width) / w)).max(sh / (th * f64::from(layer.height) / h));
    let lambda = if item.mipmap && texels_per_pixel > 1.0 { texels_per_pixel.log2() as f32 } else { 0.0 };
    let level = (lambda.floor() as i32).min(levels.len() as i32 - 1);
    let fraction = if ((level + 1) as usize) < levels.len() { lambda - level as f32 } else { 0.0 };
    let sample_level = |index: i32, u: f64, v: f64| {
        let texture = &levels[index as usize];
        let x = (u * f64::from(texture.width) / pw) as f32;
        let y = (v * f64::from(texture.height) / ph) as f32;
        if item.smooth { bilinear(texture, x, y) } else { nearest(texture, x, y) }
    };
    for j in 0..layer.height {
        let ly = (f64::from(j) + 0.5) * h / f64::from(layer.height);
        if ly < ty || ly >= ty + th {
            continue;
        }
        let v = sy + (ly - ty) / th * sh;
        for i in 0..layer.width {
            let lx = (f64::from(i) + 0.5) * w / f64::from(layer.width);
            if lx < tx || lx >= tx + tw {
                continue;
            }
            let u = sx + (lx - tx) / tw * sw;
            let mut pixel = sample_level(level, u, v);
            if fraction > 0.0 {
                pixel = mix(&pixel, &sample_level(level + 1, u, v), fraction);
            }
            layer.texels[j as usize * layer.width as usize + i as usize] = rounded(pixel);
        }
    }

    // The mask: a rounded rectangle filling an item that has no parent, so
    // it snaps from the origin: whole device pixels of its size.
    let shape = RoundedShape {
        width: (w * s + 1e-4).floor().max(1.0) as f32,
        height: (h * s + 1e-4).floor().max(1.0) as f32,
        radius: (item.radius * s) as f32,
        continuous: item.continuous_corners,
    };
    let mut mask = Texture { width: layer.width, height: layer.height, texels: Vec::new() };
    mask.texels = vec![[0.0; 4]; mask.width as usize * mask.height as usize];
    for j in 0..mask.height {
        let ly = (f64::from(j) + 0.5) * h / f64::from(mask.height);
        if ly * s >= f64::from(shape.height) {
            continue;
        }
        for i in 0..mask.width {
            let lx = (f64::from(i) + 0.5) * w / f64::from(mask.width);
            if lx * s >= f64::from(shape.width) {
                continue;
            }
            let coverage = (rounded_coverage(&shape, (lx * s) as f32, (ly * s) as f32) * 255.0).round();
            mask.texels[j as usize * mask.width as usize + i as usize] = [coverage; 4];
        }
    }
    MaskedLayerTextures { layer: image_from_texture(&layer), mask: image_from_texture(&mask), width: w, height: h, scale: s }
}

/// The effect: both textures filtered where the quad of the item at x, y
/// (logical) covers pixel centres, on a canvas in device pixels.
pub fn draw_masked_layer(canvas: &Canvas, textures: &MaskedLayerTextures, x: f64, y: f64, opacity: f32) {
    let (Some(layer), Some(mask)) = (&textures.layer, &textures.mask) else { return };
    let s = textures.scale;
    let quad = SkRect::from_xywh((x * s) as f32, (y * s) as f32, (textures.width * s) as f32, (textures.height * s) as f32);
    // Texture coordinates run across the quad, as the effect's do.
    let mut local = Matrix::translate((quad.x(), quad.y()));
    local.pre_scale((quad.width() / layer.width() as f32, quad.height() / layer.height() as f32), None);
    let linear = SamplingOptions::from(FilterMode::Linear);
    let tiles = (TileMode::Clamp, TileMode::Clamp);
    let (Some(layer), Some(mask)) =
        (layer.to_shader(tiles, linear, &local), mask.to_shader(tiles, linear, &local))
    else {
        return;
    };
    let mut paint = Paint::default();
    // The opacity mask: the layer times the mask's alpha.
    paint.set_shader(shaders::blend(BlendMode::DstIn, layer, mask));
    paint.set_alpha_f(opacity);
    canvas.draw_rect(quad, &paint);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solid(width: i32, height: i32, rgba: [u8; 4]) -> Image {
        let info = ImageInfo::new((width, height), ColorType::RGBA8888, AlphaType::Premul, None);
        let bytes: Vec<u8> = (0..width * height).flat_map(|_| rgba).collect();
        images::raster_from_data(&info, Data::new_copy(&bytes), width as usize * 4).unwrap()
    }

    fn texel(image: &Image, x: i32, y: i32) -> [u8; 4] {
        let pixmap = image.peek_pixels().unwrap();
        let bytes = pixmap.bytes().unwrap();
        let at = y as usize * pixmap.row_bytes() + x as usize * 4;
        [bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]]
    }

    #[test]
    fn layers_cover_ceil_size_times_scale_and_the_mask_rounds_its_corners() {
        let item = MaskedLayerItem { width: 20.5, height: 10.0, scale: 1.5, radius: 4.0, ..MaskedLayerItem::default() };
        let textures = render_masked_layer_textures(&solid(8, 8, [255, 0, 0, 255]), &item);
        let (layer, mask) = (textures.layer.unwrap(), textures.mask.unwrap());
        assert_eq!((layer.width(), layer.height()), (32, 15));
        assert_eq!((mask.width(), mask.height()), (32, 15));
        assert_eq!(texel(&layer, 10, 7), [255, 0, 0, 255]);
        // The middle is covered, the corner is not, an edge pixel partly.
        assert_eq!(texel(&mask, 15, 7)[3], 255);
        assert_eq!(texel(&mask, 0, 0)[3], 0);
        // Past the snapped width of floor(20.5 × 1.5) = 30 pixels.
        assert_eq!(texel(&mask, 31, 7)[3], 0);
    }

    #[test]
    fn fit_and_crop_place_the_picture() {
        let fit = MaskedLayerItem { width: 20.0, height: 20.0, fill_mode: FillMode::PreserveAspectFit, ..MaskedLayerItem::default() };
        let textures = render_masked_layer_textures(&solid(20, 10, [0, 0, 255, 255]), &fit);
        let layer = textures.layer.unwrap();
        assert_eq!(texel(&layer, 10, 2), [0, 0, 0, 0]);
        assert_eq!(texel(&layer, 10, 10), [0, 0, 255, 255]);
        let crop = MaskedLayerItem { fill_mode: FillMode::PreserveAspectCrop, ..fit };
        let layer = render_masked_layer_textures(&solid(20, 10, [0, 0, 255, 255]), &crop).layer.unwrap();
        assert_eq!(texel(&layer, 10, 2), [0, 0, 255, 255]);
        assert!(render_masked_layer_textures(&solid(2, 2, [0; 4]), &MaskedLayerItem::default()).layer.is_none());
    }
}
