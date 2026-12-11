// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The trash folders, as the freedesktop.org trash specification lays them
//! out: the home trash in ~/.local/share/Trash, and on each mounted volume
//! $topdir/.Trash/$uid when that is a sticky folder, else $topdir/.Trash-$uid.
//! Each holds files/ and info/, an info file per item.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::sync::Mutex;

use super::error::{Error, Result, errno};
use super::path_utils::{
    absolute_path_of, c_path, clean_path, concat, file_name_of, is_directory, joined, lstat, os, stat,
};
use super::posix::{Fd, fstat, is_dir, is_reg, open};
use super::url::{Url, percent_decoded};

struct Overrides {
    mount_table: String,
    home_trash_root: Vec<u8>,
}

static OVERRIDES: Mutex<Overrides> =
    Mutex::new(Overrides { mount_table: String::new(), home_trash_root: Vec::new() });

fn overrides() -> std::sync::MutexGuard<'static, Overrides> {
    OVERRIDES.lock().unwrap_or_else(|e| e.into_inner())
}

/// Tests list mounts from a file of their own, so they never touch the trash
/// on the volumes of the machine they run on; empty restores the system's.
pub fn set_mount_table(path: &str) {
    overrides().mount_table = path.to_owned();
}

fn mount_table() -> String {
    let table = overrides().mount_table.clone();
    if table.is_empty() { "/proc/self/mountinfo".to_owned() } else { table }
}

/// And keep the home trash in a folder of their own; empty restores the
/// default.
pub fn set_home_trash_root(path: impl AsRef<[u8]>) {
    overrides().home_trash_root = path.as_ref().to_vec();
}

/// ~/.local/share/Trash, or the tests' own.
pub fn home_trash_root() -> Vec<u8> {
    let root = overrides().home_trash_root.clone();
    if !root.is_empty() {
        return root;
    }
    format!("{}/Trash", danphe_base::paths::data_home()).into_bytes()
}

fn user_id() -> String {
    // SAFETY: a plain system call.
    unsafe { libc::getuid() }.to_string()
}

/// A trash folder, holding files/ and info/. Its items are trash:/<id>/<name>.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TrashDirectory {
    /// "home", or "s" or "u" and the mount point in hex for a volume's
    /// shared or user trash.
    pub id: String,
    pub path: Vec<u8>,
    /// The mount point of a volume's trash, which relative info paths start
    /// from; empty for the home trash.
    pub topdir: Vec<u8>,
}

pub fn home_trash() -> TrashDirectory {
    TrashDirectory { id: "home".to_owned(), path: home_trash_root(), topdir: Vec::new() }
}

/// $topdir/.Trash/$uid when shared, else $topdir/.Trash-$uid.
pub fn volume_trash(topdir: &[u8], shared: bool) -> TrashDirectory {
    let id = format!("{}{}", if shared { "s" } else { "u" }, danphe_base::strings::to_hex(topdir));
    let path = if shared {
        joined(topdir, format!(".Trash/{}", user_id()).as_bytes())
    } else {
        joined(topdir, format!(".Trash-{}", user_id()).as_bytes())
    };
    TrashDirectory { id, path, topdir: topdir.to_vec() }
}

fn trash_for_id(id: &str) -> Result<TrashDirectory> {
    if id == "home" {
        return Ok(home_trash());
    }
    let hex = &id.as_bytes()[1.min(id.len())..];
    let valid = (id.starts_with('s') || id.starts_with('u'))
        && !hex.is_empty()
        && hex.len() % 2 == 0
        && hex.iter().all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(c));
    if !valid {
        return Err(Error::new(libc::EINVAL, id));
    }
    let topdir = danphe_base::strings::from_hex(&String::from_utf8_lossy(hex)).unwrap_or_default();
    if topdir.contains(&0)
        || topdir.first() != Some(&b'/')
        || clean_path(&topdir) != topdir
        || topdir.split(|&c| c == b'/').any(|part| part == b"..")
    {
        return Err(Error::new(libc::EINVAL, id));
    }
    Ok(volume_trash(&topdir, id.starts_with('s')))
}

