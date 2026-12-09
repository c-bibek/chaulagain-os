// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The daemon's side of one danphe-dm-helper: a login, then its session.

use std::cell::{Cell, RefCell};
use std::os::fd::{AsRawFd, OwnedFd};
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};

use danphe_base::EventLoop;
use danphe_base::event_loop::{READABLE, TimerId, WRITABLE, WatchId};
use danphe_base::i18n::tr;
use danphe_base::secret::Secret;
use danphe_dm_wire::{Json, decode_line, encode_line};

use crate::process;

/// Where the helper is installed; a build can name another place with
/// DANPHE_DM_HELPER_PATH, as a trial copy beside the installed one does.
pub const HELPER_PATH: &str = match option_env!("DANPHE_DM_HELPER_PATH") {
    Some(path) => path,
    None => "/usr/libexec/danphe-dm-helper",
};

// The helper's own deadline for its session (10 s), up to 5 s for a killed
// session's group to go, then PAM's close.
const STOP_TIMEOUT: Duration = Duration::from_millis(20000);

// How long a helper that owns no session gets to go when it is dropped.
const LOGIN_STOP_TIMEOUT: Duration = Duration::from_millis(3000);

type Callback<T> = RefCell<Option<Rc<T>>>;

/// One helper process. Each callback may release the helper (the daemon
/// drops its own reference later), never drop it at once.
pub struct HelperProcess {
    this: Weak<HelperProcess>,
    event_loop: EventLoop,
    program: String,
    stop_timeout: Cell<Duration>,
    user: RefCell<Vec<u8>>,

    // The process: running while pid > 0, until it is reaped.
    pid: Cell<i32>,
    pidfd: RefCell<Option<OwnedFd>>,
    pid_watch: Cell<Option<WatchId>>,
    stdin: RefCell<Option<OwnedFd>>,
    stdin_watch: Cell<Option<WatchId>>,
    input_open: Cell<bool>,
    // Not written yet; it may hold a password.
    input: RefCell<Secret>,
    stdout: RefCell<Option<OwnedFd>>,
    stdout_watch: Cell<Option<WatchId>>,
    buffer: RefCell<Vec<u8>>,

    stop_deadline: Cell<Option<TimerId>>,
    timers: RefCell<Vec<TimerId>>,
    session_pid: Cell<i64>,
    session_id: RefCell<String>,
    authenticated: Cell<bool>,
    failed: Cell<bool>,
    // Being dropped: nothing is reported any more.
    quiet: Cell<bool>,

    on_question: Callback<dyn Fn(&[u8], &[u8])>,
    on_authenticated: Callback<dyn Fn()>,
    on_started: Callback<dyn Fn(&str)>,
    // `authentication`: the credentials were wrong, rather than something broke.
    on_failed: Callback<dyn Fn(bool, &str)>,
    // The helper exited; after on_started, the session ended and PAM closed it.
    on_finished: Callback<dyn Fn()>,
}

fn errno() -> i32 {
    std::io::Error::last_os_error().raw_os_error().unwrap_or(0)
}

impl HelperProcess {
    /// A helper that runs `program`, normally HELPER_PATH.
    pub fn new(event_loop: &EventLoop, program: &str) -> Rc<HelperProcess> {
        Rc::new_cyclic(|this| HelperProcess {
            this: this.clone(),
            event_loop: event_loop.clone(),
            program: program.to_owned(),
            stop_timeout: Cell::new(STOP_TIMEOUT),
            user: RefCell::new(Vec::new()),
            pid: Cell::new(0),
            pidfd: RefCell::new(None),
            pid_watch: Cell::new(None),
            stdin: RefCell::new(None),
            stdin_watch: Cell::new(None),
            input_open: Cell::new(true),
            input: RefCell::new(Secret::new()),
            stdout: RefCell::new(None),
            stdout_watch: Cell::new(None),
            buffer: RefCell::new(Vec::new()),
            stop_deadline: Cell::new(None),
            timers: RefCell::new(Vec::new()),
            session_pid: Cell::new(0),
            session_id: RefCell::new(String::new()),
            authenticated: Cell::new(false),
            failed: Cell::new(false),
            quiet: Cell::new(false),
            on_question: RefCell::new(None),
            on_authenticated: RefCell::new(None),
            on_started: RefCell::new(None),
            on_failed: RefCell::new(None),
            on_finished: RefCell::new(None),
        })
    }

    pub fn set_stop_timeout(&self, timeout: Duration) {
        self.stop_timeout.set(timeout);
    }

    pub fn user(&self) -> Vec<u8> {
        self.user.borrow().clone()
    }

    pub fn is_authenticated(&self) -> bool {
        self.authenticated.get()
    }

    pub fn has_started(&self) -> bool {
        self.session_pid.get() > 0
    }

