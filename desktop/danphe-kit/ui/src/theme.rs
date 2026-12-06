// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The appearance the person chose: light or dark, the accent, the fonts,
//! and the sizes the controls share.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use danphe_base::Signal;

use crate::geometry::Color;

#[derive(Clone, Debug, PartialEq)]
pub struct Theme {
    pub dark_mode: bool,
    pub background: Color,
    pub second_background: Color,
    pub alternate_background: Color,
    pub text: Color,
    pub disabled_text: Color,
    pub highlight: Color,
    pub highlighted_text: Color,
    pub small_radius: f64,
    pub medium_radius: f64,
    pub big_radius: f64,
    pub huge_radius: f64,
    pub window_radius: f64,
    pub small_spacing: f64,
    pub medium_spacing: f64,
    pub large_spacing: f64,
    /// Empty: the system's sans-serif.
    pub font_family: String,
    pub fixed_font_family: String,
    pub font_point_size: f64,
    pub icon_theme: String,
    /// Rounded corners that curve in smoothly instead of as quarter circles.
    pub continuous_corners: bool,
    /// Red, yellow and green window controls instead of plates.
    pub colored_window_controls: bool,
}

/// The accents a person can pick, in the setting's order.
pub mod accent {
    use crate::geometry::Color;

    pub const BLUE: Color = Color::rgb(0x3385FF);
    pub const RED: Color = Color::rgb(0xFF5C6D);
    pub const GREEN: Color = Color::rgb(0x35BF56);
    pub const PURPLE: Color = Color::rgb(0x8266FF);
    pub const PINK: Color = Color::rgb(0xCA64AC);
    pub const ORANGE: Color = Color::rgb(0xFEA042);
    pub const GREY: Color = Color::rgb(0x4F596B);

    pub const ALL: [Color; 7] = [BLUE, RED, GREEN, PURPLE, PINK, ORANGE, GREY];
}

thread_local! {
    static CURRENT: RefCell<Theme> = RefCell::new(Theme::light());
    static GENERATION: Cell<u64> = const { Cell::new(0) };
    static CHANGED: Rc<Signal<()>> = Rc::new(Signal::new());
}

impl Theme {
    fn base() -> Theme {
        Theme {
            dark_mode: false,
            background: Color::TRANSPARENT,
            second_background: Color::TRANSPARENT,
            alternate_background: Color::TRANSPARENT,
            text: Color::TRANSPARENT,
            disabled_text: Color::TRANSPARENT,
            highlight: accent::BLUE,
            highlighted_text: Color::WHITE,
            small_radius: 8.0,
            medium_radius: 10.0,
            big_radius: 12.0,
            huge_radius: 14.0,
            window_radius: 14.0,
            small_spacing: 6.0,
            medium_spacing: 9.0,
            large_spacing: 12.0,
            font_family: String::new(),
            fixed_font_family: String::new(),
            font_point_size: 9.0,
            icon_theme: "Danphe".into(),
            continuous_corners: true,
            colored_window_controls: false,
        }
    }

    pub fn light() -> Theme {
        Theme {
            dark_mode: false,
            background: Color::rgb(0xF5F6FA),
            second_background: Color::rgb(0xFFFFFF),
            alternate_background: Color::rgb(0xF2F4F5),
            text: Color::rgb(0x323238),
            disabled_text: Color::rgb(0x64646E),
            ..Theme::base()
        }
    }

    pub fn dark() -> Theme {
        Theme {
            dark_mode: true,
            background: Color::rgb(0x1C1C1D),
            second_background: Color::rgb(0x2C2C2D),
            alternate_background: Color::rgb(0x3C3C3D),
            text: Color::rgb(0xFFFFFF),
            disabled_text: Color::rgb(0x888888),
            ..Theme::base()
        }
    }

    /// The body text size, in logical pixels.
    pub fn font_size(&self) -> f64 {
        self.font_point_size * 4.0 / 3.0
    }

    pub fn small_font_size(&self) -> f64 {
        (self.font_point_size - 2.0) * 4.0 / 3.0
    }

    pub fn current() -> Theme {
        CURRENT.with(|current| current.borrow().clone())
    }

    /// Reads one value of the current theme without copying it.
    pub fn with<R>(read: impl FnOnce(&Theme) -> R) -> R {
        CURRENT.with(|current| read(&current.borrow()))
    }

    pub fn set_current(theme: Theme) {
        let unchanged = CURRENT.with(|current| *current.borrow() == theme);
        if unchanged {
            return;
        }
        CURRENT.with(|current| *current.borrow_mut() = theme);
        GENERATION.with(|generation| generation.set(generation.get() + 1));
        let changed = CHANGED.with(Rc::clone);
        changed.fire();
    }

    /// Counts the changes, for caches made for one theme.
    pub fn generation() -> u64 {
        GENERATION.with(Cell::get)
    }

    /// Fired after each change.
    pub fn changed() -> Rc<Signal<()>> {
        CHANGED.with(Rc::clone)
    }
}
