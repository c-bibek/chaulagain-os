// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The settings window, its sidebar and its pages.

pub mod page;
pub mod settings_window;
pub mod sidebar;

pub use page::Page;
pub use settings_window::{
    AvailabilityFactory, AvailabilityWatch, PageFactory, SettingsWindow, register_page, unregister_page,
};
pub use sidebar::Sidebar;
