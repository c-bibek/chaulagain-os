// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The ten fingers fprintd keeps a print for, in its order.

#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Finger {
    LeftThumb,
    LeftIndex,
    LeftMiddle,
    LeftRing,
    LeftLittle,
    RightThumb,
    RightIndex,
    RightMiddle,
    RightRing,
    RightLittle,
}

pub const FINGER_COUNT: usize = 10;

const ALL: [Finger; FINGER_COUNT] = [
    Finger::LeftThumb,
    Finger::LeftIndex,
    Finger::LeftMiddle,
    Finger::LeftRing,
    Finger::LeftLittle,
    Finger::RightThumb,
    Finger::RightIndex,
    Finger::RightMiddle,
    Finger::RightRing,
    Finger::RightLittle,
];

const NAMES: [&str; FINGER_COUNT] = [
    "left-thumb",
    "left-index-finger",
    "left-middle-finger",
    "left-ring-finger",
    "left-little-finger",
    "right-thumb",
    "right-index-finger",
    "right-middle-finger",
    "right-ring-finger",
    "right-little-finger",
];

impl Finger {
    /// Every finger, in fprintd's order.
    pub fn all() -> [Finger; FINGER_COUNT] {
        ALL
    }
}

/// fprintd's name for a finger, such as "right-index-finger".
pub fn finger_name(finger: Finger) -> &'static str {
    NAMES[finger as usize]
}

pub fn finger_from_name(name: &str) -> Option<Finger> {
    NAMES.iter().position(|known| *known == name).map(|index| ALL[index])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_go_both_ways() {
        for finger in Finger::all() {
            assert_eq!(finger_from_name(finger_name(finger)), Some(finger));
        }
        assert_eq!(finger_name(Finger::RightIndex), "right-index-finger");
        assert_eq!(finger_from_name("no-such-finger"), None);
    }
}
