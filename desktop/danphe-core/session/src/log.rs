// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Messages on standard error, one line each in a single write:
//! "danphe.session: <message>", with "warning: " or "critical: " before
//! the text at those levels. The macros take the message's parts and put a
//! space between each two, an empty part included.

use std::io::Write;

pub const CATEGORY: &str = "danphe.session";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    Info,
    Warning,
    Critical,
}

/// The line written for a message, without its newline.
pub fn line(level: Level, message: &str) -> String {
    let prefix = match level {
        Level::Info => "",
        Level::Warning => "warning: ",
        Level::Critical => "critical: ",
    };
    format!("{CATEGORY}: {prefix}{message}")
}

pub fn write(level: Level, message: &str) {
    let mut line = line(level, message);
    line.push('\n');
    // Standard error is unbuffered: this is one write unless it is cut short.
    let _ = std::io::stderr().lock().write_all(line.as_bytes());
}

/// The parts with a space between each two.
#[macro_export]
macro_rules! spaced {
    ($($part:expr),+ $(,)?) => {{
        let parts: &[&dyn ::std::fmt::Display] = &[$(&$part),+];
        parts.iter().map(|part| part.to_string()).collect::<Vec<_>>().join(" ")
    }};
}

#[macro_export]
macro_rules! info {
    ($($part:expr),+ $(,)?) => { $crate::log::write($crate::log::Level::Info, &$crate::spaced!($($part),+)) };
}

#[macro_export]
macro_rules! warning {
    ($($part:expr),+ $(,)?) => { $crate::log::write($crate::log::Level::Warning, &$crate::spaced!($($part),+)) };
}

#[macro_export]
macro_rules! critical {
    ($($part:expr),+ $(,)?) => { $crate::log::write($crate::log::Level::Critical, &$crate::spaced!($($part),+)) };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parts_are_spaced_and_levels_named() {
        assert_eq!(crate::spaced!("a", 1, "", "b"), "a 1  b");
        assert_eq!(line(Level::Warning, "x"), "danphe.session: warning: x");
        assert_eq!(line(Level::Critical, "x"), "danphe.session: critical: x");
        assert_eq!(line(Level::Info, "x"), "danphe.session: x");
    }
}
