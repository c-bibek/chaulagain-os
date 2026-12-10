// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The displays: the compositor's display configuration, the draft
//! Settings edits, and the night light danphe-services keeps.

mod display_client;
mod night_light;
mod output_model;
mod screen;
mod types;

pub use display_client::{DisplayClient, Operation, State};
pub use night_light::{NightLight, Schedule};
pub use output_model::{OutputModel, Point, Rotation};
pub use screen::Screen;
pub use types::{
    COLOR_TRANSFORM_CAPABILITY, DisplayRequest, ErrorCode, LogicalDisplay, MirrorGroups, Mode, PhysicalDisplay, Placement,
    RequestedMode,
};
