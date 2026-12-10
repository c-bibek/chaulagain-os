// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The seat's two selections: the clipboard (wl_data_device) and the
//! primary selection (zwp_primary_selection_v1), what is offered in each
//! and what this program puts there, and the pipes their bytes go through,
//! read and written from the loop without blocking it.

use std::cell::{Cell, RefCell};
use std::os::fd::{AsRawFd, OwnedFd};
use std::rc::Rc;
use std::sync::Mutex;

use danphe_base::EventLoop;
use danphe_base::event_loop::{HANG_UP, READABLE, WRITABLE, WatchId};

use crate::clipboard::MimeData;

/// The text types in order of preference, text/plain;charset=utf-8 first.
pub const TEXT_MIME_TYPES: [&str; 5] = ["text/plain;charset=utf-8", "text/plain", "UTF8_STRING", "STRING", "TEXT"];

// A source sending more than this is dropped rather than read to the end.
const MAXIMUM_TRANSFER: usize = 512 << 20;

/// The MIME types an offer has, as they were announced, and for a drag
/// the actions its source allows and the one the compositor picked.
#[derive(Default)]
pub struct OfferData {
    pub(crate) types: Mutex<Vec<String>>,
    pub(crate) source_actions: std::sync::atomic::AtomicU32,
    pub(crate) action: std::sync::atomic::AtomicU32,
}

impl OfferData {
    pub(crate) fn types(&self) -> Vec<String> {
        self.types.lock().map(|types| types.clone()).unwrap_or_default()
    }
}

/// What this program offers through a source of its own: each type's bytes,
/// every alias of a type included.
#[derive(Default)]
pub struct SourceData {
    pub(crate) entries: Vec<(String, Vec<u8>)>,
    // A drag's source: its data comes from the drag, on the UI thread.
    pub(crate) drag: bool,
}

impl SourceData {
    /// The entries a source sends for `data`: text goes out under every
    /// text type, so any reader finds one it takes.
    pub(crate) fn from_mime_data(data: &MimeData) -> SourceData {
        let mut entries: Vec<(String, Vec<u8>)> =
            data.entries().iter().map(|(mime, bytes)| (mime.clone(), bytes.clone())).collect();
        if let Some(text) = data.text_bytes() {
            for mime in TEXT_MIME_TYPES {
                if !data.has_format(mime) {
                    entries.push((mime.to_owned(), text.to_vec()));
                }
            }
        }
        SourceData { entries, drag: false }
    }

    pub(crate) fn types(&self) -> Vec<String> {
        self.entries.iter().map(|(mime, _)| mime.clone()).collect()
    }

    pub(crate) fn bytes(&self, mime: &str) -> Option<&[u8]> {
        self.entries.iter().find(|(entry, _)| entry == mime).map(|(_, bytes)| &bytes[..])
    }
}

/// The first text type among `types`, in the order of preference.
pub fn text_mime_type(types: &[String]) -> Option<String> {
    TEXT_MIME_TYPES.iter().find(|wanted| types.iter().any(|mime| mime == *wanted)).map(|mime| (*mime).to_owned())
}

fn set_non_blocking(fd: &OwnedFd) {
    // SAFETY: plain fcntl calls on a descriptor we own.
    unsafe {
        let flags = libc::fcntl(fd.as_raw_fd(), libc::F_GETFL);
        libc::fcntl(fd.as_raw_fd(), libc::F_SETFL, flags | libc::O_NONBLOCK);
    }
}

/// Writes the bytes into the descriptor from the loop, never blocking it,
/// then closes it. A reader that closes its end early ends the write, not
/// the program.
pub fn write_to_pipe(event_loop: &EventLoop, fd: OwnedFd, data: Vec<u8>) {
    set_non_blocking(&fd);
    struct Write {
        fd: OwnedFd,
        data: Vec<u8>,
        offset: Cell<usize>,
    }
    // True when done: written or failed.
    fn pump(write: &Write) -> bool {
        while write.offset.get() < write.data.len() {
            let rest = &write.data[write.offset.get()..];
            // SAFETY: writes from our own buffer to a descriptor we own. A
            // closed reader gives EPIPE: Rust programs ignore SIGPIPE.
            let count = unsafe { libc::write(write.fd.as_raw_fd(), rest.as_ptr().cast(), rest.len()) };
            if count > 0 {
                write.offset.set(write.offset.get() + count as usize);
                continue;
            }
            let error = std::io::Error::last_os_error().raw_os_error();
            if count < 0 && error == Some(libc::EINTR) {
                continue;
            }
            return !(count < 0 && error == Some(libc::EAGAIN));
        }
        true
    }
    let write = Rc::new(Write { fd, data, offset: Cell::new(0) });
    if pump(&write) {
        return;
    }
    let watch: Rc<Cell<Option<WatchId>>> = Rc::new(Cell::new(None));
    let (slot, owner, loop_) = (watch.clone(), write.clone(), event_loop.clone());
    let raw = write.fd.as_raw_fd();
    let id = event_loop.watch(raw, WRITABLE, move |events| {
        if events & HANG_UP == 0 && !pump(&owner) {
            return;
        }
        if let Some(id) = slot.take() {
            loop_.unwatch(id);
        }
    });
    if let Ok(id) = id {
        watch.set(Some(id));
    }
    // The watch holds the write; the descriptor closes with it.
    drop(write);
}

/// Reads the descriptor to its end from the loop, then closes it; `done`
/// gets nothing on a read error or a transfer too large.
pub fn read_from_pipe(event_loop: &EventLoop, fd: OwnedFd, done: Box<dyn FnOnce(Option<Vec<u8>>)>) {
    set_non_blocking(&fd);
    let buffer = RefCell::new(Vec::new());
    let done = Rc::new(RefCell::new(Some(done)));
    let kept = done.clone();
    let watch: Rc<Cell<Option<WatchId>>> = Rc::new(Cell::new(None));
    let (slot, loop_) = (watch.clone(), event_loop.clone());
    let raw = fd.as_raw_fd();
    let result = event_loop.watch(raw, READABLE, move |_| {
        let mut chunk = [0u8; 16384];
        let failed;
        loop {
            // SAFETY: reads into our own buffer from the pipe, kept open by
            // `fd`, which this closure owns.
            let count = unsafe { libc::read(fd.as_raw_fd(), chunk.as_mut_ptr().cast(), chunk.len()) };
            if count > 0 {
                let mut buffer = buffer.borrow_mut();
                if buffer.len() + count as usize > MAXIMUM_TRANSFER {
                    failed = true;
                    break;
                }
                buffer.extend_from_slice(&chunk[..count as usize]);
                continue;
            }
            let error = std::io::Error::last_os_error().raw_os_error();
            if count < 0 && error == Some(libc::EINTR) {
                continue;
            }
            if count < 0 && error == Some(libc::EAGAIN) {
                return;
            }
            failed = count < 0;
            break;
        }
        if let Some(id) = slot.take() {
            loop_.unwatch(id);
        }
        if let Some(done) = done.borrow_mut().take() {
            done(if failed { None } else { Some(std::mem::take(&mut buffer.borrow_mut())) });
        }
    });
    match result {
        Ok(id) => watch.set(Some(id)),
        Err(_) => event_loop.post(move || {
            if let Some(done) = kept.borrow_mut().take() {
                done(None);
            }
        }),
    }
}
