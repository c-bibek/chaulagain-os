// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! A process environment, as a map from variable name to value.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::os::unix::ffi::{OsStrExt, OsStringExt};

/// A process environment by variable name, in the order of the names' bytes.
pub type Environment = BTreeMap<OsString, OsString>;

/// This process's environment. An entry without a name, which a parent
/// may pass as "=value", is left out, and of a name given twice the first
/// value counts, as getenv(3) reads it.
pub fn process_environment() -> Environment {
    let mut environment = Environment::new();
    for (name, value) in std::env::vars_os() {
        // The standard library reads "=a=b" as the name "=a".
        if name.is_empty() || name.as_bytes().starts_with(b"=") {
            continue;
        }
        environment.entry(name).or_insert(value);
    }
    environment
}

/// `NAME=value` entries, for execve(2), in the map's order.
pub fn environment_entries(environment: &Environment) -> Vec<OsString> {
    environment
        .iter()
        .map(|(name, value)| {
            let mut entry = Vec::with_capacity(name.len() + 1 + value.len());
            entry.extend_from_slice(name.as_bytes());
            entry.push(b'=');
            entry.extend_from_slice(value.as_bytes());
            OsString::from_vec(entry)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entries_are_in_name_order() {
        let mut environment = Environment::new();
        environment.insert("b".into(), "2=x".into());
        environment.insert("A".into(), "".into());
        assert_eq!(environment_entries(&environment), ["A=", "b=2=x"]);
    }

    #[test]
    fn reads_this_process() {
        let environment = process_environment();
        assert_eq!(environment.get(std::ffi::OsStr::new("PATH")), std::env::var_os("PATH").as_ref());
    }
}
