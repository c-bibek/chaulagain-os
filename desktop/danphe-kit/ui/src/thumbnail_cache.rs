// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Thumbnails through the freedesktop.org cache in ~/.cache/thumbnails,
//! shared with every other program that keeps one there: a thumbnail big
//! enough for a box is read from the cache, or made and stored there. The
//! flavour is the first of 128, 256, 512 and 1024 that holds the box's
//! longer side, and a file that cannot be read is marked in fail/danphe.

use std::collections::BTreeMap;
use std::ffi::CString;
use std::os::unix::fs::MetadataExt;

use skia_safe::{AlphaType, ColorType, Data, Image, ImageInfo, codec, image::CachingHint, images};

use crate::codecs::zlib;
use crate::image_decoder::{ImageRequest, ImageScaling, decode_image};

/// Sizes and names of the freedesktop.org Thumbnail Managing Standard.
const FLAVORS: [(i32, &str); 4] = [(128, "normal"), (256, "large"), (512, "x-large"), (1024, "xx-large")];

/// Where a file's thumbnail for a size lives.
#[derive(Default)]
struct Entry {
    path: String,
    inside_cache: bool,
    cache_size: i32,
    uri: String,
    mtime: i64,
    size: i64,
    root: String,
    directory: String,
    target: String,
    fail_directory: String,
    fail_target: String,
}

struct PngFile {
    image: Image,
    text: BTreeMap<String, Vec<u8>>,
}

/// The MD5 digest of the data, as lowercase hexadecimal.
pub(crate) fn md5_hex(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0xd76aa478, 0xe8c7b756, 0x242070db, 0xc1bdceee, 0xf57c0faf, 0x4787c62a, 0xa8304613, 0xfd469501, 0x698098d8,
        0x8b44f7af, 0xffff5bb1, 0x895cd7be, 0x6b901122, 0xfd987193, 0xa679438e, 0x49b40821, 0xf61e2562, 0xc040b340,
        0x265e5a51, 0xe9b6c7aa, 0xd62f105d, 0x02441453, 0xd8a1e681, 0xe7d3fbc8, 0x21e1cde6, 0xc33707d6, 0xf4d50d87,
        0x455a14ed, 0xa9e3e905, 0xfcefa3f8, 0x676f02d9, 0x8d2a4c8a, 0xfffa3942, 0x8771f681, 0x6d9d6122, 0xfde5380c,
        0xa4beea44, 0x4bdecfa9, 0xf6bb4b60, 0xbebfbc70, 0x289b7ec6, 0xeaa127fa, 0xd4ef3085, 0x04881d05, 0xd9d4d039,
        0xe6db99e5, 0x1fa27cf8, 0xc4ac5665, 0xf4292244, 0x432aff97, 0xab9423a7, 0xfc93a039, 0x655b59c3, 0x8f0ccc92,
        0xffeff47d, 0x85845dd1, 0x6fa87e4f, 0xfe2ce6e0, 0xa3014314, 0x4e0811a1, 0xf7537e82, 0xbd3af235, 0x2ad7d2bb,
        0xeb86d391,
    ];
    const SHIFTS: [u32; 64] = [
        7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 5, 9, 14, 20, 5, 9, 14, 20, 5, 9, 14, 20, 5, 9, 14,
        20, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21, 6,
        10, 15, 21,
    ];
    let mut message = data.to_vec();
    message.push(0x80);
    while message.len() % 64 != 56 {
        message.push(0);
    }
    message.extend_from_slice(&((data.len() as u64).wrapping_mul(8)).to_le_bytes());
    let mut h: [u32; 4] = [0x67452301, 0xefcdab89, 0x98badcfe, 0x10325476];
    for block in message.chunks_exact(64) {
        let w: Vec<u32> = block.chunks_exact(4).map(|p| u32::from_le_bytes([p[0], p[1], p[2], p[3]])).collect();
        let [mut a, mut b, mut c, mut d] = h;
        for i in 0..64 {
            let (f, g) = match i {
                0..16 => ((b & c) | (!b & d), i),
                16..32 => ((d & b) | (!d & c), (5 * i + 1) % 16),
                32..48 => (b ^ c ^ d, (3 * i + 5) % 16),
                _ => (c ^ (b | !d), (7 * i) % 16),
            };
            let next = d;
            d = c;
            c = b;
            let x = a.wrapping_add(f).wrapping_add(K[i]).wrapping_add(w[g]);
            b = b.wrapping_add(x.rotate_left(SHIFTS[i]));
            a = next;
        }
        h = [h[0].wrapping_add(a), h[1].wrapping_add(b), h[2].wrapping_add(c), h[3].wrapping_add(d)];
    }
    h.iter().flat_map(|word| word.to_le_bytes()).map(|byte| format!("{byte:02x}")).collect()
}

