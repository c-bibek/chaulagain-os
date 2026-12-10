// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! What a viewer needs of a picture before decoding it, from its header:
//! the pixel size after the EXIF orientation, whether it moves, whether it
//! is drawn from vectors.

use std::ffi::{CString, c_void};
use std::io::Read;

use crate::codecs::{heif, jxl, tiff, zlib};
use crate::image_formats;

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct ImageInfo {
    /// The file is a picture the kit decodes.
    pub readable: bool,
    /// 0 when the header does not say, or says something impossible.
    pub width: i32,
    pub height: i32,
    pub animated: bool,
    pub vector: bool,
}

fn be16(p: &[u8]) -> u32 {
    u32::from(p[0]) << 8 | u32::from(p[1])
}

fn be32(p: &[u8]) -> u32 {
    u32::from_be_bytes([p[0], p[1], p[2], p[3]])
}

fn le16(p: &[u8]) -> u32 {
    u32::from(p[1]) << 8 | u32::from(p[0])
}

fn le24(p: &[u8]) -> u32 {
    u32::from(p[2]) << 16 | u32::from(p[1]) << 8 | u32::from(p[0])
}

fn le32(p: &[u8]) -> u32 {
    u32::from_le_bytes([p[0], p[1], p[2], p[3]])
}

fn is_space(byte: u8) -> bool {
    matches!(byte, b' ' | b'\t' | b'\n' | 0x0B | 0x0C | b'\r')
}

/// Up to `limit` bytes from the start of the file.
fn read_head(path: &str, limit: usize) -> Vec<u8> {
    let mut data = Vec::new();
    if let Ok(file) = std::fs::File::open(path) {
        let _ = file.take(limit as u64).read_to_end(&mut data);
    }
    data
}

/// An APNG carries an acTL chunk before its first IDAT.
fn read_png(data: &[u8], info: &mut ImageInfo) {
    if data.len() < 24 || !data.starts_with(b"\x89PNG\r\n\x1a\n") {
        return;
    }
    info.readable = true;
    info.width = be32(&data[16..]) as i32;
    info.height = be32(&data[20..]) as i32;
    let mut offset = 8usize;
    while offset + 8 <= data.len() {
        let length = be32(&data[offset..]) as usize;
        let kind = &data[offset + 4..offset + 8];
        if kind == b"acTL" {
            info.animated = offset + 12 <= data.len() && be32(&data[offset + 8..]) > 1;
            return;
        }
        if kind == b"IDAT" {
            return;
        }
        offset = offset.saturating_add(12).saturating_add(length);
    }
}

/// The orientation tag of an Exif APP1 segment; 1 when there is none.
fn exif_orientation(p: &[u8]) -> i32 {
    if p.len() < 14 || &p[..6] != b"Exif\0\0" {
        return 1;
    }
    let tiff = &p[6..];
    let length = tiff.len();
    let little = tiff[0] == b'I';
    let u16_at = |at: usize| if at + 2 <= length { if little { le16(&tiff[at..]) } else { be16(&tiff[at..]) } } else { 0 };
    let u32_at = |at: usize| if at + 4 <= length { if little { le32(&tiff[at..]) } else { be32(&tiff[at..]) } } else { 0 };
    let ifd = u32_at(4) as usize;
    let entries = u16_at(ifd);
    for i in 0..entries as usize {
        let entry = ifd + 2 + i * 12;
        if entry + 12 > length {
            break;
        }
        if u16_at(entry) == 0x0112 {
            return u16_at(entry + 8) as i32;
        }
    }
    1
}

