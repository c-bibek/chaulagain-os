// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! danphe-polkit-agent: polkit's authentication agent for the session. It
//! shows one password dialog at a time and runs polkit's helper for the
//! conversation with PAM.
//!
//! The compositor keeps other programs' synthetic input (computer control)
//! away from this program's windows, which it knows by the executable's
//! path, /usr/bin/danphe-polkit-agent: the program must be installed
//! there.

#[macro_use]
mod log;

pub mod auth_session;
pub mod dialog;
pub mod listener;

pub use listener::{Listener, Outcome};

/// Where the agent's object lives on the system bus.
pub const OBJECT_PATH: &str = "/org/danphe/PolicyKit1/AuthenticationAgent";
