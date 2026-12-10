// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! PackageKit: one transaction at a time ([`Transaction`]), a package found
//! by name and installed ([`Installer`]), the system's pending updates
//! ([`Updates`]), and whether PackageKit is there at all
//! ([`Availability`]). Nothing here ever blocks.

mod installer;
mod transaction;
mod updates;

pub use installer::{Installer, InstallerState};
pub use transaction::{ERROR_NOT_AUTHORIZED, Package, Transaction, TransactionResult};
pub use updates::{Availability, Phase, Updates, UpdatesState};

pub(crate) const SERVICE: &str = "org.freedesktop.PackageKit";
pub(crate) const PATH: &str = "/org/freedesktop/PackageKit";
pub(crate) const TRANSACTION_INTERFACE: &str = "org.freedesktop.PackageKit.Transaction";
