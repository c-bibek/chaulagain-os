// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The shared-mime-info database, from the mime folders of ~/.local/share
//! and the data folders, the user's first: type names, their aliases and
//! parents, and type detection by the files update-mime-database writes
//! (globs2, magic, icons and generic-icons). Read once, on first use; any
//! thread.

use std::collections::{BTreeSet, HashMap};
use std::ffi::{CString, OsStr, c_char, c_int};
use std::io::Read;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::FileTypeExt;
use std::path::Path;
use std::sync::OnceLock;

use crate::paths;

// How much of a file the magic rules see.
const SNIFF_BYTES: usize = 16384;

#[derive(Default)]
struct Database {
    types: BTreeSet<String>,
    // Alias to type.
    canonical: HashMap<String, String>,
    aliases: HashMap<String, Vec<String>>,
    parents: HashMap<String, Vec<String>>,
}

fn mime_directories() -> Vec<String> {
    let mut directories = vec![format!("{}/mime", paths::data_home())];
    directories.extend(paths::data_directories().iter().map(|directory| format!("{directory}/mime")));
    directories
}

fn read_text(path: &str) -> Option<String> {
    std::fs::read(path).ok().map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
}

fn append_if_new(list: &mut Vec<String>, value: &str) {
    if !list.iter().any(|item| item == value) {
        list.push(value.to_owned());
    }
}

// "first second" pairs, one a line, as update-mime-database writes them.
fn pairs(path: &str) -> Vec<(String, String)> {
    let Some(contents) = read_text(path) else { return Vec::new() };
    contents
        .split('\n')
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .filter_map(|line| line.split_once(' '))
        .map(|(a, b)| (a.to_owned(), b.to_owned()))
        .collect()
}

fn database() -> &'static Database {
    static DATABASE: OnceLock<Database> = OnceLock::new();
    DATABASE.get_or_init(|| {
        let mut result = Database::default();
        for directory in mime_directories() {
            if let Some(types) = read_text(&format!("{directory}/types")) {
                result.types.extend(types.split('\n').filter(|line| !line.is_empty()).map(str::to_owned));
            }
            for (alias, kind) in pairs(&format!("{directory}/aliases")) {
                if !result.canonical.contains_key(&alias) {
                    result.canonical.insert(alias.clone(), kind.clone());
                    append_if_new(result.aliases.entry(kind).or_default(), &alias);
                }
            }
            for (kind, parent) in pairs(&format!("{directory}/subclasses")) {
                append_if_new(result.parents.entry(kind).or_default(), &parent);
            }
        }
        result
    })
}

/// The type a name or alias stands for, such as "application/pdf" for
/// "application/x-pdf"; empty for an unknown name.
pub fn canonical_name(name: &str) -> String {
    let db = database();
    let kind = db.canonical.get(name).map_or(name, String::as_str);
    if db.types.contains(kind) { kind.to_owned() } else { String::new() }
}

// The canonical name, or the name itself when it is unknown.
fn resolved(name: &str) -> String {
    let known = canonical_name(name);
    if known.is_empty() { name.to_owned() } else { known }
}

pub fn is_known(name: &str) -> bool {
    !canonical_name(name).is_empty()
}

/// The other names of a type.
pub fn aliases(name: &str) -> Vec<String> {
    database().aliases.get(&canonical_name(name)).cloned().unwrap_or_default()
}

/// The types it is a direct subclass of: text types without one are
/// text/plain's, other file types application/octet-stream's, unknown
/// names included.
pub fn parents(name: &str) -> Vec<String> {
    let kind = resolved(name);
    if let Some(parents) = database().parents.get(&kind).filter(|parents| !parents.is_empty()) {
        return parents.clone();
    }
    let group = &kind[..kind.find('/').unwrap_or(kind.len())];
    if group == "text" && kind != "text/plain" {
        return vec!["text/plain".to_owned()];
    }
    if !matches!(group, "inode" | "all" | "fonts" | "print" | "uri") && kind != "application/octet-stream" {
        return vec!["application/octet-stream".to_owned()];
    }
    Vec::new()
}

