// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Starting a program on its own: in a session of its own, with exactly
//! the environment given, and without the session's protection from the
//! out-of-memory killer.

use std::ffi::{CStr, CString, OsStr};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::ffi::{OsStrExt, OsStringExt};

use danphe_base::event_loop::{EventLoop, READABLE};

use crate::environment::{Environment, environment_entries};

/// Takes the oom_score_adj value in the file at `path` back to 0 when it is
/// below, and never lowers it. Async-signal-safe, for between fork and exec.
pub fn drop_oom_protection(path: &CStr) {
    // SAFETY: plain system calls on a NUL-terminated path and stack buffers.
    unsafe {
        let input = libc::open(path.as_ptr(), libc::O_RDONLY | libc::O_CLOEXEC);
        if input < 0 {
            return;
        }
        let mut value = [0u8; 16];
        let length = libc::read(input, value.as_mut_ptr().cast(), value.len());
        libc::close(input);
        if length <= 0 || value[0] != b'-' {
            return;
        }
        let output = libc::open(path.as_ptr(), libc::O_WRONLY | libc::O_TRUNC | libc::O_CLOEXEC);
        if output < 0 {
            return;
        }
        libc::write(output, b"0".as_ptr().cast(), 1);
        libc::close(output);
    }
}

// Collects the program's end so it never lingers as a zombie: on the
// thread's loop when it has one, else on a thread of its own.
fn reap(pid: libc::pid_t) {
    // SAFETY: a plain system call; the descriptor returned is owned below.
    let pidfd = unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0) } as i32;
    if pidfd < 0 {
        return;
    }
    // SAFETY: pidfd_open returned a new descriptor of ours.
    let pidfd = unsafe { OwnedFd::from_raw_fd(pidfd) };
    let ended = |fd: i32, options: i32| {
        // SAFETY: a zeroed siginfo for waitid to fill.
        let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
        // SAFETY: a pidfd of ours and a live siginfo.
        let result = unsafe { libc::waitid(libc::P_PIDFD, fd as libc::id_t, &mut info, libc::WEXITED | options) };
        // SAFETY: waitid filled the siginfo when it succeeded.
        result != 0 || unsafe { info.si_pid() } != 0
    };
    if let Some(event_loop) = EventLoop::current() {
        let fd = pidfd.as_raw_fd();
        let watch = std::rc::Rc::new(std::cell::Cell::new(None));
        let id = {
            let watch = watch.clone();
            let event_loop_for_watch = event_loop.clone();
            let mut pidfd = Some(pidfd);
            event_loop.watch(fd, READABLE, move |_| {
                if !ended(fd, libc::WNOHANG) {
                    return;
                }
                if let Some(id) = watch.take() {
                    event_loop_for_watch.unwatch(id);
                }
                drop(pidfd.take());
            })
        };
        if let Ok(id) = id {
            watch.set(Some(id));
        }
        return;
    }
    std::thread::spawn(move || while !ended(pidfd.as_raw_fd(), 0) {});
}

