// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! What the installer's window and its service (org.danphe.Installer on the
//! system bus) agree on: the options an installation takes, the disk as it
//! is now, the partitions it will have, and the rules names follow.
//!
//! The window still takes the C++ copy of these rules (installer.cpp and
//! partitioning.cpp beside this crate). tests/dbus-contract.txt, written by
//! the C++ copy, pins both to the same values on the bus.

pub mod installer;
pub mod partitioning;
pub mod text;
pub mod variant;

pub use installer::Options;
pub use partitioning::{DiskLayout, ExistingPartition, PartitionPlan, PlannedPartition, Region};
pub use variant::VariantMap;
