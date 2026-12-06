// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! danphe-applications-folder: the system service that changes the shared
//! Applications folder for users who may not write it, once an
//! administrator agreed. Started by the bus when called; ends after a
//! minute without calls.

mod folder;
mod idle;
mod service;

use std::io::Write;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use zbus::fdo::{RequestNameFlags, RequestNameReply};

use crate::folder::{Folder, Paths};
use crate::idle::Idle;
use crate::service::Service;

const IDLE_TIMEOUT: Duration = Duration::from_secs(60);

fn main() -> ExitCode {
    async_io::block_on(run())
}

async fn run() -> ExitCode {
    let idle = Arc::new(Idle::new(IDLE_TIMEOUT));
    let service = Service::new(Folder::new(Paths::default()), Arc::clone(&idle));
    let Ok(_connection) = register(service).await else {
        warn("danphe-applications-folder: cannot register on the system bus");
        return ExitCode::FAILURE;
    };
    idle.wait().await;
    ExitCode::SUCCESS
}

// On the system bus under the service's name, which it does not wait for.
async fn register(service: Service) -> zbus::Result<zbus::Connection> {
    let connection = zbus::connection::Builder::system()?.serve_at(service::PATH, service)?.build().await?;
    match connection.request_name_with_flags(service::NAME, RequestNameFlags::DoNotQueue.into()).await? {
        RequestNameReply::PrimaryOwner | RequestNameReply::AlreadyOwner => Ok(connection),
        _ => Err(zbus::Error::NameTaken),
    }
}

/// A warning on standard error, as Danphe's programs log one: in one write,
/// after the name of what it is about.
pub fn warn(message: &str) {
    let line = format!("danphe.applicationsfolder: warning: {message}\n");
    let _ = std::io::stderr().write_all(line.as_bytes());
}
