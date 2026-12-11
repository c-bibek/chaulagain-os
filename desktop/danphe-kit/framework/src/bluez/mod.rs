// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! BlueZ as one process sees it: its adapters and devices, discovery, a
//! pairing agent whose prompts the caller shows, and the devices listed.

mod agent;
mod bluetooth_object;
mod devices_model;
mod manager;
mod rfkill;

pub use bluetooth_object::{BluetoothObject, Interfaces};
pub use devices_model::{DevicesModel, Filter};
pub use manager::{Errors, Manager};

pub const ADAPTER_INTERFACE: &str = "org.bluez.Adapter1";
pub const DEVICE_INTERFACE: &str = "org.bluez.Device1";
pub const AGENT_PATH: &str = "/org/danphe/BluetoothAgent";
