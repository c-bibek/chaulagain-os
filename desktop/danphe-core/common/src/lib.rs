// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! What danphe-session and danphe-services share: the environment an
//! application is started with (the person's languages and proxy), the
//! application runtime's client, and starting a program on its own.

pub mod detached_process;
pub mod environment;
pub mod gsettings_keyfile;
pub mod icu;
pub mod language;
pub mod proxy;
pub mod runtime_client;

pub use environment::{Environment, environment_entries, process_environment};