/// Whether the type is the other or one of its descendants, aliases
/// resolved.
pub fn inherits(kind: &str, ancestor: &str) -> bool {
    let target = resolved(ancestor);
    let mut pending = vec![resolved(kind)];
    let mut seen: Vec<String> = Vec::new();
    while let Some(current) = pending.pop() {
        if current == target {
            return true;
        }
        if seen.contains(&current) {
            continue;
        }
        pending.extend(parents(&current));
        seen.push(current);
    }
    false
}

struct Glob {
    weight: i32,
    kind: String,
    pattern: Vec<u8>,
    case_sensitive: bool,
}

#[derive(Default)]
struct MagicRule {
    indent: usize,
    offset: usize,
    value: Vec<u8>,
    mask: Vec<u8>,
    range: usize,
    children: Vec<MagicRule>,
}

struct MagicSection {
    priority: i32,
    kind: String,
    rules: Vec<MagicRule>,
}

#[derive(Default)]
struct Detection {
    globs: Vec<Glob>,
    magic: Vec<MagicSection>,
    icons: HashMap<String, String>,
    generic_icons: HashMap<String, String>,
}

// C's atoi: optional white space and sign, then digits; 0 for none.
fn atoi(text: &[u8]) -> i32 {
    let mut i = 0;
    while i < text.len() && crate::strings::is_ascii_whitespace(text[i]) {
        i += 1;
    }
    let negative = i < text.len() && text[i] == b'-';
    if i < text.len() && (text[i] == b'-' || text[i] == b'+') {
        i += 1;
    }
    let mut value: i64 = 0;
    while i < text.len() && text[i].is_ascii_digit() {
        value = (value * 10 + i64::from(text[i] - b'0')).min(i64::from(i32::MAX) + 1);
        i += 1;
    }
    (if negative { -value } else { value }).clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32
}

fn read_globs(path: &str, globs: &mut Vec<Glob>) {
    let Ok(contents) = std::fs::read(path) else { return };
    for line in contents.split(|&b| b == b'\n') {
        if line.is_empty() || line[0] == b'#' {
            continue;
        }
        // weight:type:pattern[:flags]
        let Some(first) = line.iter().position(|&b| b == b':') else { continue };
        let Some(second) = line[first + 1..].iter().position(|&b| b == b':').map(|p| first + 1 + p) else { continue };
        let mut rest = line[second + 1..].to_vec();
        let mut case_sensitive = false;
        if let Some(flags) = rest.iter().position(|&b| b == b':') {
            case_sensitive = rest[flags..].windows(2).any(|w| w == b"cs");
            rest.truncate(flags);
        }
        if rest != b"__NOGLOBS__" {
            globs.push(Glob {
                weight: atoi(&line[..first]),
                kind: String::from_utf8_lossy(&line[first + 1..second]).into_owned(),
                pattern: rest,
                case_sensitive,
            });
        }
    }
}

fn read_number(data: &[u8], i: &mut usize) -> usize {
    let mut value: usize = 0;
    while *i < data.len() && data[*i].is_ascii_digit() {
        value = value.wrapping_mul(10).wrapping_add(usize::from(data[*i] - b'0'));
        *i += 1;
    }
    value
}

// One "[indent]>offset=<length><value>[&mask][~word][+range]\n" line.
fn read_magic_rule(data: &[u8], i: &mut usize, rule: &mut MagicRule) -> bool {
    rule.indent = read_number(data, i);
    if *i >= data.len() || data[*i] != b'>' {
        return false;
    }
    *i += 1;
    rule.offset = read_number(data, i);
    if *i + 3 > data.len() || data[*i] != b'=' {
        return false;
    }
    let length = (usize::from(data[*i + 1]) << 8) | usize::from(data[*i + 2]);
    *i += 3;
    if *i + length > data.len() {
        return false;
    }
    rule.value = data[*i..*i + length].to_vec();
    *i += length;
    let mut word_size = 1;
    while *i < data.len() && data[*i] != b'\n' {
        let marker = data[*i];
        *i += 1;
        match marker {
            b'&' => {
                if *i + length > data.len() {
                    return false;
                }
                rule.mask = data[*i..*i + length].to_vec();
                *i += length;
            }
            b'~' => word_size = read_number(data, i),
            b'+' => rule.range = read_number(data, i).max(1),
            _ => {
                // An extension this reader does not know: the line is skipped.
                while *i < data.len() && data[*i] != b'\n' {
                    *i += 1;
                }
                if *i < data.len() {
                    *i += 1;
                }
                return false;
            }
        }
    }
    if *i < data.len() {
        *i += 1;
    }
    // Values of host-order words are written big-endian.
    if (word_size == 2 || word_size == 4) && length % word_size == 0 && cfg!(target_endian = "little") {
        for bytes in [&mut rule.value, &mut rule.mask] {
            for chunk in bytes.chunks_exact_mut(word_size) {
                chunk.reverse();
            }
        }
    }
    true
}

