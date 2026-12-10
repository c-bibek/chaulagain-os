// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Danphe's windows, views and drawing.

pub mod animation;
pub mod about_dialog;
pub mod application;
mod appearance;
pub mod bubble_shape;
pub mod cell_layout;
pub mod check_box;
pub mod clipboard;
pub mod colors;
pub mod dialog_window;
pub mod editable_text;
pub mod embedded_gpu;
pub mod embedded_window;
pub mod event;
pub mod geometry;
pub mod gpu;
pub mod header_button;
pub mod icon;
pub mod keys;
pub mod label;
mod language;
pub mod layout;
pub mod menu;
pub mod menu_popup;
pub mod painter;
pub mod path;
pub mod progress_bar;
pub mod popup_glass;
pub mod scroll_bar;
pub mod scroll_view;
pub mod scroller;
pub mod shapes;
pub mod test_input;
pub mod text;
pub mod text_area;
pub mod text_field;
pub mod theme;
pub mod tool_tip;
pub mod trusted_connection;
pub mod view;
pub mod wayland;
pub mod window;
pub mod window_controls;
pub mod window_header;
pub mod bitmap;
pub mod drag;
mod codecs;
pub mod color_profile;
pub mod gif_decoder;
pub mod image;
pub mod image_decoder;
pub mod image_formats;
pub mod raster_image;
pub mod animated_image;
pub mod image_info;
pub mod bitmap_painter;
pub mod thumbnail_cache;
pub mod masked_layer;
pub mod image_view;
pub mod zoomable_image_view;
// Text, fonts and blur effects.
pub mod blurred_copy;
pub mod fast_blur;
pub mod header_backdrop;
pub mod multi_effect_blur;

/// The catalog of the kit's own text (its text menu's rows), whatever the
/// program's domain.
pub const TRANSLATION_DOMAIN: &str = "danphe-toolkit";

pub use application::Application;
pub use colors::{ColorId, ColorProvider, ColorRecipe};
pub use geometry::{Color, Margins, PointF, Rect, RectF, SizeF, Transform};
pub use icon::{Icon, IconImage, IconLoader, ThemeIcon};
pub use painter::{Corners, Painter, RoundedShape};
pub use path::{LineCap, LineJoin, LinearGradient, Path};
pub use scroll_view::ScrollView;
pub use theme::Theme;
pub use view::{View, ViewCore, new_view};
pub use window::{GlassMaterial, PopupAnchor, PopupPlacement, Window};
pub use menu::Menu;
pub use window_header::WindowHeader;
pub use label::Label;
pub use cell_layout::CellLayout;
pub use dialog_window::{DialogButton, DialogWindow};
pub use check_box::CheckBox;
pub use header_button::HeaderButton;
pub use progress_bar::ProgressBar;
pub use text_area::TextArea;
pub use layout::BoxLayout;
pub use text_field::{EchoMode, TextField};
pub use bitmap::Bitmap;
pub use blurred_copy::BlurredCopy;
pub use fast_blur::FastBlurredCopy;
pub use header_backdrop::HeaderBackdrop;
pub use window::{BackdropBlend, BackdropFill, FrameStatistics, PlacementAnchor, WindowLevel};
pub use embedded_window::{EmbeddedHost, EmbeddedWindow};
pub use clipboard::{Clipboard, ClipboardMode, MimeData};
