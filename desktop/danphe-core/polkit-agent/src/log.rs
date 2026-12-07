// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Messages on standard error: "danphe.polkit: <message>", with "warning: "
//! before a warning's text (see danphe_base::log). Nothing typed into the
//! dialog is ever written.

pub(crate) const CATEGORY: &str = "danphe.polkit";

macro_rules! warning {
    ($($argument:tt)*) => { danphe_base::log::write($crate::log::CATEGORY, true, format_args!($($argument)*)) };
}

macro_rules! info {
    ($($argument:tt)*) => { danphe_base::log::write($crate::log::CATEGORY, false, format_args!($($argument)*)) };
}
