// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The parts of libpam the helper uses, bound by hand. Every value and
//! layout here is checked against the headers: tests/headers.c prints them
//! from the C side, tests/headers.expected is what it printed with Debian
//! 13's, and the tests below compare both with these declarations.

#![allow(non_camel_case_types)]

use std::ffi::{c_char, c_int, c_void};

pub const PAM_SUCCESS: c_int = 0;
pub const PAM_BUF_ERR: c_int = 5;
pub const PAM_NEW_AUTHTOK_REQD: c_int = 12;
pub const PAM_SESSION_ERR: c_int = 14;
pub const PAM_CONV_ERR: c_int = 19;

pub const PAM_ESTABLISH_CRED: c_int = 0x0002;
pub const PAM_DELETE_CRED: c_int = 0x0004;
pub const PAM_CHANGE_EXPIRED_AUTHTOK: c_int = 0x0020;

pub const PAM_USER: c_int = 2;
pub const PAM_TTY: c_int = 3;

pub const PAM_PROMPT_ECHO_OFF: c_int = 1;
pub const PAM_PROMPT_ECHO_ON: c_int = 2;
pub const PAM_ERROR_MSG: c_int = 3;
pub const PAM_TEXT_INFO: c_int = 4;

pub const PAM_MAX_NUM_MSG: c_int = 32;

#[repr(C)]
pub struct pam_message {
    pub msg_style: c_int,
    pub msg: *const c_char,
}

#[repr(C)]
pub struct pam_response {
    pub resp: *mut c_char,
    pub resp_retcode: c_int,
}

pub type Conversation =
    extern "C" fn(c_int, *mut *const pam_message, *mut *mut pam_response, *mut c_void) -> c_int;

#[repr(C)]
pub struct pam_conv {
    pub conv: Option<Conversation>,
    pub appdata_ptr: *mut c_void,
}

#[repr(C)]
pub struct pam_handle_t {
    _private: [u8; 0],
}

#[link(name = "pam")]
unsafe extern "C" {
    pub fn pam_start(
        service: *const c_char,
        user: *const c_char,
        conversation: *const pam_conv,
        handle: *mut *mut pam_handle_t,
    ) -> c_int;
    pub fn pam_end(handle: *mut pam_handle_t, status: c_int) -> c_int;
    pub fn pam_authenticate(handle: *mut pam_handle_t, flags: c_int) -> c_int;
    pub fn pam_acct_mgmt(handle: *mut pam_handle_t, flags: c_int) -> c_int;
    pub fn pam_chauthtok(handle: *mut pam_handle_t, flags: c_int) -> c_int;
    pub fn pam_setcred(handle: *mut pam_handle_t, flags: c_int) -> c_int;
    pub fn pam_open_session(handle: *mut pam_handle_t, flags: c_int) -> c_int;
    pub fn pam_close_session(handle: *mut pam_handle_t, flags: c_int) -> c_int;
    pub fn pam_get_item(handle: *const pam_handle_t, item: c_int, value: *mut *const c_void) -> c_int;
    pub fn pam_set_item(handle: *mut pam_handle_t, item: c_int, value: *const c_void) -> c_int;
    pub fn pam_putenv(handle: *mut pam_handle_t, name_value: *const c_char) -> c_int;
    pub fn pam_getenv(handle: *mut pam_handle_t, name: *const c_char) -> *const c_char;
    pub fn pam_getenvlist(handle: *mut pam_handle_t) -> *mut *mut c_char;
    pub fn pam_strerror(handle: *mut pam_handle_t, status: c_int) -> *const c_char;
}

#[cfg(test)]
mod tests {
    use std::fmt::Write;
    use std::mem::{offset_of, size_of};
    use std::path::Path;
    use std::process::Command;

    use super::*;

    /// The lines tests/headers.c prints, from the declarations here.
    fn declared() -> String {
        let mut text = String::new();
        macro_rules! c {
            ($($name:ident),+) => {
                $(writeln!(text, "const.{} {}", stringify!($name), $name as i64).unwrap();)+
            };
        }
        macro_rules! o {
            ($kind:ident, $($field:ident),+) => {
                $(writeln!(text, "{}.{} {}", stringify!($kind), stringify!($field), offset_of!($kind, $field)).unwrap();)+
            };
        }
        c!(PAM_SUCCESS, PAM_BUF_ERR, PAM_NEW_AUTHTOK_REQD, PAM_SESSION_ERR, PAM_CONV_ERR);
        c!(PAM_ESTABLISH_CRED, PAM_DELETE_CRED, PAM_CHANGE_EXPIRED_AUTHTOK, PAM_USER, PAM_TTY);
        c!(PAM_PROMPT_ECHO_OFF, PAM_PROMPT_ECHO_ON, PAM_ERROR_MSG, PAM_TEXT_INFO, PAM_MAX_NUM_MSG);
        o!(pam_message, msg_style, msg);
        o!(pam_response, resp, resp_retcode);
        o!(pam_conv, conv, appdata_ptr);
        for (name, size) in [
            ("pam_message", size_of::<pam_message>()),
            ("pam_response", size_of::<pam_response>()),
            ("pam_conv", size_of::<pam_conv>()),
        ] {
            writeln!(text, "sizeof.{name} {size}").unwrap();
        }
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

    // The headers of the system at hand, where a C compiler and libpam's
    // development files are.
    #[test]
    fn declarations_match_the_headers_installed() {
        if !Path::new("/usr/include/security/pam_appl.h").exists() {
            eprintln!("skipped: no libpam development files");
            return;
        }
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/headers.c");
        let directory = danphe_base::file::TemporaryDirectory::new(std::env::temp_dir(), "pam-headers-").unwrap();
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
