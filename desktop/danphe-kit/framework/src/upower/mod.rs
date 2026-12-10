// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The computer's batteries: UPower's devices and danphe-services' figures
//! for them taken together.

mod battery_status;
mod device;

pub use battery_status::BatteryStatus;
pub use device::{Device, HistorySample, HistoryType, integer_value};
