// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The mip blur shadows, halos and frosted bars are made with, on the CPU:
//! the source is sampled into a chain of ever smaller blur levels, each the
//! average of four linearly filtered taps of the one before, and the levels
//! are mixed back at the source's size, each weighted by how near it lies to
//! the level of detail the blur asks for. Levels are kept in floats, the
//! result in eight bits, premultiplied.

use skia_safe::{AlphaType, Bitmap, ColorType, ImageInfo, Pixmap};

/// Premultiplied RGBA in floats, sampled as a linearly filtered texture
/// clamped at its edges.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Texture {
    pub width: i32,
    pub height: i32,
    pub pixels: Vec<f32>,
}

impl Texture {
    /// Adds the bilinear sample between the four texels, times `weight`,
    /// into `out`; the texels lie within the texture.
    #[allow(clippy::too_many_arguments)]
    pub fn blend(&self, x0: i32, x1: i32, fx: f32, y0: i32, y1: i32, fy: f32, weight: f32, out: &mut [f32]) {
        let row = self.width as usize * 4;
        let row0 = y0 as usize * row;
        let row1 = y1 as usize * row;
        let a = &self.pixels[row0 + x0 as usize * 4..];
        let b = &self.pixels[row0 + x1 as usize * 4..];
        let c = &self.pixels[row1 + x0 as usize * 4..];
        let d = &self.pixels[row1 + x1 as usize * 4..];
        for i in 0..4 {
            let top = a[i] + (b[i] - a[i]) * fx;
            let bottom = c[i] + (d[i] - c[i]) * fx;
            out[i] += (top + (bottom - top) * fy) * weight;
        }
    }
}

/// Where a linearly filtered texture of one length is sampled for each pixel
/// of an output of another, both covering the same quad.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Taps {
    pub first: Vec<i32>,
    pub second: Vec<i32>,
    pub fraction: Vec<f32>,
}

impl Taps {
    /// `offset` in normalised texture coordinates.
    pub fn new(output: i32, texture: i32, offset: f64) -> Taps {
        let count = output.max(0) as usize;
        let mut taps = Taps {
            first: Vec::with_capacity(count),
            second: Vec::with_capacity(count),
            fraction: Vec::with_capacity(count),
        };
        for i in 0..output {
            let t = ((f64::from(i) + 0.5) / f64::from(output) + offset) * f64::from(texture) - 0.5;
            let low = t.floor() as i32;
            taps.first.push(low.clamp(0, texture - 1));
            taps.second.push((low + 1).clamp(0, texture - 1));
            taps.fraction.push((t - f64::from(low)) as f32);
        }
        taps
    }
}

/// The pixels of an RGBA or BGRA pixmap, premultiplied, as floats.
pub fn read_texture(pixmap: &Pixmap) -> Texture {
    let width = pixmap.width();
    let height = pixmap.height();
    let mut texture =
        Texture { width, height, pixels: vec![0.0; width.max(0) as usize * height.max(0) as usize * 4] };
    let bgra = pixmap.color_type() == ColorType::BGRA8888;
    let row_bytes = pixmap.row_bytes();
    let bytes = pixmap.bytes().unwrap_or_default();
    let level = |value: u8| f32::from(value) / 255.0;
    for y in 0..height as usize {
        let row = &bytes[y * row_bytes..];
        for x in 0..width as usize {
            let pixel = &row[x * 4..x * 4 + 4];
            let out = &mut texture.pixels[(y * width as usize + x) * 4..][..4];
            out[0] = level(pixel[if bgra { 2 } else { 0 }]);
            out[1] = level(pixel[1]);
            out[2] = level(pixel[if bgra { 0 } else { 2 }]);
            out[3] = level(pixel[3]);
        }
    }
    texture
}

/// The texture size for an item: whole logical pixels, then the device
/// pixel ratio.
pub fn texture_length(logical: f64, scale: f64) -> i32 {
    (((logical - 1e-6).ceil() * scale).round() as i64).max(1) as i32
}

