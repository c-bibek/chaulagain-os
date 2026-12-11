// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! NetworkManager: one shared cache of its objects and profiles, the
//! network lists drawn from it, and the actions Settings and the Control
//! Center take on it.

pub mod client;
pub mod connections;
pub mod handler;
pub mod hotspot;
pub mod inet;
pub mod ip;
pub mod network_model;
pub mod secret_reader;
pub mod text;
pub mod types;
pub mod variants;
pub mod vpn;
pub mod vpn_schema;
pub mod wifi;

pub use client::{AUTHORIZED_TIMEOUT, CallContext, Client, Completion};
pub use connections::{ConnectionSettings, EnabledConnections};
pub use handler::{Handler, VpnForm, VpnSecrets, VpnValues, WirelessNetwork};
pub use hotspot::HotspotConfiguration;
pub use network_model::{NetworkItem, NetworkModel, compare_names, list_items};
pub use secret_reader::SecretReader;
pub use types::*;
