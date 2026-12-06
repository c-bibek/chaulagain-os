// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Users and groups from the system's account database: /etc/passwd and
//! /etc/group, or whatever else the name service is set up to ask.

use std::ffi::{CStr, CString, OsStr};
use std::mem::MaybeUninit;
use std::os::unix::ffi::OsStrExt;
use std::path::PathBuf;

/// One account, as the database has it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct User {
    pub name: String,
    pub uid: u32,
    /// The user's own group.
    pub gid: u32,
    pub home: PathBuf,
}

/// The real user id of this process.
pub fn current_uid() -> u32 {
    // SAFETY: getuid has no preconditions and cannot fail.
    unsafe { libc::getuid() }
}

/// The real group id of this process.
pub fn current_gid() -> u32 {
    // SAFETY: getgid has no preconditions and cannot fail.
    unsafe { libc::getgid() }
}

/// The effective user id: 0 when the process may do what root may.
pub fn effective_uid() -> u32 {
    // SAFETY: geteuid has no preconditions and cannot fail.
    unsafe { libc::geteuid() }
}

/// The account with that user id.
pub fn user_by_id(uid: u32) -> Option<User> {
    let mut entry = MaybeUninit::<libc::passwd>::uninit();
    let found = with_buffer(|buffer, result: &mut *mut libc::passwd| {
        // SAFETY: `entry`, the buffer and `result` are valid for writes;
        // getpwuid_r fills `entry` with pointers into the buffer only.
        unsafe { libc::getpwuid_r(uid, entry.as_mut_ptr(), buffer.as_mut_ptr(), buffer.len(), result) }
    })?;
    // SAFETY: `found` points at `entry`, which getpwuid_r filled, and its
    // strings into the buffer that `with_buffer` still holds.
    let entry = unsafe { &*found.entry };
    let bytes = |pointer: *const libc::c_char| {
        // SAFETY: the database's strings are NUL-terminated; null is allowed.
        (!pointer.is_null()).then(|| unsafe { CStr::from_ptr(pointer) }.to_bytes())
    };
    Some(User {
        name: String::from_utf8_lossy(bytes(entry.pw_name).unwrap_or_default()).into_owned(),
        uid: entry.pw_uid,
        gid: entry.pw_gid,
        home: PathBuf::from(OsStr::from_bytes(bytes(entry.pw_dir)?)),
    })
}

/// The id of the group with that name.
pub fn group_id(name: &str) -> Option<u32> {
    let name = CString::new(name).ok()?;
    let mut entry = MaybeUninit::<libc::group>::uninit();
    let found = with_buffer(|buffer, result: &mut *mut libc::group| {
        // SAFETY: as in user_by_id; `name` is NUL-terminated.
        unsafe { libc::getgrnam_r(name.as_ptr(), entry.as_mut_ptr(), buffer.as_mut_ptr(), buffer.len(), result) }
    })?;
    // SAFETY: `found` points at `entry`, which getgrnam_r filled.
    Some(unsafe { (*found.entry).gr_gid })
}

// What a lookup found, with the buffer its strings point into.
struct Found<T> {
    entry: *mut T,
    _buffer: Vec<libc::c_char>,
}

// Runs a reentrant lookup with a buffer that grows until the entry fits.
fn with_buffer<T>(
    mut lookup: impl FnMut(&mut [libc::c_char], &mut *mut T) -> libc::c_int,
) -> Option<Found<T>> {
    let mut buffer = vec![0 as libc::c_char; 16384];
    loop {
        let mut result: *mut T = std::ptr::null_mut();
        match lookup(&mut buffer, &mut result) {
            0 if result.is_null() => return None,
            0 => return Some(Found { entry: result, _buffer: buffer }),
            libc::ERANGE if buffer.len() < 1 << 24 => buffer.resize(buffer.len() * 2, 0),
            _ => return None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_root_and_its_group() {
        let root = user_by_id(0).expect("root has an account");
        assert_eq!(root.name, "root");
        assert_eq!(root.gid, 0);
        assert_eq!(group_id("root"), Some(0));
        assert_eq!(group_id("danphe-no-such-group"), None);
        assert_eq!(group_id("bad\0name"), None);
    }

    #[test]
    fn finds_this_process_user() {
        let user = user_by_id(current_uid()).expect("the test runs as a known user");
        assert_eq!(user.uid, current_uid());
    }
}
