// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Messages on standard error: "danphe.appruntime: <message>", with "warning: "
//! before a warning's text (see danphe_base::log).

pub(crate) const CATEGORY: &str = "danphe.appruntime";

macro_rules! warning {
    ($($argument:tt)*) => { danphe_base::log::write($crate::log::CATEGORY, true, format_args!($($argument)*)) };
}