fn read_magic(path: &str, sections: &mut Vec<MagicSection>) {
    const HEADER: &[u8] = b"MIME-Magic\0\n";
    let Ok(data) = std::fs::read(path) else { return };
    if !data.starts_with(HEADER) {
        return;
    }
    let mut i = HEADER.len();
    let mut section: Option<MagicSection> = None;
    // The rules of the section in file order, with their indents.
    let mut flat: Vec<MagicRule> = Vec::new();
    let finish = |section: &mut Option<MagicSection>, flat: &mut Vec<MagicRule>, sections: &mut Vec<MagicSection>| {
        let Some(mut done) = section.take() else { return };
        done.rules = nest(std::mem::take(flat));
        sections.push(done);
    };
    while i < data.len() {
        if data[i] == b'[' {
            finish(&mut section, &mut flat, sections);
            let Some(end) = data[i..].windows(2).position(|w| w == b"]\n").map(|p| i + p) else { return };
            let header = &data[i + 1..end];
            let colon = header.iter().position(|&b| b == b':');
            section = Some(MagicSection {
                priority: atoi(&header[..colon.unwrap_or(header.len())]),
                kind: colon.map(|c| String::from_utf8_lossy(&header[c + 1..]).into_owned()).unwrap_or_default(),
                rules: Vec::new(),
            });
            i = end + 2;
            continue;
        }
        let mut rule = MagicRule { range: 1, ..Default::default() };
        let start = i;
        if read_magic_rule(&data, &mut i, &mut rule) {
            flat.push(rule);
        } else if i == start || data[i - 1] != b'\n' {
            // Malformed: on to the next line.
            while i < data.len() && data[i] != b'\n' {
                i += 1;
            }
            i += 1;
        }
    }
    finish(&mut section, &mut flat, sections);
}

// Children follow their parent one indent deeper.
fn nest(flat: Vec<MagicRule>) -> Vec<MagicRule> {
    // The path of indices from the top level to the last rule placed.
    let mut roots: Vec<MagicRule> = Vec::new();
    let mut path: Vec<(usize, usize)> = Vec::new(); // (indent, index among siblings)
    for rule in flat {
        while path.last().is_some_and(|(indent, _)| *indent >= rule.indent) {
            path.pop();
        }
        let mut siblings = &mut roots;
        for (_, index) in &path {
            siblings = &mut siblings[*index].children;
        }
        let indent = rule.indent;
        siblings.push(rule);
        path.push((indent, siblings.len() - 1));
    }
    roots
}

fn read_pairs(path: &str, map: &mut HashMap<String, String>) {
    let Some(contents) = read_text(path) else { return };
    for line in contents.split('\n') {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some((key, value)) = line.split_once(':') {
            map.entry(key.to_owned()).or_insert_with(|| value.to_owned());
        }
    }
}

fn detection() -> &'static Detection {
    static DETECTION: OnceLock<Detection> = OnceLock::new();
    DETECTION.get_or_init(|| {
        let mut result = Detection::default();
        for directory in mime_directories() {
            read_globs(&format!("{directory}/globs2"), &mut result.globs);
            read_magic(&format!("{directory}/magic"), &mut result.magic);
            read_pairs(&format!("{directory}/icons"), &mut result.icons);
            read_pairs(&format!("{directory}/generic-icons"), &mut result.generic_icons);
        }
        result
    })
}