/// The trash a URL below trash:/ is in, and the path below its files/;
/// EINVAL for trash:/ itself or an id that names no trash.
pub fn trash_directory(url: &Url) -> Result<(TrashDirectory, Vec<u8>)> {
    let full = super::path_utils::bytes(url.path());
    let path = &full[1.min(full.len())..];
    let slash = path.iter().position(|&c| c == b'/');
    let id = &path[..slash.unwrap_or(path.len())];
    if url.scheme() != "trash" || id.is_empty() {
        return Err(Error::new(libc::EINVAL, url.to_string()));
    }
    let inside = match slash {
        Some(slash) => path[slash + 1..].to_vec(),
        None => Vec::new(),
    };
    Ok((trash_for_id(&String::from_utf8_lossy(id))?, inside))
}

// Kernel interfaces, memory-backed folders, automounts and remote
// filesystems: a memory-backed trash would be lost at shutdown, so its files
// go home instead; looking into an automount mounts it, and a hung share
// would block the listing and its watch.
fn holds_no_trash(mount_point: &[u8], kind: &str) -> bool {
    // The system's own places; removable volumes may be mounted under /run/media.
    for system in [&b"/proc"[..], b"/sys", b"/dev", b"/run"] {
        if mount_point.starts_with(system) && (mount_point.len() == system.len() || mount_point[system.len()] == b'/') {
            return !mount_point.starts_with(b"/run/media/");
        }
    }
    const TYPES: &[&str] = &[
        "proc", "sysfs", "devtmpfs", "devpts", "cgroup", "cgroup2", "debugfs", "tracefs", "securityfs", "bpf",
        "pstore", "autofs", "mqueue", "hugetlbfs", "configfs", "fusectl", "efivarfs", "nsfs", "binfmt_misc",
        "rpc_pipefs", "tmpfs", "ramfs", "fuse.portal", "fuse.gvfsd-fuse", "fuse.danphe-mountd", "nfs", "nfs4",
        "cifs", "smb3", "smbfs", "ncpfs", "afs", "ceph", "9p", "glusterfs", "coda", "davfs", "fuse.sshfs",
        "fuse.rclone", "fuse.davfs2",
    ];
    TYPES.contains(&kind)
}

// Mount points in the table escape space, tab, newline and backslash as octal.
fn unescape_mount_point(field: &[u8]) -> Vec<u8> {
    let octal = |i: usize| i < field.len() && (b'0'..=b'7').contains(&field[i]);
    let mut result = Vec::with_capacity(field.len());
    let mut i = 0;
    while i < field.len() {
        if field[i] == b'\\' && octal(i + 1) && octal(i + 2) && octal(i + 3) {
            let value = u32::from(field[i + 1] - b'0') * 64 + u32::from(field[i + 2] - b'0') * 8
                + u32::from(field[i + 3] - b'0');
            result.push(value as u8);
            i += 4;
        } else {
            result.push(field[i]);
            i += 1;
        }
    }
    result
}

// Each mount point with the type mounted there last, which hides any below it.
fn mounts() -> Vec<(Vec<u8>, String)> {
    let Ok(table) = std::fs::read(mount_table()) else { return Vec::new() };
    let mut result: Vec<(Vec<u8>, String)> = Vec::new();
    for line in table.split(|&c| c == b'\n') {
        // ID, parent, device, root, mount point, options, optional fields,
        // "-", type, source, super options.
        let fields: Vec<&[u8]> = line.split(|&c| c == b' ').collect();
        let separator = (6..fields.len()).find(|&i| fields[i] == b"-");
        let Some(separator) = separator else { continue };
        if fields.len() < 5 || separator + 1 >= fields.len() {
            continue;
        }
        let mount_point = unescape_mount_point(fields[4]);
        if mount_point.first() != Some(&b'/') {
            continue;
        }
        let kind = String::from_utf8_lossy(fields[separator + 1]).into_owned();
        match result.iter_mut().find(|(point, _)| *point == mount_point) {
            Some(listed) => listed.1 = kind,
            None => result.push((mount_point, kind)),
        }
    }
    result
}

fn mount_points() -> Vec<Vec<u8>> {
    mounts()
        .into_iter()
        // A volume the user cannot enter, such as a service's credentials,
        // has no trash of theirs.
        .filter(|(point, kind)| !holds_no_trash(point, kind) && super::path_utils::access(point, libc::X_OK))
        .map(|(point, _)| point)
        .collect()
}

