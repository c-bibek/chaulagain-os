// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The MIME type of a file on disk from its name and contents, read from the
//! mime.cache files update-mime-database writes, in the directories' order,
//! including the globs a local directory deletes; matched without a lock, so
//! listings can detect types on several threads. Where a directory holds
//! only XML packages, the base's detection answers.

use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use super::path_utils::{is_directory, modified_ms, stat};

// How much of a file content matching reads.
const SNIFF_LENGTH: usize = 16384;
const DEFAULT_TYPE: &str = "application/octet-stream";

static USER_DATA: Mutex<String> = Mutex::new(String::new());

/// Tests use a data directory of their own before the system ones; empty
/// restores the default.
pub fn set_user_data_directory(path: &str) {
    *USER_DATA.lock().unwrap_or_else(|e| e.into_inner()) = path.to_owned();
    *DATABASE.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

/// ~/.local/share, where the user's MIME types and thumbnailers are.
pub fn user_data_directory() -> String {
    let directory = USER_DATA.lock().unwrap_or_else(|e| e.into_inner()).clone();
    if directory.is_empty() { danphe_base::paths::data_home() } else { directory }
}

/// The XDG data directories' mime folders that exist, the user's first.
pub fn mime_directories() -> Vec<String> {
    let mut data = vec![user_data_directory()];
    data.extend(danphe_base::paths::data_directories());
    let mut result: Vec<String> = Vec::new();
    for directory in data {
        let mime = format!("{directory}/mime");
        if is_directory(mime.as_bytes()) && !result.contains(&mime) {
            result.push(mime);
        }
    }
    result
}

fn modified(path: &str) -> i64 {
    stat(path.as_bytes()).map_or(0, |st| modified_ms(&st))
}

// What a reload has to notice: the directories, and each cache's replacement.
fn database_version(directories: &[String]) -> String {
    directories.iter().map(|directory| format!("{directory} {}\n", modified(&format!("{directory}/mime.cache")))).collect()
}

// The sorted names of a folder's subfolders or regular files.
fn entries(path: &str, directories: bool) -> Vec<String> {
    let Ok(dir) = std::fs::read_dir(path) else { return Vec::new() };
    let mut result: Vec<String> = dir
        .filter_map(|entry| entry.ok())
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            let full = format!("{path}/{name}");
            let st = stat(full.as_bytes())?;
            let kind = st.st_mode & libc::S_IFMT;
            (if directories { kind == libc::S_IFDIR } else { kind == libc::S_IFREG }).then_some(name)
        })
        .collect();
    result.sort();
    result
}

mod icu {
    include!(concat!(env!("OUT_DIR"), "/icu_case.rs"));
}

/// Unicode's default case folding, for comparing without case.
pub(crate) fn fold_case(text: &[u16]) -> Vec<u16> {
    let mut result = vec![0u16; text.len() + 8];
    let mut status = 0;
    // SAFETY: buffers of the sizes given.
    let mut length = unsafe {
        icu::u_strFoldCase(result.as_mut_ptr(), result.len() as i32, text.as_ptr(), text.len() as i32, 0, &mut status)
    };
    // U_BUFFER_OVERFLOW_ERROR
    if status == 15 {
        result = vec![0u16; length.max(0) as usize];
        status = 0;
        // SAFETY: as above.
        length = unsafe {
            icu::u_strFoldCase(result.as_mut_ptr(), result.len() as i32, text.as_ptr(), text.len() as i32, 0, &mut status)
        };
    }
    if status > 0 {
        return text.to_vec();
    }
    result.truncate(length.max(0) as usize);
    result
}

fn is_digit(c: u16) -> bool {
    // SAFETY: a plain lookup.
    unsafe { icu::u_isdigit(i32::from(c)) != 0 }
}

/// UTF-16 of the text, each malformed part one replacement character.
pub(crate) fn utf16(text: &[u8]) -> Vec<u16> {
    String::from_utf8_lossy(text).encode_utf16().collect()
}