/// The cache file's URI key: file:// and the path percent-encoded but for
/// RFC 3986's path characters and brackets.
pub fn file_uri(absolute_path: &str) -> String {
    let mut uri = String::from("file://");
    for &c in absolute_path.as_bytes() {
        if c.is_ascii_alphanumeric() || b"-._~!$&'()*+,;=:@/[]".contains(&c) {
            uri.push(c as char);
        } else {
            uri.push_str(&format!("%{c:02X}"));
        }
    }
    uri
}

/// Absolute, without "." and ".." and repeated slashes.
fn absolute_path(path: &str) -> String {
    let full = if path.starts_with('/') {
        path.to_owned()
    } else {
        match std::env::current_dir() {
            Ok(directory) => format!("{}/{path}", directory.to_string_lossy()),
            Err(_) => return String::new(),
        }
    };
    let mut parts: Vec<&str> = Vec::new();
    for part in full.split('/') {
        match part {
            ".." => {
                parts.pop();
            }
            "" | "." => {}
            part => parts.push(part),
        }
    }
    if parts.is_empty() { "/".to_owned() } else { parts.iter().map(|part| format!("/{part}")).collect() }
}

fn cache_home() -> String {
    format!("{}/.cache", danphe_base::paths::home())
}

fn locate(file_path: &str, width: i32, height: i32) -> Option<Entry> {
    if width <= 0 || height <= 0 {
        return None;
    }
    let path = absolute_path(file_path);
    let info = std::fs::metadata(&path).ok().filter(|info| !path.is_empty() && info.is_file())?;
    let extent = width.max(height);
    let flavor = FLAVORS.iter().find(|(size, _)| extent <= *size).unwrap_or(&FLAVORS[FLAVORS.len() - 1]);
    let root = format!("{}/thumbnails", cache_home());
    let uri = file_uri(&path);
    let name = format!("{}.png", md5_hex(uri.as_bytes()));
    Some(Entry {
        inside_cache: path.starts_with(&format!("{root}/")),
        cache_size: flavor.0,
        mtime: info.mtime(),
        size: info.size() as i64,
        directory: format!("{root}/{}", flavor.1),
        target: format!("{root}/{}/{name}", flavor.1),
        fail_directory: format!("{root}/fail/danphe"),
        fail_target: format!("{root}/fail/danphe/{name}"),
        root,
        uri,
        path,
    })
}

/// A PNG's text chunks, as libpng hands them out: tEXt, zTXt and iTXt with
/// good checksums, the last of a keyword winning.
fn png_text(data: &[u8]) -> BTreeMap<String, Vec<u8>> {
    let mut text = BTreeMap::new();
    let mut offset = 8;
    while offset + 12 <= data.len() {
        let length = u32::from_be_bytes([data[offset], data[offset + 1], data[offset + 2], data[offset + 3]]) as usize;
        let Some(end) = (offset + 8).checked_add(length).filter(|end| end + 4 <= data.len()) else { break };
        let kind = &data[offset + 4..offset + 8];
        let body = &data[offset + 8..end];
        let crc = u32::from_be_bytes([data[end], data[end + 1], data[end + 2], data[end + 3]]);
        offset = end + 4;
        if crc32(&data[end - length - 4..end]) != crc {
            continue;
        }
        let Some(keyword_end) = body.iter().position(|&c| c == 0) else { continue };
        let keyword = String::from_utf8_lossy(&body[..keyword_end]).into_owned();
        let rest = &body[keyword_end + 1..];
        let value = match kind {
            b"tEXt" => Some(rest.to_vec()),
            b"zTXt" if !rest.is_empty() && rest[0] == 0 => Some(zlib::inflate(&rest[1..], zlib::MAX_WBITS, 1 << 20, zlib::Z_FINISH)),
            b"iTXt" if rest.len() >= 2 => {
                let (compressed, after) = (rest[0] != 0, &rest[2..]);
                // The language tag and the translated keyword.
                let skip = after.iter().position(|&c| c == 0).and_then(|language| {
                    after[language + 1..].iter().position(|&c| c == 0).map(|translated| language + 1 + translated + 1)
                });
                skip.map(|skip| {
                    if compressed {
                        zlib::inflate(&after[skip..], zlib::MAX_WBITS, 1 << 20, zlib::Z_FINISH)
                    } else {
                        after[skip..].to_vec()
                    }
                })
            }
            _ => None,
        };
        if let Some(value) = value {
            text.insert(keyword, value);
        }
    }
    text
}

