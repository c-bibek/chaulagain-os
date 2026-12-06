// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Danphe's windows, views and drawing.

pub mod animation;
pub mod about_dialog;
pub mod application;
mod appearance;
pub mod clipboard;
pub mod colors;
pub mod event;
pub mod geometry;
pub mod gpu;
pub mod icon;
pub mod keys;
pub mod label;
mod language;
pub mod menu;
pub mod painter;
pub mod path;
pub mod scroll_bar;
pub mod scroll_view;
pub mod scroller;
pub mod shapes;
pub mod text;
pub mod theme;
pub mod view;
pub mod wayland;
pub mod window;
pub mod window_controls;
pub mod window_header;

pub use application::Application;
pub use colors::{ColorId, ColorProvider, ColorRecipe};
pub use geometry::{Color, Margins, PointF, Rect, RectF, SizeF, Transform};
pub use icon::{Icon, IconImage, IconLoader, ThemeIcon};
pub use painter::{Corners, Painter, RoundedShape};
pub use path::{LineCap, LineJoin, LinearGradient, Path};
pub use scroll_view::ScrollView;
pub use theme::Theme;
pub use view::{View, ViewCore, new_view};
pub use window::Window;
pub use window_header::WindowHeader;
pub use label::Label;
