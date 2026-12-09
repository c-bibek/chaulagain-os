// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Messages on standard error, the journal under systemd, one line each in
//! a single write: "warning: <message>" or "critical: <message>", without
//! a category, as the display manager has always written them.

use std::fmt;
use std::io::Write;

pub fn write(level: &str, message: fmt::Arguments<'_>) {
    let line = format!("{level}{message}\n");
    let _ = std::io::stderr().lock().write_all(line.as_bytes());
}

macro_rules! warning {
    ($($argument:tt)*) => { $crate::log::write("warning: ", format_args!($($argument)*)) };
}

macro_rules! critical {
    ($($argument:tt)*) => { $crate::log::write("critical: ", format_args!($($argument)*)) };
}
