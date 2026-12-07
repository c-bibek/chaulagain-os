// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! libwayland-client's connection, which the recorder opens and closes
//! itself, as it always has; wayland-client works on it in between.

#![allow(non_camel_case_types)]

use libc::c_char;

#[repr(C)]
pub struct wl_display {
    _private: [u8; 0],
}

#[link(name = "wayland-client")]
unsafe extern "C" {
    /// WAYLAND_SOCKET's descriptor, else the socket WAYLAND_DISPLAY (or
    /// wayland-0) names; null when there is none, with libwayland's own
    /// message about why on standard error.
    pub fn wl_display_connect(name: *const c_char) -> *mut wl_display;
    pub fn wl_display_disconnect(display: *mut wl_display);
}
