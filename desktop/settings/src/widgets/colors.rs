// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Settings' own colours, after the toolkit's, for each theme.

use danphe_ui::colors::{ColorId, ColorMixer, ColorProvider, ColorRecipe, darker, lighter, with_alpha};
use danphe_ui::{Color, Theme};

pub const SIDEBAR_BACKGROUND: ColorId = ColorId::application(0);
pub const SIDEBAR_ITEM_CURRENT: ColorId = ColorId::application(1);
pub const SIDEBAR_SEARCH: ColorId = ColorId::application(2);
pub const ROW_HIGHLIGHT: ColorId = ColorId::application(3);
pub const STANDARD_BUTTON_BACKGROUND: ColorId = ColorId::application(4);
pub const KEY_CAP: ColorId = ColorId::application(5);
pub const PREFERRED_LANGUAGE_TAG: ColorId = ColorId::application(6);
pub const WALLPAPER_PLACEHOLDER: ColorId = ColorId::application(7);
pub const TIME_ZONE_MAP_PILL: ColorId = ColorId::application(8);
pub const BATTERY_CHIP_BACKGROUND: ColorId = ColorId::application(9);
pub const BATTERY_CHIP_BORDER: ColorId = ColorId::application(10);
pub const GRAPH_GRID: ColorId = ColorId::application(11);
pub const GRAPH_BASELINE: ColorId = ColorId::application(12);
pub const GRAPH_PROBE: ColorId = ColorId::application(13);

const WHITE: Color = Color::rgb(0xFFFFFF);
const BLACK: Color = Color::rgb(0x000000);

pub fn add_settings_colors(mixer: &mut ColorMixer, theme: &Theme) {
    let dark = theme.dark_mode;
    // The theme's background, lightened or darkened, then made translucent.
    let sidebar = if dark { theme.background.lighter(1.5) } else { theme.background.darker(1.05) };
    mixer.set(SIDEBAR_BACKGROUND, sidebar.with_alpha(0.7));
    mixer.set(SIDEBAR_ITEM_CURRENT, with_alpha(ColorId::TEXT, if dark { 0.1 } else { 0.05 }));
    mixer.set(
        SIDEBAR_SEARCH,
        if dark { with_alpha(ColorId::TEXT, 0.08) } else { ColorRecipe::from(ColorId::SECOND_BACKGROUND) },
    );
    mixer.set(ROW_HIGHLIGHT, with_alpha(ColorId::TEXT, if dark { 0.05 } else { 0.15 }));
    mixer.set(STANDARD_BUTTON_BACKGROUND, if dark { Color::rgb(0x363636) } else { WHITE });
    mixer.set(
        KEY_CAP,
        if dark { lighter(ColorId::SECOND_BACKGROUND, 1.6) } else { darker(ColorId::SECOND_BACKGROUND, 1.08) },
    );
    mixer.set(PREFERRED_LANGUAGE_TAG, with_alpha(ColorId::HIGHLIGHT, if dark { 0.2 } else { 0.12 }));
    mixer.set(WALLPAPER_PLACEHOLDER, if dark { WHITE } else { Color::rgb(0xC8CAD5) });
    mixer.set(TIME_ZONE_MAP_PILL, if dark { BLACK.with_alpha(0.6) } else { WHITE.with_alpha(0.9) });
    mixer.set(
        BATTERY_CHIP_BACKGROUND,
        if dark { ColorId::ALTERNATE_BACKGROUND } else { ColorId::BACKGROUND },
    );
    mixer.set(BATTERY_CHIP_BORDER, with_alpha(ColorId::TEXT, if dark { 0.1 } else { 0.08 }));
    mixer.set(GRAPH_GRID, if dark { WHITE.with_alpha(0.08) } else { BLACK.with_alpha(0.06) });
    mixer.set(GRAPH_BASELINE, if dark { WHITE.with_alpha(0.18) } else { BLACK.with_alpha(0.14) });
    mixer.set(GRAPH_PROBE, if dark { WHITE.with_alpha(0.28) } else { BLACK.with_alpha(0.2) });
}

/// Adds the colours to every theme; call it before the first window.
pub fn register() {
    ColorProvider::add_mixer(add_settings_colors);
}
