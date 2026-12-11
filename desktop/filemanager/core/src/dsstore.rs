// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! How a folder's window was arranged on the platform its .DS_Store file
//! comes from, as disk images that install an application carry it: the
//! window's size, the icons' size and places, and what is behind them.
//! Lengths are points.
//!
//! The file is a buddy allocator's blocks: a root block naming the others
//! and a table of contents, where "DSDB" is a B-tree of records sorted by
//! file name, each a file name, a four-character code and a typed value.

use std::collections::{BTreeMap, BTreeSet};

use danphe_ui::geometry::{Color, PointF, SizeF};

const MAXIMUM_BLOCKS: u32 = 1 << 20;
const MAXIMUM_DEPTH: i32 = 16;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Background {
    #[default]
    Default,
    Color,
    Picture,
}

#[derive(Clone, Debug, PartialEq)]
pub struct FolderLayout {
    /// The window's size, its title bar included; empty when not stored.
    pub window_size: SizeF,
    /// 0 when not stored.
    pub icon_size: f64,
    /// The names' text size; 0 when not stored.
    pub text_size: f64,
    /// Names under the icons, else beside them.
    pub label_on_bottom: bool,
    pub background: Background,
    pub color: Color,
    /// The picture's absolute path, when it was found.
    pub picture: String,
    /// Each item's icon centre from the content's top left, by file name.
    pub positions: BTreeMap<String, PointF>,
}

impl Default for FolderLayout {
    fn default() -> Self {
        FolderLayout {
            window_size: SizeF::default(),
            icon_size: 0.0,
            text_size: 0.0,
            label_on_bottom: true,
            background: Background::Default,
            color: Color { r: 0, g: 0, b: 0, a: 255 },
            picture: String::new(),
            positions: BTreeMap::new(),
        }
    }
}

// What the C++ string_view's substr gives: the part from pos, at most n long.
fn sub(data: &[u8], pos: usize, n: usize) -> &[u8] {
    let pos = pos.min(data.len());
    &data[pos..pos.saturating_add(n).min(data.len())]
}

fn be32(data: &[u8], offset: usize) -> u32 {
    if offset.wrapping_add(4) > data.len() || offset.checked_add(4).is_none() {
        return 0;
    }
    u32::from(data[offset]) << 24 | u32::from(data[offset + 1]) << 16 | u32::from(data[offset + 2]) << 8 | u32::from(data[offset + 3])
}

fn be16(data: &[u8], offset: usize) -> u16 {
    if offset.checked_add(2).is_none_or(|end| end > data.len()) {
        return 0;
    }
    u16::from(data[offset]) << 8 | u16::from(data[offset + 1])
}

fn be_n(data: &[u8], offset: usize, size: usize) -> u64 {
    let mut value: u64 = 0;
    let mut i = 0usize;
    while i < size && offset.wrapping_add(i) < data.len() && offset.checked_add(i).is_some() {
        value = value << 8 | u64::from(data[offset + i]);
        i += 1;
    }
    value
}

fn append_utf8(out: &mut Vec<u8>, c: u32) {
    if c < 0x80 {
        out.push(c as u8);
    } else if c < 0x800 {
        out.push((0xc0 | c >> 6) as u8);
        out.push((0x80 | (c & 0x3f)) as u8);
    } else if c < 0x10000 {
        out.push((0xe0 | c >> 12) as u8);
        out.push((0x80 | (c >> 6 & 0x3f)) as u8);
        out.push((0x80 | (c & 0x3f)) as u8);
    } else {
        out.push((0xf0 | c >> 18) as u8);
        out.push((0x80 | (c >> 12 & 0x3f)) as u8);
        out.push((0x80 | (c >> 6 & 0x3f)) as u8);
        out.push((0x80 | (c & 0x3f)) as u8);
    }
}

// UTF-16 big endian to UTF-8 bytes; a lone surrogate is written as it is.
fn utf16_big_endian(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut i = 0usize;
    while i + 1 < data.len() {
        let mut c = u32::from(be16(data, i));
        if (0xd800..0xdc00).contains(&c) && i + 3 < data.len() {
            let low = u32::from(be16(data, i + 2));
            if (0xdc00..0xe000).contains(&low) {
                c = 0x10000 + ((c - 0xd800) << 10) + (low - 0xdc00);
                i += 2;
            }
        }
        append_utf8(&mut out, c);
        i += 2;
    }
    out
}

// Names are kept as bytes, and shown through this.
fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PlistType {
    None,
    Boolean,
    Number,
    Data,
    String,
    Dictionary,
}