/// One blur level of the logical size over the source: four taps a logical
/// pixel of the item away, the second axis a third as far, averaged.
pub fn blur_pass(source: &Texture, logical_width: f64, logical_height: f64, scale: f64) -> Texture {
    let width = texture_length(logical_width, scale);
    let height = texture_length(logical_height, scale);
    let mut result = Texture { width, height, pixels: vec![0.0; width as usize * height as usize * 4] };
    let ox = 1.0 / logical_width;
    let oy = 1.0 / logical_height;
    let dither = 0.33;
    // The four taps' offsets, as the effect's vertex stage places them.
    let offsets = [(ox, oy * dither), (ox * dither, -oy), (-ox * dither, oy), (-ox, -oy * dither)];
    let columns: Vec<Taps> = offsets.iter().map(|offset| Taps::new(width, source.width, offset.0)).collect();
    let rows: Vec<Taps> = offsets.iter().map(|offset| Taps::new(height, source.height, offset.1)).collect();
    let source_row = source.width as usize * 4;
    for y in 0..height as usize {
        let mut top = [0usize; 4];
        let mut bottom = [0usize; 4];
        let mut fy = [0.0f32; 4];
        for k in 0..4 {
            top[k] = rows[k].first[y] as usize * source_row;
            bottom[k] = rows[k].second[y] as usize * source_row;
            fy[k] = rows[k].fraction[y];
        }
        let out_row = &mut result.pixels[y * width as usize * 4..(y + 1) * width as usize * 4];
        for x in 0..width as usize {
            // Summed in the order the taps are listed.
            let mut sum = [0.0f32; 4];
            for k in 0..4 {
                let first = columns[k].first[x] as usize * 4;
                let second = columns[k].second[x] as usize * 4;
                let fx = columns[k].fraction[x];
                let a = &source.pixels[top[k] + first..][..4];
                let b = &source.pixels[top[k] + second..][..4];
                let c = &source.pixels[bottom[k] + first..][..4];
                let d = &source.pixels[bottom[k] + second..][..4];
                for i in 0..4 {
                    let upper = a[i] + (b[i] - a[i]) * fx;
                    let lower = c[i] + (d[i] - c[i]) * fx;
                    sum[i] += (upper + (lower - upper) * fy[k]) * 0.25;
                }
            }
            out_row[x * 4..x * 4 + 4].copy_from_slice(&sum);
        }
    }
    result
}

/// The weights of the source and the blur levels, by how near each level
/// lies to the blur's level of detail. The six levels are normalised
/// together whatever the effect's number of levels; levels it lacks get
/// nothing.
pub fn multi_effect_blur_weights(blur_max: f64, blur: f64) -> [f64; 6] {
    let lod = (blur * blur_max / 64.0).sqrt() * 1.2 - 0.2;
    let mut weights = [0.0; 6];
    let mut sum = 0.0;
    for (i, weight) in weights.iter_mut().enumerate() {
        *weight = (1.0 - (lod - (0.1 + 0.2 * i as f64)).abs() * 2.0).clamp(0.0, 1.0);
        sum += *weight;
    }
    for weight in &mut weights {
        *weight /= sum;
    }
    weights
}

/// How many blur levels a blurMax takes.
pub fn multi_effect_blur_levels(blur_max: f64) -> usize {
    if blur_max > 32.0 {
        5
    } else if blur_max > 16.0 {
        4
    } else if blur_max > 8.0 {
        3
    } else if blur_max > 2.0 {
        2
    } else {
        1
    }
}

