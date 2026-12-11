// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The file manager's own colours, after the toolkit's, for each theme.

use danphe_ui::colors::{ColorId, ColorMixer, ColorProvider, ColorRecipe, darker, lighter, with_alpha};
use danphe_ui::{Color, Theme};

pub const CHOOSER_SIDEBAR_BACKGROUND: ColorId = ColorId::application(0);
pub const ALTERNATE_ROW: ColorId = ColorId::application(1);
pub const RUBBER_BAND_FILL: ColorId = ColorId::application(2);
pub const RUBBER_BAND_BORDER: ColorId = ColorId::application(3);
pub const PATH_EDITOR_TEXT: ColorId = ColorId::application(4);
pub const PATH_EDITOR_BACKGROUND: ColorId = ColorId::application(5);
pub const SEARCH_SCOPE_SELECTED: ColorId = ColorId::application(6);

pub fn add_colors(mixer: &mut ColorMixer, theme: &Theme) {
    let dark = theme.dark_mode;
    mixer.set(
        CHOOSER_SIDEBAR_BACKGROUND,
        if dark { lighter(ColorId::BACKGROUND, 1.35) } else { darker(ColorId::BACKGROUND, 1.04) },
    );
    mixer.set(ALTERNATE_ROW, with_alpha(ColorId::TEXT, if dark { 0.03 } else { 0.025 }));
    mixer.set(
        RUBBER_BAND_FILL,
        if dark { ColorRecipe::from(Color::rgb(0xffffff).with_alpha(0.12)) } else { with_alpha(ColorId::DISABLED_TEXT, 0.08) },
    );
    mixer.set(
        RUBBER_BAND_BORDER,
        if dark { ColorRecipe::from(Color::rgb(0xffffff).with_alpha(0.7)) } else { with_alpha(ColorId::DISABLED_TEXT, 0.5) },
    );
    mixer.set(PATH_EDITOR_TEXT, if dark { Color::rgb(0xffffff) } else { Color::rgb(0x000000) });
    mixer.set(
        PATH_EDITOR_BACKGROUND,
        if dark { lighter(ColorId::SECOND_BACKGROUND, 1.7) } else { ColorRecipe::from(ColorId::SECOND_BACKGROUND) },
    );
    mixer.set(SEARCH_SCOPE_SELECTED, with_alpha(ColorId::HIGHLIGHT, if dark { 0.3 } else { 0.15 }));
}

/// Adds the colours to every theme; call it before the first window.
pub fn register() {
    use std::cell::Cell;
    thread_local! {
        static ADDED: Cell<bool> = const { Cell::new(false) };
    }
    if !ADDED.with(|added| added.replace(true)) {
        ColorProvider::add_mixer(add_colors);
    }
}
