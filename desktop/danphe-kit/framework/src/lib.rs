// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Danphe's clients of the system's services, one module per service, each
//! behind a feature of its own name. They run on the program's event loop:
//! nothing they do blocks unless it says so, and what they read is kept
//! here, so their getters never wait on the bus.

pub mod bus;
#[cfg(test)]
mod headers;
mod i18n;
pub mod timer;
pub mod variant;

#[cfg(feature = "accounts")]
pub mod accounts;
#[cfg(feature = "appearance")]
pub mod appearance;
#[cfg(feature = "audio")]
pub mod audio;
#[cfg(feature = "bluez")]
pub mod bluez;
#[cfg(feature = "display")]
pub mod display;
#[cfg(feature = "fprint")]
pub mod fprint;
#[cfg(feature = "networkmanager")]
pub mod networkmanager;
#[cfg(feature = "packagekit")]
pub mod packagekit;
#[cfg(feature = "powerprofiles")]
pub mod powerprofiles;
#[cfg(feature = "timedate")]
pub mod timedate;
#[cfg(feature = "files")]
pub mod files;
#[cfg(feature = "pdf")]
pub mod pdf;
#[cfg(feature = "upower")]
pub mod upower;

pub use bus::{Bus, Proxy};
pub use variant::{Variant, VariantMap};
