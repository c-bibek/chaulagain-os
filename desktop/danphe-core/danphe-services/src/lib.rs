// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! danphe-services: the session's background services, one process on the
//! session bus as org.danphe.Services.

#[macro_use]
mod log;

pub mod application;
pub mod battery;
pub mod brightness;
pub mod bundlerunner;
pub mod appearance;
pub mod bus;
pub mod clipboard;
pub mod coredump;
pub mod crash;
pub mod display;
pub mod file_watch;
pub mod idle;
pub mod journal;
pub mod language;
pub mod nightlight;
pub mod notification;
pub mod packagekit;
pub mod permissions;
pub mod power;
pub mod proxy;
pub mod schedule;
pub mod served;
pub mod settings;
pub mod sha256;
pub mod softwareupdate;
pub mod timer;
pub mod zone;
