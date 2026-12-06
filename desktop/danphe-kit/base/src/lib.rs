// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Danphe's base: what every program needs, with or without a window.

pub mod event_loop;
pub mod i18n;
pub mod polkit;
pub mod signal;

pub use event_loop::{EventLoop, LoopHandle};
pub use signal::{Signal, Subscription};
