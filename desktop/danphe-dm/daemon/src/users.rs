// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Accounts by name, as the name service has them.

use std::ffi::{CStr, CString};
use std::mem::MaybeUninit;

/// The user id of the account called `name` (the bytes up to a NUL).
pub fn uid_of(name: &[u8]) -> Option<u32> {
    let end = name.iter().position(|&c| c == 0).unwrap_or(name.len());
    let name = CString::new(&name[..end]).ok()?;
    let mut buffer = vec![0 as libc::c_char; 16384];
    loop {
        let mut entry = MaybeUninit::<libc::passwd>::uninit();
        let mut result: *mut libc::passwd = std::ptr::null_mut();
        // SAFETY: the entry, buffer and result are valid for writes.
        let status = unsafe {
            libc::getpwnam_r(name.as_ptr(), entry.as_mut_ptr(), buffer.as_mut_ptr(), buffer.len(), &mut result)
        };
        match status {
            0 if result.is_null() => return None,
            // SAFETY: getpwnam_r filled the entry.
            0 => return Some(unsafe { (*result).pw_uid }),
            libc::ERANGE if buffer.len() < 1 << 24 => buffer.resize(buffer.len() * 2, 0),
            _ => return None,
        }
    }
}

/// The name of the account with that user id.
pub fn name_of(uid: u32) -> Option<String> {
    let mut buffer = vec![0 as libc::c_char; 16384];
    loop {
        let mut entry = MaybeUninit::<libc::passwd>::uninit();
        let mut result: *mut libc::passwd = std::ptr::null_mut();
        // SAFETY: as above.
        let status =
            unsafe { libc::getpwuid_r(uid, entry.as_mut_ptr(), buffer.as_mut_ptr(), buffer.len(), &mut result) };
        match status {
            0 if result.is_null() => return None,
            0 => {
                // SAFETY: the entry's strings point into the buffer.
                let name = unsafe { (*result).pw_name };
                if name.is_null() {
                    return None;
                }
                return Some(String::from_utf8_lossy(unsafe { CStr::from_ptr(name) }.to_bytes()).into_owned());
            }
            libc::ERANGE if buffer.len() < 1 << 24 => buffer.resize(buffer.len() * 2, 0),
            _ => return None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_root_both_ways() {
        assert_eq!(uid_of(b"root"), Some(0));
        assert_eq!(name_of(0).as_deref(), Some("root"));
        assert_eq!(uid_of(b"no-such-user-dm-test"), None);
        assert_eq!(uid_of(b""), None);
    }
}
