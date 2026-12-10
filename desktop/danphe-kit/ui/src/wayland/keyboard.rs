// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Turns the compositor's key codes into key events with xkb: the keymap it
//! sends, the modifiers it reports, and compose sequences (dead keys).

use std::os::fd::OwnedFd;

use xkbcommon::xkb;

use crate::event::{ALT, CONTROL, KeyEvent, Modifiers, NO_MODIFIER, SHIFT, SUPER};

const KEY_ISO_LEFT_TAB: u32 = 0xfe20;
const KEY_TAB: u32 = 0xff09;

pub struct Keyboard {
    context: xkb::Context,
    keymap: Option<xkb::Keymap>,
    state: Option<xkb::State>,
    compose: Option<xkb::compose::State>,
    modifiers: Modifiers,
    /// Repeats a second; 0 turns repeating off.
    pub repeat_rate: i32,
    /// Milliseconds before the first repeat.
    pub repeat_delay: i32,
}

impl Default for Keyboard {
    fn default() -> Self {
        Keyboard {
            context: xkb::Context::new(xkb::CONTEXT_NO_FLAGS),
            keymap: None,
            state: None,
            compose: None,
            modifiers: NO_MODIFIER,
            repeat_rate: 25,
            repeat_delay: 600,
        }
    }
}

impl Keyboard {
    pub fn set_keymap(&mut self, fd: OwnedFd, size: u32) {
        // SAFETY: the compositor sent a keymap of `size` bytes in `fd`,
        // which the library maps privately.
        let keymap = unsafe {
            xkb::Keymap::new_from_fd(
                &self.context,
                fd,
                size as usize,
                xkb::KEYMAP_FORMAT_TEXT_V1,
                xkb::KEYMAP_COMPILE_NO_FLAGS,
            )
        };
        let Ok(Some(keymap)) = keymap else {
            return;
        };
        self.state = Some(xkb::State::new(&keymap));
        self.keymap = Some(keymap);
        if self.compose.is_none() {
            let locale = std::env::var_os("LC_ALL")
                .filter(|v| !v.is_empty())
                .or_else(|| std::env::var_os("LC_CTYPE").filter(|v| !v.is_empty()))
                .or_else(|| std::env::var_os("LANG").filter(|v| !v.is_empty()))
                .unwrap_or_else(|| "C".into());
            if let Ok(table) =
                xkb::compose::Table::new_from_locale(&self.context, &locale, xkb::compose::COMPILE_NO_FLAGS)
            {
                self.compose = Some(xkb::compose::State::new(&table, xkb::compose::STATE_NO_FLAGS));
            }
        }
    }

    pub fn update_modifiers(&mut self, depressed: u32, latched: u32, locked: u32, group: u32) {
        let Some(state) = self.state.as_mut() else {
            return;
        };
        state.update_mask(depressed, latched, locked, 0, 0, group);
        let active = |name: &str| state.mod_name_is_active(name, xkb::STATE_MODS_EFFECTIVE);
        let mut modifiers = NO_MODIFIER;
        if active(xkb::MOD_NAME_SHIFT) {
            modifiers |= SHIFT;
        }
        if active(xkb::MOD_NAME_CTRL) {
            modifiers |= CONTROL;
        }
        if active(xkb::MOD_NAME_ALT) {
            modifiers |= ALT;
        }
        if active(xkb::MOD_NAME_LOGO) {
            modifiers |= SUPER;
        }
        self.modifiers = modifiers;
    }

    pub fn modifiers(&self) -> Modifiers {
        self.modifiers
    }

    /// Whether holding the key down repeats it.
    pub fn repeats(&self, evdev: u32) -> bool {
        self.keymap.as_ref().is_some_and(|keymap| keymap.key_repeats(xkb::Keycode::new(evdev + 8)))
    }

    /// The event for a key, by its evdev code; `None` in the middle of a
    /// compose sequence, or for a cancelled one. Releases and repeats don't
    /// feed the sequence (`compose` false).
    pub fn translate(&mut self, evdev: u32, compose: bool) -> Option<KeyEvent> {
        let state = self.state.as_ref()?;
        let keycode = xkb::Keycode::new(evdev + 8);
        let mut symbol = state.key_get_one_sym(keycode).raw();
        let mut text = None;
        if compose {
            if let Some(composer) = self.compose.as_mut() {
                match composer.feed(xkb::Keysym::new(symbol)) {
                    xkb::compose::FeedResult::Accepted => match composer.status() {
                        xkb::compose::Status::Composing => return None,
                        xkb::compose::Status::Cancelled => {
                            composer.reset();
                            return None;
                        }
                        xkb::compose::Status::Composed => {
                            if let Some(composed) = composer.keysym() {
                                symbol = composed.raw();
                            }
                            text = composer.utf8();
                            composer.reset();
                        }
                        xkb::compose::Status::Nothing => {}
                    },
                    xkb::compose::FeedResult::Ignored => {}
                }
            }
        }
        let mut text = text.unwrap_or_else(|| state.key_get_utf8(keycode));
        // Control characters are what Ctrl turns letters into, not text.
        let mut chars = text.chars();
        if let (Some(first), None) = (chars.next(), chars.next()) {
            if (first as u32) < 0x20 || first as u32 == 0x7f {
                text.clear();
            }
        }
        let key = if symbol == KEY_ISO_LEFT_TAB { KEY_TAB } else { to_lower(symbol) };
        Some(KeyEvent { key, keycode: evdev, text, modifiers: self.modifiers, repeat: false })
    }
}

// libxkbcommon's own, which the crate doesn't wrap.
unsafe extern "C" {
    fn xkb_keysym_to_lower(keysym: u32) -> u32;
}

/// A keysym as key events carry it: letters in lower case, ISO_Left_Tab as
/// Tab.
pub(crate) fn normalize_keysym(symbol: u32) -> u32 {
    if symbol == KEY_ISO_LEFT_TAB { KEY_TAB } else { to_lower(symbol) }
}

/// The lower case keysym of a letter, as xkb defines it.
fn to_lower(symbol: u32) -> u32 {
    // SAFETY: a pure function of its argument.
    unsafe { xkb_keysym_to_lower(symbol) }
}
