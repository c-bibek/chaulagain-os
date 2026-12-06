// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Icon themes as the freedesktop icon theme specification lays them out:
//! an index.theme naming the directories and the sizes they hold, parents
//! to inherit from, and the icon-theme.cache that lists which directories
//! have a name.

use std::collections::HashMap;
use std::ffi::CStr;
use std::fs;
use std::path::Path;

pub(super) const CACHE_NAME: &str = "icon-theme.cache";

/// How a directory's size matches a requested one.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(super) enum SizeType {
    Fixed,
    Scalable,
    Threshold,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Directory {
    pub path: String,
    pub size: i32,
    pub minimum: i32,
    pub maximum: i32,
    pub threshold: i32,
    pub scale: i32,
    pub size_type: SizeType,
    /// Not of the Applications or MimeTypes context, which a name shortened
    /// at its dashes leaves out.
    pub generic: bool,
    pub applications: bool,
}

impl Directory {
    /// Whether the directory holds icons drawn for exactly this size and
    /// scale.
    pub fn matches_size(&self, size: i32, scale: i32) -> bool {
        if self.scale != scale {
            return false;
        }
        match self.size_type {
            SizeType::Fixed => self.size == size,
            SizeType::Scalable => size >= self.minimum && size <= self.maximum,
            SizeType::Threshold => size >= self.size - self.threshold && size <= self.size + self.threshold,
        }
    }

    /// How far the directory's icons are from the size in device pixels.
    /// A Threshold directory measures from its minimum and maximum rather
    /// than its threshold, as the established loaders do.
    pub fn size_distance(&self, size: i32, scale: i32) -> i32 {
        let scaled = size * scale;
        match self.size_type {
            SizeType::Fixed => (self.size * self.scale - scaled).abs(),
            SizeType::Scalable => {
                if scaled < self.minimum * self.scale {
                    self.minimum * self.scale - scaled
                } else if scaled > self.maximum * self.scale {
                    scaled - self.maximum * self.scale
                } else {
                    0
                }
            }
            SizeType::Threshold => {
                if scaled < (self.size - self.threshold) * self.scale {
                    self.minimum * self.scale - scaled
                } else if scaled > (self.size + self.threshold) * self.scale {
                    scaled - self.maximum * self.scale
                } else {
                    0
                }
            }
        }
    }
}

/// A directory the cache lists for a name, and the files it has there.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct CachedImage {
    pub directory: String,
    pub png: bool,
    pub svg: bool,
}

/// A theme base's icon-theme.cache. A cache older than its base or than any
/// directory it lists is stale and not used; one that turns out malformed
/// stops being used from then on.
pub(super) struct IconCache {
    data: Vec<u8>,
    valid: bool,
}

impl IconCache {
    pub fn open(base: &str) -> IconCache {
        let mut cache = IconCache { data: Vec::new(), valid: false };
        let file = format!("{base}/{CACHE_NAME}");
        let modified = |path: &str| fs::metadata(path).and_then(|metadata| metadata.modified()).ok();
        let Some(cache_time) = modified(&file) else { return cache };
        if modified(base).is_none_or(|base_time| cache_time < base_time) {
            return cache;
        }
        cache.data = fs::read(&file).unwrap_or_default();
        if cache.data.is_empty() || cache.read16(0) != 1 {
            return cache;
        }
        cache.valid = true;
        let list = cache.read32(8);
        let count = cache.read32(list as usize);
        for i in 0..count {
            if !cache.valid {
                break;
            }
            let offset = cache.read32(list as usize + 4 + 4 * i as usize);
            if !cache.valid || offset as usize >= cache.data.len() {
                cache.valid = false;
                break;
            }
            let directory = format!("{base}/{}", String::from_utf8_lossy(cache.c_str(offset)));
            if modified(&directory).is_none_or(|directory_time| cache_time < directory_time) {
                cache.valid = false;
            }
        }
        cache
    }

    pub fn is_valid(&self) -> bool {
        self.valid
    }

    fn read16(&mut self, offset: usize) -> u16 {
        if self.data.len() < 2 || offset > self.data.len() - 2 || offset & 1 != 0 {
            self.valid = false;
            return 0;
        }
        u16::from_be_bytes([self.data[offset], self.data[offset + 1]])
    }

    fn read32(&mut self, offset: usize) -> u32 {
        if self.data.len() < 4 || offset > self.data.len() - 4 || offset & 3 != 0 {
            self.valid = false;
            return 0;
        }
        let bytes = &self.data[offset..offset + 4];
        u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
    }

    /// The NUL-terminated string at `offset`; to the end without a NUL.
    fn c_str(&self, offset: u32) -> &[u8] {
        let rest = self.data.get(offset as usize..).unwrap_or_default();
        CStr::from_bytes_until_nul(rest).map_or(rest, CStr::to_bytes)
    }

