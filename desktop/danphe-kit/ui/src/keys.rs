// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The keysyms [`crate::event::KeyEvent::key`] carries, for the keys views
//! handle. Letters and digits are their ASCII codes, letters in lower case.

pub const SPACE: u32 = 0x0020;
pub const BACKSPACE: u32 = 0xff08;
pub const TAB: u32 = 0xff09;
pub const RETURN: u32 = 0xff0d;
pub const ESCAPE: u32 = 0xff1b;
pub const HOME: u32 = 0xff50;
pub const LEFT: u32 = 0xff51;
pub const UP: u32 = 0xff52;
pub const RIGHT: u32 = 0xff53;
pub const DOWN: u32 = 0xff54;
pub const PAGE_UP: u32 = 0xff55;
pub const PAGE_DOWN: u32 = 0xff56;
pub const END: u32 = 0xff57;
pub const INSERT: u32 = 0xff63;
pub const MENU: u32 = 0xff67;
pub const KEYPAD_ENTER: u32 = 0xff8d;
pub const F1: u32 = 0xffbe;
pub const F4: u32 = 0xffc1;
pub const DELETE: u32 = 0xffff;

/// The key of a letter or digit, by its character.
pub const fn letter(c: char) -> u32 {
    if c.is_ascii_uppercase() { c.to_ascii_lowercase() as u32 } else { c as u32 }
}