// What the layout needs of a binary property list: one dictionary of
// numbers, strings and data.
#[derive(Clone, Debug)]
struct PlistValue {
    kind: PlistType,
    number: f64,
    bytes: Vec<u8>,
    members: Vec<(Vec<u8>, PlistValue)>,
}

impl PlistValue {
    fn none() -> PlistValue {
        PlistValue { kind: PlistType::None, number: 0.0, bytes: Vec::new(), members: Vec::new() }
    }

    fn find(&self, key: &str) -> Option<&PlistValue> {
        self.members.iter().find(|(name, _)| name == key.as_bytes()).map(|(_, value)| value)
    }

    fn number_of(&self, key: &str, fallback: f64) -> f64 {
        match self.find(key) {
            Some(value) if value.kind == PlistType::Number || value.kind == PlistType::Boolean => value.number,
            _ => fallback,
        }
    }
}

struct BinaryPlist<'a> {
    data: &'a [u8],
    valid: bool,
    offset_size: usize,
    ref_size: usize,
    count: u64,
    top: u64,
    offsets: u64,
}

impl<'a> BinaryPlist<'a> {
    fn new(data: &'a [u8]) -> BinaryPlist<'a> {
        let mut plist =
            BinaryPlist { data, valid: false, offset_size: 0, ref_size: 0, count: 0, top: 0, offsets: 0 };
        if data.len() < 40 || sub(data, 0, 8) != b"bplist00" {
            return plist;
        }
        let trailer = data.len() - 32;
        plist.offset_size = usize::from(data[trailer + 6]);
        plist.ref_size = usize::from(data[trailer + 7]);
        plist.count = be_n(data, trailer + 8, 8);
        plist.top = be_n(data, trailer + 16, 8);
        plist.offsets = be_n(data, trailer + 24, 8);
        plist.valid = (1..=8).contains(&plist.offset_size)
            && (1..=8).contains(&plist.ref_size)
            && plist.top < plist.count
            && plist.offsets < trailer as u64
            && plist.count <= (trailer as u64 - plist.offsets) / plist.offset_size as u64;
        plist
    }

    fn root(&self) -> Option<PlistValue> {
        if !self.valid {
            return None;
        }
        Some(self.object(self.top, 0))
    }

    // The length after a marker, and where the value starts.
    fn length(&self, offset: usize) -> Option<(usize, usize)> {
        let marker = self.data[offset];
        let mut start = offset + 1;
        let mut count = usize::from(marker & 0x0f);
        if count != 0x0f {
            return Some((count, start));
        }
        if start >= self.data.len() {
            return None;
        }
        let int_marker = self.data[start];
        if int_marker & 0xf0 != 0x10 {
            return None;
        }
        let size = 1usize << (int_marker & 0x0f);
        if size > 8 {
            return None;
        }
        count = be_n(self.data, start + 1, size) as usize;
        start += 1 + size;
        if start <= self.data.len() { Some((count, start)) } else { None }
    }

    fn object(&self, index: u64, depth: i32) -> PlistValue {
        let mut value = PlistValue::none();
        if index >= self.count || depth > 8 {
            return value;
        }
        let at = (self.offsets.wrapping_add(index.wrapping_mul(self.offset_size as u64))) as usize;
        let offset = be_n(self.data, at, self.offset_size) as usize;
        if offset >= self.data.len() - 32 {
            return value;
        }
        let marker = self.data[offset];
        match marker >> 4 {
            0x0 => {
                if marker == 0x08 || marker == 0x09 {
                    value.kind = PlistType::Boolean;
                    value.number = if marker == 0x09 { 1.0 } else { 0.0 };
                }
            }
            0x1 => {
                let size = 1usize << (marker & 0x0f);
                if size <= 8 {
                    value.kind = PlistType::Number;
                    value.number = be_n(self.data, offset + 1, size) as i64 as f64;
                }
            }
            0x2 => {
                let size = 1usize << (marker & 0x0f);
                let bits = be_n(self.data, offset + 1, size);
                value.kind = PlistType::Number;
                if size == 4 {
                    value.number = f64::from(f32::from_bits(bits as u32));
                } else if size == 8 {
                    value.number = f64::from_bits(bits);
                } else {
                    value.kind = PlistType::None;
                }
            }
            0x4 => {
                if let Some((count, start)) = self.length(offset) {
                    if start.wrapping_add(count) <= self.data.len() {
                        value.kind = PlistType::Data;
                        value.bytes = sub(self.data, start, count).to_vec();
                    }
                }
            }
            0x5 => {
                if let Some((count, start)) = self.length(offset) {
                    if start.wrapping_add(count) <= self.data.len() {
                        value.kind = PlistType::String;
                        value.bytes = sub(self.data, start, count).to_vec();
                    }
                }
            }
            0x6 => {
                if let Some((count, start)) = self.length(offset) {
                    if start.wrapping_add(count.wrapping_mul(2)) <= self.data.len() {
                        value.kind = PlistType::String;
                        value.bytes = utf16_big_endian(sub(self.data, start, count.wrapping_mul(2)));
                    }
                }
            }
            0xd => {
                if let Some((count, start)) = self.length(offset) {
                    if start.wrapping_add(count.wrapping_mul(2).wrapping_mul(self.ref_size)) <= self.data.len() {
                        value.kind = PlistType::Dictionary;
                        let mut i = 0usize;
                        while i < count {
                            let key = be_n(self.data, start.wrapping_add(i.wrapping_mul(self.ref_size)), self.ref_size);
                            let member = be_n(self.data, start.wrapping_add(count.wrapping_add(i).wrapping_mul(self.ref_size)), self.ref_size);
                            let name = self.object(key, depth + 1);
                            if name.kind == PlistType::String {
                                value.members.push((name.bytes, self.object(member, depth + 1)));
                            }
                            i += 1;
                        }
                    }
                }
            }
            _ => {}
        }
        value
    }
}

#[derive(Default)]
struct Record<'a> {
    name: Vec<u8>,
    code: Vec<u8>,
    kind: Vec<u8>,
    blob: &'a [u8],
    #[allow(dead_code)]
    number: u32,
}

