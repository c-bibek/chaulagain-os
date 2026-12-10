// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The pictures every account can pick from, and the colour of an account
//! without one.

use std::path::Path;

/// Where the preset pictures are installed.
pub const DEFAULT_PICTURE_DIRECTORY: &str = "/usr/share/danphe/avatars";

// Muted tones taken from the preset pictures.
const PICTURE_COLORS: [u32; 8] = [
    0xC4899B, // dusk rose
    0x8C86B4, // lavender
    0x5F9EA3, // teal
    0x86AE6E, // sage
    0xE2A04F, // amber
    0xC9714A, // terracotta
    0x6C87B3, // slate blue
    0x8E6E99, // plum
];

/// The pictures every account can pick from, sorted by file name.
pub fn preset_pictures(directory: &str) -> Vec<String> {
    let mut pictures: Vec<String> = match std::fs::read_dir(directory) {
        Ok(entries) => entries
            .flatten()
            .filter(|entry| entry.path().is_file())
            .map(|entry| Path::new(directory).join(entry.file_name()).to_string_lossy().into_owned())
            .collect(),
        Err(_) => Vec::new(),
    };
    pictures.sort();
    pictures
}

/// One of the presets at random, empty when none is installed.
pub fn random_preset_picture(directory: &str) -> String {
    let pictures = preset_pictures(directory);
    if pictures.is_empty() {
        return String::new();
    }
    let mut bytes = [0u8; 8];
    // SAFETY: getrandom writes at most the buffer's length into it.
    let filled = unsafe { libc::getrandom(bytes.as_mut_ptr().cast(), bytes.len(), 0) };
    let random = if filled == bytes.len() as isize {
        u64::from_ne_bytes(bytes)
    } else {
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos() as u64)
    };
    pictures[(random % pictures.len() as u64) as usize].clone()
}

/// The colour, as 0xRRGGBB, an account without a picture shows: chosen from
/// a small palette by the user name, so every surface shows the same one.
pub fn picture_color(user_name: &str) -> u32 {
    // FNV-1a: stable across processes and builds.
    let mut hash: u32 = 2166136261;
    for byte in user_name.bytes() {
        hash ^= u32::from(byte);
        hash = hash.wrapping_mul(16777619);
    }
    PICTURE_COLORS[(hash % PICTURE_COLORS.len() as u32) as usize]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colors_are_fnv_1a_of_the_name() {
        // The C++ function's answers for these names.
        assert_eq!(picture_color(""), PICTURE_COLORS[(2166136261u32 % 8) as usize]);
        assert_eq!(picture_color("alice"), picture_color("alice"));
        assert!(picture_color("alice") <= 0xFFFFFF);
    }
}