fn crc32(data: &[u8]) -> u32 {
    !data.iter().fold(!0u32, |crc, &byte| {
        (0..8).fold(crc ^ u32::from(byte), |c, _| if c & 1 != 0 { 0xEDB88320 ^ (c >> 1) } else { c >> 1 })
    })
}

/// A PNG with its text chunks.
fn read_png(path: &str) -> Option<PngFile> {
    let data = std::fs::read(path).ok()?;
    if !data.starts_with(b"\x89PNG\r\n\x1a\n") {
        return None;
    }
    let mut codec = codec::Codec::from_data(Data::new_copy(&data))?;
    let size = codec.dimensions();
    let (width, height) = (size.width, size.height);
    if width <= 0 || height <= 0 || width as u64 * height as u64 * 4 > 256 * 1024 * 1024 {
        return None;
    }
    // Straight RGBA as the file has it, then premultiplied as a bitmap's
    // writePixels makes it.
    let straight = ImageInfo::new((width, height), ColorType::RGBA8888, AlphaType::Unpremul, None);
    let mut pixels = vec![0u8; width as usize * height as usize * 4];
    if codec.get_pixels_with_options(&straight, &mut pixels, width as usize * 4, None) != codec::Result::Success {
        return None;
    }
    let source = images::raster_from_data(&straight, Data::new_copy(&pixels), width as usize * 4)?;
    let target = ImageInfo::new_n32_premul((width, height), None);
    let mut premultiplied = vec![0u8; width as usize * height as usize * 4];
    if !source.read_pixels(&target, &mut premultiplied, width as usize * 4, (0, 0), CachingHint::Allow) {
        return None;
    }
    let image = images::raster_from_data(&target, Data::new_copy(&premultiplied), width as usize * 4)?;
    Some(PngFile { image, text: png_text(&data) })
}

/// The picture as a PNG file with the text chunks; RGB when it is opaque.
fn encode_png(image: &Image, text: &BTreeMap<String, Vec<u8>>) -> Vec<u8> {
    let (width, height) = (image.width(), image.height());
    let opaque = image.is_opaque();
    let info = ImageInfo::new(
        (width, height),
        ColorType::RGBA8888,
        if opaque { AlphaType::Opaque } else { AlphaType::Unpremul },
        None,
    );
    let mut pixels = vec![0u8; width as usize * height as usize * 4];
    if !image.read_pixels(&info, &mut pixels, width as usize * 4, (0, 0), CachingHint::Allow) {
        return Vec::new();
    }
    let Some(pixmap) = skia_safe::Pixmap::new(&info, &mut pixels, width as usize * 4) else { return Vec::new() };
    let comments = text
        .iter()
        .map(|(key, value)| skia_safe::encode::Comment::new(key, String::from_utf8_lossy(value)))
        .collect();
    let mut options = skia_safe::png_encoder::Options::default();
    options.comments = comments;
    let mut out = Vec::new();
    if !skia_safe::png_encoder::encode(&pixmap, &mut out, &options) {
        return Vec::new();
    }
    without_chunk(&out, b"sBIT")
}

/// The PNG without its chunks of a kind: Skia's encoder adds an sBIT chunk
/// that libpng's, which other programs write the cache with, leaves out.
fn without_chunk(png: &[u8], kind: &[u8; 4]) -> Vec<u8> {
    let mut out = png[..8.min(png.len())].to_vec();
    let mut offset = 8;
    while offset + 12 <= png.len() {
        let length = u32::from_be_bytes([png[offset], png[offset + 1], png[offset + 2], png[offset + 3]]) as usize;
        let end = (offset + 12 + length).min(png.len());
        if &png[offset + 4..offset + 8] != kind {
            out.extend_from_slice(&png[offset..end]);
        }
        offset = end;
    }
    out
}

