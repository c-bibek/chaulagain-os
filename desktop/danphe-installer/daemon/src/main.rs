// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! danphe-installer-service, as the system bus starts it.

use std::io::Write;
use std::process::ExitCode;

use danphe_installer_service::cli::{self, Command};
use danphe_installer_service::{InstallerService, serve_on_system_bus};

fn main() -> ExitCode {
    let settings = match cli::parse(std::env::args_os()) {
        Command::Run(settings) => *settings,
        Command::Help(text) => {
            let _ = std::io::stdout().lock().write_all(text.as_bytes());
            return ExitCode::SUCCESS;
        }
        Command::Error(text) => {
            let _ = std::io::stderr().lock().write_all(text.as_bytes());
            return ExitCode::FAILURE;
        }
    };
    async_io::block_on(serve_on_system_bus(InstallerService::new(settings)))
}