fn read_jpeg(path: &str, info: &mut ImageInfo) {
    let data = read_head(path, 256 * 1024);
    if data.len() < 4 || data[0] != 0xff || data[1] != 0xd8 {
        return;
    }
    info.readable = true;
    let mut orientation = 1;
    let mut offset = 2usize;
    while offset + 4 <= data.len() {
        if data[offset] != 0xff {
            offset += 1;
            continue;
        }
        let marker = data[offset + 1];
        if marker == 0xff {
            offset += 1;
            continue;
        }
        let length = be16(&data[offset + 2..]) as usize;
        if marker == 0xe1 {
            // The segment's length counts its own two bytes; a shorter one
            // reads as huge, as an unsigned subtraction makes it.
            let segment = length.wrapping_sub(2).min(data.len() - offset - 4);
            orientation = exif_orientation(&data[offset + 4..offset + 4 + segment]);
        }
        // Start of frame, baseline to lossless, not DHT, JPG or DAC.
        if (0xc0..=0xcf).contains(&marker) && marker != 0xc4 && marker != 0xc8 && marker != 0xcc {
            if offset + 9 > data.len() {
                return;
            }
            info.height = be16(&data[offset + 5..]) as i32;
            info.width = be16(&data[offset + 7..]) as i32;
            // Orientations 5 to 8 turn the picture a quarter.
            if (5..=8).contains(&orientation) {
                std::mem::swap(&mut info.width, &mut info.height);
            }
            return;
        }
        offset += 2 + length;
    }
}

/// Counts image descriptors up to the second, skipping the frames' data.
fn read_gif(path: &str, info: &mut ImageInfo) {
    let data = std::fs::read(path).unwrap_or_default();
    if data.len() < 13 || (&data[..6] != b"GIF87a" && &data[..6] != b"GIF89a") {
        return;
    }
    info.readable = true;
    info.width = le16(&data[6..]) as i32;
    info.height = le16(&data[8..]) as i32;
    let mut offset = 13usize;
    if data[10] & 0x80 != 0 {
        offset += 3 << ((data[10] & 7) + 1);
    }
    let mut frames = 0;
    let skip_blocks = |offset: &mut usize| {
        while *offset < data.len() && data[*offset] != 0 {
            *offset += 1 + data[*offset] as usize;
        }
        *offset += 1;
    };
    while offset < data.len() {
        let block = data[offset];
        if block == 0x2c {
            frames += 1;
            if frames > 1 {
                break;
            }
            if offset + 10 > data.len() {
                break;
            }
            let flags = data[offset + 9];
            offset += 10;
            if flags & 0x80 != 0 {
                offset += 3 << ((flags & 7) + 1);
            }
            offset += 1;
            skip_blocks(&mut offset);
        } else if block == 0x21 {
            offset += 2;
            skip_blocks(&mut offset);
        } else {
            break;
        }
    }
    info.animated = frames > 1;
}

fn read_webp(data: &[u8], info: &mut ImageInfo) {
    if data.len() < 30 || &data[..4] != b"RIFF" || &data[8..12] != b"WEBP" {
        return;
    }
    info.readable = true;
    match &data[12..16] {
        b"VP8X" => {
            info.animated = data[20] & 0x02 != 0;
            info.width = le24(&data[24..]) as i32 + 1;
            info.height = le24(&data[27..]) as i32 + 1;
        }
        b"VP8L" => {
            let bits = le32(&data[21..]);
            info.width = (bits & 0x3fff) as i32 + 1;
            info.height = ((bits >> 14) & 0x3fff) as i32 + 1;
        }
        b"VP8 " => {
            info.width = (le16(&data[26..]) & 0x3fff) as i32;
            info.height = (le16(&data[28..]) & 0x3fff) as i32;
        }
        _ => {}
    }
}

fn read_bmp(data: &[u8], info: &mut ImageInfo) {
    if data.len() < 26 || &data[..2] != b"BM" {
        return;
    }
    info.readable = true;
    info.width = le32(&data[18..]) as i32;
    info.height = (le32(&data[22..]) as i32).wrapping_abs();
}

/// The attribute's value in an SVG start tag, as the pattern
/// `\s<name>\s*=\s*["']([^"']*)["']` finds it first.
fn svg_attribute<'a>(tag: &'a [u8], name: &str) -> &'a [u8] {
    let name = name.as_bytes();
    for start in 0..tag.len() {
        if !is_space(tag[start]) || !tag[start + 1..].starts_with(name) {
            continue;
        }
        let mut at = start + 1 + name.len();
        while at < tag.len() && is_space(tag[at]) {
            at += 1;
        }
        if tag.get(at) != Some(&b'=') {
            continue;
        }
        at += 1;
        while at < tag.len() && is_space(tag[at]) {
            at += 1;
        }
        if !matches!(tag.get(at), Some(b'"' | b'\'')) {
            continue;
        }
        let value = at + 1;
        if let Some(end) = tag[value..].iter().position(|&c| c == b'"' || c == b'\'') {
            return &tag[value..value + end];
        }
    }
    &[]
}