    pub fn session_id(&self) -> String {
        self.session_id.borrow().clone()
    }

    fn is_running(&self) -> bool {
        self.pid.get() > 0
    }

    pub fn set_on_question(&self, callback: impl Fn(&[u8], &[u8]) + 'static) {
        *self.on_question.borrow_mut() = Some(Rc::new(callback));
    }

    pub fn set_on_authenticated(&self, callback: impl Fn() + 'static) {
        *self.on_authenticated.borrow_mut() = Some(Rc::new(callback));
    }

    pub fn set_on_started(&self, callback: impl Fn(&str) + 'static) {
        *self.on_started.borrow_mut() = Some(Rc::new(callback));
    }

    pub fn set_on_failed(&self, callback: impl Fn(bool, &str) + 'static) {
        *self.on_failed.borrow_mut() = Some(Rc::new(callback));
    }

    pub fn set_on_finished(&self, callback: impl Fn() + 'static) {
        *self.on_finished.borrow_mut() = Some(Rc::new(callback));
    }

    pub fn clear_on_question(&self) {
        self.on_question.borrow_mut().take();
    }

    pub fn clear_on_authenticated(&self) {
        self.on_authenticated.borrow_mut().take();
    }

    /// Drops every callback, as before the helper is released.
    pub fn disconnect(&self) {
        let callbacks = (
            self.on_question.borrow_mut().take(),
            self.on_authenticated.borrow_mut().take(),
            self.on_started.borrow_mut().take(),
            self.on_failed.borrow_mut().take(),
            self.on_finished.borrow_mut().take(),
        );
        drop(callbacks);
    }

    /// Starts the helper with a login for `user` through PAM's `service`,
    /// asking for a password when `authenticate`, for a session on `vt`.
    pub fn login(&self, service: &str, user: &[u8], authenticate: bool, vt: i32) {
        *self.user.borrow_mut() = user.to_vec();
        if !self.start_process() {
            // Reported from the loop, as the callers expect it after login() returns.
            let this = self.this.clone();
            self.event_loop.post(move || {
                let Some(this) = this.upgrade() else { return };
                this.failed.set(true);
                this.emit_failed(false, &tr("The login helper did not start"));
                this.emit_finished();
            });
            return;
        }
        self.send(&Json::object([
            ("type", "login".into()),
            ("service", service.into()),
            ("user", Json::bytes(user)),
            ("authenticate", authenticate.into()),
            ("vt", vt.into()),
        ]));
    }

    /// A string for a prompt, null for an informational message.
    pub fn answer(&self, response: &Json) {
        self.send(&Json::object([("type", "answer".into()), ("response", response.clone())]));
    }

    pub fn start<A: AsRef<[u8]>, B: AsRef<[u8]>>(&self, command: &[A], environment: &[B]) {
        self.send(&Json::object([
            ("type", "start".into()),
            ("cmd", Json::strings(command)),
            ("env", Json::strings(environment)),
        ]));
    }

    /// SIGTERM to the helper, which passes it on to its session, or stops
    /// the login while none runs yet. A helper still running after the stop
    /// timeout is killed, so on_finished always follows.
    pub fn terminate(&self) {
        // Never the session's pid itself: once reaped, another process may have it.
        if !self.is_running() {
            return;
        }
        self.send_signal(libc::SIGTERM);
        let active = self.stop_deadline.get().is_some_and(|id| self.event_loop.is_timer_active(id));
        if !active {
            let this = self.this.clone();
            let id = self.event_loop.start_timer(self.stop_timeout.get(), false, move || {
                let Some(this) = this.upgrade() else { return };
                warning!("The login helper did not stop; killing it");
                this.send_signal(libc::SIGKILL);
            });
            self.stop_deadline.set(Some(id));
        }
    }

    /// A timer that ends with this helper, for waits on its session.
    pub fn start_timer(&self, interval: Duration, repeat: bool, callback: impl FnMut() + 'static) -> TimerId {
        let id = self.event_loop.start_timer(interval, repeat, callback);
        self.timers.borrow_mut().push(id);
        id
    }

    pub fn stop_timer(&self, id: TimerId) {
        self.event_loop.stop_timer(id);
    }

    fn send_signal(&self, signal: i32) -> bool {
        self.is_running() && self.pidfd.borrow().as_ref().is_some_and(|pidfd| process::pidfd_send_signal(pidfd, signal))
    }

