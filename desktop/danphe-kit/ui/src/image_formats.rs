// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The picture formats read in process that Skia leaves out: GIF (its first
//! frame), Netpbm, X bitmaps, TGA, and the PNG inside an ICNS file.

use crate::gif_decoder::GifDecoder;

/// A 256 MiB allocation limit, in pixels of four bytes.
const MAXIMUM_PIXELS: i64 = 256 * 1024 * 1024 / 4;

/// Premultiplied 0xAARRGGBB words, row by row.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RawImage {
    pub width: i32,
    pub height: i32,
    pub pixels: Vec<u32>,
}

impl RawImage {
    pub fn is_null(&self) -> bool {
        self.pixels.is_empty()
    }
}

fn size_allowed(width: i64, height: i64) -> bool {
    width > 0 && height > 0 && width * height <= MAXIMUM_PIXELS
}

fn premultiply(r: u32, g: u32, b: u32, a: u32) -> u32 {
    if a == 255 {
        return 0xFF000000 | r << 16 | g << 8 | b;
    }
    let scale = |c: u32| (c * a + 127) / 255;
    a << 24 | scale(r) << 16 | scale(g) << 8 | scale(b)
}

fn is_space(byte: u8) -> bool {
    // C's isspace in the C locale.
    matches!(byte, b' ' | b'\t' | b'\n' | 0x0B | 0x0C | b'\r')
}

pub fn is_gif(data: &[u8]) -> bool {
    data.starts_with(b"GIF87a") || data.starts_with(b"GIF89a")
}

/// The first frame.
pub fn decode_gif(data: &[u8]) -> RawImage {
    let Some(mut decoder) = GifDecoder::open(data) else { return RawImage::default() };
    let (width, height) = (decoder.width(), decoder.height());
    match decoder.next_frame() {
        Some((pixels, _)) => RawImage { width, height, pixels: pixels.to_vec() },
        None => RawImage::default(),
    }
}

/// Netpbm P1 to P6.
pub fn is_pnm(data: &[u8]) -> bool {
    data.len() >= 3 && data[0] == b'P' && (b'1'..=b'6').contains(&data[1]) && is_space(data[2])
}

/// The header's tokens, skipping white space and comments.
struct PnmReader<'a> {
    data: &'a [u8],
    position: usize,
}

impl PnmReader<'_> {
    fn number(&mut self) -> Option<i32> {
        while self.position < self.data.len() {
            let c = self.data[self.position];
            if c == b'#' {
                while self.position < self.data.len() && self.data[self.position] != b'\n' {
                    self.position += 1;
                }
            } else if is_space(c) {
                self.position += 1;
            } else {
                break;
            }
        }
        if self.position >= self.data.len() || !self.data[self.position].is_ascii_digit() {
            return None;
        }
        let mut result: i64 = 0;
        while self.position < self.data.len() && self.data[self.position].is_ascii_digit() {
            result = result * 10 + i64::from(self.data[self.position] - b'0');
            if result > 1 << 30 {
                return None;
            }
            self.position += 1;
        }
        Some(result as i32)
    }

    /// A single ASCII bit for P1, where "01" may run together.
    fn bit(&mut self) -> Option<i32> {
        while self.position < self.data.len() && (is_space(self.data[self.position]) || self.data[self.position] == b'#') {
            if self.data[self.position] == b'#' {
                while self.position < self.data.len() && self.data[self.position] != b'\n' {
                    self.position += 1;
                }
            } else {
                self.position += 1;
            }
        }
        if self.position >= self.data.len() || (self.data[self.position] != b'0' && self.data[self.position] != b'1') {
            return None;
        }
        let value = i32::from(self.data[self.position] - b'0');
        self.position += 1;
        Some(value)
    }
}

