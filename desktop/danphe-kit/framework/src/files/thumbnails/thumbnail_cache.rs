// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The freedesktop.org thumbnail cache in ~/.cache/thumbnails: entries are
//! PNG files named by the MD5 of the file's URI, in the first flavour of
//! 128, 256, 512 and 1024 pixels that holds the requested size, and carry
//! the file's URI, modification time and size.

use std::collections::BTreeMap;
use std::ffi::{CString, c_int, c_ulong};
use std::sync::Mutex;

use danphe_base::application_bundle;
use danphe_base::geometry::{PointF, Size};
use danphe_ui::bitmap::{Bitmap, Format, Scaling, scaled_size};
use danphe_ui::bitmap_painter::BitmapPainter;
use danphe_ui::geometry::Color;
use danphe_ui::text::font_file::{default_font_face, read_font_faces, render_font_glyphs};

use super::super::mime;
use super::super::path_utils::{absolute_file_path, c_path, make_path, os, stat};
use super::super::posix::{is_dir, is_reg};
use super::super::url::Url;
use super::super::user_paths::cache_home;
use super::thumbnailers::Thumbnailers;

#[link(name = "z")]
unsafe extern "C" {
    fn uncompress(dest: *mut u8, dest_len: *mut c_ulong, source: *const u8, source_len: c_ulong) -> c_int;
}

/// A thumbnail from the cache or freshly made.
#[derive(Clone, Debug, Default)]
pub struct Thumbnail {
    /// The cache file, empty when it could not be written.
    pub path: String,
    pub image: Bitmap,
}

#[derive(Clone, Copy)]
struct Flavor {
    size: i32,
    name: &'static str,
}

const FLAVORS: [Flavor; 4] = [
    Flavor { size: 128, name: "normal" },
    Flavor { size: 256, name: "large" },
    Flavor { size: 512, name: "x-large" },
    Flavor { size: 1024, name: "xx-large" },
];

const URI_KEY: &str = "Thumb::URI";
const MTIME_KEY: &str = "Thumb::MTime";
const SIZE_KEY: &str = "Thumb::Size";

const READABLE_TYPES: &[&str] = &[
    "image/png",
    "image/jpeg",
    "image/bmp",
    "image/vnd.microsoft.icon",
    "image/vnd.wap.wbmp",
    "image/webp",
    "image/tiff",
    "image/heif",
    "image/avif",
    "image/jxl",
    "image/svg+xml",
];

const FONT_TYPES: &[&str] = &["font/ttf", "font/otf", "font/collection"];

const FONT_PAGE_ASPECT: f64 = 0.8;
const FONT_LETTER_HEIGHT_SHARE: f64 = 0.36;
const FONT_LETTER_WIDTH_SHARE: f64 = 0.64;
const FONT_PAGE_COLOR: u32 = 0xff_f4f4f6;
const FONT_INK_COLOR: u32 = 0xff_1d1d1f;
const FONT_LETTER_RANGES: &[(u32, u32)] = &[
    (0x4e00, 0x9fff),
    (0x3042, 0x3093),
    (0xac00, 0xd7a3),
    (0x0621, 0x064a),
    (0x05d0, 0x05ea),
    (0x0905, 0x0939),
    (0x0e01, 0x0e2e),
    (0x0410, 0x044f),
    (0x0391, 0x03c9),
    (0x2190, 0x10ffff),
    (0x0021, 0x10ffff),
];

static CACHE_ROOT: Mutex<String> = Mutex::new(String::new());

/// Tests keep the cache in a folder of their own; empty restores
/// ~/.cache/thumbnails.
pub fn set_thumbnail_cache_root(path: &str) {
    *CACHE_ROOT.lock().unwrap_or_else(|e| e.into_inner()) = path.to_owned();
}

fn cache_root() -> String {
    let root = CACHE_ROOT.lock().unwrap_or_else(|e| e.into_inner()).clone();
    if root.is_empty() { format!("{}/thumbnails", cache_home()) } else { root }
}

