// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The compositor, as far as the session's lifetime goes: it is started
//! with a pipe it writes "R" to once its display is up, and its end ends
//! the session. Nothing about windows or the shell passes here.

use std::cell::{Cell, RefCell};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::rc::Rc;
use std::time::Duration;

use danphe_base::EventLoop;
use danphe_base::event_loop::{READABLE, WatchId};

use crate::journal::start_with_own_journal_stream;
use crate::process::{INHERITED_FD, Process};
use crate::timer::Timer;

#[derive(Default)]
struct Callbacks {
    ready: Option<Rc<dyn Fn()>>,
    failed: Option<Rc<dyn Fn(&str)>>,
    exited: Option<Rc<dyn Fn(i32)>>,
}

struct Inner {
    event_loop: EventLoop,
    process: Process,
    timeout: Timer,
    read_fd: RefCell<Option<OwnedFd>>,
    read_watch: Cell<Option<WatchId>>,
    ready: Cell<bool>,
    stopping: Cell<bool>,
    failed: Cell<bool>,
    callbacks: RefCell<Callbacks>,
}

pub struct CompositorProcess {
    inner: Rc<Inner>,
}

impl Default for CompositorProcess {
    fn default() -> Self {
        Self::new()
    }
}

impl CompositorProcess {
    pub fn new() -> CompositorProcess {
        let inner = Rc::new(Inner {
            event_loop: EventLoop::current().expect("the compositor needs the thread's event loop"),
            process: Process::new(),
            timeout: Timer::new(),
            read_fd: RefCell::new(None),
            read_watch: Cell::new(None),
            ready: Cell::new(false),
            stopping: Cell::new(false),
            failed: Cell::new(false),
            callbacks: RefCell::new(Callbacks::default()),
        });
        let weak = Rc::downgrade(&inner);
        inner.timeout.set_callback(move || {
            if let Some(inner) = weak.upgrade() {
                CompositorProcess { inner }.fail("Compositor startup timed out");
            }
        });
        let weak = Rc::downgrade(&inner);
        inner.process.set_on_finished(move |code, crashed| {
            let Some(inner) = weak.upgrade() else { return };
            let this = CompositorProcess { inner };
            this.close_ready_pipe();
            if this.inner.stopping.get() || this.inner.failed.get() {
                return;
            }
            if !this.inner.ready.get() {
                this.fail("Compositor exited before becoming ready");
            } else {
                let exited = this.inner.callbacks.borrow().exited.clone();
                if let Some(exited) = exited {
                    exited(if crashed { 1 } else { code });
                }
            }
        });
        CompositorProcess { inner }
    }

    pub fn set_on_ready(&self, callback: impl Fn() + 'static) {
        self.inner.callbacks.borrow_mut().ready = Some(Rc::new(callback));
    }

    pub fn set_on_failed(&self, callback: impl Fn(&str) + 'static) {
        self.inner.callbacks.borrow_mut().failed = Some(Rc::new(callback));
    }

    pub fn set_on_exited(&self, callback: impl Fn(i32) + 'static) {
        self.inner.callbacks.borrow_mut().exited = Some(Rc::new(callback));
    }

    pub fn is_ready(&self) -> bool {
        self.inner.ready.get()
    }

    fn close_ready_pipe(&self) {
        self.inner.timeout.stop();
        if let Some(watch) = self.inner.read_watch.take() {
            self.inner.event_loop.unwatch(watch);
        }
        self.inner.read_fd.borrow_mut().take();
    }

    fn fail(&self, reason: &str) {
        if self.inner.failed.get() || self.inner.stopping.get() {
            return;
        }
        self.inner.failed.set(true);
        self.stop();
        let failed = self.inner.callbacks.borrow().failed.clone();
        if let Some(failed) = failed {
            failed(reason);
        }
    }

    fn read_ready(&self) {
        let Some(fd) = self.inner.read_fd.borrow().as_ref().map(|fd| fd.as_raw_fd()) else { return };
        let mut marker = 0u8;
        // SAFETY: reads at most one byte into one.
        let count = unsafe { libc::read(fd, (&mut marker as *mut u8).cast(), 1) };
        if count < 0 {
            return;
        }
        if count != 1 || marker != b'R' {
            self.fail("Compositor did not confirm startup");
            return;
        }
        self.close_ready_pipe();
        self.inner.ready.set(true);
        let ready = self.inner.callbacks.borrow().ready.clone();
        if let Some(ready) = ready {
            ready();
        }
    }

    /// Starts `program --socket <socket> --ready-fd 3
    /// [--shell-control-socket <path>] [--xwayland-ready-file <path>]`; it
    /// fails when it is not ready within `timeout_ms`.
    pub fn start(&self, program: &str, socket: &str, control_socket: &str, timeout_ms: u64, xwayland_ready_file: &str) {
        let inner = &self.inner;
        if inner.process.is_running() || inner.read_fd.borrow().is_some() {
            return;
        }
        inner.ready.set(false);
        inner.stopping.set(false);
        inner.failed.set(false);
        let mut fds = [0; 2];
        // SAFETY: a two-descriptor array.
        if unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC | libc::O_NONBLOCK) } != 0 {
            self.fail("Cannot create compositor startup pipe");
            return;
        }
        // SAFETY: pipe2 returned two new descriptors of ours.
        let (read_end, write_end) = unsafe { (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])) };
        // The write end is the compositor's only inherited descriptor.
        let mut arguments: Vec<String> =
            vec!["--socket".into(), socket.into(), "--ready-fd".into(), INHERITED_FD.to_string()];
        if !control_socket.is_empty() {
            arguments.push("--shell-control-socket".into());
            arguments.push(control_socket.into());
        }
        if !xwayland_ready_file.is_empty() {
            arguments.push("--xwayland-ready-file".into());
            arguments.push(xwayland_ready_file.into());
        }
        let weak = Rc::downgrade(inner);
        let watch = inner.event_loop.watch(read_end.as_raw_fd(), READABLE, move |_| {
            if let Some(inner) = weak.upgrade() {
                CompositorProcess { inner }.read_ready();
            }
        });
        inner.read_watch.set(watch.ok());
        *inner.read_fd.borrow_mut() = Some(read_end);
        inner.process.set_inherited_fd(write_end.as_raw_fd());
        let started = start_with_own_journal_stream(&inner.process, program, &arguments);
        drop(write_end);
        if !started {
            self.fail(&format!("Cannot start {program}"));
            return;
        }
        if !inner.ready.get() && !inner.failed.get() && !inner.stopping.get() {
            inner.timeout.start(Duration::from_millis(timeout_ms));
        }
    }

    pub fn stop(&self) {
        let inner = &self.inner;
        inner.stopping.set(true);
        self.close_ready_pipe();
        if inner.process.is_running() {
            inner.process.terminate();
            if !inner.process.wait_for_finished(Duration::from_millis(3000)) {
                inner.process.kill();
                inner.process.wait_for_finished(Duration::from_millis(1000));
            }
        }
        inner.ready.set(false);
    }
}

impl Drop for CompositorProcess {
    fn drop(&mut self) {
        if Rc::strong_count(&self.inner) == 1 {
            self.stop();
        }
    }
}
