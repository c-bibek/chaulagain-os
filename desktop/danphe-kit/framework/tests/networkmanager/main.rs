// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The NetworkManager clients: their text and profile helpers on their own,
//! and the client, models and handler against a stand-in NetworkManager
//! and Secret Service.

#![cfg(feature = "networkmanager")]

#[path = "../support/mod.rs"]
mod support;

mod client;
mod fake;
mod ip;
mod secret_reader;
mod vpn;
mod vpn_schema;
mod wifi;
