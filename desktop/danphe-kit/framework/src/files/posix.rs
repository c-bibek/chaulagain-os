// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The system calls the operations make, relative to open folders so a
//! path swapped for a link halfway cannot redirect them.

use std::ffi::{CStr, CString};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};

use super::error::{Error, Result, errno};
use super::path_utils::{absolute_path_of, clean_path, file_name_of, os};

/// A descriptor that closes when it goes; -1 for none.
pub(crate) struct Fd(pub RawFd);

impl Fd {
    pub fn value(&self) -> RawFd {
        self.0
    }
}

impl Drop for Fd {
    fn drop(&mut self) {
        if self.0 >= 0 {
            // SAFETY: our own descriptor.
            unsafe { libc::close(self.0) };
        }
    }
}

/// Fails with errno on `path` when `result` is negative.
pub(crate) fn check(result: i64, path: &[u8]) -> Result<()> {
    if result < 0 { Err(Error::last(os(path.to_vec()))) } else { Ok(()) }
}

/// The path as the kernel takes it: never empty, no NUL.
pub(crate) fn native(path: &[u8]) -> Result<CString> {
    if path.is_empty() {
        return Err(Error::new(libc::EINVAL, os(path.to_vec())));
    }
    CString::new(path).map_err(|_| Error::new(libc::EINVAL, os(path.to_vec())))
}

pub(crate) fn fstatat(folder: RawFd, name: &CStr, flags: i32) -> Option<libc::stat> {
    // SAFETY: a descriptor, a terminated name and a stat buffer of our own.
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    (unsafe { libc::fstatat(folder, name.as_ptr(), &mut st, flags) } == 0).then_some(st)
}

pub(crate) fn fstat(fd: RawFd) -> Option<libc::stat> {
    // SAFETY: as above.
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    (unsafe { libc::fstat(fd, &mut st) } == 0).then_some(st)
}

pub(crate) fn openat(folder: RawFd, name: &CStr, flags: i32, mode: libc::mode_t) -> Fd {
    // SAFETY: a descriptor and a terminated name.
    Fd(unsafe { libc::openat(folder, name.as_ptr(), flags, mode as libc::c_uint) })
}

pub(crate) fn open(path: &CStr, flags: i32, mode: libc::mode_t) -> Fd {
    // SAFETY: a terminated path.
    Fd(unsafe { libc::open(path.as_ptr(), flags, mode as libc::c_uint) })
}

pub(crate) fn is_dir(st: &libc::stat) -> bool {
    st.st_mode & libc::S_IFMT == libc::S_IFDIR
}

pub(crate) fn is_reg(st: &libc::stat) -> bool {
    st.st_mode & libc::S_IFMT == libc::S_IFREG
}

pub(crate) fn is_lnk(st: &libc::stat) -> bool {
    st.st_mode & libc::S_IFMT == libc::S_IFLNK
}

/// The folder a path names an item in, open, and the item's name there.
pub(crate) struct Parent {
    pub fd: Fd,
    pub name: CString,
}

impl Parent {
    pub fn new(path: &[u8]) -> Result<Parent> {
        let folder = native(&absolute_path_of(path))?;
        let fd = open(&folder, libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC, 0);
        let open_error = errno();
        let name = native(file_name_of(path))?;
        if fd.0 < 0 {
            return Err(Error::new(open_error, os(path.to_vec())));
        }
        if name.as_bytes() == b"." || name.as_bytes() == b".." || clean_path(path) == b"/" {
            return Err(Error::new(libc::EINVAL, os(path.to_vec())));
        }
        Ok(Parent { fd, name })
    }
}

/// Calls `visitor` with the name and path of each entry of the open folder
/// but "." and "..", in the order the folder lists them.
pub(crate) fn children(
    fd: RawFd,
    path: &[u8],
    mut visitor: impl FnMut(&CStr, &[u8]) -> Result<()>,
) -> Result<()> {
    // SAFETY: a descriptor and a terminated name.
    let duplicate = unsafe { libc::openat(fd, c".".as_ptr(), libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC) };
    check(duplicate as i64, path)?;
    // SAFETY: the descriptor just opened, which the stream takes over.
    let dir = unsafe { libc::fdopendir(duplicate) };
    if dir.is_null() {
        let error = Error::last(os(path.to_vec()));
        // SAFETY: still ours, as fdopendir failed.
        unsafe { libc::close(duplicate) };
        return Err(error);
    }
    struct Dir(*mut libc::DIR);
    impl Drop for Dir {
        fn drop(&mut self) {
            // SAFETY: the stream opened above.
            unsafe { libc::closedir(self.0) };
        }
    }
    let dir = Dir(dir);

    loop {
        super::error::set_errno(0);
        // SAFETY: the open stream.
        let entry = unsafe { libc::readdir(dir.0) };
        if entry.is_null() {
            let code = errno();
            if code != 0 {
                return Err(Error::new(code, os(path.to_vec())));
            }
            break;
        }
        // SAFETY: readdir's entry, valid until the next call.
        let name = unsafe { CStr::from_ptr((*entry).d_name.as_ptr()) }.to_owned();
        let bytes = name.as_bytes();
        if bytes == b"." || bytes == b".." {
            continue;
        }
        let mut child = path.to_vec();
        child.push(b'/');
        child.extend_from_slice(bytes);
        visitor(&name, &child)?;
    }
    Ok(())
}

/// A descriptor as an owned one, for the standard library.
#[allow(dead_code)]
pub(crate) fn owned(fd: Fd) -> Option<OwnedFd> {
    if fd.0 < 0 {
        return None;
    }
    let raw = fd.0;
    std::mem::forget(fd);
    // SAFETY: a descriptor of ours, given over.
    Some(unsafe { OwnedFd::from_raw_fd(raw) })
}

#[allow(dead_code)]
pub(crate) fn raw(fd: &OwnedFd) -> RawFd {
    fd.as_raw_fd()
}
