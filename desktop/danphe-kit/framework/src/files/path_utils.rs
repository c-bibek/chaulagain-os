// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Paths as bytes: the kernel takes any bytes but NUL, so nothing here
//! assumes UTF-8.

use std::ffi::{CStr, CString, OsStr, OsString};
use std::os::unix::ffi::{OsStrExt, OsStringExt};

pub(crate) fn bytes(text: &OsStr) -> &[u8] {
    text.as_bytes()
}

pub(crate) fn os(bytes: Vec<u8>) -> OsString {
    OsString::from_vec(bytes)
}

pub(crate) fn os_str(bytes: &[u8]) -> &OsStr {
    OsStr::from_bytes(bytes)
}

/// The path with no repeated slashes, "." or "..", nor a trailing slash;
/// "." for one that cleans to nothing.
pub(crate) fn clean_path(path: &[u8]) -> Vec<u8> {
    if path.is_empty() {
        return Vec::new();
    }
    let absolute = path[0] == b'/';
    let mut parts: Vec<&[u8]> = Vec::new();
    for part in path.split(|&c| c == b'/') {
        if part.is_empty() || part == b"." {
        } else if part == b".." {
            if parts.last().is_some_and(|last| *last != b"..") {
                parts.pop();
            } else if !absolute {
                parts.push(part);
            }
        } else {
            parts.push(part);
        }
    }
    let mut result = if absolute { b"/".to_vec() } else { Vec::new() };
    for (i, part) in parts.iter().enumerate() {
        if i > 0 {
            result.push(b'/');
        }
        result.extend_from_slice(part);
    }
    if result.is_empty() { b".".to_vec() } else { result }
}

pub(crate) fn current_directory() -> Vec<u8> {
    std::env::current_dir().map(|path| path.into_os_string().into_vec()).unwrap_or_default()
}

/// The path made absolute against the working directory, then cleaned.
pub(crate) fn absolute_file_path(path: &[u8]) -> Vec<u8> {
    if path.first() == Some(&b'/') {
        return clean_path(path);
    }
    let mut full = current_directory();
    full.push(b'/');
    full.extend_from_slice(path);
    clean_path(&full)
}

/// What follows the last slash.
pub(crate) fn file_name_of(path: &[u8]) -> &[u8] {
    match path.iter().rposition(|&c| c == b'/') {
        Some(slash) => &path[slash + 1..],
        None => path,
    }
}

/// The absolute folder the path names a file in.
pub(crate) fn absolute_path_of(path: &[u8]) -> Vec<u8> {
    let full = if path.first() == Some(&b'/') {
        path.to_vec()
    } else {
        let mut full = current_directory();
        full.push(b'/');
        full.extend_from_slice(path);
        full
    };
    let slash = full.iter().rposition(|&c| c == b'/').unwrap_or(0);
    if slash == 0 {
        return b"/".to_vec();
    }
    clean_path(&full[..slash])
}

/// The path with links and dots resolved; empty when it does not exist.
pub(crate) fn canonical_path(path: &[u8]) -> Vec<u8> {
    let Ok(path) = CString::new(path) else { return Vec::new() };
    // SAFETY: a terminated path; realpath allocates the result, freed below.
    let resolved = unsafe { libc::realpath(path.as_ptr(), std::ptr::null_mut()) };
    if resolved.is_null() {
        return Vec::new();
    }
    // SAFETY: realpath returned a terminated string of its own.
    let result = unsafe { CStr::from_ptr(resolved) }.to_bytes().to_vec();
    // SAFETY: allocated by realpath.
    unsafe { libc::free(resolved.cast()) };
    result
}

/// `name` in `directory`, with one slash between them.
pub(crate) fn joined(directory: &[u8], name: &[u8]) -> Vec<u8> {
    let mut result = directory.to_vec();
    if directory.last() != Some(&b'/') {
        result.push(b'/');
    }
    result.extend_from_slice(name);
    result
}

/// `a` then `b`.
pub(crate) fn concat(a: &[u8], b: &[u8]) -> Vec<u8> {
    let mut result = Vec::with_capacity(a.len() + b.len());
    result.extend_from_slice(a);
    result.extend_from_slice(b);
    result
}

/// A path as the C library takes it; a NUL inside makes it empty.
pub(crate) fn c_path(path: &[u8]) -> CString {
    CString::new(path).unwrap_or_default()
}

/// Creates every missing folder on the way; errno says why it failed.
pub(crate) fn make_path(path: &[u8]) -> bool {
    let clean = clean_path(path);
    let mut slash = clean.iter().skip(1).position(|&c| c == b'/').map(|p| p + 1);
    loop {
        let part = match slash {
            Some(slash) => &clean[..slash],
            None => &clean[..],
        };
        let c = c_path(part);
        // SAFETY: a terminated path.
        if unsafe { libc::mkdir(c.as_ptr(), 0o777) } != 0 && crate::files::error::errno() != libc::EEXIST {
            return false;
        }
        match slash {
            Some(at) => slash = clean[at + 1..].iter().position(|&c| c == b'/').map(|p| p + at + 1),
            None => break,
        }
    }
    is_directory(&clean)
}

pub(crate) fn stat(path: &[u8]) -> Option<libc::stat> {
    let c = c_path(path);
    // SAFETY: a terminated path and a stat buffer of our own.
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    (unsafe { libc::stat(c.as_ptr(), &mut st) } == 0).then_some(st)
}

pub(crate) fn lstat(path: &[u8]) -> Option<libc::stat> {
    let c = c_path(path);
    // SAFETY: as above.
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    (unsafe { libc::lstat(c.as_ptr(), &mut st) } == 0).then_some(st)
}

pub(crate) fn is_directory(path: &[u8]) -> bool {
    stat(path).is_some_and(|st| st.st_mode & libc::S_IFMT == libc::S_IFDIR)
}

pub(crate) fn access(path: &[u8], mode: i32) -> bool {
    let c = c_path(path);
    // SAFETY: a terminated path.
    unsafe { libc::access(c.as_ptr(), mode) == 0 }
}

/// The time a stat gives, in milliseconds since the epoch.
pub(crate) fn milliseconds(seconds: i64, nanoseconds: i64) -> i64 {
    seconds * 1000 + nanoseconds / 1_000_000
}

pub(crate) fn modified_ms(st: &libc::stat) -> i64 {
    milliseconds(st.st_mtime, st.st_mtime_nsec)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cleans_paths_as_text() {
        assert_eq!(clean_path(b"/a//b/./c/../d/"), b"/a/b/d");
        assert_eq!(clean_path(b"/.."), b"/");
        assert_eq!(clean_path(b"a/../.."), b"..");
        assert_eq!(clean_path(b"./"), b".");
        assert_eq!(absolute_path_of(b"/a"), b"/");
        assert_eq!(absolute_path_of(b"/a/b/"), b"/a/b");
        assert_eq!(absolute_path_of(b"/a/b"), b"/a");
        assert_eq!(file_name_of(b"/a/b"), b"b");
        assert_eq!(joined(b"/", b"x"), b"/x");
        assert_eq!(joined(b"/a", b"x"), b"/a/x");
    }
}
