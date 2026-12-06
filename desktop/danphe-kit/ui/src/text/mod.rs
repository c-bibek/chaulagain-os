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
mod icu;
pub mod line_breaks;
pub mod lines;
pub mod metrics;
#[cfg(test)]
mod tests;

pub use block::{Elide, FontFamily, LineGeometry, Span, TextAlignment, TextBlock, TextRelief};
pub use context::{TextContext, TextLayoutMode, TextTarget, VerticalMetrics};
pub use lines::{AdvanceRule, LineGlyphs, LineWrap, PositionedRun, TextGeometry, TextLineBox};
pub use metrics::{FontFallback, FontFamilyInfo, FontMetrics, FontSpec, font_families};
