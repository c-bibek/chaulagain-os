// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Follows systemd-coredump's journal entries for this person's processes
//! from the moment it starts; earlier crashes are not reported. Reads the
//! journal through libsystemd's sd-journal.

use std::rc::{Rc, Weak};
use std::time::Duration;

use danphe_base::EventLoop;
use danphe_base::event_loop::WatchId;

use crate::coredump::Coredump;
use crate::timer::Timer;

/// sd-journal.h's SD_JOURNAL_LOCAL_ONLY, checked against the header in the tests.
pub const SD_JOURNAL_LOCAL_ONLY: libc::c_int = 1;

#[repr(C)]
struct SdJournal {
    _private: [u8; 0],
}

#[link(name = "systemd")]
unsafe extern "C" {
    fn sd_journal_open(journal: *mut *mut SdJournal, flags: libc::c_int) -> libc::c_int;
    fn sd_journal_close(journal: *mut SdJournal);
    fn sd_journal_get_fd(journal: *mut SdJournal) -> libc::c_int;
    fn sd_journal_get_events(journal: *mut SdJournal) -> libc::c_int;
    fn sd_journal_get_timeout(journal: *mut SdJournal, timeout_usec: *mut u64) -> libc::c_int;
    fn sd_journal_process(journal: *mut SdJournal) -> libc::c_int;
    fn sd_journal_add_match(journal: *mut SdJournal, data: *const libc::c_void, size: libc::size_t) -> libc::c_int;
    fn sd_journal_set_data_threshold(journal: *mut SdJournal, size: libc::size_t) -> libc::c_int;
    fn sd_journal_seek_tail(journal: *mut SdJournal) -> libc::c_int;
    fn sd_journal_previous(journal: *mut SdJournal) -> libc::c_int;
    fn sd_journal_next(journal: *mut SdJournal) -> libc::c_int;
    fn sd_journal_get_data(
        journal: *mut SdJournal,
        field: *const libc::c_char,
        data: *mut *const libc::c_void,
        length: *mut libc::size_t,
    ) -> libc::c_int;
}

// systemd-coredump's "Process … dumped core." message.
const COREDUMP_MESSAGE_ID: &str = "MESSAGE_ID=fc2e22bc6ee647b6b90729ab34a250b1";
// What a program that loads code other than as ELF logs before it dies, so
// its frames can be named; see Coredump::add_program_symbols.
const PROGRAM_CRASH_MESSAGE_ID: &str = "MESSAGE_ID=af9beb45ed294df2905ec4ec78887192";

// An open journal, closed when it goes.
struct Journal(*mut SdJournal);

impl Journal {
    fn open() -> Option<Journal> {
        let mut journal = std::ptr::null_mut();
        // SAFETY: sd_journal_open fills the pointer on success.
        if unsafe { sd_journal_open(&mut journal, SD_JOURNAL_LOCAL_ONLY) } < 0 || journal.is_null() {
            return None;
        }
        Some(Journal(journal))
    }

    fn add_match(&self, text: &str) {
        // SAFETY: the bytes and their length; the journal copies them.
        unsafe { sd_journal_add_match(self.0, text.as_ptr().cast(), text.len()) };
    }

    fn field(&self, name: &str) -> String {
        let Ok(field) = std::ffi::CString::new(name) else { return String::new() };
        let mut data: *const libc::c_void = std::ptr::null();
        let mut length: libc::size_t = 0;
        // SAFETY: the journal returns a pointer into its own mapping, valid
        // until the next call; copied at once.
        if unsafe { sd_journal_get_data(self.0, field.as_ptr(), &mut data, &mut length) } < 0 || data.is_null() {
            return String::new();
        }
        let prefix = name.len() + 1;
        if length < prefix {
            return String::new();
        }
        let bytes = unsafe { std::slice::from_raw_parts(data.cast::<u8>(), length) };
        String::from_utf8_lossy(&bytes[prefix..]).into_owned()
    }
}

impl Drop for Journal {
    fn drop(&mut self) {
        // SAFETY: opened by us, closed once.
        unsafe { sd_journal_close(self.0) };
    }
}

