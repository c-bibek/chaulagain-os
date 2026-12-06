// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The Calculator's own colours.

use danphe_ui::colors::{ColorId, ColorMixer, ColorProvider, darker, lighter, with_alpha};
use danphe_ui::{Color, Theme};

/// Translucent over the window's blur.
pub const WINDOW_BACKGROUND: ColorId = ColorId::application(0);
/// The digit keys, their rims (lit at the top and the bottom) and states.
pub const KEY: ColorId = ColorId::application(1);
pub const KEY_RIM: ColorId = ColorId::application(2);
pub const KEY_HOVERED: ColorId = ColorId::application(3);
pub const KEY_PRESSED: ColorId = ColorId::application(4);
/// AC, %, backspace and the operators.
pub const OPERATOR_KEY: ColorId = ColorId::application(5);
pub const OPERATOR_KEY_RIM: ColorId = ColorId::application(6);
pub const OPERATOR_KEY_HOVERED: ColorId = ColorId::application(7);
pub const OPERATOR_KEY_PRESSED: ColorId = ColorId::application(8);
/// The = key.
pub const ACCENT_KEY: ColorId = ColorId::application(9);
pub const ACCENT_KEY_RIM: ColorId = ColorId::application(10);
pub const ACCENT_KEY_HOVERED: ColorId = ColorId::application(11);
pub const ACCENT_KEY_PRESSED: ColorId = ColorId::application(12);
/// The = key while the window is inactive.
pub const INACTIVE_ACCENT_KEY: ColorId = ColorId::application(13);
pub const INACTIVE_ACCENT_KEY_RIM: ColorId = ColorId::application(14);
pub const KEY_SHADOW: ColorId = ColorId::application(15);
/// The glow under the = key.
pub const ACCENT_KEY_SHADOW: ColorId = ColorId::application(16);

fn mix(mixer: &mut ColorMixer, theme: &Theme) {
    let dark = theme.dark_mode;
    let pick = |dark_value: u32, light_value: u32| Color::rgb(if dark { dark_value } else { light_value });
    mixer.set(WINDOW_BACKGROUND, pick(0x000000, 0xE8E8E8).with_alpha(0.95));
    let key = pick(0x5A5A5A, 0xF7F7F7);
    mixer.set(KEY, key);
    mixer.set(KEY_RIM, pick(0x7A7A7A, 0xFCFCFC));
    mixer.set(KEY_HOVERED, if dark { key.lighter(1.12) } else { key.darker(1.03) });
    mixer.set(KEY_PRESSED, if dark { key.lighter(1.3) } else { key.darker(1.08) });
    let operator = pick(0x272727, 0xEBEBEB);
    mixer.set(OPERATOR_KEY, operator);
    mixer.set(OPERATOR_KEY_RIM, pick(0x3A3A3A, 0xF5F5F5));
    mixer.set(OPERATOR_KEY_HOVERED, if dark { Color::rgb(0x323232) } else { operator.darker(1.03) });
    mixer.set(OPERATOR_KEY_PRESSED, if dark { Color::rgb(0x404040) } else { operator.darker(1.08) });
    mixer.set(ACCENT_KEY, ColorId::HIGHLIGHT);
    mixer.set(ACCENT_KEY_RIM, lighter(ColorId::HIGHLIGHT, 1.2));
    mixer.set(
        ACCENT_KEY_HOVERED,
        if dark { lighter(ColorId::HIGHLIGHT, 1.06) } else { darker(ColorId::HIGHLIGHT, 1.05) },
    );
    mixer.set(
        ACCENT_KEY_PRESSED,
        if dark { lighter(ColorId::HIGHLIGHT, 1.14) } else { darker(ColorId::HIGHLIGHT, 1.14) },
    );
    mixer.set(INACTIVE_ACCENT_KEY, pick(0x6E6E6E, 0xB8B8B8));
    mixer.set(INACTIVE_ACCENT_KEY_RIM, pick(0x8A8A8A, 0xCDCDCD));
    mixer.set(KEY_SHADOW, Color::BLACK.with_alpha(if dark { 0.0 } else { 0.07 }));
    mixer.set(ACCENT_KEY_SHADOW, with_alpha(ColorId::HIGHLIGHT, if dark { 0.3 } else { 0.35 }));
}

/// Adds the Calculator's colours to every theme.
pub fn register() {
    ColorProvider::add_mixer(mix);
}
