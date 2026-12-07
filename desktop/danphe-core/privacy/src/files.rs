// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Small file helpers the switches share.

use std::ffi::{CString, OsStr, OsString};
use std::fs::{File, OpenOptions};
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

/// `directory` + "/" + `name`, as text: a directory given with a slash at
/// its end keeps it.
pub(crate) fn child(directory: &Path, name: impl AsRef<OsStr>) -> PathBuf {
    let mut path = OsString::from(directory.as_os_str());
    path.push("/");
    path.push(name);
    path.into()
}

/// Whether the file exists, as access(2) with F_OK sees it.
pub(crate) fn exists(path: &Path) -> bool {
    let Ok(path) = CString::new(path.as_os_str().as_bytes()) else {
        return false;
    };
    // SAFETY: `path` is a C string living through the call.
    unsafe { libc::access(path.as_ptr(), libc::F_OK) == 0 }
}

/// Opens the file for writing, made with `mode` (less the umask) when
/// missing and emptied when there.
pub(crate) fn create(path: &Path, mode: u32) -> io::Result<File> {
    OpenOptions::new().write(true).create(true).truncate(true).mode(mode).open(path)
}

/// The file's contents without ASCII white space at either end; nothing
/// when it cannot be read.
pub(crate) fn read_trimmed(path: &Path) -> Vec<u8> {
    let contents = std::fs::read(path).unwrap_or_default();
    let space = |c: &u8| matches!(c, b' ' | b'\t' | b'\n' | b'\x0b' | b'\x0c' | b'\r');
    let start = contents.iter().position(|c| !space(c)).unwrap_or(contents.len());
    let end = contents.iter().rposition(|c| !space(c)).map_or(start, |end| end + 1);
    contents[start..end].to_vec()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trims_attribute_text() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("value");
        assert_eq!(read_trimmed(&path), b"");
        std::fs::write(&path, " 0e\n").unwrap();
        assert_eq!(read_trimmed(&path), b"0e");
        std::fs::write(&path, "\n\x0b \n").unwrap();
        assert_eq!(read_trimmed(&path), b"");
        assert_eq!(child(Path::new("/sys/"), "bus"), Path::new("/sys//bus"));
    }
}