fn number<T: std::str::FromStr>(text: &str) -> Option<T> {
    let digits = text.strip_prefix('-').unwrap_or(text);
    if digits.is_empty() || !digits.bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

// The program logs its entry before the kernel even starts the dump, so it
// is in the journal by now.
fn add_program_symbols(dump: &mut Coredump) {
    let Some(journal) = Journal::open() else { return };
    journal.add_match(PROGRAM_CRASH_MESSAGE_ID);
    journal.add_match(&format!("_PID={}", dump.pid));
    // SAFETY: calls on our own open journal.
    unsafe {
        sd_journal_set_data_threshold(journal.0, 0);
        sd_journal_seek_tail(journal.0);
        if sd_journal_previous(journal.0) > 0 {
            dump.add_program_symbols(&journal.field("DANPHE_CRASH_SYMBOLS"), &journal.field("DANPHE_CRASH_MODULES"));
        }
    }
}

pub struct CoredumpJournal {
    this: Weak<CoredumpJournal>,
    coredump: Box<dyn Fn(&Coredump)>,
    journal: Option<Journal>,
    watch: std::cell::Cell<Option<WatchId>>,
    timeout: Timer,
}

impl CoredumpJournal {
    pub fn new(coredump: impl Fn(&Coredump) + 'static) -> Rc<CoredumpJournal> {
        // Without a persistent journal, entries land in the system journal,
        // which only the adm and systemd-journal groups may read.
        let journal = match Journal::open() {
            Some(journal) => {
                // SAFETY: on our own open journal.
                if unsafe { sd_journal_get_fd(journal.0) } < 0 {
                    warning!("Crash reports: cannot watch the journal");
                    None
                } else {
                    Some(journal)
                }
            }
            None => {
                warning!("Crash reports: cannot open the journal");
                None
            }
        };
        let follower = Rc::new_cyclic(|this| CoredumpJournal {
            this: this.clone(),
            coredump: Box::new(coredump),
            journal,
            watch: std::cell::Cell::new(None),
            timeout: Timer::new(),
        });
        follower.timeout.set_single_shot(true);
        let weak = follower.this.clone();
        follower.timeout.set_callback(move || {
            if let Some(follower) = weak.upgrade() {
                follower.read_new_entries();
            }
        });
        let Some(journal) = &follower.journal else { return follower };
        journal.add_match(COREDUMP_MESSAGE_ID);
        // SAFETY: getuid cannot fail.
        journal.add_match(&format!("COREDUMP_UID={}", unsafe { libc::getuid() }));
        // SAFETY: calls on our own open journal.
        let (fd, events) = unsafe {
            // The stack trace of a process with many threads outgrows the
            // 64 KiB default.
            sd_journal_set_data_threshold(journal.0, 0);
            sd_journal_seek_tail(journal.0);
            // Steps onto the last entry, so the next one is the first new entry.
            sd_journal_previous(journal.0);
            (sd_journal_get_fd(journal.0), sd_journal_get_events(journal.0))
        };
        if let Some(event_loop) = EventLoop::current() {
            let weak = follower.this.clone();
            let watch = event_loop.watch(fd, events.max(0) as u32, move |_| {
                if let Some(follower) = weak.upgrade() {
                    follower.read_new_entries();
                }
            });
            follower.watch.set(watch.ok());
        }
        follower.schedule_timeout();
        follower
    }

    pub fn is_open(&self) -> bool {
        self.journal.is_some()
    }

    fn read_new_entries(&self) {
        let Some(journal) = &self.journal else { return };
        // SAFETY: calls on our own open journal.
        unsafe { sd_journal_process(journal.0) };
        while unsafe { sd_journal_next(journal.0) } > 0 {
            let dump = self.current_entry(journal);
            (self.coredump)(&dump);
        }
        self.schedule_timeout();
    }

    fn schedule_timeout(&self) {
        let Some(journal) = &self.journal else { return };
        // Some journal changes only show up after a timeout, not on the fd.
        let mut until: u64 = 0;
        // SAFETY: on our own open journal, into our own value.
        if unsafe { sd_journal_get_timeout(journal.0, &mut until) } < 0 || until == u64::MAX {
            self.timeout.stop();
            return;
        }
        let mut now = libc::timespec { tv_sec: 0, tv_nsec: 0 };
        // SAFETY: fills our own struct.
        unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut now) };
        let now_us = now.tv_sec as u64 * 1_000_000 + now.tv_nsec as u64 / 1000;
        let delay_ms = if until > now_us { (until - now_us).div_ceil(1000) } else { 0 };
        self.timeout.start_with(Duration::from_millis(delay_ms.min(60_000)));
    }

    fn current_entry(&self, journal: &Journal) -> Coredump {
        let mut dump = Coredump {
            pid: number(&journal.field("COREDUMP_PID")).unwrap_or(0),
            signal: number(&journal.field("COREDUMP_SIGNAL")).unwrap_or(0),
            signal_name: journal.field("COREDUMP_SIGNAL_NAME"),
            executable: journal.field("COREDUMP_EXE"),
            command_line: journal.field("COREDUMP_CMDLINE"),
            user_unit: journal.field("COREDUMP_USER_UNIT"),
            cgroup: journal.field("COREDUMP_CGROUP"),
            ..Coredump::default()
        };
        // Seconds precision, in microseconds.
        let timestamp: i64 = number(&journal.field("COREDUMP_TIMESTAMP")).unwrap_or(0);
        if timestamp > 0 {
            dump.time = timestamp / 1000;
        }
        dump.threads = Coredump::parse_stack_trace(&journal.field("MESSAGE"));
        if dump.pid != 0 {
            add_program_symbols(&mut dump);
        }
        dump
    }
}

impl Drop for CoredumpJournal {
    fn drop(&mut self) {
        if let (Some(watch), Some(event_loop)) = (self.watch.take(), EventLoop::current()) {
            event_loop.unwatch(watch);
        }
    }
}
