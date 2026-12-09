// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Follows a file through inotify. Its folder is what is watched, so a file
//! replaced by a rename, removed, or not there yet keeps being followed;
//! the folder must exist. Changes arrive once a writer closes the file or
//! renames it into place, not for every write.

use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::rc::Rc;

use danphe_base::EventLoop;
use danphe_base::event_loop::{READABLE, WatchId};

const MASK: u32 = libc::IN_CREATE
    | libc::IN_DELETE
    | libc::IN_MOVED_FROM
    | libc::IN_MOVED_TO
    | libc::IN_CLOSE_WRITE
    | libc::IN_ATTRIB
    | libc::IN_DELETE_SELF
    | libc::IN_MOVE_SELF
    | libc::IN_ONLYDIR;

/// A watch; dropping it stops it.
pub struct FileWatch {
    _fd: Rc<OwnedFd>,
    watch: Option<WatchId>,
}

impl FileWatch {
    /// Calls `changed` when the file at `path` is written, replaced,
    /// created or removed; None when its folder can't be watched.
    pub fn file(path: &str, changed: impl Fn() + 'static) -> Option<FileWatch> {
        let path = std::path::Path::new(path);
        let directory = path.parent().filter(|parent| !parent.as_os_str().is_empty()).unwrap_or(std::path::Path::new("."));
        let name = path.file_name()?.to_string_lossy().into_owned();
        // SAFETY: a plain system call; the descriptor is owned below.
        let fd = unsafe { libc::inotify_init1(libc::IN_NONBLOCK | libc::IN_CLOEXEC) };
        if fd < 0 {
            return None;
        }
        let fd = Rc::new(unsafe { OwnedFd::from_raw_fd(fd) });
        let directory = std::ffi::CString::new(directory.as_os_str().as_encoded_bytes()).ok()?;
        // SAFETY: our own descriptor and a valid C string.
        if unsafe { libc::inotify_add_watch(fd.as_raw_fd(), directory.as_ptr(), MASK) } < 0 {
            return None;
        }
        let event_loop = EventLoop::current()?;
        let reader = fd.clone();
        let watch = event_loop
            .watch(fd.as_raw_fd(), READABLE, move |_| {
                if read_events(reader.as_raw_fd(), &name) {
                    changed();
                }
            })
            .ok()?;
        Some(FileWatch { _fd: fd, watch: Some(watch) })
    }
}

impl Drop for FileWatch {
    fn drop(&mut self) {
        if let (Some(watch), Some(event_loop)) = (self.watch.take(), EventLoop::current()) {
            event_loop.unwatch(watch);
        }
    }
}

// Reads what is queued; whether any of it concerns the file, the folder
// itself, or was lost in an overflow.
fn read_events(fd: i32, name: &str) -> bool {
    let header = std::mem::size_of::<libc::inotify_event>();
    let mut buffer = vec![0u8; 4096];
    let mut concerned = false;
    loop {
        // SAFETY: reads into our own buffer, its length passed along.
        let length = unsafe { libc::read(fd, buffer.as_mut_ptr().cast(), buffer.len()) };
        if length <= 0 {
            break;
        }
        let length = length as usize;
        let mut offset = 0;
        while offset + header <= length {
            // SAFETY: the kernel wrote whole events; read unaligned.
            let event: libc::inotify_event = unsafe { std::ptr::read_unaligned(buffer[offset..].as_ptr().cast()) };
            let name_bytes = &buffer[offset + header..(offset + header + event.len as usize).min(length)];
            let event_name = name_bytes.split(|&c| c == 0).next().unwrap_or(&[]);
            offset += header + event.len as usize;
            let itself = event.mask & (libc::IN_DELETE_SELF | libc::IN_MOVE_SELF | libc::IN_IGNORED) != 0;
            if event.mask & libc::IN_Q_OVERFLOW != 0 || itself || event_name == name.as_bytes() {
                concerned = true;
            }
        }
    }
    concerned
}
