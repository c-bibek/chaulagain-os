// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! danphe-appruntime, as the session starts it.

use std::process::ExitCode;
use std::sync::Arc;

use danphe_appruntime::{AppRuntime, serve_on_session_bus};

fn main() -> ExitCode {
    // Made first: it takes note of the session it was started by.
    let runtime = Arc::new(AppRuntime::new());
    async_io::block_on(serve_on_session_bus(runtime))
}
