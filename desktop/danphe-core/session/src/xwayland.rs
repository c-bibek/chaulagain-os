// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Xwayland's DISPLAY and XAUTHORITY: the compositor writes them to a
//! readiness file in a folder of the session's own once its X server is
//! up, and removes the file when it goes. The session takes them into its
//! environment only from a file that names a local display and a private
//! authority file of the user's.

use std::cell::{Cell, RefCell};
use std::ffi::{CString, OsStr};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::rc::Rc;
use std::time::Duration;

use danphe_base::EventLoop;
use danphe_base::event_loop::{READABLE, WatchId};
use danphe_base::file::TemporaryDirectory;

use crate::json::Value;
use crate::timer::Timer;
use crate::warning;

// What the folder is watched for: entries made, removed, renamed or
// written, and the folder itself going.
const WATCH_MASK: u32 = libc::IN_CREATE
    | libc::IN_DELETE
    | libc::IN_MOVED_FROM
    | libc::IN_MOVED_TO
    | libc::IN_CLOSE_WRITE
    | libc::IN_ATTRIB
    | libc::IN_DELETE_SELF
    | libc::IN_MOVE_SELF
    | libc::IN_ONLYDIR;

/// The user's runtime folder, /run/user/<uid>.
pub fn runtime_directory() -> String {
    // SAFETY: getuid cannot fail.
    format!("/run/user/{}", unsafe { libc::getuid() })
}

fn is_local_display(display: &[u8]) -> bool {
    display.len() >= 2 && display[0] == b':' && display[1..].iter().all(u8::is_ascii_digit)
}

fn set_variable(name: &str, value: &[u8]) {
    // SAFETY: the session changes its environment on its main thread only.
    unsafe { std::env::set_var(name, OsStr::from_bytes(value)) };
}

fn unset_variable(name: &str) {
    // SAFETY: as above.
    unsafe { std::env::remove_var(name) };
}

// Whether the authority file is the user's own regular file, readable by
// nobody else.
fn is_private_authority(path: &[u8]) -> bool {
    if path.first() != Some(&b'/') || path.contains(&0) {
        return false;
    }
    let Ok(path) = CString::new(path) else { return false };
    // SAFETY: a zeroed stat for lstat to fill.
    let mut status: libc::stat = unsafe { std::mem::zeroed() };
    // SAFETY: a NUL-terminated path and a live stat.
    if unsafe { libc::lstat(path.as_ptr(), &mut status) } != 0 {
        return false;
    }
    // SAFETY: getuid cannot fail.
    let uid = unsafe { libc::getuid() };
    status.st_mode & libc::S_IFMT == libc::S_IFREG && status.st_uid == uid && status.st_mode & 0o777 == 0o600
}

type Resolved = Rc<dyn Fn(bool)>;
type Lost = Rc<dyn Fn()>;

struct Inner {
    event_loop: EventLoop,
    directory: Option<TemporaryDirectory>,
    inotify: Option<OwnedFd>,
    watch: Cell<Option<WatchId>>,
    timeout: Timer,
    waiting: Cell<bool>,
    available: Cell<bool>,
    on_resolved: RefCell<Option<Resolved>>,
    on_lost: RefCell<Option<Lost>>,
}

impl Drop for Inner {
    fn drop(&mut self) {
        if let Some(watch) = self.watch.take() {
            self.event_loop.unwatch(watch);
        }
    }
}

/// Cheap to clone: clones follow the same folder.
#[derive(Clone)]
pub struct XwaylandEnvironment {
    inner: Rc<Inner>,
}

impl Default for XwaylandEnvironment {
    fn default() -> Self {
        Self::new()
    }
}

impl XwaylandEnvironment {
    /// Makes the session's folder for the readiness file in the user's
    /// runtime folder and starts following it.
    pub fn new() -> XwaylandEnvironment {
        Self::in_directory(&runtime_directory())
    }

    /// The same under another parent folder, for tests.
    pub fn in_directory(parent: &str) -> XwaylandEnvironment {
        let directory = TemporaryDirectory::new(parent, "danphe-session-x11-").ok();
        let inotify = directory.as_ref().and_then(|directory| {
            // SAFETY: flags only; a descriptor returned is ours.
            let fd = unsafe { libc::inotify_init1(libc::IN_NONBLOCK | libc::IN_CLOEXEC) };
            if fd < 0 {
                return None;
            }
            // SAFETY: inotify_init1 returned a new descriptor of ours.
            let fd = unsafe { OwnedFd::from_raw_fd(fd) };
            let path = CString::new(directory.path().as_os_str().as_bytes()).ok()?;
            // SAFETY: our inotify descriptor and a NUL-terminated path.
            (unsafe { libc::inotify_add_watch(fd.as_raw_fd(), path.as_ptr(), WATCH_MASK) } >= 0).then_some(fd)
        });
        let inner = Rc::new(Inner {
            event_loop: EventLoop::current().expect("the readiness file is followed on the thread's event loop"),
            directory,
            inotify,
            watch: Cell::new(None),
            timeout: Timer::new(),
            waiting: Cell::new(false),
            available: Cell::new(false),
            on_resolved: RefCell::new(None),
            on_lost: RefCell::new(None),
        });
        let weak = Rc::downgrade(&inner);
        inner.timeout.set_callback(move || {
            let Some(inner) = weak.upgrade() else { return };
            inner.waiting.set(false);
            warning!("Xwayland readiness timed out; continuing with native Wayland");
            let resolved = inner.on_resolved.borrow().clone();
            if let Some(resolved) = resolved {
                resolved(false);
            }
        });
        if let Some(fd) = inner.inotify.as_ref().map(|fd| fd.as_raw_fd()) {
            let weak = Rc::downgrade(&inner);
            let watch = inner.event_loop.watch(fd, READABLE, move |_| {
                if let Some(inner) = weak.upgrade() {
                    XwaylandEnvironment { inner }.read_events(fd);
                }
            });
            inner.watch.set(watch.ok());
        }
        XwaylandEnvironment { inner }
    }

