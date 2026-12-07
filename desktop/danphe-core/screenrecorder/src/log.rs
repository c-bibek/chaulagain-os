// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Messages on standard error: "danphe.recorder: <message>" about encoding
//! and "danphe.capture: <message>" about capturing, with "warning: " before
//! a warning's text (see danphe_base::log). The compositor shows a failed
//! recording's last line of standard error to the user.

pub(crate) const RECORDER: &str = "danphe.recorder";
pub(crate) const CAPTURE: &str = "danphe.capture";

macro_rules! warning {
    ($($argument:tt)*) => { danphe_base::log::write($crate::log::RECORDER, true, format_args!($($argument)*)) };
}

macro_rules! info {
    ($($argument:tt)*) => { danphe_base::log::write($crate::log::RECORDER, false, format_args!($($argument)*)) };
}

macro_rules! capture_warning {
    ($($argument:tt)*) => { danphe_base::log::write($crate::log::CAPTURE, true, format_args!($($argument)*)) };
}
