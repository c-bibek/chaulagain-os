// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Processes: starting a program detached from the runtime, and what
//! /proc says about a process.

use std::ffi::CString;
use std::os::fd::{FromRawFd, OwnedFd};
use std::os::unix::process::CommandExt;
use std::process::Command;

use async_io::Async;
use zbus::Executor;

use crate::environment::Environment;

// The C library's NSIG: the signals are 1 to 64.
const SIGNALS: i32 = 65;

// Takes the oom_score_adj value back to 0 when it is below, and never
// lowers it. Async-signal-safe, for between fork and exec.
fn drop_oom_protection() {
    const PATH: &[u8] = b"/proc/self/oom_score_adj\0";
    // SAFETY: only system calls on a static path and a stack buffer.
    unsafe {
        let input = libc::open(PATH.as_ptr().cast(), libc::O_RDONLY | libc::O_CLOEXEC);
        if input < 0 {
            return;
        }
        let mut value = [0u8; 16];
        let length = libc::read(input, value.as_mut_ptr().cast(), value.len());
        libc::close(input);
        if length <= 0 || value[0] != b'-' {
            return;
        }
        let output = libc::open(PATH.as_ptr().cast(), libc::O_WRONLY | libc::O_TRUNC | libc::O_CLOEXEC);
        if output < 0 {
            return;
        }
        libc::write(output, b"0".as_ptr().cast(), 1);
        libc::close(output);
    }
}

/// Runs `command` (the program, looked up on PATH, and its arguments) in a
/// session of its own with exactly `environment`, its end collected on
/// `executor`. It is an application, so it leaves the session's protection
/// from the out-of-memory killer behind. The program's id, or nothing when
/// it cannot be started.
pub fn start_detached(command: &[String], working_directory: &str, environment: &Environment, executor: &Executor<'static>) -> Option<u32> {
    let (program, arguments) = command.split_first()?;
    if program.is_empty() {
        return None;
    }
    let mut process = Command::new(program);
    process.args(arguments).env_clear().envs(environment);
    if !working_directory.is_empty() {
        process.current_dir(working_directory);
    }
    // SAFETY: the closure makes async-signal-safe system calls only and
    // allocates nothing.
    unsafe {
        process.pre_exec(|| {
            // The program starts with default handlers and no signal
            // blocked, whatever this process changed.
            let mut defaults: libc::sigaction = std::mem::zeroed();
            defaults.sa_sigaction = libc::SIG_DFL;
            for signal in 1..SIGNALS {
                libc::sigaction(signal, &defaults, std::ptr::null_mut());
            }
            let mut none: libc::sigset_t = std::mem::zeroed();
            libc::sigemptyset(&mut none);
            libc::sigprocmask(libc::SIG_SETMASK, &none, std::ptr::null_mut());
            libc::setsid();
            drop_oom_protection();
            Ok(())
        });
    }
    let child = process.spawn().ok()?;
    let pid = child.id();
    // Not waited for here: collected below when it ends.
    drop(child);
    collect_when_ended(pid, executor);
    Some(pid)
}

// Reaps the process when it ends, so it never lingers as a zombie; after
// the runtime, init does it.
fn collect_when_ended(pid: u32, executor: &Executor<'static>) {
    // SAFETY: pidfd_open takes a process id and flags; a descriptor it
    // returns is ours.
    let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, pid as libc::pid_t, 0) } as i32;
    if fd < 0 {
        return;
    }
    // SAFETY: a descriptor just opened and owned by nothing else.
    let Ok(pidfd) = Async::new(unsafe { OwnedFd::from_raw_fd(fd) }) else { return };
    executor
        .spawn(async move {
            use std::os::fd::AsRawFd;
            loop {
                if pidfd.readable().await.is_err() {
                    return;
                }
                // SAFETY: an all-zero siginfo_t is valid; waitid fills it.
                let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
                // SAFETY: a valid pidfd and a writable siginfo_t.
                let result = unsafe {
                    libc::waitid(libc::P_PIDFD, pidfd.as_raw_fd() as libc::id_t, &mut info, libc::WEXITED | libc::WNOHANG)
                };
                // SAFETY: waitid filled the fields si_pid reads, or left them zero.
                if result != 0 || unsafe { info.si_pid() } != 0 {
                    return;
                }
            }
        }, "collect")
        .detach();
}

/// The fields of /proc/<pid>/stat after the program name, which is
/// parenthesised and may itself hold spaces; index 0 is field 3.
fn stat_fields(pid: u32) -> Vec<String> {
    let Ok(stat) = std::fs::read(format!("/proc/{pid}/stat")) else { return Vec::new() };
    let stat = String::from_utf8_lossy(&stat);
    let line = stat.split('\n').next().unwrap_or_default();
    let Some(name_end) = line.rfind(')') else { return Vec::new() };
    if name_end + 2 > line.len() {
        return Vec::new();
    }
    line[name_end + 2..].split_ascii_whitespace().map(str::to_owned).collect()
}

/// Field 4 of /proc/<pid>/stat; 0 when it cannot be read.
pub fn parent_pid(pid: u32) -> u32 {
    stat_fields(pid).get(1).and_then(|field| field.parse().ok()).unwrap_or(0)
}

/// Field 22 of /proc/<pid>/stat, in clock ticks since boot: a recycled pid
/// has a different one. 0 when it cannot be read.
pub fn start_time(pid: u32) -> u64 {
    stat_fields(pid).get(19).and_then(|field| field.parse().ok()).unwrap_or(0)
}

/// Whether the process is there. The runtime collects its children as
/// they end, so a live pid is never a zombie here.
pub fn is_alive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    // SAFETY: signal 0 only checks that the process exists.
    (unsafe { libc::kill(pid as libc::pid_t, 0) } == 0)
        || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

/// Whether the process runs as this process's user.
pub fn is_owned_by_user(pid: u32) -> bool {
    let Ok(path) = CString::new(format!("/proc/{pid}")) else { return false };
    // SAFETY: a NUL-terminated path and a stat buffer valid for writes.
    unsafe {
        let mut info: libc::stat = std::mem::zeroed();
        libc::stat(path.as_ptr(), &mut info) == 0 && info.st_uid == libc::getuid()
    }
}

/// Sends `signal` to the one process, never a group.
pub fn signal(pid: u32, signal: i32) {
    // SAFETY: kill takes any pid and signal.
    unsafe { libc::kill(pid as libc::pid_t, signal) };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_this_process() {
        let me = std::process::id();
        assert_eq!(parent_pid(me), std::os::unix::process::parent_id());
        assert_ne!(start_time(me), 0);
        assert!(is_alive(me));
        assert!(is_owned_by_user(me));
        assert!(!is_alive(0));
        assert_eq!(start_time(0), 0);
        assert_eq!(parent_pid(u32::MAX), 0);
    }
}
