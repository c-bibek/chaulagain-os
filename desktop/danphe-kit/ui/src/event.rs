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
#[derive(Clone, Default, PartialEq)]
pub struct KeyEvent {
    pub key: u32,
    /// The hardware key, by its evdev code.
    pub keycode: u32,
    pub text: String,
    pub modifiers: Modifiers,
    /// Sent again while held down.
    pub repeat: bool,
}

// A key typed into a password field is part of the password: its text is
// left out of debug output and wiped when the event goes.
impl std::fmt::Debug for KeyEvent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("KeyEvent")
            .field("key", &self.key)
            .field("keycode", &self.keycode)
            .field("text", &format_args!("({} bytes)", self.text.len()))
            .field("modifiers", &self.modifiers)
            .field("repeat", &self.repeat)
            .finish()
    }
}

impl Drop for KeyEvent {
    fn drop(&mut self) {
        danphe_base::secret::wipe_string(&mut self.text);
    }
}

/// What an input method may assume about a text field, for its
/// suggestions.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum TextPurpose {
    #[default]
    Normal,
    Password,
    Number,
    Email,
    Url,
    /// Digits only.
    Digits,
}

/// text-input-v3's content hints, its values, as a mask.
pub type TextHints = u32;
pub const NO_TEXT_HINT: TextHints = 0;
pub const COMPLETION_HINT: TextHints = 0x1;
pub const SPELLCHECK_HINT: TextHints = 0x2;
pub const AUTO_CAPITALIZATION_HINT: TextHints = 0x4;
pub const LOWERCASE_HINT: TextHints = 0x8;
pub const UPPERCASE_HINT: TextHints = 0x10;
pub const TITLECASE_HINT: TextHints = 0x20;
pub const HIDDEN_TEXT_HINT: TextHints = 0x40;
pub const SENSITIVE_DATA_HINT: TextHints = 0x80;
pub const LATIN_HINT: TextHints = 0x100;
pub const MULTILINE_HINT: TextHints = 0x200;

/// A text view's state as the input method sees it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TextInputState {
    /// The text around the cursor; the offsets are UTF-8 bytes into it.
    pub surrounding_text: String,
    pub cursor: usize,
    pub anchor: usize,
    /// Where the cursor is, in window coordinates, so the candidates show
    /// by it.
    pub cursor_rectangle: crate::geometry::RectF,
    pub purpose: TextPurpose,
    /// A mask of the hints above.
    pub hints: TextHints,
}

/// What an input method sends, applied in this order: the surrounding text
/// is deleted, the commit inserted at the cursor, then the preedit shown.
#[derive(Clone, Debug, PartialEq)]
pub struct TextInputEvent {
    /// UTF-8 bytes before and after the cursor.
    pub delete_before: u32,
    pub delete_after: u32,
    pub commit: String,
    pub preedit: String,
    /// UTF-8 bytes into the preedit; negative hides the cursor.
    pub preedit_cursor_begin: i32,
    pub preedit_cursor_end: i32,
}

impl Default for TextInputEvent {
    fn default() -> Self {
        TextInputEvent {
            delete_before: 0,
            delete_after: 0,
            commit: String::new(),
            preedit: String::new(),
            preedit_cursor_begin: -1,
            preedit_cursor_end: -1,
        }
    }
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
    /// Tab or Shift+Tab: the focus is drawn.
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
    /// No pointer at all over the window.
    Blank,
    ContextMenu,
    Help,
    Cell,
    VerticalText,
    Alias,
    Copy,
    NoDrop,
    AllScroll,
    ColumnResize,
    RowResize,
    ResizeNorth,
    ResizeEast,
    ResizeSouth,
    ResizeWest,
    ResizeNorthEast,
    ResizeNorthWest,
    ResizeSouthEast,
    ResizeSouthWest,
    ResizeNorthEastSouthWest,
    ResizeNorthWestSouthEast,
    ZoomIn,
    ZoomOut,
    /// The window's picture, see [`crate::window::Window::set_cursor_image`].
    Image,
}

/// What kind of touchpad gesture, and where in it.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum GestureType {
    #[default]
    SwipeBegin,
    SwipeUpdate,
    SwipeEnd,
    PinchBegin,
    PinchUpdate,
    PinchEnd,
    HoldBegin,
    HoldEnd,
}

/// A touchpad gesture, as zwp_pointer_gestures_v1 reports it.
#[derive(Clone, Debug, PartialEq)]
pub struct GestureEvent {
    pub kind: GestureType,
    pub fingers: u32,
    /// Swipe and pinch updates: logical pixels the fingers' centre moved.
    pub delta: PointF,
    /// Pinch updates: the distance between the fingers against the
    /// begin's, and the rotation since the last update, in degrees
    /// clockwise.
    pub scale: f64,
    pub rotation: f64,
    /// Ends: the fingers did not complete the gesture.
    pub cancelled: bool,
    pub modifiers: Modifiers,
    /// Milliseconds on the compositor's clock; 0 when unknown.
    pub time: u32,
}

impl Default for GestureEvent {
    fn default() -> Self {
        GestureEvent {
            kind: GestureType::SwipeBegin,
            fingers: 0,
            delta: PointF::default(),
            scale: 1.0,
            rotation: 0.0,
            cancelled: false,
            modifiers: NO_MODIFIER,
            time: 0,
        }
    }
}