/// False when the mount table lists topdir with a type that holds no trash.
pub fn volume_takes_trash(topdir: &[u8]) -> bool {
    for (point, kind) in mounts() {
        if point == topdir {
            return !holds_no_trash(&point, &kind);
        }
    }
    true
}

fn is_own_directory(path: &[u8]) -> Option<libc::stat> {
    // SAFETY: a plain system call.
    let uid = unsafe { libc::getuid() };
    lstat(path).filter(|st| is_dir(st) && st.st_uid == uid)
}

// Per the trash specification, $topdir/.Trash is used only when it is a
// sticky directory and not a link, since every user creates their own folder
// in it.
fn is_shared_trash_usable(topdir: &[u8]) -> bool {
    lstat(&joined(topdir, b".Trash")).is_some_and(|st| is_dir(&st) && st.st_mode & libc::S_ISVTX != 0)
}

// Creates path as a folder of the user's own, or checks the one there.
fn ensure_own_directory(path: &[u8]) -> bool {
    let c = c_path(path);
    // SAFETY: a terminated path.
    if unsafe { libc::mkdir(c.as_ptr(), 0o700) } < 0 && errno() != libc::EEXIST {
        return false;
    }
    is_own_directory(path).is_some()
}

/// Creates a volume's trash the way the trash specification asks, or checks
/// the one there; whether items can be moved into it.
pub fn prepare_volume_trash(trash: &TrashDirectory) -> bool {
    if trash.id.starts_with('s') && !is_shared_trash_usable(&trash.topdir) {
        return false;
    }
    // A read-only medium keeps the folders it has but takes nothing.
    let files = concat(&trash.path, b"/files");
    let info = concat(&trash.path, b"/info");
    ensure_own_directory(&trash.path)
        && ensure_own_directory(&files)
        && ensure_own_directory(&info)
        && super::path_utils::access(&files, libc::W_OK)
        && super::path_utils::access(&info, libc::W_OK)
}

/// The home trash, whether it exists or not, then each mounted volume's trash
/// that does, with the mount points looked in.
pub fn trash_directories_and_mount_points() -> (Vec<TrashDirectory>, Vec<Vec<u8>>) {
    let mut result = vec![home_trash()];
    let mut seen: BTreeSet<(u64, u64)> = BTreeSet::new();
    if let Some(st) = stat(&result[0].path) {
        seen.insert((st.st_dev, st.st_ino));
    }
    let points = mount_points();
    for topdir in &points {
        for shared in [true, false] {
            if shared && !is_shared_trash_usable(topdir) {
                continue;
            }
            let trash = volume_trash(topdir, shared);
            // A volume mounted twice, or bound into another place, has one trash.
            if let Some(st) = is_own_directory(&trash.path) {
                if seen.insert((st.st_dev, st.st_ino)) {
                    result.push(trash);
                }
            }
        }
    }
    (result, points)
}

pub fn trash_directories() -> Vec<TrashDirectory> {
    trash_directories_and_mount_points().0
}

/// Folder paths to the names of their entries that count.
pub type WatchEntries = BTreeMap<OsString, Vec<OsString>>;

/// What the trash listing watches: the files/ folders that exist, and the
/// entries whose appearance would add a trash or a files/ folder.
pub fn trash_watches(paths: &mut Vec<OsString>, entries: &mut WatchEntries) {
    let (trashes, points) = trash_directories_and_mount_points();
    for trash in &trashes {
        let files = concat(&trash.path, b"/files");
        if is_directory(&files) {
            paths.push(os(files));
        } else {
            entries.entry(os(trash.path.clone())).or_default().push(OsString::from("files"));
        }
        entries.entry(os(absolute_path_of(&trash.path))).or_default().push(os(file_name_of(&trash.path).to_vec()));
    }

    let user = format!(".Trash-{}", user_id());
    for topdir in &points {
        // Where the user cannot make a trash, such as /, one an administrator
        // makes later is found by the next listing.
        if super::path_utils::access(topdir, libc::W_OK) {
            let names = entries.entry(os(topdir.clone())).or_default();
            names.push(OsString::from(".Trash"));
            names.push(OsString::from(&user));
        }
        let shared = joined(topdir, b".Trash");
        if is_directory(&shared) {
            entries.entry(os(shared)).or_default().push(OsString::from(user_id()));
        }
    }
}

