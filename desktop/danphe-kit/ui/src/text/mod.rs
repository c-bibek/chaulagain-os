// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Text: fonts, layout and drawing.
//!
//! [`TextContext`] holds the fonts and fontconfig's rendering settings for
//! the thread; a window tells it each frame what it paints onto
//! ([`TextContext::set_target`]). [`TextBlock`] is everything a label does
//! short of being a view: it measures, wraps, elides and paints a text.
//! [`lines`] has the line metrics, advances and glyph drawing they share,
//! for other text views.

mod block;
mod context;
mod fontconfig;
pub mod font_file;
mod freetype;
pub mod glyph_run;
pub(crate) mod icu;
pub mod layout;
pub mod line_breaks;
pub mod lines;
pub mod metrics;
#[cfg(test)]
mod tests;

pub use block::{Elide, FontFamily, LineGeometry, Span, TextAlignment, TextBlock, TextRelief};
pub use context::{TextContext, TextLayoutMode, TextTarget, VerticalMetrics};
pub use lines::{AdvanceRule, LineGlyphs, LineWrap, PositionedRun, TextGeometry, TextLineBox};
pub use metrics::{FontFallback, FontFamilyInfo, FontMetrics, FontSpec, font_families};
pub use layout::{TextFormatRange, TextLayout, system_fixed_font};
pub use glyph_run::{GlyphCluster, GlyphRenderer, fill_device_rect};
pub use font_file::{FontFace, FontSample, default_font_face, installed_font_files, read_font_faces, render_font_glyphs};

/// A POSIX locale name ("de_DE.UTF-8", "sr_RS@latin", "zh_CN") as Danphe
/// names the locale: its language and territory, the territory filled in
/// from ICU's likely subtags ("de" is "de_DE"); "C" for C and POSIX.
pub fn locale_name(posix: &str) -> String {
    let id: String = posix.split(['.', '@']).next().unwrap_or_default().replace('-', "_");
    if id.is_empty() || id == "C" || id == "POSIX" {
        return "C".into();
    }
    let name = icu::likely_language_and_territory(&id);
    if name.is_empty() { "C".into() } else { name }
}

/// A test that needs fonts or settings this machine lacks says so and
/// passes, unless DANPHE_TEST_FONTS is set, where the fonts are expected.
#[cfg(test)]
pub(crate) fn skip_test(why: &str) {
    assert!(std::env::var_os("DANPHE_TEST_FONTS").is_none(), "skipped: {why}");
    eprintln!("skipped: {why}");
}