struct Store<'a> {
    data: &'a [u8],
    addresses: Vec<u32>,
    visited: BTreeSet<u32>,
}

impl<'a> Store<'a> {
    fn new(data: &'a [u8]) -> Store<'a> {
        Store { data, addresses: Vec::new(), visited: BTreeSet::new() }
    }

    fn read(&mut self, records: &mut Vec<Record<'a>>) -> bool {
        let data = self.data;
        if be32(data, 0) != 1 || sub(data, 4, 4) != b"Bud1" {
            return false;
        }
        let root = be32(data, 8) as usize + 4;
        let count = be32(data, root);
        if count == 0 || count > MAXIMUM_BLOCKS {
            return false;
        }
        for i in 0..count {
            self.addresses.push(be32(data, root + 8 + i as usize * 4));
        }
        let mut offset = root + 8 + ((count as usize + 255) / 256 * 256) * 4;
        let entries = be32(data, offset);
        offset += 4;
        let mut master: Option<u32> = None;
        let mut i = 0;
        while i < entries && offset < data.len() {
            let length = usize::from(data[offset]);
            let name = sub(data, offset + 1, length);
            let value = be32(data, offset + 1 + length);
            offset += 1 + length + 4;
            if name == b"DSDB" {
                master = Some(value);
            }
            i += 1;
        }
        let Some(master) = master else { return false };
        let Some(header) = self.block(master) else { return false };
        if header.len() < 20 {
            return false;
        }
        self.node(be32(header, 0), 0, records)
    }

    fn block(&self, index: u32) -> Option<&'a [u8]> {
        if index as usize >= self.addresses.len() {
            return None;
        }
        let address = self.addresses[index as usize];
        let offset = (address & !0x1f) as usize + 4;
        let size = 1usize << (address & 0x1f);
        if offset >= self.data.len() {
            return None;
        }
        Some(sub(self.data, offset, size.min(self.data.len() - offset)))
    }

    fn node(&mut self, index: u32, depth: i32, records: &mut Vec<Record<'a>>) -> bool {
        if depth > MAXIMUM_DEPTH || !self.visited.insert(index) {
            return false;
        }
        let Some(data) = self.block(index) else { return false };
        let next = be32(data, 0);
        let count = be32(data, 4);
        let mut offset = 8usize;
        for _ in 0..count {
            if next != 0 {
                if !self.node(be32(data, offset), depth + 1, records) {
                    return false;
                }
                offset += 4;
            }
            let mut record = Record::default();
            if !Store::record(data, &mut offset, &mut record) {
                return false;
            }
            records.push(record);
        }
        next == 0 || self.node(next, depth + 1, records)
    }

