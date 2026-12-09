// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! danphe-session: the session the login screen starts. It sets up the
//! environment, starts the compositor and the shell's processes and
//! restarts them by a bounded rule, streams their output to the journal,
//! runs the autostart entries, makes the person's folders, follows
//! Xwayland, and carries out logout, restart, shutdown and suspend for
//! org.danphe.Session.

#[macro_use]
pub mod log;

pub mod application;
pub mod autostart;
pub mod bus;
pub mod calls;
pub mod command_line;
pub mod compositor;
pub mod journal;
pub mod json;
pub mod power;
pub mod process;
pub mod process_manager;
pub mod restart_policy;
pub mod service;
pub mod session_language;
pub mod shell_connection;
pub mod shell_process;
pub mod task;
pub mod timer;
pub mod user_directories;
pub mod xwayland;