    pub fn set_on_resolved(&self, callback: impl Fn(bool) + 'static) {
        *self.inner.on_resolved.borrow_mut() = Some(Rc::new(callback));
    }

    pub fn set_on_lost(&self, callback: impl Fn() + 'static) {
        *self.inner.on_lost.borrow_mut() = Some(Rc::new(callback));
    }

    /// Where the compositor writes, or empty when the folder could not be made.
    pub fn readiness_file(&self) -> String {
        match &self.inner.directory {
            Some(directory) => format!("{}/ready.json", directory.path().to_string_lossy()),
            None => String::new(),
        }
    }

    pub fn wait_for_ready(&self, timeout_ms: u64) {
        unset_variable("DISPLAY");
        unset_variable("XAUTHORITY");
        self.inner.waiting.set(true);
        self.inner.timeout.start(Duration::from_millis(timeout_ms));
        self.check();
    }

    // Each event of the folder, the folder's own and an overflow apart, is
    // a reason to look again.
    fn read_events(&self, fd: i32) {
        let mut buffer = [0u64; 1024];
        loop {
            // SAFETY: reads into a buffer of its size, aligned for the events.
            let size = unsafe { libc::read(fd, buffer.as_mut_ptr().cast(), std::mem::size_of_val(&buffer)) };
            if size <= 0 {
                return;
            }
            let bytes = buffer.as_ptr().cast::<u8>();
            let mut offset = 0usize;
            while offset < size as usize {
                // SAFETY: the kernel wrote whole events up to `size`.
                let event = unsafe { std::ptr::read_unaligned(bytes.add(offset).cast::<libc::inotify_event>()) };
                offset += std::mem::size_of::<libc::inotify_event>() + event.len as usize;
                if event.mask & libc::IN_Q_OVERFLOW != 0 {
                    continue;
                }
                self.check();
            }
        }
    }

    fn check(&self) {
        let inner = &self.inner;
        let path = self.readiness_file();
        let exists = !path.is_empty()
            && CString::new(path.as_bytes())
                // SAFETY: a NUL-terminated path.
                .is_ok_and(|path| unsafe { libc::access(path.as_ptr(), libc::F_OK) } == 0);
        if !exists {
            if inner.available.get() {
                inner.available.set(false);
                unset_variable("DISPLAY");
                unset_variable("XAUTHORITY");
                let lost = inner.on_lost.borrow().clone();
                if let Some(lost) = lost {
                    lost();
                }
            }
            return;
        }
        if !inner.waiting.get() {
            return;
        }
        let Ok(path) = CString::new(path) else { return };
        // SAFETY: a NUL-terminated path; the descriptor returned is owned below.
        let fd = unsafe { libc::open(path.as_ptr(), libc::O_RDONLY | libc::O_CLOEXEC) };
        if fd < 0 {
            return;
        }
        // SAFETY: open returned a new descriptor of ours.
        let fd = unsafe { OwnedFd::from_raw_fd(fd) };
        let mut bytes = vec![0u8; 4097];
        let mut length = 0;
        while length < bytes.len() {
            // SAFETY: reads into the rest of the buffer.
            let n = unsafe { libc::read(fd.as_raw_fd(), bytes[length..].as_mut_ptr().cast(), bytes.len() - length) };
            if n <= 0 {
                break;
            }
            length += n as usize;
        }
        drop(fd);
        if length > 4096 {
            return;
        }
        bytes.truncate(length);
        let Some(document) = Value::parse(&bytes).filter(Value::is_object) else { return };
        let display = document.string_member("DISPLAY");
        let authority = document.string_member("XAUTHORITY");
        if !is_local_display(&display) || !is_private_authority(&authority) {
            return;
        }
        set_variable("DISPLAY", &display);
        set_variable("XAUTHORITY", &authority);
        inner.waiting.set(false);
        inner.available.set(true);
        inner.timeout.stop();
        let resolved = inner.on_resolved.borrow().clone();
        if let Some(resolved) = resolved {
            resolved(true);
        }
    }
}
