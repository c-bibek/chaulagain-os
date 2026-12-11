// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The Bluetooth rfkill switches, from /dev/rfkill.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Weak;

use danphe_base::EventLoop;
use danphe_base::event_loop::{READABLE, WatchId};

use super::manager::Manager;
use crate::i18n::tr;

/// struct rfkill_event of <linux/rfkill.h>, as /dev/rfkill reads and takes
/// it; checked against the header in tests/ffi_headers.rs.
#[repr(C, packed)]
#[derive(Copy, Clone, Default)]
pub(crate) struct RfkillEvent {
    pub idx: u32,
    pub kind: u8,
    pub op: u8,
    pub soft: u8,
    pub hard: u8,
}

pub(crate) const RFKILL_TYPE_BLUETOOTH: u8 = 2;
pub(crate) const RFKILL_OP_DEL: u8 = 1;
pub(crate) const RFKILL_OP_CHANGE_ALL: u8 = 3;
pub(crate) const RFKILL_EVENT_SIZE: usize = std::mem::size_of::<RfkillEvent>();

pub(crate) struct Rfkill {
    manager: Weak<Manager>,
    event_loop: Option<EventLoop>,
    fd: i32,
    watch: Option<WatchId>,
    // Soft and hard blocks by switch.
    states: RefCell<BTreeMap<u32, (bool, bool)>>,
}

impl Rfkill {
    pub fn new(manager: Weak<Manager>) -> Option<Box<Rfkill>> {
        // SAFETY: a plain open of a path we own the string of.
        let fd = unsafe { libc::open(c"/dev/rfkill".as_ptr(), libc::O_RDONLY | libc::O_NONBLOCK | libc::O_CLOEXEC) };
        if fd < 0 {
            return None;
        }
        let mut rfkill = Box::new(Rfkill { manager, event_loop: EventLoop::current(), fd, watch: None, states: RefCell::new(BTreeMap::new()) });
        let pointer: *const Rfkill = &*rfkill;
        if let Some(event_loop) = &rfkill.event_loop {
            // SAFETY: the watch goes with the Rfkill, whose box does not move.
            rfkill.watch = event_loop.watch(fd, READABLE, move |_| unsafe { (*pointer).read_events() }).ok();
        }
        rfkill.read_events();
        Some(rfkill)
    }

    pub fn hardware_blocked(&self) -> bool {
        self.states.borrow().values().any(|(_, hard)| *hard)
    }

    pub fn software_blocked(&self) -> bool {
        self.states.borrow().values().any(|(soft, _)| *soft)
    }

    /// Lifts the soft blocks of every Bluetooth switch.
    pub fn unblock(&self) -> bool {
        if !self.software_blocked() {
            return true;
        }
        // SAFETY: plain system calls on a descriptor of our own; the event
        // is a local, written whole.
        let (ok, error) = unsafe {
            let fd = libc::open(c"/dev/rfkill".as_ptr(), libc::O_WRONLY | libc::O_CLOEXEC);
            let event = RfkillEvent { kind: RFKILL_TYPE_BLUETOOTH, op: RFKILL_OP_CHANGE_ALL, ..RfkillEvent::default() };
            let ok = fd >= 0
                && libc::write(fd, (&event as *const RfkillEvent).cast(), RFKILL_EVENT_SIZE) == RFKILL_EVENT_SIZE as isize;
            let error = std::io::Error::last_os_error();
            if fd >= 0 {
                libc::close(fd);
            }
            (ok, error)
        };
        if !ok {
            if let Some(manager) = self.manager.upgrade() {
                let message = error.raw_os_error().map(strerror).unwrap_or_default();
                manager.fail(&danphe_base::i18n::format(&tr("Cannot unblock Bluetooth: {error}"), &[("error", &message)]));
            }
        }
        ok
    }

    fn read_events(&self) {
        let mut event = RfkillEvent::default();
        loop {
            // SAFETY: reads at most the event's size into it.
            let read = unsafe { libc::read(self.fd, (&mut event as *mut RfkillEvent).cast(), RFKILL_EVENT_SIZE) };
            if read != RFKILL_EVENT_SIZE as isize {
                break;
            }
            let RfkillEvent { idx, kind, op, soft, hard } = event;
            if op == RFKILL_OP_DEL {
                self.states.borrow_mut().remove(&idx);
            } else if kind == RFKILL_TYPE_BLUETOOTH {
                self.states.borrow_mut().insert(idx, (soft != 0, hard != 0));
            }
        }
        if let Some(manager) = self.manager.upgrade() {
            manager.emit_changed();
        }
    }
}

// The C library's words for an errno, as strerror gives them.
fn strerror(errno: i32) -> String {
    // SAFETY: strerror returns a string that stays valid until the next call
    // on this thread; it is copied at once.
    unsafe { std::ffi::CStr::from_ptr(libc::strerror(errno)).to_string_lossy().into_owned() }
}

impl Drop for Rfkill {
    fn drop(&mut self) {
        if let (Some(event_loop), Some(watch)) = (&self.event_loop, self.watch) {
            event_loop.unwatch(watch);
        }
        // SAFETY: our own descriptor, closed once.
        unsafe { libc::close(self.fd) };
    }
}

#[cfg(test)]
mod tests {
    use std::fmt::Write;
    use std::mem::offset_of;

    use super::*;

    #[test]
    fn declarations_match_the_headers() {
        let mut text = String::new();
        writeln!(text, "sizeof.rfkill_event {}", RFKILL_EVENT_SIZE).unwrap();
        writeln!(text, "rfkill_event.idx {}", offset_of!(RfkillEvent, idx)).unwrap();
        writeln!(text, "rfkill_event.type {}", offset_of!(RfkillEvent, kind)).unwrap();
        writeln!(text, "rfkill_event.op {}", offset_of!(RfkillEvent, op)).unwrap();
        writeln!(text, "rfkill_event.soft {}", offset_of!(RfkillEvent, soft)).unwrap();
        writeln!(text, "rfkill_event.hard {}", offset_of!(RfkillEvent, hard)).unwrap();
        writeln!(text, "const.RFKILL_TYPE_BLUETOOTH {RFKILL_TYPE_BLUETOOTH}").unwrap();
        writeln!(text, "const.RFKILL_OP_DEL {RFKILL_OP_DEL}").unwrap();
        writeln!(text, "const.RFKILL_OP_CHANGE_ALL {RFKILL_OP_CHANGE_ALL}").unwrap();
        crate::headers::check("rfkill", &text, &[]);
    }
}
