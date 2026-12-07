// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! danphe-applications-sync [--folder PATH] [--verbose]
//!
//! Brings the Applications folder up to date with the applications
//! installed now. Run as root by danphe-core's package scripts whenever
//! packages add or remove desktop entries; --folder points it at another
//! folder, for a try.

mod sync;

use std::ffi::OsString;
use std::io::{self, IsTerminal, Write};
use std::os::unix::ffi::OsStrExt;
use std::process::ExitCode;

fn main() -> ExitCode {
    let mut arguments = std::env::args_os();
    let program = arguments.next().unwrap_or_default();
    let mut paths = sync::Paths::default();
    let mut verbose = false;
    while let Some(argument) = arguments.next() {
        if argument == "--folder" {
            if let Some(folder) = arguments.next() {
                paths.folder = folder;
                continue;
            }
        } else if argument == "--verbose" {
            verbose = true;
            continue;
        }
        let mut usage = b"Usage: ".to_vec();
        usage.extend_from_slice(program.as_bytes());
        usage.extend_from_slice(b" [--folder PATH] [--verbose]\n");
        let _ = io::stderr().write_all(&usage);
        return ExitCode::from(2);
    }

    let changes = sync::sync(&paths);
    let mut report = Vec::new();
    if verbose {
        let mut line = |verb: &str, name: &OsString| {
            report.extend_from_slice(verb.as_bytes());
            report.extend_from_slice(name.as_bytes());
            report.push(b'\n');
        };
        changes.removed.iter().for_each(|name| line("Removed ", name));
        changes.added.iter().for_each(|name| line("Added ", name));
    }
    let errors: String =
        changes.errors.iter().map(|error| format!("danphe-applications-sync: {error}\n")).collect();

    // As C's standard output: a terminal sees the report at once, a pipe or
    // a file when the program ends, after the errors.
    let stdout = io::stdout();
    if stdout.is_terminal() {
        let _ = stdout.lock().write_all(&report);
        let _ = io::stderr().write_all(errors.as_bytes());
    } else {
        let _ = io::stderr().write_all(errors.as_bytes());
        let _ = stdout.lock().write_all(&report);
    }
    if changes.errors.is_empty() { ExitCode::SUCCESS } else { ExitCode::FAILURE }
}