// Full Unicode lower case, locale independent.
fn to_lower(text: &[u16]) -> Vec<u16> {
    if text.iter().all(|&c| c < 0x80 && !(u16::from(b'A')..=u16::from(b'Z')).contains(&c)) {
        return text.to_vec();
    }
    String::from_utf16_lossy(text).to_lowercase().encode_utf16().collect()
}

// Each byte a character, as the cache's patterns are read.
fn latin1(text: &[u8]) -> Vec<u16> {
    text.iter().map(|&c| u16::from(c)).collect()
}

// A wildcard matching the whole name: '*' any run, '?' one character, '[...]'
// a set with ranges, '!' or '^' negating it.
fn wildcard_matches(pattern: &[u16], text: &[u16]) -> bool {
    let (mut p, mut t) = (0usize, 0usize);
    let mut star_pattern: Option<usize> = None;
    let mut star_text = 0usize;

    let match_set = |at: usize, c: u16, end: &mut usize| -> bool {
        let mut i = at + 1;
        let mut negate = false;
        if i < pattern.len() && (pattern[i] == u16::from(b'!') || pattern[i] == u16::from(b'^')) {
            negate = true;
            i += 1;
        }
        let mut matched = false;
        let mut first = true;
        while i < pattern.len() && (first || pattern[i] != u16::from(b']')) {
            first = false;
            if i + 2 < pattern.len() && pattern[i + 1] == u16::from(b'-') && pattern[i + 2] != u16::from(b']') {
                matched = matched || (c >= pattern[i] && c <= pattern[i + 2]);
                i += 3;
            } else {
                matched = matched || c == pattern[i];
                i += 1;
            }
        }
        // An unclosed bracket is a literal.
        if i >= pattern.len() {
            *end = at + 1;
            return c == u16::from(b'[');
        }
        *end = i + 1;
        matched != negate
    };

    while t < text.len() {
        if p < pattern.len() && pattern[p] == u16::from(b'*') {
            star_pattern = Some(p);
            p += 1;
            star_text = t;
            continue;
        }
        if p < pattern.len() {
            let mut next = p + 1;
            let matched = if pattern[p] == u16::from(b'?') {
                true
            } else if pattern[p] == u16::from(b'[') {
                match_set(p, text[t], &mut next)
            } else {
                pattern[p] == text[t]
            };
            if matched {
                p = next;
                t += 1;
                continue;
            }
        }
        let Some(star) = star_pattern else { return false };
        p = star + 1;
        star_text += 1;
        t = star_text;
    }
    while p < pattern.len() && pattern[p] == u16::from(b'*') {
        p += 1;
    }
    p == pattern.len()
}

// Name matches: the highest weight wins, then the longest pattern.
#[derive(Default)]
struct NameMatches {
    matching: Vec<String>,
    all: Vec<String>,
    weight: i32,
    pattern_length: usize,
}