pub fn decode_pnm(data: &[u8]) -> RawImage {
    let mut image = RawImage::default();
    if !is_pnm(data) {
        return image;
    }
    let kind = data[1];
    let mut reader = PnmReader { data, position: 2 };
    let (Some(width), Some(height)) = (reader.number(), reader.number()) else { return image };
    let mut maximum = 1;
    if kind != b'1' && kind != b'4' {
        match reader.number() {
            Some(value) if value > 0 && value <= 65535 => maximum = value,
            _ => return image,
        }
    }
    if !size_allowed(i64::from(width), i64::from(height)) {
        return image;
    }
    let binary = kind >= b'4';
    // One white space byte ends the header of a binary file.
    if binary {
        reader.position += 1;
    }
    image.width = width;
    image.height = height;
    image.pixels = vec![0xFF000000; width as usize * height as usize];
    // 8-bit grey truncates to 255ths, 16-bit grey keeps the high byte, and
    // colour goes through 16 bits, then to 8 as (v - (v >> 8) + 0x80) >> 8.
    let maximum_u = maximum as u32;
    let through16 = |value: i32| {
        let wide = value.min(maximum) as u32 * 0xFFFF / maximum_u;
        (wide - (wide >> 8) + 0x80) >> 8
    };
    let scaled_grey = |value: i32| {
        if maximum == 255 {
            return (value & 0xFF) as u32;
        }
        if maximum < 255 {
            return value.min(maximum) as u32 * 255 / maximum_u;
        }
        // 16-bit grey converts by dropping the low byte.
        (value.min(maximum) as u32 * 0xFFFF / maximum_u) >> 8
    };
    let scaled = |value: i32| if maximum == 255 { (value & 0xFF) as u32 } else { through16(value) };
    let sample_bytes = if maximum > 255 { 2 } else { 1 };
    let sample = |reader: &mut PnmReader| -> Option<i32> {
        if !binary {
            return reader.number();
        }
        if reader.position + sample_bytes > data.len() {
            return None;
        }
        let mut value = i32::from(data[reader.position]);
        if sample_bytes == 2 {
            value = value << 8 | i32::from(data[reader.position + 1]);
        }
        reader.position += sample_bytes;
        Some(value)
    };
    for y in 0..height as usize {
        for x in 0..width as usize {
            let at = y * width as usize + x;
            if kind == b'1' || kind == b'4' {
                let bit = if kind == b'1' {
                    match reader.bit() {
                        Some(bit) => bit,
                        None => return image,
                    }
                } else {
                    let byte = reader.position + x / 8;
                    if byte >= data.len() {
                        return image;
                    }
                    i32::from((data[byte] >> (7 - x % 8)) & 1)
                };
                image.pixels[at] = if bit != 0 { 0xFF000000 } else { 0xFFFFFFFF };
            } else if kind == b'2' || kind == b'5' {
                let Some(value) = sample(&mut reader) else { return image };
                let grey = scaled_grey(value);
                image.pixels[at] = 0xFF000000 | grey << 16 | grey << 8 | grey;
            } else {
                let (Some(r), Some(g), Some(b)) = (sample(&mut reader), sample(&mut reader), sample(&mut reader)) else {
                    return image;
                };
                image.pixels[at] = 0xFF000000 | scaled(r) << 16 | scaled(g) << 8 | scaled(b);
            }
        }
        if kind == b'4' {
            reader.position += (width as usize).div_ceil(8);
        }
    }
    image
}

fn find(haystack: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    if from > haystack.len() {
        return None;
    }
    haystack[from..].windows(needle.len()).position(|window| window == needle).map(|at| at + from)
}

/// X bitmaps: set bits black, the rest white.
pub fn is_xbm(data: &[u8]) -> bool {
    let head = &data[..data.len().min(512)];
    find(head, b"#define", 0).is_some() && find(head, b"_width", 0).is_some()
}

/// C's atoi on up to 16 bytes: white space, a sign, digits.
fn atoi(text: &[u8]) -> i32 {
    let mut position = 0;
    while position < text.len() && is_space(text[position]) {
        position += 1;
    }
    let mut negative = false;
    if position < text.len() && (text[position] == b'+' || text[position] == b'-') {
        negative = text[position] == b'-';
        position += 1;
    }
    let mut value: i64 = 0;
    while position < text.len() && text[position].is_ascii_digit() {
        value = (value * 10 + i64::from(text[position] - b'0')).min(i64::from(i32::MAX) + 1);
        position += 1;
    }
    (if negative { -value } else { value }) as i32
}

