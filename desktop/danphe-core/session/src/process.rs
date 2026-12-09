// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! A program the session runs and watches: its output and errors go where
//! the session's go, its input is an empty pipe, and its end is reported
//! on the loop. The program is looked up on PATH; its environment is the
//! session's at the moment it starts unless one is given.

use std::cell::{Cell, RefCell};
use std::ffi::{OsStr, OsString};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};
use std::rc::Rc;
use std::time::{Duration, Instant};

use danphe_base::EventLoop;
use danphe_base::event_loop::{READABLE, WatchId};

/// The descriptor a program gets from [`Process::set_inherited_fd`].
pub const INHERITED_FD: RawFd = 3;

type Finished = Rc<dyn Fn(i32, bool)>;

struct Inner {
    event_loop: EventLoop,
    pid: Cell<libc::pid_t>,
    pidfd: RefCell<Option<OwnedFd>>,
    watch: Cell<Option<WatchId>>,
    environment: RefCell<Option<Vec<OsString>>>,
    inherited_fd: Cell<RawFd>,
    on_finished: RefCell<Option<Finished>>,
}

/// One program at a time; started again once it ended.
pub struct Process {
    inner: Rc<Inner>,
}

impl Default for Process {
    fn default() -> Self {
        Self::new()
    }
}

// The status of an ended program from its pidfd: the exit code, or the
// signal that ended it with crashed set. Nothing while it runs.
fn reap(pidfd: RawFd, options: i32) -> Option<(i32, bool)> {
    // SAFETY: a zeroed siginfo for waitid to fill.
    let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
    // SAFETY: a pidfd of ours and a live siginfo.
    let result = unsafe { libc::waitid(libc::P_PIDFD, pidfd as libc::id_t, &mut info, libc::WEXITED | options) };
    // SAFETY: waitid filled it in.
    if result != 0 || unsafe { info.si_pid() } == 0 {
        return None;
    }
    let crashed = info.si_code == libc::CLD_KILLED || info.si_code == libc::CLD_DUMPED;
    // SAFETY: as above.
    Some((unsafe { info.si_status() }, crashed))
}

impl Process {
    /// A process on the thread's current loop.
    pub fn new() -> Process {
        let event_loop = EventLoop::current().expect("a process needs the thread's event loop");
        Process {
            inner: Rc::new(Inner {
                event_loop,
                pid: Cell::new(-1),
                pidfd: RefCell::new(None),
                watch: Cell::new(None),
                environment: RefCell::new(None),
                inherited_fd: Cell::new(-1),
                on_finished: RefCell::new(None),
            }),
        }
    }

    /// `NAME=value` entries for the program; none keeps the session's.
    pub fn set_environment(&self, environment: Option<Vec<OsString>>) {
        *self.inner.environment.borrow_mut() = environment.filter(|entries| !entries.is_empty());
    }

    /// The program gets `fd` as descriptor [`INHERITED_FD`], and every other
    /// descriptor above standard error is closed when it starts; -1 passes
    /// none. `fd` must stay open until start() returns.
    pub fn set_inherited_fd(&self, fd: RawFd) {
        self.inner.inherited_fd.set(fd);
    }

    /// Runs with the exit code, or the signal that ended the program with
    /// crashed set.
    pub fn set_on_finished(&self, callback: impl Fn(i32, bool) + 'static) {
        *self.inner.on_finished.borrow_mut() = Some(Rc::new(callback));
    }

    pub fn is_running(&self) -> bool {
        self.inner.pid.get() > 0
    }

    pub fn pid(&self) -> libc::pid_t {
        self.inner.pid.get()
    }

