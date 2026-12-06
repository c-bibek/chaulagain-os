// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Danphe's base: what every program needs, with or without a window.

pub mod desktop_entry;
pub mod event_loop;
pub mod file;
pub mod i18n;
pub mod idle;
pub mod log;
pub mod polkit;
pub mod signal;
pub mod users;
pub mod uuid;

pub use event_loop::{EventLoop, LoopHandle};
pub use signal::{Signal, Subscription};
