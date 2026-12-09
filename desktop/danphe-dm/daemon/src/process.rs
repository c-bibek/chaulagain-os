// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Starting programs: each starts with default signal handling and no
//! signal blocked, whatever the daemon changed, and with the daemon's
//! environment; only standard input, output and error are passed on.

use std::cell::Cell;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::process::{Command, Stdio};
use std::rc::Rc;

use danphe_base::EventLoop;
use danphe_base::event_loop::READABLE;

// The signals, as the C library numbers them (NSIG).
const SIGNALS: libc::c_int = 65;

// In the child, between fork and exec: system calls only.
fn reset_signals() {
    // SAFETY: sigaction and sigprocmask are async-signal-safe; the structures are ours.
    unsafe {
        let mut defaults: libc::sigaction = std::mem::zeroed();
        defaults.sa_sigaction = libc::SIG_DFL;
        for signal in 1..SIGNALS {
            libc::sigaction(signal, &defaults, std::ptr::null_mut());
        }
        let mut none: libc::sigset_t = std::mem::zeroed();
        libc::sigemptyset(&mut none);
        libc::sigprocmask(libc::SIG_SETMASK, &none, std::ptr::null_mut());
    }
}

// As a program started detached keeps none of the daemon's protection from
// the OOM killer: back to 0 when it was below.
fn drop_oom_protection() {
    const PATH: &std::ffi::CStr = c"/proc/self/oom_score_adj";
    // SAFETY: plain system calls on our own descriptors.
    unsafe {
        let input = libc::open(PATH.as_ptr(), libc::O_RDONLY | libc::O_CLOEXEC);
        if input < 0 {
            return;
        }
        let mut value = [0u8; 16];
        let length = libc::read(input, value.as_mut_ptr().cast(), value.len());
        libc::close(input);
        if length <= 0 || value[0] != b'-' {
            return;
        }
        let output = libc::open(PATH.as_ptr(), libc::O_WRONLY | libc::O_TRUNC | libc::O_CLOEXEC);
        if output < 0 {
            return;
        }
        let _ = libc::write(output, b"0".as_ptr().cast(), 1);
        libc::close(output);
    }
}

pub fn pidfd_open(pid: i32) -> Option<OwnedFd> {
    // SAFETY: a plain system call; the descriptor is ours.
    let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0) } as libc::c_int;
    // SAFETY: a new descriptor nobody else owns.
    (fd >= 0).then(|| unsafe { OwnedFd::from_raw_fd(fd) })
}

pub fn pidfd_send_signal(pidfd: &OwnedFd, signal: libc::c_int) -> bool {
    // SAFETY: a plain system call on our own descriptor.
    unsafe { libc::syscall(libc::SYS_pidfd_send_signal, pidfd.as_raw_fd(), signal, std::ptr::null::<u8>(), 0) == 0 }
}

/// The status of the program `pidfd` is for once it has finished, and
/// whether a signal ended it; none while it runs.
pub fn reap(pidfd: &OwnedFd, block: bool) -> Option<(i32, bool)> {
    // SAFETY: waits on our own child; the structure is ours.
    unsafe {
        let mut info: libc::siginfo_t = std::mem::zeroed();
        let flags = libc::WEXITED | if block { 0 } else { libc::WNOHANG };
        loop {
            let result = libc::waitid(libc::P_PIDFD, pidfd.as_raw_fd() as libc::id_t, &mut info, flags);
            if result != 0 {
                if io::Error::last_os_error().raw_os_error() == Some(libc::EINTR) {
                    continue;
                }
                return None;
            }
            break;
        }
        if info.si_pid() == 0 {
            return None;
        }
        let crashed = info.si_code == libc::CLD_KILLED || info.si_code == libc::CLD_DUMPED;
        Some((info.si_status(), crashed))
    }
}

/// A program started with pipes to its standard input and from its
/// standard output; its standard error is the daemon's.
pub struct Piped {
    pub pid: i32,
    pub pidfd: OwnedFd,
    pub stdin: OwnedFd,
    pub stdout: OwnedFd,
}

pub fn start_piped(program: &str) -> io::Result<Piped> {
    let mut command = Command::new(program);
    command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::inherit());
    // SAFETY: the closure only makes async-signal-safe system calls.
    unsafe {
        command.pre_exec(|| {
            reset_signals();
            Ok(())
        });
    }
    let mut child = command.spawn()?;
    let pid = child.id() as i32;
    let (Some(stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
        return Err(io::ErrorKind::Other.into());
    };
    let Some(pidfd) = pidfd_open(pid) else {
        let _ = child.kill();
        let _ = child.wait();
        return Err(io::Error::last_os_error());
    };
    let (stdin, stdout): (OwnedFd, OwnedFd) = (stdin.into(), stdout.into());
    for fd in [&stdin, &stdout] {
        // SAFETY: flags on our own descriptors.
        unsafe {
            let flags = libc::fcntl(fd.as_raw_fd(), libc::F_GETFL);
            libc::fcntl(fd.as_raw_fd(), libc::F_SETFL, flags | libc::O_NONBLOCK);
        }
    }
    Ok(Piped { pid, pidfd, stdin, stdout })
}

/// Runs a program to its end with the daemon's output; its exit code, -1
/// when a signal ended it, -2 when it cannot be started.
pub fn execute(program: &str, arguments: &[&str]) -> i32 {
    let mut command = Command::new(program);
    command.args(arguments).stdin(Stdio::piped()).stdout(Stdio::inherit()).stderr(Stdio::inherit());
    // SAFETY: as above.
    unsafe {
        command.pre_exec(|| {
            reset_signals();
            Ok(())
        });
    }
    let Ok(mut child) = command.spawn() else { return -2 };
    // Nothing to read: the end of input at once.
    drop(child.stdin.take());
    loop {
        match child.wait() {
            Ok(status) => return if status.signal().is_some() { -1 } else { status.code().unwrap_or(-1) },
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => return -1,
        }
    }
}

/// Starts a program in a session of its own, with the daemon's standard
/// input, output and error and without its OOM protection, and reaps it
/// when it ends.
pub fn start_detached(program: &str, arguments: &[&str]) {
    let mut command = Command::new(program);
    command.args(arguments).stdin(Stdio::inherit()).stdout(Stdio::inherit()).stderr(Stdio::inherit());
    // SAFETY: as above.
    unsafe {
        command.pre_exec(|| {
            reset_signals();
            libc::setsid();
            drop_oom_protection();
            Ok(())
        });
    }
    let Ok(child) = command.spawn() else { return };
    let Some(pidfd) = pidfd_open(child.id() as i32) else { return };
    let Some(event_loop) = EventLoop::current() else { return };
    let watch = Rc::new(Cell::new(None));
    let pidfd = Rc::new(pidfd);
    let (w, fd, me) = (watch.clone(), pidfd.clone(), event_loop.clone());
    let id = event_loop.watch(pidfd.as_raw_fd(), READABLE, move |_| {
        if reap(&fd, false).is_none() {
            return;
        }
        if let Some(id) = w.take() {
            me.unwatch(id);
        }
    });
    if let Ok(id) = id {
        watch.set(Some(id));
    }
}
