// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The VTs the login screen and the sessions run on, and logind's switch
//! between them. The VT values and layout here are checked against the
//! kernel's headers: tests/headers.c prints them, tests/headers.expected is
//! what it printed with Debian 13's, and the tests below compare both.

use std::ffi::{CString, c_char, c_int, c_short, c_ulong};
use std::rc::Rc;

use crate::bus::SystemBus;

pub const KDSETMODE: c_ulong = 0x4B3A;
pub const KDGETMODE: c_ulong = 0x4B3B;
pub const KD_TEXT: c_int = 0x00;
pub const KD_GRAPHICS: c_int = 0x01;
pub const VT_GETMODE: c_ulong = 0x5601;
pub const VT_AUTO: c_char = 0x00;
pub const VT_PROCESS: c_char = 0x01;

#[repr(C)]
#[derive(Default)]
pub struct vt_mode {
    pub mode: c_char,
    pub waitv: c_char,
    pub relsig: c_short,
    pub acqsig: c_short,
    pub frsig: c_short,
}

/// What the daemon does with VTs and logind's sessions; the tests put in
/// one where every VT is taken at once and every switch succeeds.
pub trait Terminal {
    /// A VT in KD_GRAPHICS that comes to the front keeps the previous
    /// master's frame instead of showing the console.
    fn set_graphics_mode(&self, vt: i32) -> bool;
    /// Undoes set_graphics_mode when nobody took the VT: in front,
    /// KD_GRAPHICS with VT_AUTO makes the kernel ignore every VT switch.
    fn restore_text_mode(&self, vt: i32);
    /// logind has taken the VT for a session's controller (VT_PROCESS).
    fn is_controlled(&self, vt: i32) -> bool;
    fn active_vt(&self) -> i32;
    /// logind's ActivateSession: the VT switch plus the DRM and input handover.
    fn activate_session(&self, session_id: &str) -> bool;
}

/// The machine's own VTs and logind.
pub struct SystemTerminal {
    bus: Rc<SystemBus>,
}

impl SystemTerminal {
    pub fn new(bus: Rc<SystemBus>) -> SystemTerminal {
        SystemTerminal { bus }
    }
}

struct Vt(c_int);

impl Vt {
    fn open(vt: i32) -> Option<Vt> {
        let path = CString::new(format!("/dev/tty{vt}")).ok()?;
        // SAFETY: a NUL-terminated path; the descriptor is closed on drop.
        let fd = unsafe { libc::open(path.as_ptr(), libc::O_RDWR | libc::O_NOCTTY | libc::O_CLOEXEC) };
        (fd >= 0).then_some(Vt(fd))
    }

    fn mode(&self) -> Option<vt_mode> {
        let mut mode = vt_mode::default();
        // SAFETY: VT_GETMODE fills a struct vt_mode.
        (unsafe { libc::ioctl(self.0, VT_GETMODE, &mut mode as *mut vt_mode) } == 0).then_some(mode)
    }
}

impl Drop for Vt {
    fn drop(&mut self) {
        // SAFETY: our own descriptor.
        unsafe { libc::close(self.0) };
    }
}

impl Terminal for SystemTerminal {
    fn set_graphics_mode(&self, vt: i32) -> bool {
        let Some(vt) = Vt::open(vt) else { return false };
        // SAFETY: KDSETMODE takes the mode as its argument.
        unsafe { libc::ioctl(vt.0, KDSETMODE, KD_GRAPHICS as c_ulong) == 0 }
    }

    fn restore_text_mode(&self, vt: i32) {
        let Some(vt) = Vt::open(vt) else { return };
        let Some(mode) = vt.mode() else { return };
        if mode.mode != VT_AUTO {
            return;
        }
        let mut kd_mode: c_int = KD_TEXT;
        // SAFETY: KDGETMODE writes an int; KDSETMODE takes the mode.
        unsafe {
            if libc::ioctl(vt.0, KDGETMODE, &mut kd_mode as *mut c_int) == 0 && kd_mode == KD_GRAPHICS {
                libc::ioctl(vt.0, KDSETMODE, KD_TEXT as c_ulong);
            }
        }
    }

