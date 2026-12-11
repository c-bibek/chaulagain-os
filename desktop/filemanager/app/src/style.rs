// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Values of the toolkit's theme the file manager's views use, in one place.

use std::cell::RefCell;

use danphe_ui::text::{FontMetrics, FontSpec};
use danphe_ui::{Color, Theme};

struct Cached {
    generation: u64,
    font: FontMetrics,
}

thread_local! {
    static METRICS: RefCell<Option<Cached>> = const { RefCell::new(None) };
}

fn family_of(theme: &Theme) -> String {
    if theme.font_family.is_empty() { "sans-serif".to_owned() } else { theme.font_family.clone() }
}

fn with_metrics<R>(read: impl FnOnce(&FontMetrics) -> R) -> R {
    METRICS.with(|slot| {
        let mut slot = slot.borrow_mut();
        let generation = Theme::generation();
        if slot.as_ref().is_none_or(|cached| cached.generation != generation) {
            let theme = Theme::current();
            let font = FontMetrics::new(&FontSpec::new(family_of(&theme), theme.font_point_size), 1.0, false);
            *slot = Some(Cached { generation, font });
        }
        read(&slot.as_ref().expect("made above").font)
    })
}

/// The theme font's line height, unrounded.
pub fn font_height() -> f64 {
    with_metrics(|font| font.height_f())
}

/// The line height of the theme's font at a pixel size of its own.
pub fn font_height_at(pixel_size: f64) -> f64 {
    let theme = Theme::current();
    FontMetrics::new(&FontSpec::new(family_of(&theme), pixel_size * 3.0 / 4.0), 1.0, false).height_f()
}

/// The theme font's advance width of the text.
pub fn advance_width(text: &str) -> f64 {
    with_metrics(|font| font.horizontal_advance_f(text))
}

/// Text drawn on the highlight colour: dark on a light accent.
pub fn selected_text_color() -> Color {
    let color = Theme::current().highlight;
    let luminance = (color.r as f64 * 0.299 + color.g as f64 * 0.587 + color.b as f64 * 0.114) / 255.0;
    if luminance > 0.6 { Color::rgb(0x323238) } else { Color::rgb(0xffffff) }
}

/// The colour with its alpha scaled.
pub fn with_alpha(color: Color, alpha: f64) -> Color {
    color.with_alpha(alpha * color.a as f64 / 255.0)
}

/// The theme's text colour at the given alpha.
pub fn text_alpha(alpha: f64) -> Color {
    Theme::current().text.with_alpha(alpha)
}

pub const DANGER: Color = Color::rgb(0xd94b4b);

/// Keysyms the kit's key list leaves out.
pub mod key {
    pub const F2: u32 = 0xffbf;
    pub const F5: u32 = 0xffc2;
    pub const SHIFT_L: u32 = 0xffe1;
    pub const SHIFT_R: u32 = 0xffe2;
    pub const CONTROL_L: u32 = 0xffe3;
    pub const CONTROL_R: u32 = 0xffe4;
    pub const BACKTAB: u32 = 0xfe20;
    pub const BACK: u32 = 0x1008ff26;
    pub const FORWARD: u32 = 0x1008ff27;
}

/// A cubic bezier easing through (x1, y1) and (x2, y2), at progress t.
pub fn bezier(x1: f64, y1: f64, x2: f64, y2: f64, t: f64) -> f64 {
    if t <= 0.0 {
        return 0.0;
    }
    if t >= 1.0 {
        return 1.0;
    }
    let curve = |a: f64, b: f64, s: f64| {
        let inverse = 1.0 - s;
        3.0 * inverse * inverse * s * a + 3.0 * inverse * s * s * b + s * s * s
    };
    let (mut low, mut high, mut s) = (0.0, 1.0, t);
    for _ in 0..30 {
        let x = curve(x1, x2, s);
        if (x - t).abs() < 1e-7 {
            break;
        }
        if x < t {
            low = s;
        } else {
            high = s;
        }
        s = (low + high) / 2.0;
    }
    curve(y1, y2, s)
}

/// Rounds a length to whole device pixels at the scale.
pub fn snap(value: f64, scale: f64) -> f64 {
    (value * scale).round() / scale
}
