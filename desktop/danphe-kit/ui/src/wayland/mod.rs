// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The connection to the compositor.

pub mod protocols;
pub mod connection;
pub mod keyboard;
pub mod main_menu;
pub mod selection;
pub mod toplevel;

pub use connection::{Connection, SurfaceEvent, SurfaceHandler, SurfaceKey, WindowStates};