// Paths are absolute, or in a volume's trash relative to its mount point. A
// volume's trash is the medium's to fill, so its paths name no place outside
// the volume.
fn resolved_path(trash: &TrashDirectory, path: &[u8]) -> Vec<u8> {
    if path.is_empty() || path.contains(&0) {
        return Vec::new();
    }
    if path[0] != b'/' {
        if trash.topdir.is_empty() || path.split(|&c| c == b'/').any(|part| part == b"..") {
            return Vec::new();
        }
        return resolved_path(trash, &clean_path(&joined(&trash.topdir, path)));
    }
    let clean = clean_path(path);
    if clean == b"/" {
        return Vec::new();
    }
    let top = clean_path(&trash.topdir);
    if !top.is_empty() && top != b"/" && !clean.starts_with(&concat(&top, b"/")) {
        return Vec::new();
    }
    clean
}

fn digits(text: &[u8], at: &mut usize, count: usize) -> Option<i32> {
    if *at + count > text.len() {
        return None;
    }
    let mut value = 0;
    for i in 0..count {
        let c = text[*at + i];
        if !c.is_ascii_digit() {
            return None;
        }
        value = value * 10 + i32::from(c - b'0');
    }
    *at += count;
    Some(value)
}

// An ISO 8601 time, "yyyy-MM-ddTHH:mm[:ss[.zzz]]", in local time, or with
// "Z" or an offset after it.
pub(crate) fn parse_iso_date(text: &[u8]) -> Option<i64> {
    let mut at = 0;
    let year = digits(text, &mut at, 4)?;
    if at >= text.len() || text[at] != b'-' {
        return None;
    }
    at += 1;
    let month = digits(text, &mut at, 2)?;
    if at >= text.len() || text[at] != b'-' {
        return None;
    }
    at += 1;
    let day = digits(text, &mut at, 2)?;
    if at >= text.len() || (text[at] != b'T' && text[at] != b' ') {
        return None;
    }
    at += 1;
    let hour = digits(text, &mut at, 2)?;
    if at >= text.len() || text[at] != b':' {
        return None;
    }
    at += 1;
    let minute = digits(text, &mut at, 2)?;

    let mut second = 0;
    let mut millisecond: i64 = 0;
    if at < text.len() && text[at] == b':' {
        at += 1;
        second = digits(text, &mut at, 2)?;
        if at < text.len() && (text[at] == b'.' || text[at] == b',') {
            at += 1;
            let mut scale = 100;
            if at >= text.len() || !text[at].is_ascii_digit() {
                return None;
            }
            while at < text.len() && text[at].is_ascii_digit() {
                millisecond += i64::from(text[at] - b'0') * scale;
                scale /= 10;
                at += 1;
            }
        }
    }

    if !(1..=12).contains(&month) || !(1..=31).contains(&day) || hour > 23 || minute > 59 || second > 59 {
        return None;
    }

    // SAFETY: a zeroed tm is a valid one.
    let mut fields: libc::tm = unsafe { std::mem::zeroed() };
    fields.tm_year = year - 1900;
    fields.tm_mon = month - 1;
    fields.tm_mday = day;
    fields.tm_hour = hour;
    fields.tm_min = minute;
    fields.tm_sec = second;

    let seconds: i64 = if at == text.len() {
        fields.tm_isdst = -1;
        // SAFETY: a filled tm of our own.
        unsafe { libc::mktime(&mut fields) }
    } else if text[at] == b'Z' && at + 1 == text.len() {
        // SAFETY: as above.
        unsafe { libc::timegm(&mut fields) }
    } else if text[at] == b'+' || text[at] == b'-' {
        let sign = if text[at] == b'-' { -1 } else { 1 };
        at += 1;
        let offset_hours = digits(text, &mut at, 2)?;
        if at < text.len() && text[at] == b':' {
            at += 1;
        }
        let offset_minutes = if at < text.len() { digits(text, &mut at, 2)? } else { 0 };
        if at != text.len() {
            return None;
        }
        // SAFETY: as above.
        let utc = unsafe { libc::timegm(&mut fields) };
        utc - i64::from(sign * (offset_hours * 3600 + offset_minutes * 60))
    } else {
        return None;
    };
    Some(seconds * 1000 + millisecond)
}