/// C's strtoul in base 16: white space, a sign, an optional 0x, digits;
/// the value and the bytes it took, none when there are no digits.
fn strtoul_hex(text: &[u8]) -> (u64, usize) {
    let mut position = 0;
    while position < text.len() && is_space(text[position]) {
        position += 1;
    }
    let mut negative = false;
    if position < text.len() && (text[position] == b'+' || text[position] == b'-') {
        negative = text[position] == b'-';
        position += 1;
    }
    if position + 2 < text.len() + 1
        && text.get(position) == Some(&b'0')
        && matches!(text.get(position + 1), Some(b'x' | b'X'))
        && text.get(position + 2).is_some_and(u8::is_ascii_hexdigit)
    {
        position += 2;
    }
    let digits = text[position..].iter().take_while(|c| c.is_ascii_hexdigit()).count();
    if digits == 0 {
        // "0x" alone parses the 0.
        if text.get(position) == Some(&b'0') {
            return (0, position + 1);
        }
        return (0, 0);
    }
    let value = text[position..position + digits]
        .iter()
        .fold(0u64, |v, &c| v.wrapping_mul(16).wrapping_add(u64::from((c as char).to_digit(16).unwrap_or(0))));
    (if negative { value.wrapping_neg() } else { value }, position + digits)
}

fn xbm_define(data: &[u8], suffix: &[u8]) -> i32 {
    let mut position = 0;
    while let Some(found) = find(data, b"#define", position) {
        position = found + 7;
        while position < data.len() && is_space(data[position]) {
            position += 1;
        }
        let name_start = position;
        while position < data.len() && !is_space(data[position]) {
            position += 1;
        }
        if data[name_start..position].ends_with(suffix) {
            return atoi(&data[position..data.len().min(position + 16)]);
        }
    }
    0
}

pub fn decode_xbm(data: &[u8]) -> RawImage {
    let mut image = RawImage::default();
    let width = xbm_define(data, b"_width");
    let height = xbm_define(data, b"_height");
    let brace = data.iter().position(|&c| c == b'{');
    let Some(brace) = brace.filter(|_| size_allowed(i64::from(width), i64::from(height))) else { return image };
    image.width = width;
    image.height = height;
    image.pixels = vec![0xFFFFFFFF; width as usize * height as usize];
    let bytes_per_row = (width as usize).div_ceil(8);
    let mut position = brace + 1;
    for index in 0..bytes_per_row * height as usize {
        let start = match (find(data, b"0x", position), find(data, b"0X", position)) {
            (Some(a), Some(b)) => a.min(b),
            (Some(a), None) | (None, Some(a)) => a,
            (None, None) => break,
        };
        // strtoul on up to four bytes after the prefix.
        let token = &data[start + 2..data.len().min(start + 6)];
        let (value, used) = strtoul_hex(token);
        position = start + 2 + used;
        let y = index / bytes_per_row;
        let x_byte = index % bytes_per_row;
        // Least significant bit first.
        for bit in 0..8 {
            let x = x_byte * 8 + bit;
            if x < width as usize && (value >> bit) & 1 != 0 {
                image.pixels[y * width as usize + x] = 0xFF000000;
            }
        }
    }
    image
}

/// Truevision TGA, uncompressed or RLE, true colour or grey. TGA has no
/// signature: `path` ends in ".tga", or the file ends with the TGA 2 footer.
pub fn is_tga(data: &[u8], path: &str) -> bool {
    if data.len() < 18 {
        return false;
    }
    if data.len() >= 26 && &data[data.len() - 18..data.len() - 2] == b"TRUEVISION-XFILE" {
        return true;
    }
    path.len() >= 4 && path.as_bytes()[path.len() - 4..].eq_ignore_ascii_case(b".tga")
}