/// The effect's own pass over the item's quad: the source and the blur
/// levels, weighted, for the rows from `first_row` to `last_row`, in eight
/// bits RGBA, premultiplied. No rows asked for: one transparent row.
pub fn composite(source: &Texture, blurs: &[Texture], weights: &[f64; 6], first_row: i32, last_row: i32) -> Bitmap {
    let textures: Vec<&Texture> = std::iter::once(source).chain(blurs.iter()).collect();
    let columns: Vec<Taps> = textures.iter().map(|texture| Taps::new(source.width, texture.width, 0.0)).collect();
    let rows: Vec<Taps> = textures.iter().map(|texture| Taps::new(source.height, texture.height, 0.0)).collect();

    // Linear filtering is separable: each texture's rows widened to the
    // output first, then each output row blended down the columns, texture
    // by texture into the sum, a tile of columns at a time.
    let width = source.width;
    let height = (last_row - first_row).max(1);
    struct Used {
        index: usize,
        first_read: i32,
        last_read: i32,
    }
    let mut used = Vec::new();
    for (index, texture) in textures.iter().enumerate() {
        if weights.get(index).copied().unwrap_or(0.0) <= 0.0 {
            continue;
        }
        let mut first_read = texture.height;
        let mut last_read = 0;
        for y in first_row..last_row {
            first_read = first_read.min(rows[index].first[y as usize]);
            last_read = last_read.max(rows[index].second[y as usize] + 1);
        }
        used.push(Used { index, first_read, last_read });
    }

    let mut out = vec![0u8; width.max(0) as usize * height as usize * 4];
    let stride = width.max(0) as usize * 4;
    const TILE_WIDTH: i32 = 128;
    let mut widened: Vec<Vec<f32>> = vec![Vec::new(); textures.len()];
    let mut sum = vec![0.0f32; TILE_WIDTH as usize * 4];
    let mut x0 = 0;
    while x0 < width {
        let tile = TILE_WIDTH.min(width - x0) as usize;
        for use_ in &used {
            let texture = textures[use_.index];
            let column = &columns[use_.index];
            let rows_of_tile = &mut widened[use_.index];
            rows_of_tile.resize(tile * texture.height as usize * 4, 0.0);
            for ty in use_.first_read..use_.last_read {
                let input = &texture.pixels[ty as usize * texture.width as usize * 4..];
                let output = &mut rows_of_tile[ty as usize * tile * 4..][..tile * 4];
                for (n, x) in (x0..x0 + tile as i32).enumerate() {
                    let a = &input[column.first[x as usize] as usize * 4..][..4];
                    let b = &input[column.second[x as usize] as usize * 4..][..4];
                    let f = column.fraction[x as usize];
                    for c in 0..4 {
                        output[n * 4 + c] = a[c] + (b[c] - a[c]) * f;
                    }
                }
            }
        }
        for y in first_row..last_row {
            sum.iter_mut().for_each(|value| *value = 0.0);
            for use_ in &used {
                let rows_of_tile = &widened[use_.index];
                let row = &rows[use_.index];
                let top = &rows_of_tile[row.first[y as usize] as usize * tile * 4..][..tile * 4];
                let bottom = &rows_of_tile[row.second[y as usize] as usize * tile * 4..][..tile * 4];
                let f = row.fraction[y as usize];
                let weight = weights[use_.index] as f32;
                for k in 0..tile * 4 {
                    sum[k] += (top[k] + (bottom[k] - top[k]) * f) * weight;
                }
            }
            let line = &mut out[(y - first_row) as usize * stride + x0 as usize * 4..][..tile * 4];
            for k in 0..tile * 4 {
                line[k] = (sum[k].max(0.0).min(1.0) * 255.0 + 0.5) as i32 as u8;
            }
        }
        x0 += TILE_WIDTH;
    }

    let mut bitmap = Bitmap::new();
    let info = ImageInfo::new((width, height), ColorType::RGBA8888, AlphaType::Premul, None);
    if !bitmap.try_alloc_pixels_info(&info, None) {
        return bitmap;
    }
    let row_bytes = bitmap.row_bytes();
    let pixels = bitmap.pixels() as *mut u8;
    for y in 0..height as usize {
        // SAFETY: the bitmap was allocated for `height` rows of `row_bytes`,
        // each at least `stride` long.
        unsafe { std::ptr::copy_nonoverlapping(out.as_ptr().add(y * stride), pixels.add(y * row_bytes), stride) };
    }
    bitmap.notify_pixels_changed();
    bitmap.set_immutable();
    bitmap
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn texture_lengths_take_whole_logical_pixels_then_the_scale() {
        assert_eq!(texture_length(10.0, 1.0), 10);
        assert_eq!(texture_length(10.2, 1.0), 11);
        assert_eq!(texture_length(10.0000001, 1.5), 15);
        assert_eq!(texture_length(10.5, 1.25), 14);
        assert_eq!(texture_length(0.0, 2.0), 1);
    }

    #[test]
    fn levels_follow_blur_max() {
        assert_eq!(multi_effect_blur_levels(2.0), 1);
        assert_eq!(multi_effect_blur_levels(6.0), 2);
        assert_eq!(multi_effect_blur_levels(16.0), 3);
        assert_eq!(multi_effect_blur_levels(32.0), 4);
        assert_eq!(multi_effect_blur_levels(64.0), 5);
    }

    #[test]
    fn weights_are_normalised_and_leave_the_source_at_full_blur() {
        let weights = multi_effect_blur_weights(32.0, 1.0);
        assert!((weights.iter().sum::<f64>() - 1.0).abs() < 1e-12);
        assert_eq!(weights[0], 0.0);
        let half = multi_effect_blur_weights(6.0, 0.5);
        assert!(half[0] > 0.0);
        assert!((half.iter().sum::<f64>() - 1.0).abs() < 1e-12);
    }

    #[test]
    fn taps_clamp_at_the_edges() {
        let taps = Taps::new(4, 2, 0.0);
        assert_eq!(taps.first, vec![0, 0, 0, 1]);
        assert_eq!(taps.second, vec![0, 1, 1, 1]);
        assert_eq!(taps.fraction, vec![0.75, 0.25, 0.75, 0.25]);
    }

    #[test]
    fn a_flat_colour_stays_flat() {
        let texture = Texture { width: 20, height: 12, pixels: [0.2, 0.4, 0.6, 1.0].repeat(240) };
        // blurMax 6 takes two levels, which the weights leave something.
        let level = blur_pass(&texture, 10.0, 6.0, 1.0);
        assert_eq!((level.width, level.height), (10, 6));
        let next = blur_pass(&level, 5.0, 3.0, 1.0);
        let weights = multi_effect_blur_weights(6.0, 0.5);
        assert_eq!(weights[3..], [0.0; 3]);
        let result = composite(&texture, &[level, next], &weights, 0, 12);
        let pixmap = result.pixmap();
        let bytes = pixmap.bytes().unwrap();
        for pixel in bytes.chunks(4) {
            assert_eq!(pixel, &[51, 102, 153, 255]);
        }
    }

    #[test]
    fn rows_outside_the_range_are_left_out() {
        let mut pixels = vec![0.0; 8 * 8 * 4];
        pixels[(4 * 8 + 4) * 4 + 3] = 1.0;
        let texture = Texture { width: 8, height: 8, pixels };
        let all = composite(&texture, &[], &[1.0, 0.0, 0.0, 0.0, 0.0, 0.0], 0, 8);
        let part = composite(&texture, &[], &[1.0, 0.0, 0.0, 0.0, 0.0, 0.0], 3, 6);
        assert_eq!(part.height(), 3);
        let all_bytes = all.pixmap().bytes().unwrap().to_vec();
        let part_bytes = part.pixmap().bytes().unwrap().to_vec();
        assert_eq!(&all_bytes[3 * 32..6 * 32], &part_bytes[..]);
        let none = composite(&texture, &[], &[1.0, 0.0, 0.0, 0.0, 0.0, 0.0], 4, 4);
        assert_eq!(none.height(), 1);
        assert!(none.pixmap().bytes().unwrap().iter().all(|&byte| byte == 0));
    }
}
