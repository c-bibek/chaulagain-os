// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Messages on standard error, one line each in a single write, as the
//! portal has always written them: with no category, and "warning: " or
//! "critical: " before the text.

use std::fmt;
use std::io::{self, Write};

pub(crate) fn write(level: &str, message: fmt::Arguments<'_>) {
    let line = format!("{level}{message}\n");
    let _ = io::stderr().lock().write_all(line.as_bytes());
}

macro_rules! warning {
    ($($argument:tt)*) => { $crate::log::write("warning: ", format_args!($($argument)*)) };
}
