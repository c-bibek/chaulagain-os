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
pub mod view;
pub mod wayland;
pub mod window;
pub mod window_controls;
pub mod window_header;
pub mod button;
pub mod toggle_control;
pub mod switch;
pub mod round_image_button;
pub mod header_button_group;
pub mod slider;
pub mod segmented_control;
pub mod combo_box;
pub mod row_combo_box;
pub mod search_field;
pub mod styled_label;
pub mod sidebar_divider;
pub mod list_view;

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
pub use button::Button;
pub use switch::Switch;
pub use round_image_button::RoundImageButton;
pub use header_button_group::{HeaderButtonGroup, NavigationButtons};
pub use slider::Slider;
pub use segmented_control::{SegmentedControl, TabBar};
pub use combo_box::ComboBox;
pub use row_combo_box::RowComboBox;
pub use search_field::SearchField;
pub use styled_label::StyledLabel;
pub use sidebar_divider::SidebarDivider;
pub use list_view::ListView;
