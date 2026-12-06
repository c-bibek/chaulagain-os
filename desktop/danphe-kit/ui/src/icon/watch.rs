// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Following the themes' icon-theme.cache files. The package manager's icon
//! cache trigger writes a base's cache again after every install that put
//! icons there, as an update that only changes icons does; the icons are
//! then read again. A theme without a cache yet is followed for when it
//! gets one.

use std::collections::HashMap;
use std::ffi::CString;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

use danphe_base::event_loop::{EventLoop, READABLE, TimerId};

use super::loader::IconLoader;
use super::theme::CACHE_NAME;
use crate::theme::Theme;

/// An install's trigger writes the cache of each theme it touched in turn;
/// the icons are read again once the last has been quiet this long.
const SETTLE: Duration = Duration::from_millis(250);

const MASK: u32 = libc::IN_CREATE
    | libc::IN_DELETE
    | libc::IN_MOVED_FROM
    | libc::IN_MOVED_TO
    | libc::IN_CLOSE_WRITE
    | libc::IN_ATTRIB
    | libc::IN_DELETE_SELF
    | libc::IN_MOVE_SELF
    | libc::IN_ONLYDIR;

/// The watches on the theme bases, on the loop of the loader's thread.
pub(super) struct CacheWatch {
    inotify: Rc<OwnedFd>,
    /// The base each watch descriptor watches.
    bases: HashMap<i32, String>,
    settle: Option<TimerId>,
}

impl IconLoader {
    pub(super) fn is_watching(&self) -> bool {
        self.watch.is_some()
    }

    /// Follows the cache of each of `bases`; nothing without a loop on this
    /// thread.
    pub(super) fn watch_caches(&mut self, bases: &[String]) {
        if self.watch.is_none() {
            self.watch = CacheWatch::start();
        }
        let Some(watch) = self.watch.as_mut() else { return };
        for base in bases {
            if watch.bases.values().any(|watched| watched == base) {
                continue;
            }
            let Ok(path) = CString::new(base.as_bytes()) else { continue };
            // SAFETY: a valid descriptor and a NUL-terminated path.
            let descriptor = unsafe { libc::inotify_add_watch(watch.inotify.as_raw_fd(), path.as_ptr(), MASK) };
            if descriptor >= 0 {
                watch.bases.insert(descriptor, base.clone());
            }
        }
    }

    /// Reads the icons again once the caches have been quiet a while.
    fn cache_changed(&mut self) {
        let (Some(watch), Some(event_loop)) = (self.watch.as_mut(), EventLoop::current()) else { return };
        if watch.settle.is_some_and(|timer| event_loop.restart_timer(timer, SETTLE)) {
            return;
        }
        watch.settle = Some(event_loop.start_timer(SETTLE, false, || {
            let reloaded = IconLoader::try_with(|loader| {
                if let Some(watch) = loader.watch.as_mut() {
                    watch.settle = None;
                }
                loader.reload();
            });
            if reloaded.is_some() {
                Theme::changed().fire();
            }
        }));
    }

    /// Handles what inotify reported: whether a cache changed, and the
    /// watches of bases that went.
    fn caches_changed(&mut self, events: &[(i32, u32, Vec<u8>)]) {
        let Some(watch) = self.watch.as_mut() else { return };
        let mut changed = false;
        for (descriptor, mask, name) in events {
            if mask & libc::IN_Q_OVERFLOW != 0 {
                changed = true;
                continue;
            }
            let Some(base) = watch.bases.get(descriptor) else { continue };
            let itself = mask & (libc::IN_DELETE_SELF | libc::IN_MOVE_SELF | libc::IN_IGNORED) != 0;
            if !itself && name.as_slice() != CACHE_NAME.as_bytes() {
                continue;
            }
            changed = true;
            // A theme removed takes its watch along; one installed again is
            // followed anew.
            if !Path::new(base).is_dir() {
                // SAFETY: plain system call on our own descriptor.
                unsafe { libc::inotify_rm_watch(watch.inotify.as_raw_fd(), *descriptor) };
                watch.bases.remove(descriptor);
            }
        }
        if changed {
            self.cache_changed();
        }
    }
}

impl CacheWatch {
    fn start() -> Option<CacheWatch> {
        let event_loop = EventLoop::current()?;
        // SAFETY: plain system call; the descriptor is owned below.
        let fd = unsafe { libc::inotify_init1(libc::IN_NONBLOCK | libc::IN_CLOEXEC) };
        if fd < 0 {
            return None;
        }
        // SAFETY: a new descriptor nothing else owns.
        let inotify = Rc::new(unsafe { OwnedFd::from_raw_fd(fd) });
        let reader = inotify.clone();
        event_loop
            .watch(fd, READABLE, move |_| {
                let events = read_events(&reader);
                IconLoader::try_with(|loader| loader.caches_changed(&events));
            })
            .ok()?;
        // The loop takes its descriptors along; a later loop gets watches
        // of its own.
        event_loop.add_destroy_hook(|| {
            IconLoader::try_with(|loader| loader.watch = None);
        });
        Some(CacheWatch { inotify, bases: HashMap::new(), settle: None })
    }
}

/// The events waiting on an inotify descriptor: watch descriptor, mask and
/// name.
fn read_events(inotify: &OwnedFd) -> Vec<(i32, u32, Vec<u8>)> {
    const HEADER: usize = 16;
    let mut events = Vec::new();
    let mut buffer = [0u8; 8192];
    loop {
        // SAFETY: reads into a buffer we own, at most its length.
        let size = unsafe { libc::read(inotify.as_raw_fd(), buffer.as_mut_ptr().cast(), buffer.len()) };
        if size <= 0 {
            return events;
        }
        let mut offset = 0;
        while offset + HEADER <= size as usize {
            let field = |at: usize| {
                let bytes = &buffer[offset + at..offset + at + 4];
                [bytes[0], bytes[1], bytes[2], bytes[3]]
            };
            let descriptor = i32::from_ne_bytes(field(0));
            let mask = u32::from_ne_bytes(field(4));
            let length = u32::from_ne_bytes(field(12)) as usize;
            let raw = &buffer[(offset + HEADER).min(size as usize)..(offset + HEADER + length).min(size as usize)];
            let name = raw.split(|&b| b == 0).next().unwrap_or_default().to_vec();
            events.push((descriptor, mask, name));
            offset += HEADER + length;
        }
    }
}
