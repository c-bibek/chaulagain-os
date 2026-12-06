// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Every sound card's capture switches, turned off under ALSA element
//! locks. Only the file that took a lock can write the element or release
//! it, so no other process, the sound server included, can turn a
//! microphone back on. The kernel drops the locks when this process exits.

use std::collections::BTreeMap;
use std::ffi::{CString, OsStr, OsString};
use std::fs::{File, OpenOptions};
use std::io::{self, Read};
use std::os::fd::{AsFd, AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::alsa;
use crate::files::child;
use danphe_base::file::error_text;

const CONTROL_PREFIX: &[u8] = b"controlC";

// Watching the device directory for sound cards plugged in meanwhile.
enum Watch {
    // Not tried, or no inotify instance could be made: tried at the next lock.
    NotStarted,
    // The directory could not be watched: not tried again.
    Failed,
    Started(Arc<File>),
}

pub struct CaptureSwitches {
    directory: PathBuf,
    locked: bool,
    // Control node name to the open file that holds its locks.
    cards: BTreeMap<OsString, File>,
    watch: Watch,
}

impl CaptureSwitches {
    /// The cards whose control nodes are in `directory`, "/dev/snd" on a
    /// running system.
    pub fn new(directory: impl Into<PathBuf>) -> Self {
        CaptureSwitches { directory: directory.into(), locked: false, cards: BTreeMap::new(), watch: Watch::NotStarted }
    }

    pub fn is_locked(&self) -> bool {
        self.locked
    }

    pub fn set_locked(&mut self, locked: bool) {
        if self.locked == locked {
            return;
        }
        self.locked = locked;

        if !locked {
            let names: Vec<OsString> = self.cards.keys().cloned().collect();
            for name in names {
                self.unlock_card(&name);
            }
            return;
        }

        // Cards plugged in while locked are locked as their control nodes
        // appear.
        if matches!(self.watch, Watch::NotStarted) {
            self.watch = match watch_directory(&self.directory) {
                Ok(inotify) => Watch::Started(Arc::new(inotify)),
                Err((watch, error)) => {
                    warning!("danphe-privacy: cannot watch {} {}", self.directory.display(), error_text(&error));
                    watch
                }
            };
        }

        let mut names: Vec<OsString> = match std::fs::read_dir(&self.directory) {
            Ok(entries) => entries
                .filter_map(Result::ok)
                .map(|entry| entry.file_name())
                .filter(|name| name.as_bytes().starts_with(CONTROL_PREFIX) && !self.is_file_or_directory(name))
                .collect(),
            Err(_) => Vec::new(),
        };
        names.sort();
        for name in names {
            self.lock_card(&name);
        }
    }

    /// The inotify instance watching for new control nodes, to wait on
    /// before calling [`CaptureSwitches::read_events`].
    pub fn watch(&self) -> Option<Arc<File>> {
        match &self.watch {
            Watch::Started(inotify) => Some(inotify.clone()),
            _ => None,
        }
    }

    /// Locks the cards that appeared while locked and forgets those gone.
    pub fn read_events(&mut self) {
        let Some(inotify) = self.watch() else {
            return;
        };
        let mut buffer = [0u8; 4096];
        loop {
            let length = match (&*inotify).read(&mut buffer) {
                Ok(length) if length > 0 => length,
                _ => break,
            };
            for (mask, name) in events(&buffer[..length]) {
                if !name.starts_with(CONTROL_PREFIX) {
                    continue;
                }
                let name = OsStr::from_bytes(name);
                if mask & libc::IN_DELETE != 0 {
                    self.cards.remove(name);
                } else if self.locked {
                    self.lock_card(name);
                }
            }
        }
    }

    // Control nodes are character devices, never regular files.
    fn is_file_or_directory(&self, name: &OsStr) -> bool {
        std::fs::metadata(child(&self.directory, name)).is_ok_and(|kind| kind.is_dir() || kind.is_file())
    }

    fn lock_card(&mut self, name: &OsStr) {
        if self.cards.contains_key(name) {
            return;
        }
        let path = child(&self.directory, name);
        let card = match OpenOptions::new().read(true).write(true).open(&path) {
            Ok(card) => card,
            Err(error) => {
                warning!("danphe-privacy: cannot open {} {}", path.display(), error_text(&error));
                return;
            }
        };

        let switches = alsa::capture_switches(card.as_fd());
        let card_name = name.to_string_lossy();
        if switches.is_empty() {
            info!("danphe-privacy: {card_name} has no capture switch");
            return;
        }
        for id in &switches {
            let switch_name = String::from_utf8_lossy(id.name());
            // Locked before it is written, so nothing turns it on in between.
            if let Err(error) = alsa::lock(card.as_fd(), id) {
                warning!("danphe-privacy: cannot lock {card_name} {switch_name} {}", error_text(&error));
            }
            if let Err(error) = alsa::write_switch(card.as_fd(), id, false) {
                warning!("danphe-privacy: cannot turn off {card_name} {switch_name} {}", error_text(&error));
            }
        }
        self.cards.insert(name.to_owned(), card);
    }

    fn unlock_card(&mut self, name: &OsStr) {
        let Some(card) = self.cards.remove(name) else {
            return;
        };
        for id in alsa::capture_switches(card.as_fd()) {
            let _ = alsa::write_switch(card.as_fd(), &id, true);
            let _ = alsa::unlock(card.as_fd(), &id);
        }
    }
}

// A non-blocking inotify instance told about files made and removed in
// `directory`; on failure, how far it got.
fn watch_directory(directory: &Path) -> Result<File, (Watch, io::Error)> {
    // SAFETY: no pointers; the descriptor returned is ours alone.
    let inotify = unsafe { libc::inotify_init1(libc::IN_NONBLOCK | libc::IN_CLOEXEC) };
    if inotify < 0 {
        return Err((Watch::NotStarted, io::Error::last_os_error()));
    }
    // SAFETY: a descriptor just opened and owned by nothing else.
    let inotify = File::from(unsafe { OwnedFd::from_raw_fd(inotify) });
    let Ok(path) = CString::new(directory.as_os_str().as_bytes()) else {
        return Err((Watch::Failed, io::Error::from_raw_os_error(libc::EINVAL)));
    };
    // SAFETY: `path` is a C string living through the call.
    let added =
        unsafe { libc::inotify_add_watch(inotify.as_raw_fd(), path.as_ptr(), libc::IN_CREATE | libc::IN_DELETE) };
    if added < 0 {
        // The instance worked, the watch did not: not tried again.
        return Err((Watch::Failed, io::Error::last_os_error()));
    }
    Ok(inotify)
}

// The events in what one read returned: each one's mask and file name.
fn events(mut buffer: &[u8]) -> Vec<(u32, &[u8])> {
    const HEADER: usize = 16;
    let field = |bytes: &[u8], at: usize| u32::from_ne_bytes(bytes[at..at + 4].try_into().unwrap());
    let mut events = Vec::new();
    while buffer.len() >= HEADER {
        let mask = field(buffer, 4);
        let length = field(buffer, 12) as usize;
        let name = &buffer[HEADER..buffer.len().min(HEADER + length)];
        let name = &name[..name.iter().position(|&c| c == 0).unwrap_or(name.len())];
        events.push((mask, name));
        buffer = &buffer[buffer.len().min(HEADER + length)..];
    }
    events
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn reads_inotify_events() {
        let mut buffer = Vec::new();
        for (mask, name) in [(libc::IN_CREATE, &b"controlC1\0\0\0\0\0\0\0"[..]), (libc::IN_DELETE, b""), (libc::IN_DELETE, b"pcmC0D0p\0\0\0\0\0\0\0\0")] {
            buffer.extend_from_slice(&1i32.to_ne_bytes());
            buffer.extend_from_slice(&mask.to_ne_bytes());
            buffer.extend_from_slice(&0u32.to_ne_bytes());
            buffer.extend_from_slice(&(name.len() as u32).to_ne_bytes());
            buffer.extend_from_slice(name);
        }
        assert_eq!(
            events(&buffer),
            vec![(libc::IN_CREATE, &b"controlC1"[..]), (libc::IN_DELETE, b""), (libc::IN_DELETE, b"pcmC0D0p")]
        );
    }

    #[test]
    fn locking_without_cards_still_counts_and_watches() {
        let directory = tempfile::tempdir().unwrap();
        let mut switches = CaptureSwitches::new(directory.path());
        assert!(!switches.is_locked());
        assert!(switches.watch().is_none());

        // A regular file is not listed; one made later is opened, but it has
        // no element list and so holds no lock either.
        fs::write(directory.path().join("controlC0"), "").unwrap();
        switches.set_locked(true);
        assert!(switches.is_locked());
        assert!(switches.watch().is_some());
        fs::write(directory.path().join("controlC1"), "").unwrap();
        switches.read_events();
        assert!(switches.cards.is_empty());

        switches.set_locked(false);
        assert!(!switches.is_locked());
        assert!(switches.watch().is_some());
    }

    #[test]
    fn a_missing_directory_is_not_watched() {
        let directory = tempfile::tempdir().unwrap();
        let mut switches = CaptureSwitches::new(directory.path().join("snd"));
        switches.set_locked(true);
        assert!(switches.is_locked());
        assert!(switches.watch().is_none());
        assert!(matches!(switches.watch, Watch::Failed));
    }
}