    fn start_process(&self) -> bool {
        let Ok(child) = process::start_piped(&self.program) else { return false };
        let (pidfd, stdin, stdout) = (child.pidfd.as_raw_fd(), child.stdin.as_raw_fd(), child.stdout.as_raw_fd());
        self.pid.set(child.pid);
        *self.pidfd.borrow_mut() = Some(child.pidfd);
        *self.stdin.borrow_mut() = Some(child.stdin);
        *self.stdout.borrow_mut() = Some(child.stdout);

        let this = self.this.clone();
        let watch = self.event_loop.watch(stdout, READABLE, move |_| {
            if let Some(this) = this.upgrade() {
                this.read_available();
            }
        });
        self.stdout_watch.set(watch.ok());
        let this = self.this.clone();
        let watch = self.event_loop.watch(pidfd, READABLE, move |_| {
            if let Some(this) = this.upgrade() {
                this.finish();
            }
        });
        self.pid_watch.set(watch.ok());
        let _ = stdin;
        true
    }

    fn send(&self, message: &Json) {
        let line = encode_line(message);
        self.write_standard_input(line.as_bytes());
    }

    fn write_standard_input(&self, bytes: &[u8]) -> bool {
        // Closed, though what was queued before may still be on its way.
        if self.stdin.borrow().is_none() || !self.is_running() || !self.input_open.get() {
            return false;
        }
        self.input.borrow_mut().push(bytes);
        self.write_input();
        true
    }

    fn watch_input(&self) {
        if self.stdin_watch.get().is_some() {
            return;
        }
        let Some(fd) = self.stdin.borrow().as_ref().map(|fd| fd.as_raw_fd()) else { return };
        let this = self.this.clone();
        let watch = self.event_loop.watch(fd, WRITABLE, move |_| {
            if let Some(this) = this.upgrade() {
                this.write_input();
            }
        });
        self.stdin_watch.set(watch.ok());
    }

    // Writes what is queued; the end of input once it is closed and all of
    // it went, or when writing fails.
    fn write_input(&self) {
        let Some(fd) = self.stdin.borrow().as_ref().map(|fd| fd.as_raw_fd()) else { return };
        let mut failed = false;
        loop {
            let mut input = self.input.borrow_mut();
            if input.is_empty() {
                break;
            }
            // SAFETY: writes from our own buffer to our own descriptor; a
            // reader that went away gives EPIPE, SIGPIPE being ignored.
            let count = unsafe { libc::write(fd, input.as_bytes().as_ptr().cast(), input.len()) };
            if count > 0 {
                input.consume(count as usize);
                continue;
            }
            let error = errno();
            if count < 0 && error == libc::EINTR {
                continue;
            }
            if count < 0 && (error == libc::EAGAIN || error == libc::EWOULDBLOCK) {
                drop(input);
                self.watch_input();
                return;
            }
            failed = true;
            break;
        }
        if let Some(id) = self.stdin_watch.take() {
            self.event_loop.unwatch(id);
        }
        self.input.borrow_mut().clear();
        if self.input_open.get() && !failed {
            return;
        }
        self.stdin.borrow_mut().take();
    }

    fn close_standard_input(&self) {
        self.input_open.set(false);
        if self.stdin.borrow().is_some() && self.input.borrow().is_empty() {
            self.write_input();
        }
    }

    fn read_available(&self) {
        let Some(fd) = self.stdout.borrow().as_ref().map(|fd| fd.as_raw_fd()) else { return };
        let mut chunk = vec![0u8; 65536];
        loop {
            // SAFETY: reads into our own buffer from our own descriptor.
            let count = unsafe { libc::read(fd, chunk.as_mut_ptr().cast(), chunk.len()) };
            if count > 0 {
                self.read_messages(&chunk[..count as usize]);
                continue;
            }
            if count < 0 && errno() == libc::EINTR {
                continue;
            }
            // At the end, the pipe stays readable; stop watching it.
            if count == 0 {
                if let Some(id) = self.stdout_watch.take() {
                    self.event_loop.unwatch(id);
                }
            }
            return;
        }
    }

    fn read_messages(&self, bytes: &[u8]) {
        self.buffer.borrow_mut().extend_from_slice(bytes);
        loop {
            let line = {
                let mut buffer = self.buffer.borrow_mut();
                let Some(end) = buffer.iter().position(|&c| c == b'\n') else { return };
                let line: Vec<u8> = buffer.drain(..=end).collect();
                line
            };
            let Some(message) = decode_line(&line[..line.len() - 1]) else { continue };
            match message.get("type").to_bytes() {
                b"question" => {
                    let callback = self.on_question.borrow().clone();
                    if let Some(callback) = callback {
                        callback(message.get("style").to_bytes(), message.get("text").to_bytes());
                    }
                }
                b"authenticated" => {
                    self.authenticated.set(true);
                    let callback = self.on_authenticated.borrow().clone();
                    if let Some(callback) = callback {
                        callback();
                    }
                }
                b"started" => {
                    self.session_pid.set(message.get("pid").to_int());
                    *self.session_id.borrow_mut() = message.get("session").to_text();
                    let callback = self.on_started.borrow().clone();
                    if let Some(callback) = callback {
                        callback(&self.session_id());
                    }
                }
                b"error" => {
                    self.failed.set(true);
                    self.emit_failed(message.get("auth").to_bool(), &message.get("message").to_text());
                }
                b"finished" => self.session_pid.set(0),
                _ => {}
            }
        }
    }

