// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! danphe-locales, as the system bus starts it.

use std::process::ExitCode;

use danphe_locales::{IDLE_TIMEOUT, LocalesService, Paths, serve_on_system_bus};

fn main() -> ExitCode {
    let service = LocalesService::new(Paths::default(), IDLE_TIMEOUT);
    async_io::block_on(serve_on_system_bus(service))
}
