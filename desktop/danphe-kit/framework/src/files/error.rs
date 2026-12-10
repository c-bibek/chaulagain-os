// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Why a file operation failed: an errno value, the path it failed on and
//! a message for people.

use std::ffi::{CStr, OsString};
use std::fmt;

/// A failure: what the C library's error number says, on which path. The
/// message is the C library's own text for the number unless one says more.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Error {
    /// An errno value; 0 for none.
    pub code: i32,
    pub path: OsString,
    pub message: String,
}

/// The C library's text for an error number, in the session's language.
pub fn error_message(code: i32) -> String {
    let mut buffer = [0 as libc::c_char; 256];
    // SAFETY: the buffer and its size; the XSI strerror_r writes a
    // terminated string into it.
    let result = unsafe { libc::strerror_r(code, buffer.as_mut_ptr(), buffer.len()) };
    if result != 0 {
        return format!("Unknown error {code}");
    }
    // SAFETY: terminated by strerror_r.
    unsafe { CStr::from_ptr(buffer.as_ptr()) }.to_string_lossy().into_owned()
}

impl Error {
    /// With the C library's message for `code`.
    pub fn new(code: i32, path: impl Into<OsString>) -> Error {
        Error { code, path: path.into(), message: error_message(code) }
    }

    /// With a message that says more than the code's own.
    pub fn with_message(code: i32, path: impl Into<OsString>, message: impl Into<String>) -> Error {
        Error { code, path: path.into(), message: message.into() }
    }

    /// The error the last failed system call left, on `path`.
    pub fn last(path: impl Into<OsString>) -> Error {
        Error::new(errno(), path)
    }

    /// Whether there is an error at all.
    pub fn is_set(&self) -> bool {
        self.code != 0
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Error {}

/// The thread's errno.
pub(crate) fn errno() -> i32 {
    std::io::Error::last_os_error().raw_os_error().unwrap_or(0)
}

pub(crate) fn set_errno(code: i32) {
    // SAFETY: the thread's own errno.
    unsafe { *libc::__errno_location() = code };
}

/// A file operation's outcome.
pub type Result<T> = std::result::Result<T, Error>;
