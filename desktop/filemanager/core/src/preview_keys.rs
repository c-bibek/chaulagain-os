// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Quick Look's D-Bus interface carries keys as codes (letters upper case,
//! special keys from 0x01000000) and modifiers as bits from 0x02000000 up.

use danphe_ui::event::{ALT, CONTROL, SHIFT, SUPER};
use danphe_ui::keys;

const ESCAPE: i32 = 0x01000000;
const LEFT: i32 = 0x01000012;
const UP: i32 = 0x01000013;
const RIGHT: i32 = 0x01000014;
const DOWN: i32 = 0x01000015;
const SPACE: i32 = 0x20;

const SHIFT_BIT: i32 = 0x02000000;
const CONTROL_BIT: i32 = 0x04000000;
const ALT_BIT: i32 = 0x08000000;
const META_BIT: i32 = 0x10000000;

/// 0 for a key the interface does not carry.
pub fn to_wire_key(keysym: u32) -> i32 {
    match keysym {
        keys::ESCAPE => return ESCAPE,
        keys::LEFT => return LEFT,
        keys::UP => return UP,
        keys::RIGHT => return RIGHT,
        keys::DOWN => return DOWN,
        keys::SPACE => return SPACE,
        _ => {}
    }
    // Letters travel as their upper case code.
    if (u32::from(b'a')..=u32::from(b'z')).contains(&keysym) {
        return (keysym - u32::from(b'a') + u32::from(b'A')) as i32;
    }
    if keysym < 0x80 {
        return keysym as i32;
    }
    0
}

pub fn from_wire_key(key: i32) -> u32 {
    match key {
        ESCAPE => return keys::ESCAPE,
        LEFT => return keys::LEFT,
        UP => return keys::UP,
        RIGHT => return keys::RIGHT,
        DOWN => return keys::DOWN,
        _ => {}
    }
    if (i32::from(b'A')..=i32::from(b'Z')).contains(&key) {
        return (key - i32::from(b'A') + i32::from(b'a')) as u32;
    }
    if key > 0 && key < 0x80 {
        return key as u32;
    }
    0
}

pub fn to_wire_modifiers(modifiers: u32) -> i32 {
    (if modifiers & SHIFT != 0 { SHIFT_BIT } else { 0 })
        | (if modifiers & CONTROL != 0 { CONTROL_BIT } else { 0 })
        | (if modifiers & ALT != 0 { ALT_BIT } else { 0 })
        | (if modifiers & SUPER != 0 { META_BIT } else { 0 })
}

pub fn from_wire_modifiers(modifiers: i32) -> u32 {
    (if modifiers & SHIFT_BIT != 0 { SHIFT } else { 0 })
        | (if modifiers & CONTROL_BIT != 0 { CONTROL } else { 0 })
        | (if modifiers & ALT_BIT != 0 { ALT } else { 0 })
        | (if modifiers & META_BIT != 0 { SUPER } else { 0 })
}