fn matches(rule: &MagicRule, data: &[u8]) -> bool {
    let length = rule.value.len();
    let mut found = false;
    let mut offset = rule.offset;
    while offset < rule.offset + rule.range && offset + length <= data.len() {
        let equal = (0..length).all(|i| {
            let mask = rule.mask.get(i).copied().filter(|_| !rule.mask.is_empty()).unwrap_or(0xff);
            (data[offset + i] & mask) == (rule.value[i] & mask)
        });
        if equal {
            found = true;
            break;
        }
        offset += 1;
    }
    found && (rule.children.is_empty() || rule.children.iter().any(|child| matches(child, data)))
}

// The best magic match and its priority, 0 for none.
fn sniff(data: &[u8]) -> (String, i32) {
    let mut best = String::new();
    let mut accuracy = 0;
    for section in &detection().magic {
        if section.priority <= accuracy {
            continue;
        }
        if section.rules.iter().any(|rule| matches(rule, data)) {
            best = section.kind.clone();
            accuracy = section.priority;
        }
    }
    (best, accuracy)
}

// Text: a UTF-16 byte order mark, or no control characters but tab, line
// feed and carriage return in the first 128 bytes.
fn looks_like_text(data: &[u8]) -> bool {
    if data.starts_with(b"\xfe\xff") || data.starts_with(b"\xff\xfe") {
        return true;
    }
    data.iter().take(128).all(|&byte| byte >= 32 || byte == 9 || byte == 10 || byte == 13)
}

// The glob matches of one name.
#[derive(Default)]
struct GlobMatches {
    weight: i32,
    length: usize,
    // Of the highest weight, then the longest pattern.
    best: Vec<String>,
    all: Vec<String>,
}

impl GlobMatches {
    fn add(&mut self, glob: &Glob) {
        append_if_new(&mut self.all, &glob.kind);
        if glob.weight < self.weight {
            return;
        }
        if glob.weight > self.weight {
            self.best.clear();
            self.length = 0;
            self.weight = glob.weight;
        }
        if glob.pattern.len() < self.length {
            return;
        }
        if glob.pattern.len() > self.length {
            self.best.clear();
            self.length = glob.pattern.len();
        }
        append_if_new(&mut self.best, &glob.kind);
    }
}

unsafe extern "C" {
    fn fnmatch(pattern: *const c_char, name: *const c_char, flags: c_int) -> c_int;
}

// fnmatch(3) without flags: '*' and '?' match '/' and leading dots too.
fn glob_matches(pattern: &[u8], name: &[u8]) -> bool {
    let (Ok(pattern), Ok(name)) = (CString::new(pattern), CString::new(name)) else { return false };
    // SAFETY: terminated strings.
    unsafe { fnmatch(pattern.as_ptr(), name.as_ptr(), 0) == 0 }
}

fn match_globs(file_name: &[u8]) -> GlobMatches {
    let mut result = GlobMatches::default();
    let lower = file_name.to_ascii_lowercase();
    for glob in &detection().globs {
        let subject = if glob.case_sensitive { file_name } else { &lower[..] };
        let hit = if glob.pattern.iter().any(|b| matches!(b, b'*' | b'?' | b'[')) {
            glob_matches(&glob.pattern, subject)
        } else {
            subject == &glob.pattern[..]
        };
        if hit {
            result.add(glob);
        }
    }
    result
}

/// The type of content, by the magic rules alone: application/x-zerosize
/// when empty, text/plain or application/octet-stream when no rule matches.
pub fn type_for_data(data: &[u8]) -> String {
    if data.is_empty() {
        return "application/x-zerosize".to_owned();
    }
    let (sniffed, accuracy) = sniff(data);
    if accuracy > 0 && !sniffed.is_empty() {
        return sniffed;
    }
    if looks_like_text(data) { "text/plain" } else { "application/octet-stream" }.to_owned()
}

/// The type of a name alone, by its glob matches only; the first of several
/// best matches in name order, application/octet-stream for none.
pub fn type_for_file_name(file_name: impl AsRef<OsStr>) -> String {
    let mut matches = match_globs(file_name.as_ref().as_bytes());
    matches.best.sort();
    matches.best.into_iter().next().unwrap_or_else(|| "application/octet-stream".to_owned())
}