/// C's strtod on a prefix of `text`: the number and the rest; 0 and the
/// whole text when there is no number.
pub(crate) fn strtod(text: &[u8]) -> (f64, &[u8]) {
    let mut at = 0;
    while at < text.len() && is_space(text[at]) {
        at += 1;
    }
    let start = at;
    if at < text.len() && (text[at] == b'+' || text[at] == b'-') {
        at += 1;
    }
    let lower = |i: usize| text.get(i).map(u8::to_ascii_lowercase);
    // inf, infinity and nan.
    for word in [&b"infinity"[..], b"inf", b"nan"] {
        if (0..word.len()).all(|i| lower(at + i) == Some(word[i])) {
            let value = if word[0] == b'n' { f64::NAN } else { f64::INFINITY };
            let negative = text[start] == b'-';
            return (if negative { -value } else { value }, &text[at + word.len()..]);
        }
    }
    // Hexadecimal: 0x, digits, an optional point and a p exponent.
    if lower(at) == Some(b'0') && lower(at + 1) == Some(b'x') {
        let mut position = at + 2;
        let mut mantissa = 0f64;
        let mut digits = 0;
        let mut scale = 0i32;
        let mut point = false;
        while let Some(c) = text.get(position) {
            if let Some(digit) = (*c as char).to_digit(16) {
                mantissa = mantissa * 16.0 + f64::from(digit);
                digits += 1;
                if point {
                    scale -= 4;
                }
            } else if *c == b'.' && !point {
                point = true;
            } else {
                break;
            }
            position += 1;
        }
        if digits > 0 {
            if lower(position) == Some(b'p') {
                let mut exponent_at = position + 1;
                let negative = text.get(exponent_at) == Some(&b'-');
                if matches!(text.get(exponent_at), Some(b'+' | b'-')) {
                    exponent_at += 1;
                }
                let exponent_digits = text[exponent_at.min(text.len())..].iter().take_while(|c| c.is_ascii_digit()).count();
                if exponent_digits > 0 {
                    let exponent: i32 = std::str::from_utf8(&text[exponent_at..exponent_at + exponent_digits])
                        .ok()
                        .and_then(|s| s.parse().ok())
                        .unwrap_or(i32::MAX);
                    scale = scale.saturating_add(if negative { -exponent } else { exponent });
                    position = exponent_at + exponent_digits;
                }
            }
            let value = mantissa * 2f64.powi(scale);
            return (if text[start] == b'-' { -value } else { value }, &text[position..]);
        }
        // "0x" with no digits reads the 0.
        return (0.0, &text[at + 1..]);
    }
    let mut position = at;
    let mut digits = 0;
    while position < text.len() && text[position].is_ascii_digit() {
        position += 1;
        digits += 1;
    }
    if position < text.len() && text[position] == b'.' {
        position += 1;
        while position < text.len() && text[position].is_ascii_digit() {
            position += 1;
            digits += 1;
        }
    }
    if digits == 0 {
        return (0.0, text);
    }
    if position < text.len() && (text[position] == b'e' || text[position] == b'E') {
        let mut exponent = position + 1;
        if exponent < text.len() && (text[exponent] == b'+' || text[exponent] == b'-') {
            exponent += 1;
        }
        if exponent < text.len() && text[exponent].is_ascii_digit() {
            while exponent < text.len() && text[exponent].is_ascii_digit() {
                exponent += 1;
            }
            position = exponent;
        }
    }
    let number = std::str::from_utf8(&text[start..position]).ok().and_then(|s| s.parse::<f64>().ok()).unwrap_or(0.0);
    (number, &text[position..])
}

