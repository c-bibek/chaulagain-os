// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! GIF frames composited onto the logical screen one after another: each
//! frame's disposal applied when the next one starts, "restore to
//! background" clearing to transparent. A first frame smaller than the
//! screen sits on the background colour.

/// A 256 MiB allocation limit, in pixels of four bytes.
const MAXIMUM_PIXELS: i64 = 256 * 1024 * 1024 / 4;

#[derive(Copy, Clone, Default)]
struct Control {
    disposal: i32,
    delay: i32,
    transparent: i32,
}

/// A GIF's frames, one after another, over the data it was opened on.
pub struct GifDecoder<'a> {
    data: &'a [u8],
    position: usize,
    first_block: usize,
    width: i32,
    height: i32,
    loop_count: i32,
    global_palette: Vec<u32>,
    screen: Vec<u32>,
    saved: Vec<u32>,
    // The last frame's rect and disposal, applied before the next frame.
    last_disposal: i32,
    background: i32,
    first: bool,
    last_left: i32,
    last_top: i32,
    last_width: i32,
    last_height: i32,
}

fn read_u16(data: &[u8], position: usize) -> u16 {
    u16::from(data[position]) | u16::from(data[position + 1]) << 8
}

fn read_palette(data: &[u8], position: &mut usize, entries: usize) -> Vec<u32> {
    if *position + entries * 3 > data.len() {
        return Vec::new();
    }
    let palette = data[*position..*position + entries * 3]
        .chunks_exact(3)
        .map(|rgb| 0xFF000000 | u32::from(rgb[0]) << 16 | u32::from(rgb[1]) << 8 | u32::from(rgb[2]))
        .collect();
    *position += entries * 3;
    palette
}

/// Skips data sub-blocks up to and including the terminator.
fn skip_sub_blocks(data: &[u8], position: &mut usize) -> bool {
    while *position < data.len() {
        let length = data[*position] as usize;
        *position += 1;
        if length == 0 {
            return true;
        }
        *position += length;
    }
    false
}

/// Past the palette or the transparent index is transparent.
fn palette_color(palette: &[u32], index: i32, transparent: i32) -> u32 {
    if index < 0 || index as usize >= palette.len() || index == transparent {
        return 0;
    }
    palette[index as usize]
}