/// C's strtod on the whole text but trailing white space.
fn whole_number(text: &[u8]) -> Option<f64> {
    let (value, rest) = crate::image_info::strtod(text);
    if rest.len() == text.len() || !rest.iter().all(|&c| c == b' ' || c == b'\t' || c == b'\n') {
        return None;
    }
    Some(value)
}

fn is_current(file: &PngFile, entry: &Entry) -> bool {
    if file.text.get("Thumb::URI").map(Vec::as_slice) != Some(entry.uri.as_bytes()) {
        return false;
    }
    // Other implementations may write a fractional MTime.
    let Some(mtime) = file.text.get("Thumb::MTime").and_then(|text| whole_number(text)) else { return false };
    if mtime as i64 != entry.mtime {
        return false;
    }
    match file.text.get("Thumb::Size") {
        None => true,
        Some(size) if size.is_empty() => true,
        Some(size) => strtoll(size) == entry.size,
    }
}

/// C's strtoll in base 10: white space, a sign and digits; 0 for none.
fn strtoll(text: &[u8]) -> i64 {
    let start = text.iter().take_while(|&&c| matches!(c, b' ' | b'\t' | b'\n' | 0x0B | 0x0C | b'\r')).count();
    let text = &text[start..];
    let (negative, digits) = match text.first() {
        Some(b'-') => (true, &text[1..]),
        Some(b'+') => (false, &text[1..]),
        _ => (false, text),
    };
    let mut value: i64 = 0;
    for &c in digits.iter().take_while(|c| c.is_ascii_digit()) {
        value = value.saturating_mul(10).saturating_add(i64::from(c - b'0'));
    }
    if negative { -value } else { value }
}

/// Thumbnails leak the content of private files, so the standard wants
/// owner-only directories.
fn ensure_private_directory(path: &str) -> bool {
    if std::fs::metadata(path).is_ok_and(|info| info.is_dir()) {
        return true;
    }
    let Ok(full) = CString::new(path) else { return false };
    for (slash, _) in path.match_indices('/').filter(|(at, _)| *at > 0) {
        if let Ok(prefix) = CString::new(&path[..slash]) {
            // SAFETY: a NUL-terminated path.
            unsafe { libc::mkdir(prefix.as_ptr(), 0o777) };
        }
    }
    // SAFETY: as above.
    unsafe {
        if libc::mkdir(full.as_ptr(), 0o700) != 0 && std::io::Error::last_os_error().raw_os_error() != Some(libc::EEXIST) {
            return false;
        }
        libc::chmod(full.as_ptr(), 0o700) == 0
    }
}

/// Owner-only, and never seen half written by another process.
fn write_cache_file(path: &str, contents: &[u8]) -> bool {
    if contents.is_empty() {
        return false;
    }
    let Ok(template) = CString::new(format!("{path}.XXXXXX")) else { return false };
    let mut template = template.into_bytes_with_nul();
    // SAFETY: mkstemp fills in the NUL-terminated template it is given.
    let fd = unsafe { libc::mkstemp(template.as_mut_ptr().cast()) };
    if fd < 0 {
        return false;
    }
    let temporary = CString::from_vec_with_nul(template).expect("the template keeps its NUL");
    let mut written = 0;
    // SAFETY: the descriptor is ours until closed; the buffer is alive.
    unsafe {
        libc::fchmod(fd, 0o600);
        while written < contents.len() {
            let n = libc::write(fd, contents[written..].as_ptr().cast(), contents.len() - written);
            if n < 0 && std::io::Error::last_os_error().raw_os_error() == Some(libc::EINTR) {
                continue;
            }
            if n <= 0 {
                break;
            }
            written += n as usize;
        }
        libc::close(fd);
    }
    let Ok(target) = CString::new(path) else { return false };
    // SAFETY: NUL-terminated paths.
    if written != contents.len() || unsafe { libc::rename(temporary.as_ptr(), target.as_ptr()) } != 0 {
        // SAFETY: as above.
        unsafe { libc::unlink(temporary.as_ptr()) };
        return false;
    }
    true
}