pub fn decode_tga(data: &[u8]) -> RawImage {
    let mut image = RawImage::default();
    if data.len() < 18 {
        return image;
    }
    let u8_at = |i: usize| u32::from(data[i]);
    let id_length = u8_at(0);
    let color_map_type = u8_at(1);
    let kind = u8_at(2);
    let map_length = u8_at(5) | u8_at(6) << 8;
    let map_entry_bits = u8_at(7);
    let width = (u8_at(12) | u8_at(13) << 8) as i32;
    let height = (u8_at(14) | u8_at(15) << 8) as i32;
    let depth = u8_at(16);
    let descriptor = u8_at(17);
    let grey = kind == 3 || kind == 11;
    let rle = kind == 10 || kind == 11;
    if !matches!(kind, 2 | 3 | 10 | 11) || !size_allowed(i64::from(width), i64::from(height)) {
        return image;
    }
    if if grey { depth != 8 && depth != 16 } else { !matches!(depth, 15 | 16 | 24 | 32) } {
        return image;
    }
    let alpha_bits = descriptor & 15;
    let mut position = 18 + id_length as usize;
    if color_map_type == 1 {
        position += map_length as usize * map_entry_bits.div_ceil(8) as usize;
    }
    let bytes = depth.div_ceil(8) as usize;

    // Reads a pixel the caller has checked lies inside the data.
    let read_pixel = |at: usize| -> u32 {
        if grey {
            let v = u8_at(at);
            let a = if depth == 16 { u8_at(at + 1) } else { 255 };
            return premultiply(v, v, v, a);
        }
        if depth == 15 || depth == 16 {
            let word = u8_at(at) | u8_at(at + 1) << 8;
            let expand = |five: u32| (five << 3) | (five >> 2);
            let a = if depth == 16 && alpha_bits != 0 { if word & 0x8000 != 0 { 255 } else { 0 } } else { 255 };
            return premultiply(expand((word >> 10) & 31), expand((word >> 5) & 31), expand(word & 31), a);
        }
        let a = if depth == 32 && alpha_bits != 0 { u8_at(at + 3) } else { 255 };
        premultiply(u8_at(at + 2), u8_at(at + 1), u8_at(at), a)
    };

    let total = width as usize * height as usize;
    let mut decoded: Vec<u32> = Vec::with_capacity(total);
    while decoded.len() < total {
        if !rle {
            if position + bytes > data.len() {
                break;
            }
            decoded.push(read_pixel(position));
            position += bytes;
            continue;
        }
        if position >= data.len() {
            break;
        }
        let header = u8_at(position);
        position += 1;
        let count = (header & 0x7F) as usize + 1;
        if header & 0x80 != 0 {
            if position + bytes > data.len() {
                break;
            }
            let pixel = read_pixel(position);
            position += bytes;
            for _ in 0..count {
                if decoded.len() >= total {
                    break;
                }
                decoded.push(pixel);
            }
        } else {
            for _ in 0..count {
                if decoded.len() >= total || position + bytes > data.len() {
                    break;
                }
                decoded.push(read_pixel(position));
                position += bytes;
            }
        }
    }
    if decoded.is_empty() {
        return image;
    }
    decoded.resize(total, 0);
    image.width = width;
    image.height = height;
    image.pixels = vec![0; total];
    let top_down = descriptor & 0x20 != 0;
    let right_to_left = descriptor & 0x10 != 0;
    for y in 0..height as usize {
        let source_row = if top_down { y } else { height as usize - 1 - y };
        for x in 0..width as usize {
            let source_column = if right_to_left { width as usize - 1 - x } else { x };
            image.pixels[y * width as usize + x] = decoded[source_row * width as usize + source_column];
        }
    }
    image
}

/// ICNS icon files.
pub fn is_icns(data: &[u8]) -> bool {
    data.len() >= 8 && data.starts_with(b"icns")
}

