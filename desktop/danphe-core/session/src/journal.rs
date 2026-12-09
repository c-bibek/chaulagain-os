// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Journal streams: when the session's errors go to the journal, each
//! program it runs writes on a stream of its own, named after the program,
//! and so does the session itself.

use std::ffi::{CString, c_char, c_int};
use std::io::Write;

use danphe_base::paths;

use crate::process::Process;

const STREAM_SOCKET: &[u8] = b"/run/systemd/journal/stdout";
// syslog(3)'s LOG_INFO.
const LOG_INFO: c_int = 6;

#[link(name = "systemd")]
unsafe extern "C" {
    fn sd_journal_stream_fd(identifier: *const c_char, priority: c_int, level_prefix: c_int) -> c_int;
}

/// Whether standard error is a stream to the journal.
pub fn writes_to_journal() -> bool {
    // SAFETY: a zeroed address for getpeername to fill, of the size given.
    let mut address: libc::sockaddr_un = unsafe { std::mem::zeroed() };
    let mut length = std::mem::size_of::<libc::sockaddr_un>() as libc::socklen_t;
    // SAFETY: as above.
    let result =
        unsafe { libc::getpeername(libc::STDERR_FILENO, (&mut address as *mut libc::sockaddr_un).cast(), &mut length) };
    if result != 0 || address.sun_family != libc::AF_UNIX as libc::sa_family_t {
        return false;
    }
    // As strncmp over the whole path field: equal up to the first NUL.
    let path: Vec<u8> = address.sun_path.iter().map(|&c| c as u8).take_while(|&c| c != 0).collect();
    path == STREAM_SOCKET
}

// A new stream to the journal under `identifier`, or nothing when the
// session's errors don't go to the journal.
fn open_stream(identifier: &str) -> Option<i32> {
    if !writes_to_journal() {
        return None;
    }
    let identifier = CString::new(identifier).ok()?;
    // SAFETY: a NUL-terminated identifier; the descriptor returned is ours.
    let fd = unsafe { sd_journal_stream_fd(identifier.as_ptr(), LOG_INFO, 1) };
    (fd >= 0).then_some(fd)
}

/// Moves the session's own output and errors to a stream of their own
/// under `identifier`, when they go to the journal.
pub fn use_own_journal_stream(identifier: &str) {
    let Some(stream) = open_stream(identifier) else { return };
    let _ = std::io::stdout().flush();
    // SAFETY: plain descriptor calls on descriptors of ours.
    unsafe {
        libc::dup2(stream, libc::STDOUT_FILENO);
        libc::dup2(stream, libc::STDERR_FILENO);
        libc::close(stream);
    }
}

/// Starts a program whose output is forwarded, on a journal stream of its
/// own named after the program, when the session writes to the journal.
pub fn start_with_own_journal_stream(process: &Process, program: &str, arguments: &[String]) -> bool {
    let Some(stream) = open_stream(paths::file_name(program)) else {
        return process.start(program, arguments);
    };
    // SAFETY: duplicates our own standard output and error.
    let (output, errors) = unsafe {
        (libc::fcntl(libc::STDOUT_FILENO, libc::F_DUPFD_CLOEXEC, 10), libc::fcntl(libc::STDERR_FILENO, libc::F_DUPFD_CLOEXEC, 10))
    };
    if output < 0 || errors < 0 {
        // SAFETY: closes only the descriptors made here.
        unsafe {
            if output >= 0 {
                libc::close(output);
            }
            if errors >= 0 {
                libc::close(errors);
            }
            libc::close(stream);
        }
        return process.start(program, arguments);
    }

    // The program inherits the session's output and errors as it starts, so
    // they are the stream only for that moment.
    let _ = std::io::stdout().flush();
    // SAFETY: plain descriptor calls on descriptors of ours.
    unsafe {
        libc::dup2(stream, libc::STDOUT_FILENO);
        libc::dup2(stream, libc::STDERR_FILENO);
    }
    let started = process.start(program, arguments);
    // SAFETY: as above.
    unsafe {
        libc::dup2(output, libc::STDOUT_FILENO);
        libc::dup2(errors, libc::STDERR_FILENO);
        libc::close(output);
        libc::close(errors);
        libc::close(stream);
    }
    started
}
