// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Danphe's windows, views and drawing.

pub mod colors;
pub mod event;
pub mod geometry;
pub mod gpu;
pub mod painter;
pub mod text;
pub mod theme;
pub mod wayland;

pub use colors::{ColorId, ColorProvider, ColorRecipe};
pub use geometry::{Color, Margins, PointF, Rect, RectF, SizeF, Transform};
pub use painter::Painter;
pub use theme::Theme;
