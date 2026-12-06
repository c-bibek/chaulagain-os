// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Messages on standard error as Danphe's programs write them: one line
//! each, in a single write, "<category>: <message>", with "warning: " before
//! a warning's text. A program names its category once, in macros of its
//! own around [`write`].

use std::fmt;
use std::io::{self, Write};

/// Writes one message about `category`, such as "danphe.locales".
pub fn write(category: &str, warning: bool, message: fmt::Arguments<'_>) {
    let level = if warning { "warning: " } else { "" };
    let line = format!("{category}: {level}{message}\n");
    let _ = io::stderr().lock().write_all(line.as_bytes());
}
