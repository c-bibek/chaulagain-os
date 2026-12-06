// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Danphe's windows, views and drawing.

pub mod application;
mod appearance;
pub mod clipboard;
pub mod colors;
pub mod event;
pub mod geometry;
pub mod gpu;
pub mod keys;
pub mod menu;
pub mod painter;
pub mod text;
pub mod theme;
pub mod view;
pub mod wayland;
pub mod window;

pub use application::Application;
pub use colors::{ColorId, ColorProvider, ColorRecipe};
pub use geometry::{Color, Margins, PointF, Rect, RectF, SizeF, Transform};
pub use painter::Painter;
pub use theme::Theme;
pub use view::{View, ViewCore, new_view};
pub use window::Window;