/// An SVG's size: width and height in user units (pixels), else the view
/// box's.
fn read_svg(data: &[u8], info: &mut ImageInfo) {
    let Some(start) = data.windows(4).position(|window| window == b"<svg") else { return };
    info.readable = true;
    info.vector = true;
    let tag = match data[start..].iter().position(|&c| c == b'>') {
        Some(end) => &data[start..start + end],
        None => &data[start..],
    };
    let length = |value: &[u8]| -> f64 {
        if value.is_empty() || value.contains(&b'%') {
            return 0.0;
        }
        let (number, unit) = strtod(value);
        match unit {
            b"pt" => number * 1.25,
            b"pc" => number * 15.0,
            b"mm" => number * 3.543307,
            b"cm" => number * 35.43307,
            b"in" => number * 90.0,
            _ => number,
        }
    };
    let mut width = length(svg_attribute(tag, "width"));
    let mut height = length(svg_attribute(tag, "height"));
    if width <= 0.0 || height <= 0.0 {
        if let Some([_, _, w, h]) = scan_view_box(svg_attribute(tag, "viewBox")) {
            width = w;
            height = h;
        }
    }
    info.width = (width + 0.5) as i32;
    info.height = (height + 0.5) as i32;
}

/// sscanf's "%lf%*[ ,]%lf%*[ ,]%lf%*[ ,]%lf": four numbers, each pair
/// apart by spaces or commas.
fn scan_view_box(text: &[u8]) -> Option<[f64; 4]> {
    let mut values = [0.0; 4];
    let mut rest = text;
    for (index, value) in values.iter_mut().enumerate() {
        if index > 0 {
            let separators = rest.iter().take_while(|&&c| c == b' ' || c == b',').count();
            if separators == 0 {
                return None;
            }
            rest = &rest[separators..];
        }
        let (number, after) = strtod(rest);
        if after.len() == rest.len() {
            return None;
        }
        *value = number;
        rest = after;
    }
    Some(values)
}

/// The start of a gzip stream's contents, up to `limit` bytes.
fn gunzip_head(data: &[u8], limit: usize) -> Vec<u8> {
    // 16 more window bits read the gzip wrapper.
    zlib::inflate(data, 16 + zlib::MAX_WBITS, limit, zlib::Z_SYNC_FLUSH)
}

/// The first directory's size, as libtiff reads it without the strips.
fn read_tiff(path: &str, info: &mut ImageInfo) {
    let Some(library) = tiff::Tiff::get() else { return };
    library.silence();
    let Ok(path) = CString::new(path) else { return };
    // SAFETY: NUL-terminated strings; the handle is closed by its guard.
    let opened = unsafe { (library.TIFFOpen)(path.as_ptr(), c"r".as_ptr()) };
    if opened.is_null() {
        return;
    }
    let handle = tiff::Handle { library, tiff: opened };
    let width = handle.u32_field(tiff::TIFFTAG_IMAGEWIDTH);
    let height = handle.u32_field(tiff::TIFFTAG_IMAGELENGTH);
    info.readable = true;
    info.width = width as i32;
    info.height = height as i32;
}

/// HEIF and AVIF: the primary image's size with its rotation applied, from
/// the boxes alone.
fn read_heif(path: &str, info: &mut ImageInfo) {
    let Some(library) = heif::Heif::get() else { return };
    let Some(context) = heif::Context::new(library) else { return };
    let Ok(path) = CString::new(path) else { return };
    // SAFETY: a NUL-terminated path; the context is valid.
    let read = unsafe { (library.heif_context_read_from_file)(context.context, path.as_ptr(), std::ptr::null()) };
    if !read.ok() {
        return;
    }
    let Some(handle) = context.primary_image() else { return };
    info.readable = true;
    // SAFETY: the handle is valid.
    unsafe {
        info.width = (library.heif_image_handle_get_width)(handle.handle);
        info.height = (library.heif_image_handle_get_height)(handle.handle);
    }
}