    fn emit_failed(&self, authentication: bool, message: &str) {
        let callback = self.on_failed.borrow().clone();
        if let Some(callback) = callback {
            callback(authentication, message);
        }
    }

    fn emit_finished(&self) {
        let callback = self.on_finished.borrow().clone();
        if let Some(callback) = callback {
            callback();
        }
    }

    // The process has ended: reaped, what it wrote last read, and reported.
    fn finish(&self) {
        let reaped = self.pidfd.borrow().as_ref().and_then(|pidfd| process::reap(pidfd, false));
        if reaped.is_none() {
            return;
        }
        // Output still in the pipe was written before the end.
        if self.stdout.borrow().is_some() && !self.quiet.get() {
            self.read_available();
        }
        self.pid.set(0);
        self.close_watches();
        if self.quiet.get() {
            return;
        }
        if let Some(id) = self.stop_deadline.take() {
            self.event_loop.stop_timer(id);
        }
        if !self.authenticated.get() && !self.failed.get() {
            self.emit_failed(false, &tr("The login helper exited"));
        }
        self.emit_finished();
    }

    fn close_watches(&self) {
        for watch in [&self.pid_watch, &self.stdin_watch, &self.stdout_watch] {
            if let Some(id) = watch.take() {
                self.event_loop.unwatch(id);
            }
        }
        self.pidfd.borrow_mut().take();
        self.stdin.borrow_mut().take();
        self.stdout.borrow_mut().take();
    }

    // Runs the pipes until the helper has ended or `timeout` passed; whether
    // it ended.
    fn wait_for_finished(&self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        while self.is_running() {
            let Some(pidfd) = self.pidfd.borrow().as_ref().map(|fd| fd.as_raw_fd()) else { return true };
            let mut descriptors = vec![libc::pollfd { fd: pidfd, events: libc::POLLIN, revents: 0 }];
            if self.stdout_watch.get().is_some() {
                if let Some(fd) = self.stdout.borrow().as_ref() {
                    descriptors.push(libc::pollfd { fd: fd.as_raw_fd(), events: libc::POLLIN, revents: 0 });
                }
            }
            if self.stdin_watch.get().is_some() {
                if let Some(fd) = self.stdin.borrow().as_ref() {
                    descriptors.push(libc::pollfd { fd: fd.as_raw_fd(), events: libc::POLLOUT, revents: 0 });
                }
            }
            let left = deadline.saturating_duration_since(Instant::now());
            let milliseconds = left.as_nanos().div_ceil(1_000_000).min(i32::MAX as u128) as i32;
            // SAFETY: polls our own descriptors.
            let ready = unsafe { libc::poll(descriptors.as_mut_ptr(), descriptors.len() as libc::nfds_t, milliseconds) };
            if ready < 0 && errno() == libc::EINTR {
                continue;
            }
            if ready < 0 || (ready == 0 && Instant::now() >= deadline) {
                return false;
            }
            if ready == 0 {
                continue;
            }
            for descriptor in &descriptors[1..] {
                if descriptor.revents == 0 {
                    continue;
                }
                if descriptor.events == libc::POLLIN {
                    self.read_available();
                } else {
                    self.write_input();
                }
            }
            if descriptors[0].revents != 0 {
                self.finish();
            }
        }
        true
    }
}

impl Drop for HelperProcess {
    fn drop(&mut self) {
        self.quiet.set(true);
        self.disconnect();
        for id in self.timers.take() {
            self.event_loop.stop_timer(id);
        }
        if let Some(id) = self.stop_deadline.take() {
            self.event_loop.stop_timer(id);
        }
        if self.is_running() {
            // The end of input ends a helper waiting for a message even
            // when SIGTERM lands just before its read().
            self.close_standard_input();
            self.send_signal(libc::SIGTERM);
            // A helper that may own a session gets its whole bounded stop,
            // which ends by closing PAM.
            let timeout = if self.is_authenticated() { self.stop_timeout.get() } else { LOGIN_STOP_TIMEOUT };
            if !self.wait_for_finished(timeout) {
                self.send_signal(libc::SIGKILL);
            }
            self.wait_for_finished(Duration::from_millis(1000));
        }
        if self.is_running() {
            self.send_signal(libc::SIGKILL);
            if let Some(pidfd) = self.pidfd.borrow().as_ref() {
                process::reap(pidfd, true);
            }
            self.pid.set(0);
        }
        self.close_watches();
    }
}