    fn record(data: &'a [u8], offset: &mut usize, record: &mut Record<'a>) -> bool {
        let length = be32(data, *offset) as usize;
        let mut at = *offset + 4;
        if at + length * 2 + 8 > data.len() {
            return false;
        }
        record.name = utf16_big_endian(sub(data, at, length * 2));
        at += length * 2;
        record.code = sub(data, at, 4).to_vec();
        record.kind = sub(data, at + 4, 4).to_vec();
        at += 8;
        let size: usize;
        match record.kind.as_slice() {
            b"long" | b"shor" | b"type" => {
                size = 4;
                record.number = be32(data, at);
            }
            b"bool" => {
                size = 1;
                record.number = if at < data.len() { u32::from(data[at]) } else { 0 };
            }
            b"comp" | b"dutc" => size = 8,
            b"blob" => {
                let bytes = be32(data, at) as usize;
                if at + 4 + bytes > data.len() {
                    return false;
                }
                record.blob = sub(data, at + 4, bytes);
                size = 4 + bytes;
            }
            b"ustr" => size = 4 + be32(data, at) as usize * 2,
            _ => return false,
        }
        if at + size > data.len() {
            return false;
        }
        *offset = at + size;
        true
    }
}

// What an alias record of version 2 names: the target's path from its
// volume's root (tag 18), else its file name.
#[derive(Default)]
struct AliasTarget {
    path: Vec<u8>,
    name: Vec<u8>,
}

fn alias_target(alias: &[u8]) -> AliasTarget {
    let mut target = AliasTarget::default();
    if alias.len() < 150 || be16(alias, 6) != 2 {
        return target;
    }
    let name_length = usize::from(alias[50]).min(63);
    target.name = sub(alias, 51, name_length).to_vec();
    let mut offset = 150usize;
    while offset + 4 <= alias.len() {
        let tag = be16(alias, offset) as i16;
        let length = usize::from(be16(alias, offset + 2));
        if tag == -1 || offset + 4 + length > alias.len() {
            break;
        }
        let value = sub(alias, offset + 4, length);
        if tag == 18 {
            target.path = value.to_vec();
        } else if tag == 14 && length >= 2 {
            target.name = utf16_big_endian(sub(value, 2, usize::from(be16(value, 0)) * 2));
        }
        offset += 4 + length + (length & 1);
    }
    target
}

fn is_image_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    [".png", ".tif", ".tiff", ".jpg", ".jpeg", ".gif", ".bmp", ".heic"].iter().any(|suffix| lower.ends_with(suffix))
}

fn is_file(path: &str) -> bool {
    std::fs::metadata(path).is_ok_and(|metadata| metadata.is_file())
}

// The alias's target in the folder, which is its volume's root on a disk
// image; else the folder's only picture in .background, where images keep it.
fn find_picture(folder: &str, alias: &[u8]) -> String {
    let target = alias_target(alias);
    let path_text = text(&target.path);
    if !path_text.is_empty() && !path_text.contains("..") {
        let path = format!("{folder}{}{path_text}", if path_text.starts_with('/') { "" } else { "/" });
        if is_file(&path) {
            return path;
        }
    }
    let name_text = text(&target.name);
    if !name_text.is_empty() && !name_text.contains('/') {
        for path in [format!("{folder}/.background/{name_text}"), format!("{folder}/{name_text}")] {
            if is_file(&path) {
                return path;
            }
        }
    }
    let mut pictures = Vec::new();
    if let Ok(entries) = std::fs::read_dir(format!("{folder}/.background")) {
        for entry in entries {
            let Ok(entry) = entry else { break };
            let name = entry.file_name().to_string_lossy().into_owned();
            let path = entry.path();
            if is_image_name(&name) && std::fs::metadata(&path).is_ok_and(|metadata| metadata.is_file()) {
                pictures.push(path.to_string_lossy().into_owned());
            }
        }
    }
    pictures.sort();
    pictures.into_iter().next().unwrap_or_default()
}

// "{{x, y}, {width, height}}".
fn bounds_size(bounds: &[u8]) -> SizeF {
    let end = bounds.iter().position(|&byte| byte == 0).unwrap_or(bounds.len());
    let mut buffer = bounds[..end].to_vec();
    buffer.push(0);
    let mut numbers: Vec<f64> = Vec::new();
    let mut at = 0usize;
    while at < end {
        let c = buffer[at];
        if c.is_ascii_digit() || c == b'-' || c == b'.' {
            let mut stop: *mut libc::c_char = std::ptr::null_mut();
            // SAFETY: the buffer is NUL ended and `at` is inside it.
            let number = unsafe { libc::strtod(buffer.as_ptr().add(at).cast(), &mut stop) };
            // SAFETY: strtod's end pointer lies in the same buffer.
            let consumed = unsafe { stop.cast::<u8>().offset_from(buffer.as_ptr().add(at)) } as usize;
            numbers.push(number);
            // A sign or dot alone converts nothing; it is stepped over.
            at += consumed.max(1);
        } else {
            at += 1;
        }
    }
    if numbers.len() != 4 || numbers[2] <= 0.0 || numbers[3] <= 0.0 {
        return SizeF::default();
    }
    SizeF { width: numbers[2], height: numbers[3] }
}

