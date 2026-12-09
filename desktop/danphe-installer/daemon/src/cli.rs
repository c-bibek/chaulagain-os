// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The service's command line:
//!
//! ```text
//! danphe-installer-service [--squashfs <file>] [--medium <directory>]
//!                          [--test-disk <device>]... [--no-nvram]
//! ```
//!
//! Options take their value after "=" or as the next argument; one-letter
//! flags may be compacted; everything after "--", and anything else not an
//! option, is left alone.

use std::ffi::OsString;
use std::os::unix::ffi::OsStringExt;
use std::path::Path;

use crate::service::Settings;

const DESCRIPTION: &str = "Installs the live system on a disk, for danphe-installer.";

struct Option_ {
    names: &'static [&'static str],
    description: &'static str,
    value_name: &'static str,
}

const HELP: usize = 0;
const SQUASHFS: usize = 1;
const MEDIUM: usize = 2;
const TEST_DISK: usize = 3;
const NO_NVRAM: usize = 4;

const OPTIONS: [Option_; 5] = [
    Option_ { names: &["h", "help"], description: "Displays help on command line options.", value_name: "" },
    Option_ { names: &["squashfs"], description: "The live system image.", value_name: "file" },
    Option_ { names: &["medium"], description: "The live medium, with the boot loader packages.", value_name: "directory" },
    Option_ {
        names: &["test-disk"],
        description: "Offer only this disk, such as a loop device; for tests.",
        value_name: "device",
    },
    Option_ { names: &["no-nvram"], description: "Leave the firmware's boot entries alone.", value_name: "" },
];

/// What the command line asks for.
#[derive(Debug, PartialEq, Eq)]
pub enum Command {
    Run(Box<Settings>),
    /// The help text, for standard output.
    Help(String),
    /// What is wrong, for standard error, and the exit code.
    Error(String),
}

fn find(name: &[u8]) -> Option<usize> {
    OPTIONS.iter().position(|option| option.names.iter().any(|candidate| candidate.as_bytes() == name))
}

/// The help text, for the program called `program`.
pub fn help_text(program: &str) -> String {
    let rows: Vec<(String, &str)> = OPTIONS
        .iter()
        .map(|option| {
            let mut names = option
                .names
                .iter()
                .map(|name| format!("{}{name}", if name.len() == 1 { "-" } else { "--" }))
                .collect::<Vec<_>>()
                .join(", ");
            if !option.value_name.is_empty() {
                names += &format!(" <{}>", option.value_name);
            }
            (names, option.description)
        })
        .collect();
    let width = rows.iter().map(|(names, _)| names.len()).max().unwrap_or(0);
    let mut text = format!("Usage: {program} [options]\n{DESCRIPTION}\n\nOptions:\n");
    for (names, description) in rows {
        text += &format!("  {names}{}{description}\n", " ".repeat(width - names.len() + 2));
    }
    text
}