/// The basic info at the start of the codestream; orientations 5 to 8 turn
/// the picture a quarter.
fn read_jxl(data: &[u8], info: &mut ImageInfo) {
    let Some(library) = jxl::Jxl::get() else { return };
    let Some(decoder) = jxl::Decoder::new(library) else { return };
    let d = decoder.decoder;
    let mut basic = jxl::JxlBasicInfo::default();
    // SAFETY: the decoder reads `data`, alive throughout.
    unsafe {
        if (library.JxlDecoderSubscribeEvents)(d, jxl::JXL_DEC_BASIC_INFO) != jxl::JXL_DEC_SUCCESS {
            return;
        }
        (library.JxlDecoderSetInput)(d, data.as_ptr(), data.len());
        (library.JxlDecoderCloseInput)(d);
        if (library.JxlDecoderProcessInput)(d) != jxl::JXL_DEC_BASIC_INFO
            || (library.JxlDecoderGetBasicInfo)(d.cast_const() as *const c_void, &mut basic) != jxl::JXL_DEC_SUCCESS
        {
            return;
        }
    }
    info.readable = true;
    info.width = basic.xsize as i32;
    info.height = basic.ysize as i32;
    if basic.orientation >= jxl::JXL_ORIENT_TRANSPOSE {
        std::mem::swap(&mut info.width, &mut info.height);
    }
}

/// The largest icon of the directory, which is the one decoded; 0 in an
/// entry means 256, or a PNG that gives its own size.
fn read_ico(data: &[u8], info: &mut ImageInfo) {
    if data.len() < 6 || le16(data) != 0 || le16(&data[2..]) != 1 {
        return;
    }
    let count = le16(&data[4..]) as usize;
    let mut i = 0;
    while i < count && 6 + (i + 1) * 16 <= data.len() {
        let entry = &data[6 + i * 16..];
        let mut width = if entry[0] != 0 { i32::from(entry[0]) } else { 256 };
        let mut height = if entry[1] != 0 { i32::from(entry[1]) } else { 256 };
        let offset = le32(&entry[12..]) as usize;
        if offset + 24 <= data.len() && data[offset..].starts_with(b"\x89PNG\r\n\x1a\n") {
            width = be32(&data[offset + 16..]) as i32;
            height = be32(&data[offset + 20..]) as i32;
        }
        if i64::from(width) * i64::from(height) > i64::from(info.width) * i64::from(info.height) {
            info.width = width;
            info.height = height;
        }
        i += 1;
    }
    info.readable = count > 0;
}

fn read_tga(data: &[u8], info: &mut ImageInfo) {
    if data.len() < 18 {
        return;
    }
    info.readable = true;
    info.width = le16(&data[12..]) as i32;
    info.height = le16(&data[14..]) as i32;
}

/// Netpbm: "P1" to "P6", then the width and the height, comments skipped.
fn read_pnm(data: &[u8], info: &mut ImageInfo) {
    if data.len() < 3 || data[0] != b'P' || !(b'1'..=b'6').contains(&data[1]) {
        return;
    }
    let mut position = 2;
    let mut number = || -> i32 {
        while position < data.len() {
            if data[position] == b'#' {
                while position < data.len() && data[position] != b'\n' {
                    position += 1;
                }
            } else if is_space(data[position]) {
                position += 1;
            } else {
                break;
            }
        }
        let mut value = 0i32;
        while position < data.len() && data[position].is_ascii_digit() && value < (1 << 24) {
            value = value * 10 + i32::from(data[position] - b'0');
            position += 1;
        }
        value
    };
    info.readable = true;
    info.width = number();
    info.height = number();
}

/// `#define\s+\S*<suffix>\s+(\d+)`, the first such line, as atoi reads it.
fn xbm_dimension(head: &[u8], suffix: &[u8]) -> Option<i32> {
    let mut from = 0;
    while let Some(found) = head[from..].windows(7).position(|window| window == b"#define") {
        let define = from + found;
        from = define + 1;
        let mut at = define + 7;
        let spaces = head[at..].iter().take_while(|&&c| is_space(c)).count();
        if spaces == 0 {
            continue;
        }
        at += spaces;
        let token = head[at..].iter().take_while(|&&c| !is_space(c)).count();
        if !head[at..at + token].ends_with(suffix) {
            continue;
        }
        at += token;
        let spaces = head[at..].iter().take_while(|&&c| is_space(c)).count();
        let digits = head[at + spaces..].iter().take_while(|c| c.is_ascii_digit()).count();
        if spaces == 0 || digits == 0 {
            continue;
        }
        let text = &head[at + spaces..at + spaces + digits];
        let value = text.iter().fold(0i64, |v, &c| (v * 10 + i64::from(c - b'0')).min(i64::from(i32::MAX) + 1));
        return Some(value as i32);
    }
    None
}

