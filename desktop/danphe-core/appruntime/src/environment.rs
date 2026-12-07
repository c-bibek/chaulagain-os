// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The environment every launched application gets.

use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};

use crate::{language, proxy};

/// A process environment by variable name, in the order of the names' bytes.
pub type Environment = BTreeMap<OsString, OsString>;

/// This process's environment.
pub fn process_environment() -> Environment {
    std::env::vars_os().filter(|(name, _)| !name.is_empty()).collect()
}

/// What every launched application gets, apart from its activation token:
/// this process's environment with the person's languages and proxy,
/// read again for each launch.
pub fn application_environment() -> Environment {
    let mut environment = process_environment();
    language::apply(&mut environment);
    proxy::apply(&mut environment);
    environment.remove(OsStr::new("XDG_ACTIVATION_TOKEN"));
    environment
}
