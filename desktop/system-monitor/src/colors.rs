// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The System Monitor's own colours, after the kit's.

use danphe_ui::colors::{ColorId, ColorMixer, ColorProvider};
use danphe_ui::{Color, Theme};

/// A plate that is there but takes no part: a disabled button, the search
/// scope's track.
pub const MUTED_PLATE: ColorId = ColorId::application(0);

fn mix(mixer: &mut ColorMixer, theme: &Theme) {
    mixer.set(
        MUTED_PLATE,
        if theme.dark_mode { Color::rgb(0xFFFFFF).with_alpha(0.05) } else { Color::rgb(0x000000).with_alpha(0.03) },
    );
}

/// Adds the System Monitor's colours to every theme; once per thread.
pub fn register() {
    thread_local! {
        static ADDED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }
    if !ADDED.with(|added| added.replace(true)) {
        ColorProvider::add_mixer(mix);
    }
}