    /// The directories holding `name`, in the cache's order.
    pub fn lookup(&mut self, name: &str) -> Vec<CachedImage> {
        let mut images = Vec::new();
        if !self.valid || name.is_empty() {
            return images;
        }
        let bytes = name.as_bytes();
        // The cache's hash runs over signed chars.
        let mut hash = bytes[0] as i8 as u32;
        for &byte in &bytes[1..] {
            hash = (hash << 5).wrapping_sub(hash).wrapping_add(byte as i8 as u32);
        }
        let table = self.read32(4);
        let buckets = self.read32(table as usize);
        if !self.valid || buckets == 0 {
            self.valid = false;
            return images;
        }
        // A chain ends with 0xffffffff, which is past the end.
        let mut bucket = self.read32(table.wrapping_add(4).wrapping_add((hash % buckets).wrapping_mul(4)) as usize);
        while bucket > 0 && bucket as usize + 12 <= self.data.len() {
            let name_offset = self.read32(bucket as usize + 4);
            if (name_offset as usize) < self.data.len() && self.c_str(name_offset) == bytes {
                let list = self.read32(8);
                let count = self.read32(list as usize);
                let image_list = self.read32(bucket as usize + 8);
                let length = self.read32(image_list as usize);
                if !self.valid || image_list as usize + 4 + 8 * length as usize > self.data.len() {
                    self.valid = false;
                    return Vec::new();
                }
                for j in 0..length {
                    if !self.valid {
                        break;
                    }
                    let entry = image_list.wrapping_add(4).wrapping_add(8u32.wrapping_mul(j));
                    let index = u32::from(self.read16(entry as usize));
                    let flags = self.read16(entry as usize + 2);
                    let offset = self.read32(list.wrapping_add(4).wrapping_add(index.wrapping_mul(4)) as usize);
                    if !self.valid || index >= count || offset as usize >= self.data.len() {
                        self.valid = false;
                        return Vec::new();
                    }
                    images.push(CachedImage {
                        directory: String::from_utf8_lossy(self.c_str(offset)).into_owned(),
                        png: flags & 4 != 0,
                        svg: flags & 2 != 0,
                    });
                }
                return images;
            }
            bucket = self.read32(bucket as usize);
        }
        images
    }
}

/// A theme as found under the icon bases.
pub(super) struct IconTheme {
    /// The theme's directory under each base that has it, first match first.
    pub bases: Vec<String>,
    /// Beside each base.
    pub caches: Vec<IconCache>,
    pub directories: Vec<Directory>,
    pub parents: Vec<String>,
    /// Where the theme may still appear, as the icons of the first sandboxed
    /// application installed do.
    pub missing: Vec<String>,
}

impl IconTheme {
    /// Reads the theme `name` from the icon bases: every base that has it,
    /// and the first index.theme among them.
    pub fn load(name: &str, icon_bases: &[String]) -> IconTheme {
        let mut theme =
            IconTheme { bases: Vec::new(), caches: Vec::new(), directories: Vec::new(), parents: Vec::new(), missing: Vec::new() };
        for base in icon_bases {
            let root = format!("{base}/{name}");
            if Path::new(&root).is_dir() {
                theme.caches.push(IconCache::open(&root));
                theme.bases.push(root);
            } else {
                theme.missing.push(root);
            }
        }
        let Some(index) = theme.bases.iter().find_map(|root| fs::read(format!("{root}/index.theme")).ok()) else {
            return theme;
        };
        let groups = parse_ini(&String::from_utf8_lossy(&index));
        let empty = HashMap::new();
        let group = |name: &str| groups.get(name).unwrap_or(&empty);
        let main = group("Icon Theme");
        let value = |entries: &HashMap<String, String>, key: &str| entries.get(key).cloned().unwrap_or_default();
        theme.parents = split_list(&value(main, "Inherits"));
        let mut paths = split_list(&value(main, "Directories"));
        paths.extend(split_list(&value(main, "ScaledDirectories")));
        for path in paths {
            let entry = group(&path);
            let size = atoi(&value(entry, "Size"));
            let context = value(entry, "Context");
            let number_or = |key: &str, fallback: i32| entry.get(key).map_or(fallback, |text| atoi(text));
            theme.directories.push(Directory {
                size,
                minimum: number_or("MinSize", size),
                maximum: number_or("MaxSize", size),
                threshold: number_or("Threshold", 2),
                scale: atoi(&value(entry, "Scale")).max(1),
                size_type: match value(entry, "Type").as_str() {
                    "Fixed" => SizeType::Fixed,
                    "Scalable" => SizeType::Scalable,
                    _ => SizeType::Threshold,
                },
                generic: context != "Applications" && context != "MimeTypes",
                applications: context == "Applications",
                path,
            });
        }
        theme
    }
}

fn trim(text: &str) -> &str {
    text.trim_matches([' ', '\t', '\r', '\n'])
}

/// A comma-separated list, its items trimmed, empty ones left out.
fn split_list(text: &str) -> Vec<String> {
    text.split(',').map(trim).filter(|item| !item.is_empty()).map(str::to_owned).collect()
}

/// The groups of a desktop-entry style file and their keys; a later key
/// replaces an earlier one.
fn parse_ini(text: &str) -> HashMap<String, HashMap<String, String>> {
    let mut groups: HashMap<String, HashMap<String, String>> = HashMap::new();
    let mut group = String::new();
    for line in text.split('\n') {
        let line = trim(line);
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.len() >= 2 && line.starts_with('[') && line.ends_with(']') {
            group = line[1..line.len() - 1].to_owned();
            continue;
        }
        if let Some((key, value)) = line.split_once('=') {
            groups.entry(group.clone()).or_default().insert(trim(key).to_owned(), trim(value).to_owned());
        }
    }
    groups
}

/// The leading integer of `text`, after white space; 0 without one.
pub(super) fn atoi(text: &str) -> i32 {
    let text = text.trim_start_matches(|c: char| c.is_ascii_whitespace() || c == '\x0b');
    let (negative, digits) = match text.as_bytes().first() {
        Some(b'-') => (true, &text[1..]),
        Some(b'+') => (false, &text[1..]),
        _ => (false, text),
    };
    let value = digits
        .bytes()
        .take_while(u8::is_ascii_digit)
        .fold(0i64, |value, digit| (value * 10 + i64::from(digit - b'0')).min(i64::from(u32::MAX)));
    (if negative { -value } else { value }) as i32
}