/// A file in a trash, up to a size no trash file needs. A volume's trash is
/// the medium's to fill: a pipe there, or a link to a device, would block or
/// never end.
pub fn read_trash_file(path: &[u8]) -> Option<Vec<u8>> {
    const LIMIT: usize = 1024 * 1024;
    let c = c_path(path);
    let fd: Fd = open(&c, libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC, 0);
    if fd.value() < 0 || !fstat(fd.value()).is_some_and(|st| is_reg(&st)) {
        return None;
    }
    let mut contents = Vec::new();
    let mut buffer = [0u8; 16384];
    while contents.len() < LIMIT {
        let wanted = buffer.len().min(LIMIT - contents.len());
        // SAFETY: our descriptor and buffer.
        let size = unsafe { libc::read(fd.value(), buffer.as_mut_ptr().cast(), wanted) };
        if size < 0 && errno() == libc::EINTR {
            continue;
        }
        if size < 0 {
            return None;
        }
        if size == 0 {
            break;
        }
        contents.extend_from_slice(&buffer[..size as usize]);
    }
    Some(contents)
}

/// Where an item at the top of a trash was trashed from and when.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TrashInfo {
    /// Absolute; empty when the info file names no usable path, or in a
    /// volume's trash one outside the volume.
    pub path: Vec<u8>,
    /// Milliseconds since the epoch of the local time the file gives.
    pub deletion_time: Option<i64>,
}

fn is_space(c: u8) -> bool {
    matches!(c, b' ' | b'\t' | b'\n' | b'\r' | 0x0b | 0x0c)
}

pub(crate) fn trimmed(line: &[u8]) -> &[u8] {
    let start = line.iter().position(|&c| !is_space(c)).unwrap_or(line.len());
    let end = line.iter().rposition(|&c| !is_space(c)).map_or(start, |end| end + 1);
    &line[start..end.max(start)]
}

/// The info file of the item `name` at the top of `trash`; nothing when it
/// cannot be read.
pub fn read_trash_info(trash: &TrashDirectory, name: &[u8]) -> Option<TrashInfo> {
    let mut path = concat(&trash.path, b"/info/");
    path.extend_from_slice(name);
    path.extend_from_slice(b".trashinfo");
    let contents = read_trash_file(&path)?;
    let mut info = TrashInfo::default();
    let mut group = false;
    for raw in contents.split(|&c| c == b'\n') {
        let line = trimmed(raw);
        if line.first() == Some(&b'[') {
            group = line == b"[Trash Info]";
        } else if group && line.starts_with(b"Path=") {
            info.path = resolved_path(trash, &percent_decoded(&line[5..]));
        } else if group && line.starts_with(b"DeletionDate=") {
            info.deletion_time = parse_iso_date(&line[13..]);
        }
    }
    Some(info)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_dates_and_mount_points() {
        assert_eq!(parse_iso_date(b"2026-01-02T03:04:05Z"), Some(1767323045000));
        assert_eq!(parse_iso_date(b"2026-01-02T03:04:05.5Z"), Some(1767323045500));
        assert_eq!(parse_iso_date(b"2026-01-02T03:04:05+01:00"), Some(1767323045000 - 3600000));
        assert_eq!(parse_iso_date(b"2026-01-02T03:04:05+0100"), Some(1767323045000 - 3600000));
        assert_eq!(parse_iso_date(b"2026-13-02T03:04:05Z"), None);
        assert_eq!(parse_iso_date(b"2026-01-02T03:04:05x"), None);
        assert_eq!(unescape_mount_point(b"/media/a\\040b\\134"), b"/media/a b\\");
        assert!(holds_no_trash(b"/run/user/1000", "ext4"));
        assert!(!holds_no_trash(b"/run/media/u/stick", "vfat"));
        assert!(holds_no_trash(b"/data", "tmpfs"));
        assert_eq!(trimmed(b"  a b \r"), b"a b");
        assert_eq!(trimmed(b"   "), b"");
    }
}
