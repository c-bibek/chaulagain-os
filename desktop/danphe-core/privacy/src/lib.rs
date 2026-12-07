// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! danphe-privacy: the system's camera and microphone switches, for every
//! user and process (org.danphe.Privacy on the system bus).
//!
//! A camera turned off loses the driver of its USB video interfaces; a
//! microphone turned off has every sound card's capture switches off and
//! locked. A device turned off leaves a file in the state directory, which
//! the udev rules test to keep it off at boot and when plugged in.

#[macro_use]
mod log;

mod alsa;
pub mod capture_switches;
mod files;
pub mod service;
pub mod usb_cameras;

pub use service::{BUS_NAME, Config, IDLE_TIMEOUT, OBJECT_PATH, PrivacyService, serve_on_system_bus};
