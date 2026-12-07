// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The glass of menus and drop-downs, frosted enough that text reads over
//! any backdrop; the lens is kept to the lip and the edge is the
//! compositor's window outline, so there is no rim. The rest is the
//! compositor's defaults.

use std::cell::Cell;

use crate::colors::ColorRecipe;
use crate::geometry::Color;
use crate::theme::Theme;
use crate::window::{GlassMaterial, Window};

pub fn popup_glass(dark_mode: bool) -> GlassMaterial {
    let mut glass = GlassMaterial { blur_sigma: 6.0, displacement: 20.0, chroma: 0.03, saturation: 1.2, ..GlassMaterial::default() };
    // A white frost; the blur, not the tint, is what keeps text readable.
    if dark_mode {
        glass.tint_red = 0.17;
        glass.tint_green = 0.17;
        glass.tint_blue = 0.19;
    } else {
        glass.tint_red = 1.0;
        glass.tint_green = 1.0;
        glass.tint_blue = 1.0;
    }
    glass.tint_alpha = 0.6;
    glass
}

/// A popup's glass, kept in the theme's colours.
#[derive(Default)]
pub struct PopupGlass {
    dark_mode: Cell<Option<bool>>,
}

impl PopupGlass {
    /// Asks the window for the glass when the theme changed since; true when
    /// the compositor draws it, and then the popup paints no fill of its
    /// own.
    pub fn update(&self, window: &Window) -> bool {
        if !window.background_glass_available() {
            return false;
        }
        let dark_mode = Theme::with(|theme| theme.dark_mode);
        if self.dark_mode.replace(Some(dark_mode)) != Some(dark_mode) {
            window.set_background_glass(Some(popup_glass(dark_mode)));
        }
        true
    }

    /// A popup window's transparent background, before its first paint.
    /// Over the glass the text sits on transparent pixels, where one alpha
    /// per pixel cannot carry per-channel coverage, so it is greyscale
    /// there.
    pub fn prepare(window: &Window) {
        window.set_background_color(Some(ColorRecipe::Fixed(Color::rgb(0x000000).with_alpha(0.0))));
        window.set_translucent_subpixel_text(!window.background_glass_available());
    }
}