    /// False when the program is running already or cannot be started.
    pub fn start(&self, program: &str, arguments: &[String]) -> bool {
        if self.is_running() {
            return false;
        }
        self.close_watch();

        // A copy well above INHERITED_FD, so that dup2 always moves it and
        // clears close-on-exec in the program.
        let inherited = match self.inner.inherited_fd.get() {
            fd if fd >= 0 => {
                // SAFETY: duplicates a descriptor the caller keeps open.
                let copy = unsafe { libc::fcntl(fd, libc::F_DUPFD_CLOEXEC, 10) };
                if copy < 0 {
                    return false;
                }
                // SAFETY: fcntl returned a new descriptor of ours.
                Some(unsafe { OwnedFd::from_raw_fd(copy) })
            }
            _ => None,
        };

        let mut command = Command::new(program);
        command.args(arguments).stdin(Stdio::piped()).stdout(Stdio::inherit()).stderr(Stdio::inherit());
        if let Some(entries) = self.inner.environment.borrow().as_ref() {
            command.env_clear();
            for entry in entries {
                let bytes = entry.as_bytes();
                // An entry without '=' names a variable with no value.
                let (name, value) = match bytes.iter().position(|&c| c == b'=') {
                    Some(at) => (&bytes[..at], &bytes[at + 1..]),
                    None => (bytes, &b""[..]),
                };
                command.env(OsStr::from_bytes(name), OsStr::from_bytes(value));
            }
        }
        let inherited_raw = inherited.as_ref().map_or(-1, |fd| fd.as_raw_fd());
        let signals = libc::SIGRTMAX() + 1;
        // SAFETY: only async-signal-safe calls, on data made before the fork.
        unsafe {
            command.pre_exec(move || {
                // The program starts with default handlers and no signal
                // blocked, whatever the session changed.
                let mut defaults: libc::sigaction = std::mem::zeroed();
                defaults.sa_sigaction = libc::SIG_DFL;
                for signal in 1..signals {
                    libc::sigaction(signal, &defaults, std::ptr::null_mut());
                }
                let mut none: libc::sigset_t = std::mem::zeroed();
                libc::sigemptyset(&mut none);
                libc::sigprocmask(libc::SIG_SETMASK, &none, std::ptr::null_mut());
                if inherited_raw >= 0 {
                    // Close-on-exec rather than closed, so a failed exec can
                    // still report.
                    if libc::dup2(inherited_raw, INHERITED_FD) != INHERITED_FD
                        || libc::syscall(libc::SYS_close_range, INHERITED_FD + 1, u32::MAX, libc::CLOSE_RANGE_CLOEXEC)
                            != 0
                    {
                        return Err(std::io::Error::last_os_error());
                    }
                }
                Ok(())
            });
        }
        let child = command.spawn();
        drop(inherited);
        let Ok(child) = child else { return false };
        let pid = child.id() as libc::pid_t;
        // The input stays empty: the program reads its end at once.
        drop(child);

        // SAFETY: a plain system call; the descriptor returned is ours.
        let pidfd = unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0) } as RawFd;
        self.inner.pid.set(pid);
        if pidfd >= 0 {
            // SAFETY: pidfd_open returned a new descriptor of ours.
            let pidfd = unsafe { OwnedFd::from_raw_fd(pidfd) };
            let weak = Rc::downgrade(&self.inner);
            let watch = self.inner.event_loop.watch(pidfd.as_raw_fd(), READABLE, move |_| {
                if let Some(inner) = weak.upgrade() {
                    Process { inner }.finish_if_ended(libc::WNOHANG);
                }
            });
            self.inner.watch.set(watch.ok());
            *self.inner.pidfd.borrow_mut() = Some(pidfd);
        }
        true
    }

    // Collects the program's status and reports it, once it ended.
    fn finish_if_ended(&self, options: i32) -> bool {
        let Some(fd) = self.inner.pidfd.borrow().as_ref().map(|fd| fd.as_raw_fd()) else { return false };
        let Some((status, crashed)) = reap(fd, options) else { return false };
        self.inner.pid.set(-1);
        self.close_watch();
        let callback = self.inner.on_finished.borrow().clone();
        if let Some(callback) = callback {
            callback(status, crashed);
        }
        true
    }

    fn close_watch(&self) {
        if let Some(watch) = self.inner.watch.take() {
            self.inner.event_loop.unwatch(watch);
        }
        self.inner.pidfd.borrow_mut().take();
    }

    fn send_signal(&self, signal: i32) -> bool {
        if !self.is_running() {
            return false;
        }
        let Some(fd) = self.inner.pidfd.borrow().as_ref().map(|fd| fd.as_raw_fd()) else { return false };
        // SAFETY: a pidfd of ours.
        unsafe { libc::syscall(libc::SYS_pidfd_send_signal, fd, signal, std::ptr::null::<libc::siginfo_t>(), 0) == 0 }
    }

    /// SIGTERM; false when the program is not running.
    pub fn terminate(&self) -> bool {
        self.send_signal(libc::SIGTERM)
    }

    /// SIGKILL; false when the program is not running.
    pub fn kill(&self) -> bool {
        self.send_signal(libc::SIGKILL)
    }

    /// Blocks until the program ends, at most `timeout`; the finished
    /// callback runs before it returns true. True at once when nothing runs.
    pub fn wait_for_finished(&self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        while self.is_running() {
            let Some(fd) = self.inner.pidfd.borrow().as_ref().map(|fd| fd.as_raw_fd()) else { return false };
            let left = deadline.saturating_duration_since(Instant::now());
            // Rounded up, as a wait never ends early.
            let milliseconds = left.as_nanos().div_ceil(1_000_000).min(i32::MAX as u128) as i32;
            let mut descriptor = libc::pollfd { fd, events: libc::POLLIN, revents: 0 };
            // SAFETY: one live pollfd.
            let ready = unsafe { libc::poll(&mut descriptor, 1, milliseconds) };
            if ready < 0 && std::io::Error::last_os_error().raw_os_error() == Some(libc::EINTR) {
                continue;
            }
            if ready < 0 || (ready == 0 && Instant::now() >= deadline) {
                return false;
            }
            if ready > 0 {
                self.finish_if_ended(libc::WNOHANG);
            }
        }
        true
    }
}

impl Drop for Process {
    // A program still running is killed and waited for.
    fn drop(&mut self) {
        if Rc::strong_count(&self.inner) > 1 {
            return;
        }
        if self.is_running() {
            // SAFETY: signals our own child, which has not been reaped.
            unsafe { libc::kill(self.inner.pid.get(), libc::SIGKILL) };
            if let Some(fd) = self.inner.pidfd.borrow().as_ref() {
                reap(fd.as_raw_fd(), 0);
            }
            self.inner.pid.set(-1);
        }
        self.close_watch();
    }
}
