// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! danphe-locales: the system service that generates the locales a
//! person's language needs, for every user (org.danphe.Locales on the
//! system bus). The system bus starts it on demand; it leaves once idle.

#[macro_use]
mod log;

pub mod locale;
pub mod service;

pub use locale::Paths;
pub use service::{BUS_NAME, IDLE_TIMEOUT, LocalesService, OBJECT_PATH, serve_on_system_bus};