impl NameMatches {
    fn add(&mut self, kind: &str, weight: i32, pattern_length: usize) {
        if self.all.iter().any(|t| t == kind) {
            return;
        }
        if weight < self.weight {
            self.all.push(kind.to_owned());
            return;
        }
        let mut replace = weight > self.weight;
        if !replace {
            if pattern_length < self.pattern_length {
                return;
            }
            replace = pattern_length > self.pattern_length;
        }
        if replace {
            self.matching.clear();
            self.pattern_length = pattern_length;
            self.weight = weight;
        }
        if !self.matching.iter().any(|t| t == kind) {
            self.matching.push(kind.to_owned());
            if replace {
                self.all.insert(0, kind.to_owned());
            } else {
                self.all.push(kind.to_owned());
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum GlobKind {
    Suffix,
    Prefix,
    Literal,
    Vdr,
    Anim,
    Other,
}

// A glob, classified as a suffix, prefix, literal or complex pattern.
struct Glob {
    pattern: Vec<u16>,
    kind_of_type: String,
    weight: i32,
    case_sensitive: bool,
    kind: GlobKind,
}

impl Glob {
    fn new(source: &[u8], mime_type: &[u8], weight: i32, case_sensitive: bool) -> Glob {
        let pattern = if case_sensitive { latin1(source) } else { to_lower(&latin1(source)) };
        let kind = Glob::classify(&pattern);
        Glob { pattern, kind_of_type: String::from_utf8_lossy(mime_type).into_owned(), weight, case_sensitive, kind }
    }

    fn classify(pattern: &[u16]) -> GlobKind {
        if pattern.is_empty() {
            return GlobKind::Other;
        }
        let star = u16::from(b'*');
        let stars = pattern.iter().filter(|&&c| c == star).count();
        if !pattern.contains(&u16::from(b'[')) && !pattern.contains(&u16::from(b'?')) {
            if stars == 1 {
                if pattern[0] == star {
                    return GlobKind::Suffix;
                }
                if pattern[pattern.len() - 1] == star {
                    return GlobKind::Prefix;
                }
            } else if stars == 0 {
                return GlobKind::Literal;
            }
        }
        if pattern == utf16(b"[0-9][0-9][0-9].vdr") {
            return GlobKind::Vdr;
        }
        if pattern == utf16(b"*.anim[1-9j]") {
            return GlobKind::Anim;
        }
        GlobKind::Other
    }

    fn matches(&self, input: &[u16], lower: &[u16]) -> bool {
        let name = if self.case_sensitive { input } else { lower };
        let pattern_length = self.pattern.len();
        let name_length = name.len();
        if pattern_length == 0 {
            return false;
        }
        match self.kind {
            GlobKind::Suffix => {
                if name_length + 1 < pattern_length {
                    return false;
                }
                (1..pattern_length).all(|i| self.pattern[pattern_length - i] == name[name_length - i])
            }
            GlobKind::Prefix => {
                if name_length + 1 < pattern_length {
                    return false;
                }
                (0..pattern_length - 1).all(|i| self.pattern[i] == name[i])
            }
            GlobKind::Literal => self.pattern == name,
            GlobKind::Vdr => {
                name_length == 7
                    && is_digit(name[0])
                    && is_digit(name[1])
                    && is_digit(name[2])
                    && name[3..7] == utf16(b".vdr")[..]
            }
            GlobKind::Anim => {
                if name_length < 6 {
                    return false;
                }
                let last = name[name_length - 1];
                ((is_digit(last) && last != u16::from(b'0')) || last == u16::from(b'j'))
                    && name[name_length - 6..name_length - 1] == utf16(b".anim")[..]
            }
            GlobKind::Other => wildcard_matches(&self.pattern, name),
        }
    }
}

// The type files of one MIME directory and which of them carry
// glob-deleteall, which drops the type's globs from the directories after it.
#[derive(Default)]
struct TypeOverrides {
    types: HashMap<String, bool>,
    deletes: bool,
}

impl TypeOverrides {
    fn read(directory: &str) -> TypeOverrides {
        let mut result = TypeOverrides::default();
        for medium in entries(directory, true) {
            for file in entries(&format!("{directory}/{medium}"), false) {
                let Some(stem) = file.strip_suffix(".xml") else { continue };
                let deletes = reads_glob_delete_all(&format!("{directory}/{medium}/{file}"));
                result.types.insert(format!("{medium}/{stem}"), deletes);
                result.deletes = result.deletes || deletes;
            }
        }
        result
    }

    // Whether the type's XML file deletes its globs; the lowercased file first.
    fn deletes_globs(&self, kind: &str) -> bool {
        if !self.deletes {
            return false;
        }
        let found = self.types.get(&kind.to_ascii_lowercase()).or_else(|| self.types.get(kind));
        found.copied().unwrap_or(false)
    }
}

fn find_from(haystack: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    if from > haystack.len() {
        return None;
    }
    haystack[from..].windows(needle.len()).position(|w| w == needle).map(|p| p + from)
}

// Only the mime-type element, then glob-deleteall among its direct children.
fn reads_glob_delete_all(path: &str) -> bool {
    let Ok(xml) = std::fs::read(path) else { return false };
    if find_from(&xml, b"glob-deleteall", 0).is_none() {
        return false;
    }
    let mut at = 0;
    let mut depth = 0i32;
    let mut in_type = false;
    while let Some(open) = xml[at.min(xml.len())..].iter().position(|&c| c == b'<').map(|p| p + at) {
        at = open;
        if xml[at..].starts_with(b"<!--") {
            match find_from(&xml, b"-->", at) {
                Some(end) => at = end,
                None => return false,
            }
            continue;
        }
        if xml[at..].starts_with(b"<?") || xml[at..].starts_with(b"<!") {
            match xml[at..].iter().position(|&c| c == b'>') {
                Some(end) => at += end,
                None => return false,
            }
            continue;
        }
        let Some(end) = xml[at..].iter().position(|&c| c == b'>').map(|p| p + at) else { return false };
        let tag = &xml[at + 1..end];
        at = end + 1;

        if tag.first() == Some(&b'/') {
            depth -= 1;
            if in_type && depth == 0 {
                return false;
            }
            continue;
        }
        let self_closing = tag.last() == Some(&b'/');
        let name_end = tag.iter().position(|&c| matches!(c, b' ' | b'\t' | b'\r' | b'\n' | b'/')).unwrap_or(tag.len());
        let name = &tag[..name_end];
        if !in_type {
            // The first element must be a mime-type with a type.
            if name != b"mime-type" || find_from(tag, b"type=", 0).is_none() {
                return false;
            }
            in_type = true;
            depth = if self_closing { 0 } else { 1 };
            if self_closing {
                return false;
            }
            continue;
        }
        if depth == 1 && name == b"glob-deleteall" {
            return true;
        }
        if !self_closing {
            depth += 1;
        }
    }
    false
}

// Whether a directory before this one deletes the type's globs.
fn globs_excluded(earlier: &[TypeOverrides], kind: &str) -> bool {
    earlier.iter().any(|overrides| overrides.deletes_globs(kind))
}

// A mime.cache file. Offsets out of the file read as zero.
struct CacheFile {
    data: Vec<u8>,
    literals: Vec<Glob>,
    globs: Vec<Glob>,
}

impl CacheFile {
    fn open(path: &str) -> Option<CacheFile> {
        let data = std::fs::read(path).ok()?;
        if data.len() < 4 {
            return None;
        }
        let mut cache = CacheFile { data, literals: Vec::new(), globs: Vec::new() };
        let major = cache.uint16(0);
        let minor = cache.uint16(2);
        if major != 1 || !(1..=2).contains(&minor) {
            return None;
        }
        cache.literals = cache.glob_list(cache.uint32(12) as usize);
        cache.globs = cache.glob_list(cache.uint32(20) as usize);
        Some(cache)
    }

    fn uint16(&self, offset: usize) -> u16 {
        match self.data.get(offset..offset + 2) {
            Some(b) => u16::from(b[0]) << 8 | u16::from(b[1]),
            None => 0,
        }
    }

    fn uint32(&self, offset: usize) -> u32 {
        match self.data.get(offset..offset + 4) {
            Some(b) => u32::from_be_bytes([b[0], b[1], b[2], b[3]]),
            None => 0,
        }
    }

    // The terminated string at offset.
    fn string(&self, offset: usize) -> &[u8] {
        let rest = self.data.get(offset..).unwrap_or(&[]);
        &rest[..rest.iter().position(|&c| c == 0).unwrap_or(rest.len())]
    }

    fn bytes(&self, offset: usize, length: usize) -> &[u8] {
        self.data.get(offset..offset.saturating_add(length)).unwrap_or(&[])
    }

    fn glob_list(&self, offset: usize) -> Vec<Glob> {
        let count = self.uint32(offset) as usize;
        let mut globs = Vec::with_capacity(count.min(100_000));
        for i in 0..count {
            let entry = offset + 4 + 12 * i;
            if entry + 12 > self.data.len() {
                break;
            }
            let flags_and_weight = self.uint32(entry + 8) as i32;
            globs.push(Glob::new(
                self.string(self.uint32(entry) as usize),
                self.string(self.uint32(entry + 4) as usize),
                flags_and_weight & 0xff,
                flags_and_weight & 0x100 != 0,
            ));
        }
        globs
    }

    // The types whose globs match the name, skipping types whose globs an
    // earlier directory deletes.
    fn add_file_name_matches(&self, name: &[u16], lower: &[u16], earlier: &[TypeOverrides], result: &mut NameMatches) {
        let mut matched = Self::match_globs(&self.literals, name, lower, earlier, result);
        if !matched {
            let tree_offset = self.uint32(16) as usize;
            let roots = self.uint32(tree_offset) as i64;
            let first_root = self.uint32(tree_offset + 4) as usize;
            matched = self.match_suffix_tree(result, earlier, roots, first_root, lower, lower.len() as isize - 1, false)
                || self.match_suffix_tree(result, earlier, roots, first_root, name, name.len() as isize - 1, true);
        }
        if !matched {
            Self::match_globs(&self.globs, name, lower, earlier, result);
        }
    }

    // The first magic rule that matches, if it is more accurate than what an
    // earlier cache found.
    fn find_by_magic(&self, data: &[u8], accuracy: &mut i32, kind: &mut Option<String>) {
        let magic_list = self.uint32(24) as usize;
        let matches = self.uint32(magic_list) as usize;
        let first_match = self.uint32(magic_list + 8) as usize;
        for i in 0..matches {
            let offset = first_match + i * 16;
            if offset + 16 > self.data.len() {
                break;
            }
            if self.match_rule(self.uint32(offset + 8) as usize, self.uint32(offset + 12) as usize, data) {
                let match_accuracy = self.uint32(offset) as i32;
                if match_accuracy > *accuracy {
                    *accuracy = match_accuracy;
                    *kind = Some(String::from_utf8_lossy(self.string(self.uint32(offset + 4) as usize)).into_owned());
                    return;
                }
            }
        }
    }

    fn match_globs(globs: &[Glob], name: &[u16], lower: &[u16], earlier: &[TypeOverrides], result: &mut NameMatches) -> bool {
        let mut matched = false;
        for glob in globs {
            if globs_excluded(earlier, &glob.kind_of_type) {
                continue;
            }
            if glob.matches(name, lower) {
                result.add(&glob.kind_of_type, glob.weight, glob.pattern.len());
                matched = true;
            }
        }
        matched
    }

    // Matches the file name from its last character back, along a tree of
    // reversed extensions.
    #[allow(clippy::too_many_arguments)]
    fn match_suffix_tree(
        &self,
        result: &mut NameMatches,
        earlier: &[TypeOverrides],
        entries: i64,
        first_offset: usize,
        name: &[u16],
        mut position: isize,
        case_sensitive_check: bool,
    ) -> bool {
        if position < 0 {
            return false;
        }
        let file_char = name[position as usize];
        let (mut min, mut max) = (0i64, entries - 1);
        while min <= max {
            let mid = (min + max) / 2;
            let offset = first_offset + 12 * mid as usize;
            let ch = self.uint32(offset) as u16;
            if ch < file_char {
                min = mid + 1;
            } else if ch > file_char {
                max = mid - 1;
            } else {
                position -= 1;
                let children = self.uint32(offset + 4) as i64;
                let children_offset = self.uint32(offset + 8) as usize;
                let mut success = false;
                if position > 0 {
                    success = self.match_suffix_tree(
                        result,
                        earlier,
                        children,
                        children_offset,
                        name,
                        position,
                        case_sensitive_check,
                    );
                }
                if !success {
                    for i in 0..children.max(0) as usize {
                        let child = children_offset + 12 * i;
                        if self.uint32(child) != 0 {
                            break;
                        }
                        let kind = String::from_utf8_lossy(self.string(self.uint32(child + 4) as usize)).into_owned();
                        if globs_excluded(earlier, &kind) {
                            continue;
                        }
                        let flags_and_weight = self.uint32(child + 8) as i32;
                        let case_sensitive = flags_and_weight & 0x100 != 0;
                        if case_sensitive_check || !case_sensitive {
                            // The pattern is '*' and the characters matched so far.
                            result.add(&kind, flags_and_weight & 0xff, (name.len() as isize - position) as usize);
                            success = true;
                        }
                    }
                }
                return success;
            }
        }
        false
    }

    fn match_rule(&self, matchlets: usize, first_offset: usize, data: &[u8]) -> bool {
        for matchlet in 0..matchlets {
            let offset = first_offset + matchlet * 32;
            if offset + 32 > self.data.len() {
                return false;
            }
            let range_start = self.uint32(offset) as i64;
            let range_length = self.uint32(offset + 4) as i32 as i64;
            let value_length = self.uint32(offset + 12) as usize;
            let mask_offset = self.uint32(offset + 20) as usize;
            let value = self.bytes(self.uint32(offset + 16) as usize, value_length);
            let mask = (mask_offset != 0).then(|| self.bytes(mask_offset, value_length));
            if value.len() != value_length || mask.is_some_and(|mask| mask.len() != value_length) {
                continue;
            }
            if !match_substring(data, range_start, range_length, value, mask) {
                continue;
            }
            let children = self.uint32(offset + 24) as usize;
            if children == 0 || self.match_rule(children, self.uint32(offset + 28) as usize, data) {
                return true;
            }
        }
        false
    }
}

// The value at any position from range_start on, fewer than range_length
// positions later; every position in that range is tried.
fn match_substring(data: &[u8], range_start: i64, range_length: i64, value: &[u8], mask: Option<&[u8]>) -> bool {
    let data_size = data.len() as i64;
    let value_length = value.len() as i64;
    let Some(mask) = mask else {
        if range_length <= 0 || range_start + value_length > data_size {
            return false;
        }
        let end = data_size.min(range_start + range_length - 1 + value_length);
        let haystack = &data[range_start as usize..end as usize];
        if value.is_empty() {
            return true;
        }
        return haystack.windows(value.len()).any(|window| window == value);
    };
    let needed = (range_length + value_length - 1).min(data_size - range_start);
    let max_start = needed - value_length + 1;
    for i in 0..max_start.max(0) {
        let start = (range_start + i) as usize;
        if (0..value.len()).all(|index| data[start + index] & mask[index] == value[index] & mask[index]) {
            return true;
        }
    }
    false
}

// A UTF-16 byte order mark, or no control character but tab, line feed and
// carriage return in the first 128 bytes.
fn is_text_file(data: &[u8]) -> bool {
    if data.starts_with(b"\xFE\xFF") || data.starts_with(b"\xFF\xFE") {
        return true;
    }
    data.iter().take(128).all(|&c| c >= 32 || c == 9 || c == 10 || c == 13)
}

fn pairs(path: &str) -> Vec<(String, String)> {
    let Ok(contents) = std::fs::read(path) else { return Vec::new() };
    let contents = String::from_utf8_lossy(&contents);
    contents
        .split('\n')
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .filter_map(|line| line.split_once(' '))
        .map(|(a, b)| (a.to_owned(), b.to_owned()))
        .collect()
}

#[derive(Default)]
struct Database {
    version: String,
    // Unset when a directory has XML packages but no valid mime.cache, or
    // the shared freedesktop.org database is missing.
    usable: bool,
    caches: Vec<CacheFile>,
    // Per cache; the last one's are never consulted.
    overrides: Vec<TypeOverrides>,
    types: BTreeSet<String>,
    aliases: HashMap<String, String>,
    parents: HashMap<String, Vec<String>>,
}

impl Database {
    // The type the magic rules give the data, and its accuracy.
    fn find_by_data(&self, data: &[u8]) -> (String, i32) {
        if data.is_empty() {
            return ("application/x-zerosize".to_owned(), 100);
        }
        let mut accuracy = 0;
        let mut kind = None;
        for cache in &self.caches {
            cache.find_by_magic(data, &mut accuracy, &mut kind);
        }
        if let Some(kind) = kind {
            return (kind, accuracy);
        }
        if is_text_file(data) {
            return ("text/plain".to_owned(), 5);
        }
        (DEFAULT_TYPE.to_owned(), 0)
    }

    // The canonical name, aliases resolved; empty for a type no directory
    // knows.
    fn canonical_name(&self, name: &str) -> String {
        let kind = self.aliases.get(name).map_or(name, String::as_str);
        if self.types.contains(kind) { kind.to_owned() } else { String::new() }
    }

    fn resolved(&self, name: &str) -> String {
        let known = self.canonical_name(name);
        if known.is_empty() { name.to_owned() } else { known }
    }

    fn parents_of(&self, name: &str) -> Vec<String> {
        if let Some(parents) = self.parents.get(name).filter(|parents| !parents.is_empty()) {
            return parents.clone();
        }
        // Implicit parents: text/plain for text, application/octet-stream for
        // most others.
        let group = &name[..name.find('/').unwrap_or(name.len())];
        if group == "text" && name != "text/plain" {
            return vec!["text/plain".to_owned()];
        }
        if !matches!(group, "inode" | "all" | "fonts" | "print" | "uri") && name != DEFAULT_TYPE {
            return vec![DEFAULT_TYPE.to_owned()];
        }
        Vec::new()
    }

    // Whether type is ancestor or descends from it, aliases resolved.
    fn inherits(&self, kind: &str, ancestor: &str) -> bool {
        let wanted = self.resolved(ancestor);
        let mut pending = vec![self.resolved(kind)];
        let mut seen: BTreeSet<String> = BTreeSet::new();
        while let Some(current) = pending.pop() {
            if current == wanted {
                return true;
            }
            if !seen.insert(current.clone()) {
                continue;
            }
            for parent in self.parents_of(&current) {
                pending.push(self.resolved(&parent));
            }
        }
        false
    }

    fn load(directories: &[String], version: String) -> Database {
        let mut database = Database { version, usable: true, ..Database::default() };
        let mut freedesktop = false;
        let mut cache_directories: Vec<&String> = Vec::new();
        for directory in directories {
            let packages = format!("{directory}/packages");
            freedesktop = freedesktop || stat(format!("{packages}/freedesktop.org.xml").as_bytes()).is_some();
            match CacheFile::open(&format!("{directory}/mime.cache")) {
                Some(cache) => {
                    database.caches.push(cache);
                    cache_directories.push(directory);
                }
                None => {
                    if entries(&packages, false).iter().any(|name| name.ends_with(".xml")) {
                        database.usable = false;
                    }
                }
            }
            // The user's names first, in the directories' order.
            if let Ok(types) = std::fs::read(format!("{directory}/types")) {
                for line in String::from_utf8_lossy(&types).split('\n') {
                    if !line.is_empty() {
                        database.types.insert(line.to_owned());
                    }
                }
            }
            for (alias, kind) in pairs(&format!("{directory}/aliases")) {
                database.aliases.entry(alias).or_insert(kind);
            }
            for (kind, parent) in pairs(&format!("{directory}/subclasses")) {
                let list = database.parents.entry(kind).or_default();
                if !list.contains(&parent) {
                    list.push(parent);
                }
            }
        }
        for (i, directory) in cache_directories.iter().enumerate() {
            database.overrides.push(if i + 1 < cache_directories.len() {
                TypeOverrides::read(directory)
            } else {
                TypeOverrides::default()
            });
        }
        // Without the shared freedesktop.org database these caches miss its rules.
        database.usable = database.usable && freedesktop;
        database
    }
}

struct Loaded {
    checked: Instant,
    database: Arc<Database>,
}

static DATABASE: Mutex<Option<Loaded>> = Mutex::new(None);

// The caches are checked for changes at most every five seconds.
fn database() -> Arc<Database> {
    let mut slot = DATABASE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(loaded) = slot.as_ref() {
        if loaded.checked.elapsed().as_millis() < 5000 {
            return loaded.database.clone();
        }
    }
    let directories = mime_directories();
    let version = database_version(&directories);
    if let Some(loaded) = slot.as_mut() {
        loaded.checked = Instant::now();
        if loaded.database.version == version {
            return loaded.database.clone();
        }
    }
    let database = Arc::new(Database::load(&directories, version));
    *slot = Some(Loaded { checked: Instant::now(), database: database.clone() });
    database
}

/// The canonical type name of the file at `path`: the type of a single
/// glob match, else the content's magic type, refined to a glob-matched type
/// that inherits it, else the first of several glob matches.
pub fn mime_type_for_file(path: &[u8]) -> String {
    let current = database();
    if !current.usable {
        return danphe_base::mime_database::type_for_file(super::path_utils::os_str(path));
    }

    let mut by_name = NameMatches::default();
    let file_name = super::path_utils::file_name_of(path);
    if !file_name.is_empty() {
        let name = utf16(file_name);
        let lower = to_lower(&name);
        for (i, cache) in current.caches.iter().enumerate() {
            cache.add_file_name_matches(&name, &lower, &current.overrides[..i], &mut by_name);
        }
    }

    if by_name.all.len() == 1 {
        let kind = current.canonical_name(&by_name.matching[0]);
        if !kind.is_empty() {
            return kind;
        }
        by_name = NameMatches::default();
    }

    // Unreadable contents leave the name alone to decide.
    let c = super::path_utils::c_path(path);
    // SAFETY: a terminated path.
    let fd = unsafe { libc::open(c.as_ptr(), libc::O_RDONLY | libc::O_CLOEXEC) };
    if fd >= 0 {
        let fd = super::posix::Fd(fd);
        let mut data = vec![0u8; SNIFF_LENGTH];
        let mut filled = 0;
        while filled < data.len() {
            // SAFETY: our descriptor and the rest of the buffer.
            let count = unsafe { libc::read(fd.value(), data[filled..].as_mut_ptr().cast(), data.len() - filled) };
            if count < 0 && super::error::errno() == libc::EINTR {
                continue;
            }
            if count <= 0 {
                break;
            }
            filled += count as usize;
        }
        data.truncate(filled);
        drop(fd);

        let (sniffed, accuracy) = current.find_by_data(&data);
        if accuracy > 0 {
            let kind = if by_name.matching.contains(&sniffed) || by_name.all.is_empty() {
                Some(sniffed.clone())
            } else {
                by_name.all.iter().find(|candidate| current.inherits(candidate, &sniffed)).cloned()
            };
            if let Some(kind) = kind {
                let result = current.canonical_name(&kind);
                // A magic match is returned unchecked; a type no directory
                // knows is the base's call.
                return if !result.is_empty() {
                    result
                } else {
                    danphe_base::mime_database::type_for_file(super::path_utils::os_str(path))
                };
            }
        }
    }

    if by_name.all.len() > 1 {
        by_name.matching.sort();
        let kind = current.canonical_name(&by_name.matching[0]);
        if !kind.is_empty() {
            return kind;
        }
    }
    DEFAULT_TYPE.to_owned()
}

/// Inheritance, aliases resolved, from the same directories.
pub fn inherits(kind: &str, ancestor: &str) -> bool {
    database().inherits(kind, ancestor)
}

/// The canonical name; empty for an unknown type.
pub fn canonical_name(name: &str) -> String {
    database().canonical_name(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wildcards_match_whole_names() {
        let m = |pattern: &str, text: &str| wildcard_matches(&utf16(pattern.as_bytes()), &utf16(text.as_bytes()));
        assert!(m("*.tar.*", "a.tar.gz"));
        assert!(m("[abc]x", "bx"));
        assert!(!m("[!abc]x", "bx"));
        assert!(m("[a-c]?", "cz"));
        assert!(m("a[", "a["));
        assert!(!m("a*b", "ac"));
        assert!(m("**", ""));
    }

    #[test]
    fn folds_and_lowers() {
        assert_eq!(String::from_utf16_lossy(&fold_case(&utf16("Straße".as_bytes()))), "strasse");
        assert_eq!(String::from_utf16_lossy(&to_lower(&utf16("ÄRGER.TXT".as_bytes()))), "ärger.txt");
        assert!(is_digit(u16::from(b'7')));
        assert!(is_digit(0x0663));
        assert!(!is_digit(u16::from(b'x')));
    }
}
