// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Danphe's base: what every program needs, with or without a window.

pub mod application_bundle;
pub mod application_registry;
pub mod collator;
pub mod command_line;
pub mod desktop_entry;
pub mod event_loop;
pub mod file;
pub mod file_watcher;
pub mod i18n;
pub mod idle;
pub mod language;
pub mod log;
pub mod paths;
pub mod polkit;
pub mod property_list;
pub mod secret;
pub mod settings;
pub mod session_language;
pub mod settings_file;
pub mod signal;
pub mod users;
pub mod uuid;
pub mod geometry;
pub mod hash;
pub mod json;
pub mod locale;
pub mod lru_cache;
pub mod mime_apps;
pub mod mime_database;
pub mod process;
mod icu;
pub mod region;
pub mod strings;
pub mod thread_pool;
pub mod timer;
pub mod transform;
pub mod url;

pub use event_loop::{EventLoop, LoopHandle};
pub use signal::{Signal, Subscription};