/// The MD5 digest of `data`, as lowercase hexadecimal.
pub fn md5_hex(data: &[u8]) -> String {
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
        let mut w = [0u32; 16];
        for (i, slot) in w.iter_mut().enumerate() {
            let off = i * 4;
            *slot = u32::from_le_bytes([block[off], block[off + 1], block[off + 2], block[off + 3]]);
        }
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

fn flavor_for(requested_size: Size) -> Flavor {
    let extent = requested_size.width.max(requested_size.height);
    FLAVORS.iter().copied().find(|flavor| extent <= flavor.size).unwrap_or(FLAVORS[FLAVORS.len() - 1])
}

fn ensure_private_directory(path: &str) -> bool {
    if stat(path.as_bytes()).is_some_and(|st| is_dir(&st)) {
        return true;
    }
    let c = c_path(path.as_bytes());
    // SAFETY: `c` is NUL-terminated.
    make_path(path.as_bytes()) && unsafe { libc::chmod(c.as_ptr(), 0o700) == 0 }
}

fn crc32(data: &[u8]) -> u32 {
    !data.iter().fold(!0u32, |crc, &byte| {
        (0..8).fold(crc ^ u32::from(byte), |c, _| if c & 1 != 0 { 0xedb8_8320 ^ (c >> 1) } else { c >> 1 })
    })
}

fn inflate_zlib(compressed: &[u8]) -> Option<Vec<u8>> {
    const LIMIT: usize = 1 << 20;
    let mut cap = (compressed.len() * 4).clamp(256, LIMIT);
    loop {
        let mut out = vec![0u8; cap];
        let mut out_len = cap as c_ulong;
        // SAFETY: `out` and `compressed` are valid byte buffers of the given lengths.
        let rc = unsafe { uncompress(out.as_mut_ptr(), &mut out_len, compressed.as_ptr(), compressed.len() as c_ulong) };
        if rc == 0 {
            out.truncate(out_len as usize);
            return Some(out);
        }
        if rc == -5 && cap < LIMIT {
            cap = (cap * 2).min(LIMIT);
            continue;
        }
        return None;
    }
}

struct PngFile {
    image: Bitmap,
    text: BTreeMap<String, String>,
}

fn read_png(path: &str) -> Option<PngFile> {
    let data = std::fs::read(path).ok()?;
    if !data.starts_with(b"\x89PNG\r\n\x1a\n") {
        return None;
    }

    let mut text = BTreeMap::new();
    let mut offset = 8usize;
    let mut saw_ihdr = false;
    let mut saw_iend = false;

    while offset + 12 <= data.len() {
        let length = u32::from_be_bytes([data[offset], data[offset + 1], data[offset + 2], data[offset + 3]]) as usize;
        let end = (offset + 8).checked_add(length)?;
        if end + 4 > data.len() {
            return None;
        }
        let kind = &data[offset + 4..offset + 8];
        let body = &data[offset + 8..end];
        let crc = u32::from_be_bytes([data[end], data[end + 1], data[end + 2], data[end + 3]]);
        if crc32(&data[offset + 4..end]) != crc {
            return None;
        }
        offset = end + 4;
        if kind == b"IHDR" {
            saw_ihdr = true;
        } else if kind == b"IEND" {
            saw_iend = true;
            break;
        } else if matches!(kind, b"tEXt" | b"zTXt" | b"iTXt") {
            let Some(keyword_end) = body.iter().position(|&c| c == 0) else { continue };
            let keyword = String::from_utf8_lossy(&body[..keyword_end]).into_owned();
            let rest = &body[keyword_end + 1..];
            let value = match kind {
                b"tEXt" => Some(rest.to_vec()),
                b"zTXt" if !rest.is_empty() && rest[0] == 0 => inflate_zlib(&rest[1..]),
                b"iTXt" if rest.len() >= 2 => {
                    let (compressed, after) = (rest[0] != 0, &rest[2..]);
                    let skip = after.iter().position(|&c| c == 0).and_then(|lang| {
                        after[lang + 1..].iter().position(|&c| c == 0).map(|translated| lang + 1 + translated + 1)
                    });
                    skip.and_then(|skip| {
                        if compressed { inflate_zlib(&after[skip..]) } else { Some(after[skip..].to_vec()) }
                    })
                }
                _ => None,
            };
            if let Some(value) = value {
                text.insert(keyword, String::from_utf8_lossy(&value).into_owned());
            }
        }
    }

    if !saw_ihdr || !saw_iend {
        return None;
    }

    let image = Bitmap::decode(&data);
    if image.is_null() {
        return None;
    }
    Some(PngFile { image, text })
}

fn push_chunk(out: &mut Vec<u8>, kind: &[u8; 4], body: &[u8]) {
    out.extend_from_slice(&(body.len() as u32).to_be_bytes());
    let crc_start = out.len();
    out.extend_from_slice(kind);
    out.extend_from_slice(body);
    let crc = crc32(&out[crc_start..]);
    out.extend_from_slice(&crc.to_be_bytes());
}

fn encode_png(source: &Bitmap, text: &BTreeMap<String, String>) -> Vec<u8> {
    let image = if source.format() == Format::Argb32Premultiplied {
        source.clone()
    } else {
        source.converted(Format::Argb32Premultiplied)
    };
    if image.is_null() {
        return Vec::new();
    }
    let Some(raw) = image.encode_png() else { return Vec::new() };
    if raw.len() < 8 {
        return Vec::new();
    }
    let mut out = Vec::with_capacity(raw.len() + 256);
    out.extend_from_slice(&raw[..8]);

    let mut offset = 8usize;
    let mut inserted_text = false;
    while offset + 12 <= raw.len() {
        let length = u32::from_be_bytes([raw[offset], raw[offset + 1], raw[offset + 2], raw[offset + 3]]) as usize;
        let end = (offset + 12 + length).min(raw.len());
        let kind = &raw[offset + 4..offset + 8];
        if kind != b"sBIT" {
            out.extend_from_slice(&raw[offset..end]);
        }
        if kind == b"IHDR" && !inserted_text {
            for (key, value) in text {
                let mut body = Vec::with_capacity(key.len() + 1 + value.len());
                body.extend_from_slice(key.as_bytes());
                body.push(0);
                body.extend_from_slice(value.as_bytes());
                push_chunk(&mut out, b"tEXt", &body);
            }
            inserted_text = true;
        }
        offset = end;
    }
    out
}

fn write_cache_file(path: &str, contents: &[u8]) -> String {
    if contents.is_empty() {
        return String::new();
    }
    let Ok(template) = CString::new(format!("{path}.XXXXXX")) else { return String::new() };
    let mut template = template.into_bytes_with_nul();
    // SAFETY: `template` is NUL-terminated and mutable.
    let fd = unsafe { libc::mkostemp(template.as_mut_ptr().cast(), libc::O_CLOEXEC) };
    if fd < 0 {
        return String::new();
    }
    let temporary = CString::from_vec_with_nul(template).expect("template keeps its NUL");
    // SAFETY: `fd` is our open file descriptor.
    let mut written = unsafe { libc::fchmod(fd, 0o600) == 0 };
    let mut offset = 0usize;
    while written && offset < contents.len() {
        // SAFETY: valid descriptor and slice.
        let count = unsafe { libc::write(fd, contents[offset..].as_ptr().cast(), contents.len() - offset) };
        if count < 0 && std::io::Error::last_os_error().raw_os_error() == Some(libc::EINTR) {
            continue;
        }
        if count > 0 {
            offset += count as usize;
        } else {
            written = false;
        }
    }
    // SAFETY: closing our descriptor.
    if unsafe { libc::close(fd) } != 0 {
        written = false;
    }
    let Ok(target) = CString::new(path) else {
        // SAFETY: NUL-terminated path.
        unsafe { libc::unlink(temporary.as_ptr()) };
        return String::new();
    };
    // SAFETY: NUL-terminated paths.
    if !written || unsafe { libc::rename(temporary.as_ptr(), target.as_ptr()) } != 0 {
        // SAFETY: as above.
        unsafe { libc::unlink(temporary.as_ptr()) };
        return String::new();
    }
    path.to_owned()
}

struct Entry {
    path: String,
    inside_cache: bool,
    cache_size: Size,
    uri: String,
    mtime: i64,
    size: i64,
    root: String,
    directory: String,
    target: String,
    fail_directory: String,
    fail_target: String,
}

fn is_current(file: &PngFile, entry: &Entry) -> bool {
    if file.image.is_null() || file.text.get(URI_KEY).map(String::as_str) != Some(entry.uri.as_str()) {
        return false;
    }
    let Some(cached_mtime) = file.text.get(MTIME_KEY).and_then(|s| s.trim().parse::<f64>().ok()) else {
        return false;
    };
    if cached_mtime as i64 != entry.mtime {
        return false;
    }
    match file.text.get(SIZE_KEY) {
        None => true,
        Some(size) if size.is_empty() => true,
        Some(size) => size.trim().parse::<i64>().ok() == Some(entry.size),
    }
}

fn metadata(entry: &Entry) -> BTreeMap<String, String> {
    BTreeMap::from([
        (URI_KEY.to_owned(), entry.uri.clone()),
        (MTIME_KEY.to_owned(), entry.mtime.to_string()),
        (SIZE_KEY.to_owned(), entry.size.to_string()),
    ])
}

fn is_bundle(absolute_path: &str) -> bool {
    !absolute_path.is_empty() && application_bundle::bundle_path(absolute_path) == absolute_path
}

fn locate(file_path: &str, requested_size: Size) -> Option<Entry> {
    if requested_size.width <= 0 || requested_size.height <= 0 {
        return None;
    }
    let url = Url::new(file_path);
    let path = if url.is_local_file() { url.to_local_file().to_string_lossy().into_owned() } else { file_path.to_owned() };
    let absolute_bytes = absolute_file_path(path.as_bytes());
    let absolute = String::from_utf8_lossy(&absolute_bytes).into_owned();
    let st = stat(path.as_bytes())?;
    if !(is_reg(&st) || (is_dir(&st) && is_bundle(&absolute))) {
        return None;
    }

    let flavor = flavor_for(requested_size);
    let root = cache_root();
    let inside_cache = absolute.starts_with(&format!("{root}/"));
    let uri = Url::from_local_file(os(absolute_bytes)).to_string();
    let name = format!("{}.png", md5_hex(uri.as_bytes()));
    let directory = format!("{root}/{}", flavor.name);
    let target = format!("{directory}/{name}");
    let fail_directory = format!("{root}/fail/danphe");
    let fail_target = format!("{fail_directory}/{name}");
    Some(Entry {
        path,
        inside_cache,
        cache_size: Size::new(flavor.size, flavor.size),
        uri,
        mtime: st.st_mtime,
        size: st.st_size,
        root,
        directory,
        target,
        fail_directory,
        fail_target,
    })
}

fn is_font_type(mime_type: &str) -> bool {
    FONT_TYPES.contains(&mime_type)
}

fn font_thumbnail(path: &str, size: Size) -> Bitmap {
    let faces = read_font_faces(path);
    if faces.is_empty() {
        return Bitmap::default();
    }
    let face = &faces[default_font_face(&faces)];
    let mut text = String::from("Ag");
    if !face.covers_text(&text) {
        text.clear();
        for &(first, last) in FONT_LETTER_RANGES {
            text = face.characters(first, last, 2);
            if !text.is_empty() {
                break;
            }
        }
    }

    let height = size.height;
    let width = size.width.min((f64::from(height) * FONT_PAGE_ASPECT).round() as i32);
    let max_width = f64::from(width) * FONT_LETTER_WIDTH_SHARE;
    let max_height = f64::from(height) * FONT_LETTER_HEIGHT_SHARE;
    let ink = Color::from_argb(FONT_INK_COLOR);

    let trial = max_height;
    let mut letters = render_font_glyphs(path, face.index, &text, trial, ink);
    if letters.is_null() {
        return Bitmap::default();
    }
    let fit = (max_width / f64::from(letters.width())).min(max_height / f64::from(letters.height()));
    letters = render_font_glyphs(path, face.index, &text, (trial * fit).floor(), ink);
    if letters.is_null() {
        return Bitmap::default();
    }

    let mut page = Bitmap::new(width, height, Format::Argb32Premultiplied);
    if page.is_null() {
        return Bitmap::default();
    }
    page.fill(FONT_PAGE_COLOR);
    {
        let mut painter = BitmapPainter::new(&mut page);
        painter.draw_bitmap_at(
            PointF::new(f64::from((width - letters.width()) / 2), f64::from((height - letters.height()) / 2)),
            &letters,
        );
    }
    page
}

/// The freedesktop.org thumbnail cache in ~/.cache/thumbnails.
pub struct ThumbnailCache;

static INSTANCE: ThumbnailCache = ThumbnailCache;

impl ThumbnailCache {
    pub fn instance() -> &'static ThumbnailCache {
        &INSTANCE
    }

    /// Whether the kit decodes `mime_type` or an installed thumbnailer
    /// handles it.
    pub fn can_thumbnail(&self, mime_type: &str) -> bool {
        let canonical = mime::canonical_name(mime_type);
        let name = if canonical.is_empty() { mime_type } else { &canonical };
        READABLE_TYPES.contains(&name) || is_font_type(name) || Thumbnailers::instance().contains(name)
    }

    /// `file_path` is a path or a `file:` URL; sizes are device pixels.
    pub fn request_thumbnail(&self, file_path: &str, requested_size: Size) -> Thumbnail {
        let Some(entry) = locate(file_path, requested_size) else { return Thumbnail::default() };

        if entry.inside_cache {
            return Thumbnail { path: String::new(), image: self.generate_thumbnail(&entry.path, entry.cache_size) };
        }
        if let Some(cached) = read_png(&entry.target).filter(|cached| is_current(cached, &entry)) {
            return Thumbnail { path: entry.target, image: cached.image };
        }
        if read_png(&entry.fail_target).is_some_and(|failed| is_current(&failed, &entry)) {
            return Thumbnail::default();
        }

        let image = self.generate_thumbnail(&entry.path, entry.cache_size);
        if image.is_null() {
            let mut marker = Bitmap::new(1, 1, Format::Argb32Premultiplied);
            marker.fill(0);
            if ensure_private_directory(&entry.root) && ensure_private_directory(&entry.fail_directory) {
                write_cache_file(&entry.fail_target, &encode_png(&marker, &metadata(&entry)));
            }
            return Thumbnail::default();
        }

        if !ensure_private_directory(&entry.root) || !ensure_private_directory(&entry.directory) {
            return Thumbnail { path: String::new(), image };
        }
        Thumbnail { path: write_cache_file(&entry.target, &encode_png(&image, &metadata(&entry))), image }
    }

    /// Whether a cache entry newer than the file exists; it may still turn out
    /// stale.
    pub fn has_cached_thumbnail(&self, file_path: &str, requested_size: Size) -> bool {
        let Some(entry) = locate(file_path, requested_size) else { return false };
        if entry.inside_cache {
            return false;
        }
        stat(entry.target.as_bytes()).is_some_and(|st| is_reg(&st) && st.st_mtime >= entry.mtime)
    }

    /// The current cache entry only, never generating one; cheap enough for
    /// the UI thread.
    pub fn cached_thumbnail(&self, file_path: &str, requested_size: Size) -> Thumbnail {
        let Some(entry) = locate(file_path, requested_size) else { return Thumbnail::default() };
        if entry.inside_cache {
            return Thumbnail::default();
        }
        let Some(cached) = read_png(&entry.target).filter(|cached| is_current(cached, &entry)) else {
            return Thumbnail::default();
        };
        Thumbnail { path: entry.target, image: cached.image }
    }

    pub fn generate_thumbnail(&self, source: &str, requested_size: Size) -> Bitmap {
        if requested_size.width <= 0 || requested_size.height <= 0 {
            return Bitmap::default();
        }
        let abs = String::from_utf8_lossy(&absolute_file_path(source.as_bytes())).into_owned();
        if is_bundle(&abs) {
            return Thumbnailers::instance().generate(source, application_bundle::BUNDLE_TYPE, requested_size);
        }
        let mut image = Bitmap::decode_file_scaled(source, requested_size, Scaling::Fit, true);
        if image.is_null() {
            let kind = mime::type_for_file(source);
            if is_font_type(&kind) {
                return font_thumbnail(source, requested_size);
            }
            return Thumbnailers::instance().generate(source, &kind, requested_size);
        }
        if image.width() > requested_size.width || image.height() > requested_size.height {
            image = image.scaled_to(scaled_size(image.size(), requested_size, Scaling::Fit), true);
        }
        image
    }
}
