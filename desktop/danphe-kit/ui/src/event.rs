// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Input as views receive it.

use crate::geometry::PointF;

/// Held modifier keys, as a bit set.
pub type Modifiers = u32;
pub const NO_MODIFIER: Modifiers = 0;
pub const SHIFT: Modifiers = 1 << 0;
pub const CONTROL: Modifiers = 1 << 1;
pub const ALT: Modifiers = 1 << 2;
pub const SUPER: Modifiers = 1 << 3;

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum MouseButton {
    #[default]
    Left,
    Right,
    Middle,
    Back,
    Forward,
}

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum PointerDevice {
    Mouse,
    #[default]
    TouchPad,
    TouchScreen,
}

/// A press, move or release, in the receiving view's coordinates.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PointerEvent {
    pub position: PointF,
    pub device: PointerDevice,
    pub button: MouseButton,
    pub modifiers: Modifiers,
    /// 2 for the press of a double click, and so on.
    pub click_count: u32,
}

/// A key, by its keysym (see [`crate::keys`]) and the text it types.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct KeyEvent {
    pub key: u32,
    /// The hardware key, by its evdev code.
    pub keycode: u32,
    pub text: String,
    pub modifiers: Modifiers,
    /// Sent again while held down.
    pub repeat: bool,
}

/// Wheel or touchpad scrolling; positive deltas scroll content up or left.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ScrollEvent {
    pub delta_x: f64,
    pub delta_y: f64,
    /// Wheel clicks in 120ths, for wheels.
    pub value120_x: i32,
    pub value120_y: i32,
    /// From a touchpad: logical pixels to move by, not clicks.
    pub precise: bool,
    /// Fingers lifted off the touchpad: kinetic scrolling may start.
    pub stop: bool,
    pub modifiers: Modifiers,
    pub time: u32,
}

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum FocusReason {
    Mouse,
    Keyboard,
    #[default]
    Other,
}

/// The pointer's look over a view.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum CursorShape {
    #[default]
    Default,
    Pointer,
    Text,
    Move,
    Grab,
    Grabbing,
    NotAllowed,
    ResizeHorizontal,
    ResizeVertical,
    Crosshair,
    Wait,
    Progress,
}
