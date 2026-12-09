// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! danphe-installer-service: org.danphe.Installer on the system bus. It
//! lists the disks the live system can go on, reads their partitions, and
//! installs the system on one as root, for the installer's window. D-Bus
//! activated, and only from a live medium.

#[macro_use]
mod log;

pub mod cli;
pub mod commands;
pub mod disks;
pub mod install_job;
pub mod keep_awake;
pub mod layout;
pub mod plan;
pub mod service;

pub use service::{IDLE_TIMEOUT, InstallerService, POLKIT_TIMEOUT, Settings, serve_on_system_bus};