fn read_xbm(data: &[u8], info: &mut ImageInfo) {
    let head = &data[..data.len().min(1024)];
    if let Some(width) = xbm_dimension(head, b"width") {
        info.width = width;
    }
    if let Some(height) = xbm_dimension(head, b"height") {
        info.height = height;
    }
    info.readable = info.width > 0 && info.height > 0;
}

/// The PNG an ICNS file is decoded from, its largest.
fn read_icns(path: &str, info: &mut ImageInfo) {
    let Ok(data) = std::fs::read(path) else { return };
    let png = image_formats::icns_png(&data, 0);
    if png.is_empty() {
        return;
    }
    read_png(&png[..png.len().min(64)], info);
}

/// The types [`read_image_info`] takes, those the kit decodes, by their
/// canonical names.
pub fn image_mime_types() -> &'static [&'static str] {
    &[
        "image/png",
        "image/apng",
        "image/jpeg",
        "image/gif",
        "image/webp",
        "image/bmp",
        "image/svg+xml",
        "image/svg+xml-compressed",
        "image/tiff",
        "image/heif",
        "image/avif",
        "image/jxl",
        "image/vnd.microsoft.icon",
        "image/x-tga",
        "image/x-portable-pixmap",
        "image/x-portable-graymap",
        "image/x-portable-bitmap",
        "image/x-xbitmap",
        "image/x-icns",
    ]
}

/// A size a header can give: positive, and no side over 2^20 pixels; any
/// other is no size.
fn sane_size(mut info: ImageInfo) -> ImageInfo {
    const LARGEST: i32 = 1 << 20;
    if info.width <= 0 || info.height <= 0 || info.width > LARGEST || info.height > LARGEST {
        info.width = 0;
        info.height = 0;
    }
    info
}

fn read_header(path: &str, mime_type: &str) -> ImageInfo {
    let mut info = ImageInfo::default();
    match mime_type {
        "image/jpeg" => read_jpeg(path, &mut info),
        "image/gif" => read_gif(path, &mut info),
        "image/tiff" => read_tiff(path, &mut info),
        "image/heif" | "image/avif" => read_heif(path, &mut info),
        "image/x-icns" => read_icns(path, &mut info),
        _ => {
            let head = read_head(path, 64 * 1024);
            match mime_type {
                "image/png" | "image/apng" => read_png(&head, &mut info),
                "image/webp" => read_webp(&head, &mut info),
                "image/bmp" => read_bmp(&head, &mut info),
                "image/svg+xml" => read_svg(&head, &mut info),
                "image/svg+xml-compressed" => read_svg(&gunzip_head(&head, 64 * 1024), &mut info),
                "image/jxl" => read_jxl(&head, &mut info),
                "image/vnd.microsoft.icon" => read_ico(&head, &mut info),
                "image/x-tga" => read_tga(&head, &mut info),
                "image/x-portable-pixmap" | "image/x-portable-graymap" | "image/x-portable-bitmap" => {
                    read_pnm(&head, &mut info)
                }
                "image/x-xbitmap" => read_xbm(&head, &mut info),
                _ => {}
            }
        }
    }
    info
}

