// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! danphe-dm: the display manager. It runs the login screen and the
//! session a user logs in to, each on a VT of its own, as root under
//! systemd; see daemon.rs.

#[macro_use]
mod log;

pub mod backgrounds;
pub mod bus;
pub mod command_line;
pub mod config;
pub mod daemon;
pub mod greeter_server;
pub mod helper_process;
pub mod jobs;
pub mod process;
pub mod sessions;
pub mod state;
pub mod terminal;
pub mod users;

pub use config::Config;
pub use daemon::{Daemon, Platform};