impl<'a> GifDecoder<'a> {
    /// Reads the header; none when the data is not a GIF.
    pub fn open(data: &'a [u8]) -> Option<GifDecoder<'a>> {
        if data.len() < 13 || (&data[..6] != b"GIF87a" && &data[..6] != b"GIF89a") {
            return None;
        }
        let packed = data[10];
        let mut decoder = GifDecoder {
            data,
            position: 13,
            first_block: 0,
            width: i32::from(read_u16(data, 6)),
            height: i32::from(read_u16(data, 8)),
            loop_count: -1,
            global_palette: Vec::new(),
            screen: Vec::new(),
            saved: Vec::new(),
            last_disposal: 0,
            background: if packed & 0x80 != 0 { i32::from(data[11]) } else { -1 },
            first: true,
            last_left: 0,
            last_top: 0,
            last_width: 0,
            last_height: 0,
        };
        if packed & 0x80 != 0 {
            decoder.global_palette = read_palette(data, &mut decoder.position, 2 << (packed & 7));
        }
        if decoder.width <= 0 || decoder.height <= 0 || i64::from(decoder.width) * i64::from(decoder.height) > MAXIMUM_PIXELS {
            return None;
        }
        decoder.first_block = decoder.position;
        // The loop count may sit anywhere before the first image; look ahead.
        let mut position = decoder.position;
        while position + 1 < data.len() && data[position] == 0x21 {
            let label = data[position + 1];
            position += 2;
            if label == 0xFF && position + 12 <= data.len() && data[position] == 11 && &data[position + 1..position + 12] == b"NETSCAPE2.0" {
                let sub = position + 12;
                if sub + 4 <= data.len() && data[sub] == 3 && data[sub + 1] == 1 {
                    decoder.loop_count = i32::from(read_u16(data, sub + 2));
                }
            }
            if !skip_sub_blocks(data, &mut position) {
                break;
            }
        }
        decoder.rewind();
        Some(decoder)
    }

    pub fn width(&self) -> i32 {
        self.width
    }

    pub fn height(&self) -> i32 {
        self.height
    }

    /// NETSCAPE2.0's count: 0 loops forever, -1 when the file sets none
    /// (played once).
    pub fn loop_count(&self) -> i32 {
        self.loop_count
    }

    /// Back to the first frame, for another loop.
    pub fn rewind(&mut self) {
        self.position = self.first_block;
        self.screen = vec![0; self.width as usize * self.height as usize];
        self.saved.clear();
        self.last_disposal = 0;
        self.first = true;
        self.last_width = 0;
        self.last_height = 0;
    }

    fn fill(&mut self, left: i32, top: i32, width: i32, height: i32, color: u32) {
        for y in top.max(0)..self.height.min(top + height) {
            for x in left.max(0)..self.width.min(left + width) {
                self.screen[y as usize * self.width as usize + x as usize] = color;
            }
        }
    }

    fn dispose(&mut self) {
        // Restoring to the background clears to transparent, as browsers do.
        if self.last_disposal == 2 {
            self.fill(self.last_left, self.last_top, self.last_width, self.last_height, 0);
        } else if self.last_disposal == 3 && self.saved.len() == self.screen.len() {
            self.screen.clone_from(&self.saved);
        }
        self.last_disposal = 0;
    }

    /// Composites the next frame: the screen, premultiplied 0xAARRGGBB
    /// words, width × height of them, and how long the frame shows in
    /// milliseconds. None at the end or on broken data with no frame left.
    pub fn next_frame(&mut self) -> Option<(&[u32], i32)> {
        let mut control = Control { transparent: -1, ..Control::default() };
        let data = self.data;
        while self.position < data.len() {
            let introducer = data[self.position];
            self.position += 1;
            if introducer == 0x3B {
                return None;
            }
            if introducer == 0x21 {
                if self.position >= data.len() {
                    return None;
                }
                let label = data[self.position];
                self.position += 1;
                if label == 0xF9 && self.position + 5 < data.len() && data[self.position] >= 4 {
                    let packed = data[self.position + 1];
                    control.disposal = i32::from((packed >> 2) & 7);
                    control.delay = i32::from(read_u16(data, self.position + 2));
                    control.transparent = if packed & 1 != 0 { i32::from(data[self.position + 4]) } else { -1 };
                }
                if !skip_sub_blocks(data, &mut self.position) {
                    return None;
                }
                continue;
            }
            if introducer != 0x2C {
                return None;
            }
            if !self.read_image(control) {
                return None;
            }
            // "As fast as possible" frames are stretched to 100 ms, as
            // browsers do.
            let delay = control.delay * 10;
            return Some((&self.screen, if delay <= 10 { 100 } else { delay }));
        }
        None
    }

    fn read_image(&mut self, control: Control) -> bool {
        let data = self.data;
        if self.position + 9 > data.len() {
            return false;
        }
        let left = i32::from(read_u16(data, self.position));
        let top = i32::from(read_u16(data, self.position + 2));
        let width = i32::from(read_u16(data, self.position + 4));
        let height = i32::from(read_u16(data, self.position + 6));
        let packed = data[self.position + 8];
        self.position += 9;
        let local_palette =
            if packed & 0x80 != 0 { read_palette(data, &mut self.position, 2 << (packed & 7)) } else { Vec::new() };
        let palette = if packed & 0x80 != 0 { local_palette } else { self.global_palette.clone() };
        let interlaced = packed & 0x40 != 0;
        if self.position >= data.len() {
            return false;
        }
        let minimum_code_size = i32::from(data[self.position]);
        self.position += 1;
        if !(1..=11).contains(&minimum_code_size) {
            return false;
        }

        // Gathers the LZW stream out of its sub-blocks.
        let mut stream = Vec::new();
        while self.position < data.len() {
            let length = data[self.position] as usize;
            self.position += 1;
            if length == 0 {
                break;
            }
            let available = length.min(data.len() - self.position);
            stream.extend_from_slice(&data[self.position..self.position + available]);
            self.position += available;
        }

        // LZW decode into palette indices; a truncated stream leaves the
        // rest of the frame untouched, as decoders do.
        let count = width as usize * height as usize;
        if i64::from(width) * i64::from(height) > MAXIMUM_PIXELS {
            return false;
        }
        let mut indices: Vec<u8> = Vec::with_capacity(count);
        let clear_code = 1i32 << minimum_code_size;
        let end_code = clear_code + 1;
        let mut prefix = vec![0u16; 4096];
        let mut suffix = vec![0u8; 4096];
        let mut first = vec![0u8; 4096];
        let mut output: Vec<u8> = Vec::with_capacity(4096);
        for i in 0..clear_code as usize {
            suffix[i] = i as u8;
            first[i] = i as u8;
        }
        let mut code_size = minimum_code_size + 1;
        let mut next_code = end_code + 1;
        let mut previous = -1i32;
        let mut bits: u32 = 0;
        let mut bit_count = 0;
        let mut byte = 0usize;
        while indices.len() < count {
            while bit_count < code_size && byte < stream.len() {
                bits |= u32::from(stream[byte]) << bit_count;
                byte += 1;
                bit_count += 8;
            }
            if bit_count < code_size {
                break;
            }
            let code = (bits & ((1u32 << code_size) - 1)) as i32;
            bits >>= code_size;
            bit_count -= code_size;
            if code == clear_code {
                code_size = minimum_code_size + 1;
                next_code = end_code + 1;
                previous = -1;
                continue;
            }
            if code == end_code {
                break;
            }
            let mut emit = code;
            if previous < 0 {
                if code >= clear_code {
                    break;
                }
                indices.push(code as u8);
                previous = code;
                continue;
            }
            let first_byte = if code < next_code {
                first[code as usize]
            } else if code == next_code {
                emit = previous;
                first[previous as usize]
            } else {
                break;
            };
            // The string of `emit`, reversed out of the table.
            output.clear();
            let mut walk = emit;
            loop {
                output.push(suffix[walk as usize]);
                if walk < clear_code {
                    break;
                }
                walk = i32::from(prefix[walk as usize]);
            }
            for &index in output.iter().rev() {
                if indices.len() >= count {
                    break;
                }
                indices.push(index);
            }
            if code == next_code && indices.len() < count {
                indices.push(first_byte);
            }
            if next_code < 4096 {
                prefix[next_code as usize] = previous as u16;
                suffix[next_code as usize] = first_byte;
                first[next_code as usize] = first[previous as usize];
                next_code += 1;
                if next_code == (1 << code_size) && code_size < 12 {
                    code_size += 1;
                }
            }
            previous = code;
        }

        self.dispose();
        // A first frame smaller than the screen sits on the background.
        if self.first && (left != 0 || top != 0 || width < self.width || height < self.height) {
            if control.transparent < 0 && self.background >= 0 {
                let color = palette_color(&palette, self.background, -1);
                self.fill(0, 0, self.width, self.height, color);
            }
        }
        self.first = false;
        if control.disposal == 3 {
            self.saved.clone_from(&self.screen);
        }
        // Interlaced rows come in four passes.
        let rows: Vec<i32> = if interlaced {
            (0..height)
                .step_by(8)
                .chain((4..height).step_by(8))
                .chain((2..height).step_by(4))
                .chain((1..height).step_by(2))
                .collect()
        } else {
            (0..height).collect()
        };
        for (row, &offset) in rows.iter().enumerate() {
            let y = top + offset;
            if y < 0 || y >= self.height {
                continue;
            }
            for x in 0..width {
                let source = row * width as usize + x as usize;
                if source >= indices.len() {
                    break;
                }
                let index = i32::from(indices[source]);
                let screen_x = left + x;
                if index == control.transparent || screen_x >= self.width || index as usize >= palette.len() {
                    continue;
                }
                self.screen[y as usize * self.width as usize + screen_x as usize] = palette[index as usize];
            }
        }
        self.last_disposal = control.disposal;
        self.last_left = left;
        self.last_top = top;
        self.last_width = width;
        self.last_height = height;
        true
    }
}