/// The PNG inside an ICNS file for Skia to decode: the smallest at least
/// `pixels` wide, else the largest; the largest for 0. Empty when there is
/// none.
pub fn icns_png(data: &[u8], pixels: i32) -> &[u8] {
    crate::icon::icns_png(data, pixels)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    const RED: u32 = 0xFFFF0000;
    const GREEN: u32 = 0xFF00FF00;
    const BLUE: u32 = 0xFF0000FF;
    const WHITE: u32 = 0xFFFFFFFF;

    fn put16(out: &mut Vec<u8>, value: i32) {
        out.push((value & 0xFF) as u8);
        out.push(((value >> 8) & 0xFF) as u8);
    }

    /// LZW with a clear code after every two codes, so the code size stays
    /// at three bits: valid GIF, if not small.
    fn lzw(indices: &[i32]) -> Vec<u8> {
        let mut codes = vec![4];
        let mut since_clear = 0;
        for &index in indices {
            if since_clear == 2 {
                codes.push(4);
                since_clear = 0;
            }
            codes.push(index);
            since_clear += 1;
        }
        codes.push(5);
        let mut bytes = Vec::new();
        let (mut bits, mut count) = (0u32, 0);
        for code in codes {
            bits |= (code as u32) << count;
            count += 3;
            while count >= 8 {
                bytes.push((bits & 0xFF) as u8);
                bits >>= 8;
                count -= 8;
            }
        }
        if count > 0 {
            bytes.push((bits & 0xFF) as u8);
        }
        let mut blocks = vec![2];
        for chunk in bytes.chunks(255) {
            blocks.push(chunk.len() as u8);
            blocks.extend_from_slice(chunk);
        }
        blocks.push(0);
        blocks
    }

    #[derive(Clone, Default)]
    pub(crate) struct Frame {
        pub left: i32,
        pub top: i32,
        pub width: i32,
        pub height: i32,
        pub indices: Vec<i32>,
        pub delay: i32,
        pub disposal: i32,
        pub transparent: i32,
        pub interlaced: bool,
    }

    pub(crate) fn frame(left: i32, top: i32, width: i32, height: i32, indices: &[i32], delay: i32, disposal: i32) -> Frame {
        Frame { left, top, width, height, indices: indices.to_vec(), delay, disposal, transparent: -1, interlaced: false }
    }

    /// A screen with the palette red, green, blue, white.
    pub(crate) fn gif(width: i32, height: i32, frames: &[Frame], loops: i32) -> Vec<u8> {
        let mut out = b"GIF89a".to_vec();
        put16(&mut out, width);
        put16(&mut out, height);
        out.extend_from_slice(&[0x81, 3, 0]);
        out.extend_from_slice(b"\xFF\x00\x00\x00\xFF\x00\x00\x00\xFF\xFF\xFF\xFF");
        if loops >= 0 {
            out.extend_from_slice(b"\x21\xFF\x0BNETSCAPE2.0\x03\x01");
            put16(&mut out, loops);
            out.push(0);
        }
        for frame in frames {
            out.extend_from_slice(b"\x21\xF9\x04");
            out.push(((frame.disposal << 2) | i32::from(frame.transparent >= 0)) as u8);
            put16(&mut out, frame.delay);
            out.push(if frame.transparent >= 0 { frame.transparent as u8 } else { 0 });
            out.push(0);
            out.push(0x2C);
            put16(&mut out, frame.left);
            put16(&mut out, frame.top);
            put16(&mut out, frame.width);
            put16(&mut out, frame.height);
            out.push(if frame.interlaced { 0x40 } else { 0 });
            out.extend_from_slice(&lzw(&frame.indices));
        }
        out.push(0x3B);
        out
    }

    #[test]
    fn decodes_a_still_gif() {
        let data = gif(3, 2, &[Frame { transparent: 3, ..frame(0, 0, 3, 2, &[0, 1, 2, 3, 2, 1], 0, 0) }], -1);
        assert!(is_gif(&data));
        let image = decode_gif(&data);
        assert_eq!((image.width, image.height), (3, 2));
        assert_eq!(image.pixels, [RED, GREEN, BLUE, 0, BLUE, GREEN]);
    }

    #[test]
    fn animates_with_disposal_and_loops() {
        let data = gif(
            2,
            2,
            &[frame(0, 0, 2, 2, &[0, 0, 0, 0], 0, 2), frame(1, 1, 1, 1, &[1], 30, 3), frame(0, 0, 1, 1, &[2], 7, 0)],
            0,
        );
        let mut decoder = GifDecoder::open(&data).expect("a GIF");
        assert_eq!(decoder.loop_count(), 0);
        let (pixels, delay) = decoder.next_frame().unwrap();
        assert_eq!(delay, 100);
        assert_eq!(pixels, [RED, RED, RED, RED]);
        // The first frame restores to the background: cleared before the
        // second.
        let (pixels, delay) = decoder.next_frame().unwrap();
        assert_eq!(delay, 300);
        assert_eq!(pixels, [0, 0, 0, GREEN]);
        // The second restores what was under it.
        let (pixels, delay) = decoder.next_frame().unwrap();
        assert_eq!(delay, 70);
        assert_eq!(pixels, [BLUE, 0, 0, 0]);
        assert!(decoder.next_frame().is_none());
        decoder.rewind();
        assert_eq!(decoder.next_frame().unwrap().0[0], RED);
    }

    #[test]
    fn deinterlaces_rows() {
        // Rows 0..4 stored in the order 0, 4, 2, 1, 3.
        let data = gif(1, 5, &[Frame { interlaced: true, ..frame(0, 0, 1, 5, &[0, 3, 2, 1, 1], 0, 0) }], -1);
        assert_eq!(decode_gif(&data).pixels, [RED, GREEN, BLUE, GREEN, WHITE]);
    }

    #[test]
    fn survives_broken_gifs() {
        let data = gif(4, 4, &[frame(0, 0, 4, 4, &[1; 16], 0, 0)], -1);
        for cut in 0..data.len() {
            decode_gif(&data[..cut]);
        }
        // Garbage after the header decodes to whatever made it.
        let mut garbage = data[..30].to_vec();
        garbage.extend_from_slice(&[0xAB; 200]);
        decode_gif(&garbage);
    }

    #[test]
    fn decodes_netpbm() {
        let bits = decode_pnm(b"P1\n# c\n3 2\n101\n0 1 0\n");
        assert_eq!(bits.pixels, [0xFF000000, WHITE, 0xFF000000, WHITE, 0xFF000000, WHITE]);
        // 16-bit grey keeps the high byte.
        let grey = decode_pnm(b"P2\n2 1\n1000\n500 1000\n");
        assert_eq!(grey.pixels, [0xFF7F7F7F, WHITE]);
        let colour = decode_pnm(b"P6 1 1 255\n\x10\x20\x30");
        assert_eq!(colour.pixels, [0xFF102030]);
        assert_eq!(decode_pnm(b"P3\n2 2\n255\n1 2").pixels.len(), 4);
    }

    #[test]
    fn decodes_xbm() {
        let data = b"#define t_width 10\n#define t_height 2\nstatic char t_bits[] = {\n0x01, 0x02, 0xff, 0x03 };\n";
        assert!(is_xbm(data));
        let image = decode_xbm(data);
        assert_eq!(image.width, 10);
        // Least significant bit first: the first pixel, then the tenth.
        assert_eq!(image.pixels[0], 0xFF000000);
        assert_eq!(image.pixels[1], WHITE);
        assert_eq!(image.pixels[9], 0xFF000000);
        assert_eq!(image.pixels[10 + 9], 0xFF000000);
    }

    #[test]
    fn decodes_tga() {
        // 2×1 true colour, 32 bits with alpha, top-left origin.
        let mut data = vec![0u8; 18];
        data[2] = 2;
        data[12] = 2;
        data[14] = 1;
        data[16] = 32;
        data[17] = 0x28;
        data.extend_from_slice(b"\x30\x20\x10\xFF\x00\x00\xFF\x80");
        assert!(is_tga(&data, "a.TGA"));
        let image = decode_tga(&data);
        assert_eq!(image.pixels.len(), 2);
        assert_eq!(image.pixels[0], 0xFF102030);
        // Premultiplied red at half alpha.
        assert_eq!(image.pixels[1], 0x80800000);
    }

    /// The signature and an IHDR chunk naming the width, which is all
    /// icns_png reads.
    fn png_of_width(width: u32) -> Vec<u8> {
        let mut png = b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR".to_vec();
        png.extend_from_slice(&width.to_be_bytes());
        png.extend_from_slice(&[0; 9]);
        png
    }

    pub(crate) fn icns_member(kind: &[u8], data: &[u8]) -> Vec<u8> {
        let mut member = kind.to_vec();
        member.extend_from_slice(&(data.len() as u32 + 8).to_be_bytes());
        member.extend_from_slice(data);
        member
    }

    pub(crate) fn icns(body: &[u8]) -> Vec<u8> {
        let mut data = b"icns".to_vec();
        data.extend_from_slice(&(body.len() as u32 + 8).to_be_bytes());
        data.extend_from_slice(body);
        data
    }

    #[test]
    fn picks_the_icns_png_for_the_size() {
        let (small, medium, large) = (png_of_width(32), png_of_width(256), png_of_width(1024));
        let body = [
            icns_member(b"ic10", &large),
            icns_member(b"ic05", b"not a png"),
            icns_member(b"ic08", &medium),
            icns_member(b"ic11", &small),
        ]
        .concat();
        let data = icns(&body);
        assert!(is_icns(&data));
        assert_eq!(icns_png(&data, 0), large);
        assert_eq!(icns_png(&data, 16), small);
        assert_eq!(icns_png(&data, 64), medium);
        assert_eq!(icns_png(&data, 256), medium);
        assert_eq!(icns_png(&data, 2048), large);
        // A member running past the end stops the walk.
        assert_eq!(icns_png(&data[..data.len() - 1], 16), medium);
        assert!(icns_png(b"icns\0\0\0\x08", 0).is_empty());
    }

    #[test]
    fn draws_icns_plates_as_large_as_theme_plates() {
        use crate::bitmap::{Bitmap, Format};
        use crate::geometry::{Color, SizeF};
        use crate::image_view::tests::{Folder, Grab};

        let _event_loop = danphe_base::event_loop::EventLoop::new().unwrap();
        // An application icon's plate: 824 of a 1024 canvas.
        let mut picture = Bitmap::new(1024, 1024, Format::Argb32Premultiplied);
        for y in 100..924 {
            for x in 100..924 {
                picture.set_pixel(x, y, RED);
            }
        }
        let png = picture.encode_png().expect("a PNG");
        let folder = Folder::new("icns-plate");
        let path = folder.path("plate.icns");
        std::fs::write(&path, icns(&icns_member(b"ic10", &png))).unwrap();
        let window = crate::window::Window::new();
        window.resize(SizeF::new(64.0, 64.0));
        window.set_background_color(Some(Color::WHITE.into()));
        window.set_content_view(crate::icon::ThemeIcon::new(&path, 64.0));
        window.show();
        let image = Grab::of(&window);
        assert_eq!(image.width(), 64);
        // The theme's plates are 56 of 64, 4 in from every edge.
        let (mut row, mut left, mut column, mut top) = (0.0, 0.0, 0.0, 0.0);
        for i in 0..64 {
            let across = 1.0 - f64::from(image.pixel(i, 32).g) / 255.0;
            let down = 1.0 - f64::from(image.pixel(32, i).g) / 255.0;
            row += across;
            column += down;
            if i < 32 {
                left += across;
                top += down;
            }
        }
        for (value, expected) in [(row, 56.0), (column, 56.0), (left, 28.0), (top, 28.0)] {
            assert!((value - expected).abs() <= 0.5, "{value} for {expected}");
        }
    }

    #[test]
    fn xbm_hex_values_read_as_strtoul_does() {
        assert_eq!(strtoul_hex(b"ff, "), (0xff, 2));
        assert_eq!(strtoul_hex(b" 1f}"), (0x1f, 3));
        assert_eq!(strtoul_hex(b"zz"), (0, 0));
        assert_eq!(strtoul_hex(b"-1"), (u64::MAX, 2));
    }
}