/// Reads the command line, the program's name first.
pub fn parse(arguments: impl IntoIterator<Item = OsString>) -> Command {
    let mut arguments = arguments.into_iter();
    let program = arguments
        .next()
        .map(|program| Path::new(&program).file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default())
        .unwrap_or_default();
    let error = |message: String| Command::Error(format!("{message}\nTry '{program} --help' for more information.\n"));
    let arguments: Vec<Vec<u8>> = arguments.map(OsStringExt::into_vec).collect();

    let mut set = [false; OPTIONS.len()];
    let mut values: [Vec<Vec<u8>>; OPTIONS.len()] = Default::default();
    let mut options_ended = false;
    let mut i = 0;
    while i < arguments.len() {
        let argument = &arguments[i];
        i += 1;
        if options_ended || argument.len() < 2 || argument[0] != b'-' {
            continue;
        }
        if argument == b"--" {
            options_ended = true;
            continue;
        }
        let long = argument.starts_with(b"--");
        let (name, attached): (&[u8], Option<&[u8]>) = if long {
            match argument.iter().position(|&c| c == b'=') {
                Some(equals) => (&argument[2..equals], Some(&argument[equals + 1..])),
                None => (&argument[2..], None),
            }
        } else {
            (&argument[1..2], (argument.len() > 2).then(|| &argument[2..]))
        };
        let Some(index) = find(name) else {
            return error(format!("Unknown option '{}'.", String::from_utf8_lossy(name)));
        };
        set[index] = true;
        if OPTIONS[index].value_name.is_empty() {
            if let Some(attached) = attached {
                if long {
                    let before = &argument[..argument.iter().position(|&c| c == b'=').unwrap_or(argument.len())];
                    return error(format!("Unexpected value after '{}'.", String::from_utf8_lossy(before)));
                }
                // Compacted one-letter flags: -abc.
                for &c in attached {
                    match find(&[c]) {
                        Some(flag) if OPTIONS[flag].value_name.is_empty() => set[flag] = true,
                        _ => return error(format!("Unknown option '{}'.", String::from_utf8_lossy(&[c]))),
                    }
                }
            }
            continue;
        }
        if let Some(attached) = attached {
            values[index].push(attached.to_vec());
        } else if i < arguments.len() {
            values[index].push(arguments[i].clone());
            i += 1;
        } else {
            return error(format!("Missing value after '{}'.", String::from_utf8_lossy(argument)));
        }
    }
    if set[HELP] {
        return Command::Help(help_text(&program));
    }

    let mut settings = Settings::default();
    let last = |index: usize| values[index].last().map(|value| OsString::from_vec(value.clone()));
    if set[SQUASHFS] {
        settings.paths.squashfs = last(SQUASHFS).unwrap_or_default().into();
    }
    if set[MEDIUM] {
        settings.paths.medium = last(MEDIUM).unwrap_or_default().into();
    }
    settings.test_disks =
        values[TEST_DISK].iter().map(|disk| String::from_utf8_lossy(disk).into_owned()).collect();
    settings.paths.nvram = !set[NO_NVRAM];
    Command::Run(Box::new(settings))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_words(words: &[&str]) -> Command {
        parse(words.iter().map(OsString::from))
    }

    fn settings(words: &[&str]) -> Settings {
        match parse_words(words) {
            Command::Run(settings) => *settings,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn help_lists_the_options_in_a_column() {
        let expected = "Usage: danphe-installer-service [options]\n\
                        Installs the live system on a disk, for danphe-installer.\n\
                        \n\
                        Options:\n  \
                        -h, --help            Displays help on command line options.\n  \
                        --squashfs <file>     The live system image.\n  \
                        --medium <directory>  The live medium, with the boot loader packages.\n  \
                        --test-disk <device>  Offer only this disk, such as a loop device; for tests.\n  \
                        --no-nvram            Leave the firmware's boot entries alone.\n";
        assert_eq!(parse_words(&["/usr/libexec/danphe-installer-service", "--help"]), Command::Help(expected.into()));
        assert_eq!(parse_words(&["danphe-installer-service", "-h"]), Command::Help(expected.into()));
    }

    #[test]
    fn options_set_the_paths_and_the_test_disks() {
        let defaults = settings(&["danphe-installer-service"]);
        assert_eq!(defaults, Settings::default());
        assert!(defaults.paths.nvram);

        let set = settings(&[
            "x",
            "--squashfs=/tmp/a.squashfs",
            "--medium",
            "/tmp/medium",
            "--test-disk",
            "/dev/loop7",
            "--test-disk=/dev/loop8",
            "stray",
            "--no-nvram",
            "--",
            "--squashfs=/ignored",
        ]);
        assert_eq!(set.paths.squashfs, Path::new("/tmp/a.squashfs"));
        assert_eq!(set.paths.medium, Path::new("/tmp/medium"));
        assert_eq!(set.test_disks, ["/dev/loop7", "/dev/loop8"]);
        assert!(!set.paths.nvram);
        // The last value counts.
        assert_eq!(settings(&["x", "--medium=/a", "--medium=/b"]).paths.medium, Path::new("/b"));
    }

    #[test]
    fn mistakes_are_named() {
        let error = |words: &[&str]| match parse_words(words) {
            Command::Error(message) => message,
            other => panic!("{other:?}"),
        };
        assert_eq!(error(&["prog", "--frob"]), "Unknown option 'frob'.\nTry 'prog --help' for more information.\n");
        assert_eq!(error(&["prog", "-x"]), "Unknown option 'x'.\nTry 'prog --help' for more information.\n");
        assert_eq!(error(&["prog", "-hx"]), "Unknown option 'x'.\nTry 'prog --help' for more information.\n");
        assert_eq!(error(&["prog", "--squashfs"]), "Missing value after '--squashfs'.\nTry 'prog --help' for more information.\n");
        assert_eq!(
            error(&["prog", "--no-nvram=1"]),
            "Unexpected value after '--no-nvram'.\nTry 'prog --help' for more information.\n"
        );
        // A lone dash is no option.
        assert_eq!(settings(&["prog", "-"]), Settings::default());
    }
}
