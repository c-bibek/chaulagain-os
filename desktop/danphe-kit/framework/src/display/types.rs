// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The compositor's display values, each the D-Bus structure its
//! DisplayConfig1 interface sends, members in that order.

use serde::{Deserialize, Serialize};
use zbus::zvariant::Type;

/// OperationFinished's errorCode, in the compositor's order.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum ErrorCode {
    None,
    Unavailable,
    Unauthorized,
    Busy,
    StaleConfiguration,
    UnknownOutput,
    UnsupportedMode,
    UnsupportedProperty,
    InvalidLayout,
    NoEnabledOutput,
    ResourceExhausted,
    TestFailed,
    CommitFailed,
    Cancelled,
    RevertFailed,
    PersistenceFailed,
    /// A code past the ones known here, as the compositor sent it.
    Other(u32),
}

impl ErrorCode {
    /// The code a number stands for; numbers past the last stay unknown
    /// to callers, which compare with the ones they know.
    pub fn from_u32(value: u32) -> ErrorCode {
        const ALL: [ErrorCode; 16] = [
            ErrorCode::None,
            ErrorCode::Unavailable,
            ErrorCode::Unauthorized,
            ErrorCode::Busy,
            ErrorCode::StaleConfiguration,
            ErrorCode::UnknownOutput,
            ErrorCode::UnsupportedMode,
            ErrorCode::UnsupportedProperty,
            ErrorCode::InvalidLayout,
            ErrorCode::NoEnabledOutput,
            ErrorCode::ResourceExhausted,
            ErrorCode::TestFailed,
            ErrorCode::CommitFailed,
            ErrorCode::Cancelled,
            ErrorCode::RevertFailed,
            ErrorCode::PersistenceFailed,
        ];
        ALL.get(value as usize).copied().unwrap_or(ErrorCode::Other(value))
    }
}

/// (iiiiiiubbs)
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct Mode {
    pub width: i32,
    pub height: i32,
    pub refresh_milli_hz: i32,
    pub pixel_clock_khz: i32,
    pub horizontal_total: i32,
    pub vertical_total: i32,
    pub flags: u32,
    pub preferred: bool,
    pub current: bool,
    pub name: String,
}

/// (iiiiiiubs)
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct RequestedMode {
    pub width: i32,
    pub height: i32,
    pub refresh_milli_hz: i32,
    pub pixel_clock_khz: i32,
    pub horizontal_total: i32,
    pub vertical_total: i32,
    pub flags: u32,
    pub preferred: bool,
    pub name: String,
}

/// (sssssssasssiiuuua(iiiiiiubbs))
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct PhysicalDisplay {
    pub session_id: String,
    pub persistent_key: String,
    pub port_key: String,
    pub edid_key: String,
    pub connector_name: String,
    pub device_path: String,
    pub base_connector_key: String,
    pub path_topology: Vec<String>,
    pub make: String,
    pub model: String,
    pub physical_width_mm: i32,
    pub physical_height_mm: i32,
    pub connection_type: u32,
    pub capabilities: u32,
    pub recommended_scale120: u32,
    pub modes: Vec<Mode>,
}

impl Default for PhysicalDisplay {
    fn default() -> Self {
        PhysicalDisplay {
            session_id: String::new(),
            persistent_key: String::new(),
            port_key: String::new(),
            edid_key: String::new(),
            connector_name: String::new(),
            device_path: String::new(),
            base_connector_key: String::new(),
            path_topology: Vec::new(),
            make: String::new(),
            model: String::new(),
            physical_width_mm: 0,
            physical_height_mm: 0,
            connection_type: 0,
            capabilities: 0,
            recommended_scale120: 120,
            modes: Vec::new(),
        }
    }
}

/// The capabilities bit for a display the night light can tint.
pub const COLOR_TRANSFORM_CAPABILITY: u32 = 1 << 7;

/// (ssasiiiiiiiiuub)
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct LogicalDisplay {
    pub id: String,
    pub wayland_name: String,
    pub destinations: Vec<String>,
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub work_x: i32,
    pub work_y: i32,
    pub work_width: i32,
    pub work_height: i32,
    pub scale120: u32,
    pub rotation: u32,
    pub primary: bool,
}

impl Default for LogicalDisplay {
    fn default() -> Self {
        LogicalDisplay {
            id: String::new(),
            wayland_name: String::new(),
            destinations: Vec::new(),
            x: 0,
            y: 0,
            width: 0,
            height: 0,
            work_x: 0,
            work_y: 0,
            work_width: 0,
            work_height: 0,
            scale120: 120,
            rotation: 0,
            primary: false,
        }
    }
}

/// (sb(iiiiiiubs)uu)
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct DisplayRequest {
    pub id: String,
    pub enabled: bool,
    pub mode: RequestedMode,
    pub scale120: u32,
    pub rotation: u32,
}

impl Default for DisplayRequest {
    fn default() -> Self {
        DisplayRequest { id: String::new(), enabled: true, mode: RequestedMode::default(), scale120: 120, rotation: 0 }
    }
}

/// (ssui)
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct Placement {
    pub display_id: String,
    pub parent_id: String,
    pub edge: u32,
    pub offset: i32,
}

pub type MirrorGroups = Vec<Vec<String>>;

#[cfg(test)]
mod tests {
    use super::*;
    use zbus::zvariant::Type;

    #[test]
    fn signatures_are_the_compositors() {
        assert_eq!(Mode::SIGNATURE.to_string(), "(iiiiiiubbs)");
        assert_eq!(RequestedMode::SIGNATURE.to_string(), "(iiiiiiubs)");
        assert_eq!(PhysicalDisplay::SIGNATURE.to_string(), "(sssssssasssiiuuua(iiiiiiubbs))");
        assert_eq!(LogicalDisplay::SIGNATURE.to_string(), "(ssasiiiiiiiiuub)");
        assert_eq!(DisplayRequest::SIGNATURE.to_string(), "(sb(iiiiiiubs)uu)");
        assert_eq!(Placement::SIGNATURE.to_string(), "(ssui)");
    }
}