fn metadata(entry: &Entry) -> BTreeMap<String, Vec<u8>> {
    BTreeMap::from([
        ("Thumb::URI".to_owned(), entry.uri.clone().into_bytes()),
        ("Thumb::MTime".to_owned(), entry.mtime.to_string().into_bytes()),
        ("Thumb::Size".to_owned(), entry.size.to_string().into_bytes()),
    ])
}

fn generate(entry: &Entry) -> Option<Image> {
    let request = ImageRequest {
        path: entry.path.clone(),
        width: entry.cache_size,
        height: entry.cache_size,
        scaling: ImageScaling::Fit,
        enlarge: true,
        auto_transform: true,
        ..ImageRequest::default()
    };
    decode_image(&request).image
}

/// The thumbnail of a file for a box of device pixels, from the cache or
/// made and stored there; none for a file that cannot be read. On any
/// thread; it decodes and writes files.
pub fn request(path: &str, width: i32, height: i32) -> Option<Image> {
    let entry = locate(path, width, height)?;

    // The standard forbids thumbnailing the cache itself, which would feed
    // on its output.
    if entry.inside_cache {
        return generate(&entry);
    }
    if let Some(cached) = read_png(&entry.target).filter(|cached| is_current(cached, &entry)) {
        return Some(cached.image);
    }
    if read_png(&entry.fail_target).is_some_and(|failed| is_current(&failed, &entry)) {
        return None;
    }

    let Some(image) = generate(&entry) else {
        // Remembered, so a broken file is not decoded again on every scroll.
        let marker = images::raster_from_data(&ImageInfo::new_n32_premul((1, 1), None), Data::new_copy(&[0; 4]), 4);
        if let Some(marker) = marker {
            if ensure_private_directory(&entry.root) && ensure_private_directory(&entry.fail_directory) {
                write_cache_file(&entry.fail_target, &encode_png(&marker, &metadata(&entry)));
            }
        }
        return None;
    };
    // An unwritable cache must not hide the thumbnail.
    if ensure_private_directory(&entry.root) && ensure_private_directory(&entry.directory) {
        write_cache_file(&entry.target, &encode_png(&image, &metadata(&entry)));
    }
    Some(image)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_are_the_md5_of_the_uri() {
        assert_eq!(md5_hex(b""), "d41d8cd98f00b204e9800998ecf8427e");
        assert_eq!(md5_hex(b"The quick brown fox jumps over the lazy dog"), "9e107d9d372bb6826bd81d3542a419d6");
        // The C++ toolkit's md5Hex gives the same digest for this URI (its image
        // view test names another file, which its own code never makes).
        let uri = file_uri("/tmp/danphe-toolkit-thumbnail-test/a b[1].png");
        assert_eq!(uri, "file:///tmp/danphe-toolkit-thumbnail-test/a%20b[1].png");
        assert_eq!(md5_hex(uri.as_bytes()), "19c35f0baef10211bb23073896dbf33f");
        assert_eq!(file_uri("/a/ä"), "file:///a/%C3%A4");
    }

    #[test]
    fn paths_are_made_absolute_and_plain() {
        assert_eq!(absolute_path("/a//b/./c/../d"), "/a/b/d");
        assert_eq!(absolute_path("/.."), "/");
        let here = std::env::current_dir().unwrap();
        assert_eq!(absolute_path("x"), format!("{}/x", here.to_string_lossy()));
    }

    fn read_png_bytes_ok(png: &[u8]) -> bool {
        codec::Codec::from_data(Data::new_copy(png)).is_some()
    }

    #[test]
    fn png_text_round_trips_and_numbers_read_as_c_does() {
        let image = images::raster_from_data(&ImageInfo::new_n32_premul((2, 1), None), Data::new_copy(&[0xff; 8]), 8).unwrap();
        let text = BTreeMap::from([("Thumb::MTime".to_owned(), b"12".to_vec()), ("Thumb::URI".to_owned(), b"file:///x".to_vec())]);
        let png = encode_png(&image, &text);
        assert_eq!(png_text(&png), text);
        assert!(!png.windows(4).any(|window| window == b"sBIT"));
        assert!(read_png_bytes_ok(&png));
        assert_eq!(whole_number(b"12.75 \n"), Some(12.75));
        assert_eq!(whole_number(b"12x"), None);
        assert_eq!(strtoll(b" -42abc"), -42);
    }
}
