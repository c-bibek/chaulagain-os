// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Following folders through the inotify instance the loop shares with every
//! other watch of the process: one instance per loop, whose watches cost
//! nothing to drop, where an instance of its own blocks for a kernel grace
//! period when it closes with watches held.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::OsStrExt;
use std::rc::{Rc, Weak};
use std::time::Duration;

use danphe_base::event_loop::WatchId;
use danphe_base::file_watcher::FileWatch;
use danphe_base::timer::Timer;
use danphe_base::{EventLoop, Signal};

use super::path_utils::{absolute_path_of, clean_path, file_name_of, os};
use crate::i18n::tr;

/// Folder paths to the names of their entries that count.
pub type Entries = BTreeMap<OsString, Vec<OsString>>;

// The entries of a watched folder that count, or every one.
#[derive(Default)]
struct Filter {
    all: bool,
    names: Vec<Vec<u8>>,
}

/// Folders followed, each change of what counts reported once for the
/// changes the kernel reported together.
pub struct FileWatcher {
    this: Weak<FileWatcher>,
    event_loop: EventLoop,
    paths: RefCell<Vec<OsString>>,
    entries: RefCell<Entries>,
    mounts: Cell<bool>,
    // Cleared once a watch is removed or its folder moves or goes away.
    valid: Cell<bool>,
    watches: RefCell<Vec<FileWatch>>,
    mount_table: Cell<i32>,
    mount_watch: Cell<Option<WatchId>>,
    emit: Timer,

    /// Once for the changes the kernel reported together.
    pub changed: Signal<()>,
    pub error: Signal<String>,
}

impl FileWatcher {
    /// On the calling thread's loop.
    ///
    /// # Panics
    /// Without a loop on this thread.
    pub fn new() -> Rc<FileWatcher> {
        FileWatcher::with_loop(&EventLoop::current().expect("a file watcher needs an event loop on its thread"))
    }

    pub fn with_loop(event_loop: &EventLoop) -> Rc<FileWatcher> {
        let watcher = Rc::new_cyclic(|this: &Weak<FileWatcher>| FileWatcher {
            this: this.clone(),
            event_loop: event_loop.clone(),
            paths: RefCell::new(Vec::new()),
            entries: RefCell::new(Entries::new()),
            mounts: Cell::new(false),
            valid: Cell::new(false),
            watches: RefCell::new(Vec::new()),
            mount_table: Cell::new(-1),
            mount_watch: Cell::new(None),
            emit: Timer::with_loop(event_loop),
            changed: Signal::new(),
            error: Signal::new(),
        });
        watcher.emit.set_single_shot(true);
        watcher.emit.set_interval(Duration::ZERO);
        let weak = watcher.this.clone();
        watcher.emit.set_on_timeout(move || {
            if let Some(watcher) = weak.upgrade() {
                watcher.changed.fire();
            }
        });
        watcher
    }

    /// Stops following everything.
    pub fn clear(&self) {
        // The watches go after the borrow: dropping one may call back.
        let watches = std::mem::take(&mut *self.watches.borrow_mut());
        drop(watches);
        self.paths.borrow_mut().clear();
        self.entries.borrow_mut().clear();
        self.mounts.set(false);
        self.valid.set(false);
        if let Some(watch) = self.mount_watch.take() {
            self.event_loop.unwatch(watch);
        }
        let table = self.mount_table.replace(-1);
        if table >= 0 {
            // SAFETY: our descriptor.
            unsafe { libc::close(table) };
        }
    }

    fn noticed(&self, filter: &Filter, name: &OsStr) {
        // The folder itself was removed, moved or stopped being watched.
        if name.is_empty() {
            self.valid.set(false);
        } else if !filter.all && !filter.names.iter().any(|known| known.as_slice() == name.as_bytes()) {
            return;
        }
        if !self.emit.is_active() {
            self.emit.start();
        }
    }

    /// Watches one folder, and the entry naming it in its parent.
    pub fn watch_path(&self, path: impl AsRef<OsStr>) -> bool {
        self.watch(&[path.as_ref().to_owned()], &Entries::new(), false)
    }

    /// Watches each folder of `paths`, and the entry naming it in its parent
    /// so that one created, replaced or removed is noticed; in each folder
    /// of `entries`, only those entries; with `mounts`, the mount table.
    /// Returns whether every folder of `paths` is.
    pub fn watch(&self, paths: &[OsString], entries: &Entries, mounts: bool) -> bool {
        // Adding a directory watch walks every child dentry; keep one that
        // still holds.
        if self.valid.get() && *self.paths.borrow() == paths && *self.entries.borrow() == *entries && self.mounts.get() == mounts {
            return true;
        }
        self.clear();

        let mut wanted: BTreeMap<Vec<u8>, Filter> = BTreeMap::new();
        for path in paths {
            let clean = clean_path(path.as_bytes());
            let parent = absolute_path_of(&clean);
            wanted.entry(clean.clone()).or_default().all = true;
            if parent != clean {
                wanted.entry(parent).or_default().names.push(file_name_of(&clean).to_vec());
            }
        }
        for (path, names) in entries {
            let filter = wanted.entry(clean_path(path.as_bytes())).or_default();
            filter.names.extend(names.iter().map(|name| name.as_bytes().to_vec()));
        }

        let mut unwatched: Vec<String> = Vec::new();
        let mut watches = Vec::new();
        for (path, filter) in wanted {
            let all = filter.all;
            let filter = Rc::new(filter);
            let weak = self.this.clone();
            let shared = filter.clone();
            let watch = FileWatch::directory_on(
                &self.event_loop,
                os(path.clone()),
                move |name: &OsStr| {
                    if let Some(watcher) = weak.upgrade() {
                        watcher.noticed(&shared, name);
                    }
                },
                None::<fn()>,
            );
            if watch.is_active() {
                watches.push(watch);
            } else if all {
                unwatched.push(String::from_utf8_lossy(&path).into_owned());
            }
        }
        *self.watches.borrow_mut() = watches;
        *self.paths.borrow_mut() = paths.to_vec();
        *self.entries.borrow_mut() = entries.clone();
        self.mounts.set(mounts);
        self.valid.set(unwatched.is_empty());

        // The mount table reports a change as an exceptional condition.
        if mounts {
            // SAFETY: a terminated path.
            let table = unsafe { libc::open(c"/proc/self/mountinfo".as_ptr(), libc::O_RDONLY | libc::O_CLOEXEC) };
            if table >= 0 {
                self.mount_table.set(table);
                let weak = self.this.clone();
                if let Ok(id) = self.event_loop.watch(table, libc::EPOLLPRI as u32, move |_| {
                    if let Some(watcher) = weak.upgrade() {
                        watcher.changed.fire();
                    }
                }) {
                    self.mount_watch.set(Some(id));
                }
            }
        }

        if !unwatched.is_empty() {
            let message =
                danphe_base::i18n::format(&tr("Cannot watch {paths}; polling for changes"), &[("paths", &unwatched.join(", "))]);
            self.error.emit(&message);
        }
        self.valid.get()
    }
}

impl Drop for FileWatcher {
    fn drop(&mut self) {
        self.clear();
    }
}