    fn is_controlled(&self, vt: i32) -> bool {
        Vt::open(vt).and_then(|vt| vt.mode()).is_some_and(|mode| mode.mode == VT_PROCESS)
    }

    fn active_vt(&self) -> i32 {
        active_vt_from(&std::fs::read("/sys/class/tty/tty0/active").unwrap_or_default())
    }

    fn activate_session(&self, session_id: &str) -> bool {
        match self.bus.activate_session(session_id) {
            Ok(()) => true,
            Err(message) => {
                warning!("Cannot activate session {session_id} {message}");
                false
            }
        }
    }
}

// "tty2\n" names VT 2; anything else none.
fn active_vt_from(contents: &[u8]) -> i32 {
    let text = String::from_utf8_lossy(contents);
    let name = text.trim_matches(|c| matches!(c, ' ' | '\t' | '\n' | '\x0B' | '\x0C' | '\r'));
    if name.len() <= 3 {
        return 0;
    }
    name.get(3..).and_then(|number| number.parse::<i32>().ok()).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fmt::Write;
    use std::mem::{offset_of, size_of};
    use std::path::Path;
    use std::process::Command;

    #[test]
    fn the_active_vt_is_read_from_its_name() {
        assert_eq!(active_vt_from(b"tty2\n"), 2);
        assert_eq!(active_vt_from(b"tty12"), 12);
        assert_eq!(active_vt_from(b"tty"), 0);
        assert_eq!(active_vt_from(b""), 0);
        assert_eq!(active_vt_from(b"ttyX"), 0);
    }

    fn declared() -> String {
        let mut text = String::new();
        for (name, value) in [
            ("KDSETMODE", KDSETMODE as i64),
            ("KDGETMODE", KDGETMODE as i64),
            ("KD_TEXT", KD_TEXT as i64),
            ("KD_GRAPHICS", KD_GRAPHICS as i64),
            ("VT_GETMODE", VT_GETMODE as i64),
            ("VT_AUTO", VT_AUTO as i64),
            ("VT_PROCESS", VT_PROCESS as i64),
        ] {
            writeln!(text, "const.{name} {value}").unwrap();
        }
        for (field, offset) in [
            ("mode", offset_of!(vt_mode, mode)),
            ("waitv", offset_of!(vt_mode, waitv)),
            ("relsig", offset_of!(vt_mode, relsig)),
            ("acqsig", offset_of!(vt_mode, acqsig)),
            ("frsig", offset_of!(vt_mode, frsig)),
        ] {
            writeln!(text, "vt_mode.{field} {offset}").unwrap();
        }
        writeln!(text, "sizeof.vt_mode {}", size_of::<vt_mode>()).unwrap();
        text
    }

    fn compare(declared: &str, theirs: &str) {
        for (line, (ours, theirs)) in declared.lines().zip(theirs.lines()).enumerate() {
            assert_eq!(ours, theirs, "line {}", line + 1);
        }
        assert_eq!(declared.lines().count(), theirs.lines().count());
    }

    #[test]
    fn declarations_match_debian_13s_headers() {
        compare(&declared(), include_str!("../tests/headers.expected"));
    }

    #[test]
    fn declarations_match_the_headers_installed() {
        if !Path::new("/usr/include/linux/vt.h").exists() {
            eprintln!("skipped: no kernel headers");
            return;
        }
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/headers.c");
        let directory = danphe_base::file::TemporaryDirectory::new(std::env::temp_dir(), "vt-headers-").unwrap();
        let program = directory.path().join("headers");
        let compiled = Command::new("cc").arg("-o").arg(&program).arg(&source).status();
        match compiled {
            Err(_) => {
                eprintln!("skipped: no C compiler for the headers");
                return;
            }
            // With a compiler and the headers at hand, the program must build.
            Ok(status) => assert!(status.success(), "tests/headers.c does not build"),
        }
        let output = Command::new(&program).output().unwrap();
        compare(&declared(), &String::from_utf8(output.stdout).unwrap());
    }
}