/// What the file's header says, read as `mime_type`.
pub fn read_image_info(path: &str, mime_type: &str) -> ImageInfo {
    sane_size(read_header(path, mime_type))
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::image::Image;

    /// A folder of the test's own, removed when it ends.
    struct Folder(PathBuf);

    impl Folder {
        fn new(name: &str) -> Folder {
            let path = std::env::temp_dir().join(format!("danphe-ui-image-info-{name}-{}", std::process::id()));
            std::fs::create_dir_all(&path).unwrap();
            Folder(path)
        }

        fn write(&self, name: &str, contents: &[u8]) -> String {
            let path = self.0.join(name);
            std::fs::write(&path, contents).unwrap();
            path.to_string_lossy().into_owned()
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn data(name: &str) -> String {
        format!("{}/tests/data/images/{name}", env!("CARGO_MANIFEST_DIR"))
    }

    fn png_of(width: i32, height: i32) -> Vec<u8> {
        Image::new(width, height).encode_png()
    }

    fn gzip_of(data: &[u8]) -> Vec<u8> {
        // A stored (uncompressed) deflate block in a gzip wrapper.
        let mut out = vec![0x1f, 0x8b, 8, 0, 0, 0, 0, 0, 0, 3, 1];
        out.extend_from_slice(&(data.len() as u16).to_le_bytes());
        out.extend_from_slice(&(!(data.len() as u16)).to_le_bytes());
        out.extend_from_slice(data);
        let crc = data.iter().fold(!0u32, |crc, &byte| {
            (0..8).fold(crc ^ u32::from(byte), |c, _| if c & 1 != 0 { 0xEDB88320 ^ (c >> 1) } else { c >> 1 })
        });
        out.extend_from_slice(&(!crc).to_le_bytes());
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out
    }

    #[test]
    fn headers_give_size_and_motion() {
        let folder = Folder::new("headers");
        // A 3×2 PNG header; only the IHDR is read.
        let mut png = b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR\0\0\0\x03\0\0\0\x02\x08\x06\0\0\0".to_vec();
        png.extend_from_slice(&[0; 4]);
        png.extend_from_slice(b"\0\0\0\0IEND");
        let info = read_image_info(&folder.write("a.png", &png), "image/png");
        assert!(info.readable);
        assert_eq!((info.width, info.height), (3, 2));
        assert!(!info.animated);
        let svg = b"<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 40 30\"/>";
        let info = read_image_info(&folder.write("a.svg", svg), "image/svg+xml");
        assert!(info.vector);
        assert_eq!((info.width, info.height), (40, 30));
        // Two image descriptors make a GIF move.
        let mut gif = b"GIF89a\x05\0\x04\0\0\0\0".to_vec();
        for _ in 0..2 {
            gif.extend_from_slice(b"\x2c\0\0\0\0\x05\0\x04\0\0\x02\x02\x44\x01\0");
        }
        gif.push(b';');
        let info = read_image_info(&folder.write("a.gif", &gif), "image/gif");
        assert_eq!((info.width, info.height), (5, 4));
        assert!(info.animated);
    }

    #[test]
    fn other_files_are_not_readable() {
        let folder = Folder::new("other");
        assert!(!read_image_info(&folder.write("a.txt", b"plain text"), "image/png").readable);
        assert!(!read_image_info(&folder.write("b.txt", b"plain text"), "text/plain").readable);
    }

    #[test]
    fn every_type_gives_its_size() {
        let folder = Folder::new("types");
        let size = |path: &str, kind: &str| {
            let info = read_image_info(path, kind);
            assert!(info.readable, "{kind}");
            (info.width, info.height)
        };
        if tiff::Tiff::get().is_some() {
            assert_eq!(size(&data("grey-7x5.tif"), "image/tiff"), (7, 5));
        } else {
            eprintln!("skipped TIFF: no libtiff");
        }
        // Turned a quarter by its orientation.
        if jxl::Jxl::get().is_some() {
            assert_eq!(size(&data("grey-7x5-turned.jxl"), "image/jxl"), (5, 7));
        } else {
            eprintln!("skipped JPEG XL: no libjxl");
        }
        // A 16 × 16 entry and a 48 × 32 PNG one, which is the larger.
        let png = png_of(48, 32);
        let mut ico = b"\0\0\x01\0\x02\0".to_vec();
        ico.extend_from_slice(b"\x10\x10\0\0\x01\0\x20\0\0\0\0\0\0\0\0\0");
        ico.extend_from_slice(b"\0\0\0\0\x01\0\x20\0\0\0\0\0");
        ico.extend_from_slice(&[38, 0, 0, 0]);
        ico.extend_from_slice(&png);
        assert_eq!(size(&folder.write("a.ico", &ico), "image/vnd.microsoft.icon"), (48, 32));
        let mut tga = b"\0\0\x02".to_vec();
        tga.extend_from_slice(&[0; 9]);
        tga.extend_from_slice(&[9, 0, 4, 0, 0x18, 0]);
        assert_eq!(size(&folder.write("a.tga", &tga), "image/x-tga"), (9, 4));
        assert_eq!(size(&folder.write("a.ppm", b"P6\n# made by hand\n12 8\n255\n"), "image/x-portable-pixmap"), (12, 8));
        let xbm = b"#define a_width 10\n#define a_height 6\nstatic char a_bits[] = {};\n";
        assert_eq!(size(&folder.write("a.xbm", xbm), "image/x-xbitmap"), (10, 6));
        let svg = b"<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"30\" height=\"20\"/>";
        assert_eq!(size(&folder.write("a.svgz", &gzip_of(svg)), "image/svg+xml-compressed"), (30, 20));
        let mut icns = b"icns".to_vec();
        icns.extend_from_slice(&(16 + png.len() as u32).to_be_bytes());
        icns.extend_from_slice(b"ic08");
        icns.extend_from_slice(&(8 + png.len() as u32).to_be_bytes());
        icns.extend_from_slice(&png);
        assert_eq!(size(&folder.write("a.icns", &icns), "image/x-icns"), (48, 32));
        assert!(image_mime_types().contains(&"image/heif"));
    }

    #[test]
    fn a_file_decodes_to_an_image_that_encodes_as_png() {
        let folder = Folder::new("png");
        let image = Image::from_file(&folder.write("b.png", &png_of(6, 4)));
        assert!(!image.is_null());
        assert_eq!((image.width(), image.height()), (6, 4));
        let info = read_image_info(&folder.write("c.png", &image.encode_png()), "image/png");
        assert_eq!((info.width, info.height), (6, 4));
        assert!(Image::from_file(&folder.write("d.png", b"not an image")).is_null());
    }

    #[test]
    fn impossible_headers_give_no_size() {
        let folder = Folder::new("impossible");
        // An entry whose picture starts near 4 GiB, past any file.
        let mut ico = b"\0\0\x01\0\x01\0".to_vec();
        ico.extend_from_slice(b"\x20\x20\0\0\x01\0\x20\0\0\0\0\0\xf0\xff\xff\xff");
        let icon = read_image_info(&folder.write("far.ico", &ico), "image/vnd.microsoft.icon");
        assert!(icon.readable);
        assert_eq!(icon.width, 32);
        // A BMP of negative width, and a PNG of 2^31 - 1 pixels a side.
        let mut bmp = b"BM".to_vec();
        bmp.extend_from_slice(&[0; 16]);
        bmp.extend_from_slice(b"\xf6\xff\xff\xff\x10\0\0\0");
        assert_eq!(read_image_info(&folder.write("negative.bmp", &bmp), "image/bmp").width, 0);
        let mut png = b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR\x7f\xff\xff\xff\x7f\xff\xff\xff\x08\x06\0\0\0".to_vec();
        png.extend_from_slice(&[0; 4]);
        let huge = read_image_info(&folder.write("huge.png", &png), "image/png");
        assert!(huge.readable);
        assert_eq!((huge.width, huge.height), (0, 0));
    }

    #[test]
    fn numbers_and_attributes_read_as_the_c_library_does() {
        assert_eq!(strtod(b"12.5px"), (12.5, &b"px"[..]));
        assert_eq!(strtod(b" -3e2,"), (-300.0, &b","[..]));
        assert_eq!(strtod(b"0x10"), (16.0, &b""[..]));
        assert_eq!(strtod(b"abc"), (0.0, &b"abc"[..]));
        assert_eq!(scan_view_box(b"0, 0 40,30"), Some([0.0, 0.0, 40.0, 30.0]));
        assert_eq!(scan_view_box(b"0 0 40"), None);
        let tag = b"<svg stroke-width='3' width = \"10mm\" height='2in'";
        assert_eq!(svg_attribute(tag, "width"), b"10mm");
        assert_eq!(svg_attribute(tag, "height"), b"2in");
        assert_eq!(xbm_dimension(b"#define x_height 4\n#define xwidth 7\n", b"width"), Some(7));
        assert_eq!(xbm_dimension(b"#define widthx 4\n", b"width"), None);
    }
}