fn color_of(red: f64, green: f64, blue: f64) -> Color {
    let channel = |value: f64| (value * 255.0).round().clamp(0.0, 255.0) as u8;
    Color { r: channel(red), g: channel(green), b: channel(blue), a: 255 }
}

/// The layout the file's records give the folder; nothing when the data is
/// no .DS_Store file or places no icon.
pub fn parse_folder_layout(data: &[u8], folder: &str) -> Option<FolderLayout> {
    let mut records = Vec::new();
    if !Store::new(data).read(&mut records) {
        return None;
    }

    let mut layout = FolderLayout::default();
    let mut picture_alias: Vec<u8> = Vec::new();
    let mut picture = false;
    for record in &records {
        let code = record.code.as_slice();
        let blob = record.blob;
        if code == b"Iloc" && blob.len() >= 8 && record.name != b"." {
            layout.positions.insert(
                text(&record.name),
                PointF { x: f64::from(be32(blob, 0) as i32), y: f64::from(be32(blob, 4) as i32) },
            );
            continue;
        }
        if record.name != b"." {
            continue;
        }
        if code == b"bwsp" {
            if let Some(settings) = BinaryPlist::new(blob).root() {
                if let Some(bounds) = settings.find("WindowBounds") {
                    if bounds.kind == PlistType::String {
                        layout.window_size = bounds_size(&bounds.bytes);
                    }
                }
            }
        } else if code == b"fwi0" && blob.len() >= 8 && layout.window_size.width <= 0.0 {
            let top = f64::from(be16(blob, 0) as i16);
            let left = f64::from(be16(blob, 2) as i16);
            let bottom = f64::from(be16(blob, 4) as i16);
            let right = f64::from(be16(blob, 6) as i16);
            if right > left && bottom > top {
                layout.window_size = SizeF { width: right - left, height: bottom - top };
            }
        } else if code == b"icvp" {
            let Some(options) = BinaryPlist::new(blob).root() else { continue };
            layout.icon_size = options.number_of("iconSize", layout.icon_size);
            layout.text_size = options.number_of("textSize", layout.text_size);
            layout.label_on_bottom = options.number_of("labelOnBottom", 1.0) != 0.0;
            let kind = options.number_of("backgroundType", 0.0) as i32;
            if kind == 1 {
                layout.background = Background::Color;
                layout.color = color_of(
                    options.number_of("backgroundColorRed", 1.0),
                    options.number_of("backgroundColorGreen", 1.0),
                    options.number_of("backgroundColorBlue", 1.0),
                );
            } else if kind == 2 {
                picture = true;
                if let Some(alias) = options.find("backgroundImageAlias") {
                    if alias.kind == PlistType::Data {
                        picture_alias = alias.bytes.clone();
                    }
                }
            }
        } else if code == b"icvo" && blob.len() >= 6 && layout.icon_size <= 0.0 && sub(blob, 0, 4) == b"icv4" {
            layout.icon_size = f64::from(be16(blob, 4));
        } else if code == b"BKGD" && blob.len() >= 10 && layout.background == Background::Default {
            let kind = sub(blob, 0, 4);
            if kind == b"ClrB" {
                layout.background = Background::Color;
                layout.color = color_of(
                    f64::from(be16(blob, 4)) / 65535.0,
                    f64::from(be16(blob, 6)) / 65535.0,
                    f64::from(be16(blob, 8)) / 65535.0,
                );
            } else if kind == b"PctB" {
                picture = true;
            }
        } else if code == b"pict" && picture_alias.is_empty() {
            picture_alias = blob.to_vec();
        }
    }
    if layout.positions.is_empty() {
        return None;
    }
    if picture {
        layout.picture = find_picture(folder, &picture_alias);
        if !layout.picture.is_empty() {
            layout.background = Background::Picture;
        }
    }
    Some(layout)
}

/// The folder's own .DS_Store file read; reads the disk.
pub fn read_folder_layout(folder: &str) -> Option<FolderLayout> {
    let data = std::fs::read(format!("{folder}/.DS_Store")).ok()?;
    parse_folder_layout(&data, folder)
}