/// Runs `command` (the program, looked up on this process's PATH, and its
/// arguments) in `working_directory` (this process's when empty), in a
/// session of its own with exactly `environment`. It starts with default
/// signal handlers and no signal blocked, and leaves this process's
/// protection from the out-of-memory killer behind. The program's id, or
/// -1 when it cannot be started.
pub fn start_detached<S: AsRef<OsStr>>(command: &[S], working_directory: &str, environment: &Environment) -> i32 {
    if command.first().is_none_or(|program| program.as_ref().is_empty()) {
        return -1;
    }
    let Ok(arguments) =
        command.iter().map(|argument| CString::new(argument.as_ref().as_bytes())).collect::<Result<Vec<_>, _>>()
    else {
        return -1;
    };
    let Ok(entries) =
        environment_entries(environment).into_iter().map(|entry| CString::new(entry.into_vec())).collect::<Result<Vec<_>, _>>()
    else {
        return -1;
    };
    let directory = if working_directory.is_empty() {
        None
    } else {
        match CString::new(working_directory) {
            Ok(directory) => Some(directory),
            Err(_) => return -1,
        }
    };
    let mut argv: Vec<*const libc::c_char> = arguments.iter().map(|argument| argument.as_ptr()).collect();
    argv.push(std::ptr::null());
    let mut envp: Vec<*const libc::c_char> = entries.iter().map(|entry| entry.as_ptr()).collect();
    envp.push(std::ptr::null());
    let oom_score = c"/proc/self/oom_score_adj";
    let signals = libc::SIGRTMAX() + 1;

    // Carries the errno of a failed start; a successful exec closes it.
    let mut failure = [0i32; 2];
    // SAFETY: a two-descriptor array.
    if unsafe { libc::pipe2(failure.as_mut_ptr(), libc::O_CLOEXEC) } != 0 {
        return -1;
    }
    // SAFETY: the child makes only async-signal-safe calls until it execs
    // or exits: this process may have threads.
    let pid = unsafe { libc::fork() };
    if pid == 0 {
        // SAFETY: async-signal-safe calls on data prepared before the fork.
        unsafe {
            libc::close(failure[0]);
            let mut defaults: libc::sigaction = std::mem::zeroed();
            defaults.sa_sigaction = libc::SIG_DFL;
            for signal in 1..signals {
                libc::sigaction(signal, &defaults, std::ptr::null_mut());
            }
            let mut none: libc::sigset_t = std::mem::zeroed();
            libc::sigemptyset(&mut none);
            libc::sigprocmask(libc::SIG_SETMASK, &none, std::ptr::null_mut());
            libc::setsid();
            drop_oom_protection(oom_score);
            if directory.as_ref().is_none_or(|directory| libc::chdir(directory.as_ptr()) == 0) {
                libc::execvpe(argv[0], argv.as_ptr(), envp.as_ptr());
            }
            let error = *libc::__errno_location();
            libc::write(failure[1], (&error as *const i32).cast(), std::mem::size_of::<i32>());
            libc::_exit(127);
        }
    }
    // SAFETY: the write end is ours, and closed once.
    unsafe { libc::close(failure[1]) };
    // SAFETY: the read end is ours from here.
    let failure = unsafe { OwnedFd::from_raw_fd(failure[0]) };
    if pid < 0 {
        return -1;
    }

    let mut error = 0i32;
    let length = loop {
        // SAFETY: reads at most an i32 into one.
        let length = unsafe {
            libc::read(failure.as_raw_fd(), (&mut error as *mut i32).cast(), std::mem::size_of::<i32>())
        };
        if length >= 0 || std::io::Error::last_os_error().raw_os_error() != Some(libc::EINTR) {
            break length;
        }
    };
    drop(failure);
    if length > 0 {
        // SAFETY: waits for our own child.
        while unsafe { libc::waitpid(pid, std::ptr::null_mut(), 0) } < 0
            && std::io::Error::last_os_error().raw_os_error() == Some(libc::EINTR)
        {}
        return -1;
    }
    reap(pid);
    pid
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn protection_is_dropped_and_never_lowered() {
        let folder = tempfile::tempdir().unwrap();
        let file = |name: &str| folder.path().join(name);
        let path = |name: &str| CString::new(file(name).to_str().unwrap()).unwrap();
        std::fs::write(file("score"), "-900\n").unwrap();
        drop_oom_protection(&path("score"));
        assert_eq!(std::fs::read_to_string(file("score")).unwrap(), "0");

        std::fs::write(file("zero"), "0\n").unwrap();
        std::fs::write(file("raised"), "300\n").unwrap();
        drop_oom_protection(&path("zero"));
        drop_oom_protection(&path("raised"));
        assert_eq!(std::fs::read_to_string(file("zero")).unwrap(), "0\n");
        assert_eq!(std::fs::read_to_string(file("raised")).unwrap(), "300\n");

        drop_oom_protection(&path("missing"));
        assert!(!file("missing").exists());
    }
}