/// The type of a file: a folder is inode/directory; one glob match decides
/// by the name alone; otherwise the first 16 KiB are sniffed with the magic
/// rules, which pick among several glob matches; an empty file is
/// application/x-zerosize, other content text/plain when it looks like
/// text, else application/octet-stream. Blocks on the file: call it off
/// the UI thread for files that may be slow to read.
pub fn type_for_file(path: impl AsRef<Path>) -> String {
    let path = path.as_ref();
    if let Ok(metadata) = std::fs::metadata(path) {
        let kind = metadata.file_type();
        let special = if kind.is_dir() {
            Some("inode/directory")
        } else if kind.is_char_device() {
            Some("inode/chardevice")
        } else if kind.is_block_device() {
            Some("inode/blockdevice")
        } else if kind.is_fifo() {
            Some("inode/fifo")
        } else if kind.is_socket() {
            Some("inode/socket")
        } else {
            None
        };
        if let Some(special) = special {
            return special.to_owned();
        }
    }

    let bytes = path.as_os_str().as_bytes();
    let name = &bytes[bytes.iter().rposition(|&b| b == b'/').map_or(0, |slash| slash + 1)..];
    let mut matches = match_globs(name);
    if matches.all.len() == 1 {
        return matches.all.remove(0);
    }

    // The name is unknown or ambiguous: the content decides.
    let mut data = Vec::new();
    let readable = match std::fs::File::open(path) {
        Ok(file) => {
            let _ = file.take(SNIFF_BYTES as u64).read_to_end(&mut data);
            true
        }
        Err(_) => false,
    };
    if readable {
        let (sniffed, accuracy) = if data.is_empty() { (String::new(), 0) } else { sniff(&data) };
        if !sniffed.is_empty() && accuracy > 0 {
            if matches.best.contains(&sniffed) {
                return sniffed;
            }
            if let Some(kind) = matches.all.iter().find(|kind| inherits(kind, &sniffed)) {
                return kind.clone();
            }
            if matches.all.is_empty() {
                return sniffed;
            }
        }
    }
    if matches.all.len() > 1 {
        matches.best.sort();
        return matches.best.remove(0);
    }
    if readable { type_for_data(&data) } else { "application/octet-stream".to_owned() }
}

/// The icons file's name for the type, else the type with '/' as '-'.
pub fn icon_name(kind: &str) -> String {
    let name = resolved(kind);
    match detection().icons.get(&name) {
        Some(icon) => icon.clone(),
        None => name.replace('/', "-"),
    }
}

