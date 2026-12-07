// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! danphe-privacy, as the system bus or udev starts it.

use std::process::ExitCode;

use danphe_privacy::{Config, PrivacyService, serve_on_system_bus};

fn main() -> ExitCode {
    let service = PrivacyService::new(Config::default());
    async_io::block_on(serve_on_system_bus(service))
}
