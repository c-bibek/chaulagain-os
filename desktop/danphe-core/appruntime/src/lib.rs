// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! danphe-appruntime: the session's application runtime
//! (org.danphe.AppRuntime on the session bus). It launches applications and
//! commands in systemd scopes of their own, tracks them, quits them, and
//! says when one started or ended. The session starts it at login.

#[macro_use]
mod log;

mod calls;
pub mod engine_switches;
pub mod environment;
mod icu;
pub mod language;
mod process;
pub mod proxy;
pub mod runtime;
pub mod scope;
pub mod service;

pub use runtime::{AppRuntime, BUS_NAME, INTERFACE, OBJECT_PATH};
pub use service::serve_on_session_bus;