/// The generic-icons file's name, else the group's "-x-generic", as
/// "text-x-generic".
pub fn generic_icon_name(kind: &str) -> String {
    let name = resolved(kind);
    match detection().generic_icons.get(&name) {
        Some(icon) => icon.clone(),
        None => format!("{}-x-generic", &name[..name.find('/').unwrap_or(name.len())]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // shared-mime-info's database, which every system the desktop runs on has.
    fn have_database() -> bool {
        let there = Path::new("/usr/share/mime/types").exists();
        if !there {
            eprintln!("skipped: shared-mime-info is not installed");
        }
        there
    }

    #[test]
    fn resolves_aliases_and_parents() {
        if !have_database() {
            return;
        }
        assert_eq!(canonical_name("application/x-pdf"), "application/pdf");
        assert_eq!(canonical_name("application/pdf"), "application/pdf");
        assert_eq!(canonical_name("no/such-type"), "");
        assert!(aliases("application/pdf").contains(&"application/x-pdf".to_owned()));
        assert_eq!(parents("text/x-csrc"), ["text/plain"]);
        assert_eq!(parents("image/png"), ["application/octet-stream"]);
        assert!(parents("inode/directory").is_empty());
        assert!(parents("application/octet-stream").is_empty());
    }

    #[test]
    fn detects_types_of_files() {
        if !have_database() {
            return;
        }
        let directory = crate::file::TemporaryDirectory::new(std::env::temp_dir(), "mime-detect-").unwrap();
        let root = directory.path();
        std::fs::create_dir(root.join("folder")).unwrap();
        let write = |name: &str, contents: &[u8]| std::fs::write(root.join(name), contents).unwrap();
        write("notes.txt", b"hello\nworld\n");
        write("readme_noext", b"plain words\n");
        write("blob", b"\0\x01\x02\x03binary");
        write("picture", b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR");
        write("picture.txt", b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR");
        write("empty", b"");
        write("code.C", b"int main() {}\n");
        write("code.c", b"int main() {}\n");
        write("lang.ts", b"<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<!DOCTYPE TS>\n<TS version=\"2.1\">\n</TS>\n");
        write("video.ts", b"G@\0\x10\0\0");
        write("app.desktop", b"[Desktop Entry]\nType=Application\n");
        write("doc", b"%PDF-1.4\n");
        write("script", b"#!/bin/sh\necho hi\n");
        write("Makefile", b"all:\n");

        let expected = [
            ("Makefile", "text/x-makefile", "text-x-makefile", "text-x-generic"),
            ("app.desktop", "application/x-desktop", "application-x-desktop", "text-x-generic"),
            ("blob", "application/octet-stream", "application-octet-stream", "application-x-generic"),
            ("code.C", "text/x-c++src", "text-x-c++src", "text-x-generic"),
            ("code.c", "text/x-csrc", "text-x-csrc", "text-x-generic"),
            ("doc", "application/pdf", "application-pdf", "x-office-document"),
            ("empty", "application/x-zerosize", "application-x-zerosize", "application-x-generic"),
            ("folder", "inode/directory", "inode-directory", "folder"),
            ("notes.txt", "text/plain", "text-plain", "text-x-generic"),
            ("picture", "image/png", "image-png", "image-x-generic"),
            ("picture.txt", "text/plain", "text-plain", "text-x-generic"),
            ("readme_noext", "text/x-readme", "text-x-readme", "text-x-generic"),
            ("script", "application/x-shellscript", "application-x-shellscript", "text-x-script"),
        ];
        let mut failures = Vec::new();
        for (name, kind, icon, generic) in expected {
            let got = type_for_file(root.join(name));
            let row = (got.clone(), icon_name(&got), generic_icon_name(&got));
            if row != (kind.to_owned(), icon.to_owned(), generic.to_owned()) {
                failures.push(format!("{name}: {row:?}"));
            }
        }
        assert!(failures.is_empty(), "{}", failures.join("\n"));

        assert_eq!(type_for_file_name("a.tar.gz"), "application/x-compressed-tar");
        assert_eq!(type_for_file_name("Makefile"), "text/x-makefile");
        assert_eq!(type_for_file_name("x.C"), "text/x-c++src");
        assert_eq!(type_for_file_name("x.c"), "text/x-csrc");
        assert_eq!(type_for_file_name("X.PNG"), "image/png");
        assert_eq!(type_for_file_name("foo"), "application/octet-stream");
        // A .ts name is ambiguous: by the name alone it is the XML translation
        // catalog, and the content keeps it there, also for an MPEG
        // transport stream's first bytes, as the C++ toolkit decided.
        let catalog = type_for_file_name("a.ts");
        assert!(catalog.starts_with("text/") && inherits(&catalog, "application/xml"), "{catalog}");
        for name in ["lang.ts", "video.ts"] {
            let got = type_for_file(root.join(name));
            assert_eq!(got, catalog, "{name}");
            assert_eq!(icon_name(&got), catalog.replace('/', "-"));
            assert_eq!(generic_icon_name(&got), "text-x-generic");
        }
        assert!(inherits("text/x-csrc", "text/plain"));
        assert!(!inherits("text/plain", "text/x-csrc"));
    }

    #[test]
    fn magic_rules_nest_by_indent() {
        let rule = |indent| MagicRule { indent, range: 1, ..Default::default() };
        let nested = nest(vec![rule(0), rule(1), rule(2), rule(1), rule(0)]);
        assert_eq!(nested.len(), 2);
        assert_eq!(nested[0].children.len(), 2);
        assert_eq!(nested[0].children[0].children.len(), 1);
        assert!(nested[1].children.is_empty());
    }
}
