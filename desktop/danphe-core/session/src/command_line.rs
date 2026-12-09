// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The session's command line: it takes no options but -h, --help, and
//! ignores other arguments.

use std::io::Write;
use std::os::unix::ffi::OsStrExt;

const DESCRIPTION: &str = "Danphe Session";

/// What the command line asks for.
#[derive(Debug, PartialEq, Eq)]
pub enum Request {
    Run,
    Help,
    /// An unknown option or a value where none is taken, with the error.
    Error(Vec<u8>),
}

fn error(parts: &[&[u8]]) -> Request {
    Request::Error(parts.concat())
}

/// Reads `arguments`, the program's name first. Options and other
/// arguments may mix; everything after `--` is an argument.
pub fn parse(arguments: &[Vec<u8>]) -> Request {
    let mut help = false;
    let mut options_ended = false;
    for argument in arguments.iter().skip(1) {
        if options_ended || argument.len() < 2 || argument[0] != b'-' {
            continue;
        }
        if argument == b"--" {
            options_ended = true;
            continue;
        }
        let long = argument.starts_with(b"--");
        let (name, attached): (&[u8], Option<&[u8]>) = if long {
            let rest = &argument[2..];
            match rest.iter().position(|&c| c == b'=') {
                Some(equals) => (&rest[..equals], Some(&rest[equals + 1..])),
                None => (rest, None),
            }
        } else {
            (&argument[1..2], (argument.len() > 2).then(|| &argument[2..]))
        };
        if name != b"h" && name != b"help" {
            return error(&[b"Unknown option '", name, b"'."]);
        }
        help = true;
        if let Some(attached) = attached {
            if long {
                let end = argument.iter().position(|&c| c == b'=').unwrap_or(argument.len());
                return error(&[b"Unexpected value after '", &argument[..end], b"'."]);
            }
            // Compacted one-letter options: -hh.
            if let Some(&c) = attached.iter().find(|&&c| c != b'h') {
                return error(&[b"Unknown option '", &[c], b"'."]);
            }
        }
    }
    if help { Request::Help } else { Request::Run }
}

/// The program's name as the help names it.
pub fn program_name(arguments: &[Vec<u8>]) -> String {
    let Some(first) = arguments.first() else { return String::new() };
    let name = first.rsplit(|&c| c == b'/').next().unwrap_or(first);
    String::from_utf8_lossy(name).into_owned()
}

pub fn help_text(program: &str) -> String {
    format!("Usage: {program} [options]\n{DESCRIPTION}\n\nOptions:\n  -h, --help  Displays help on command line options.\n")
}

/// Prints the help and ends the program, or prints the error and the hint
/// and ends it with 1, when the command line asks for that.
pub fn process() {
    let arguments: Vec<Vec<u8>> = std::env::args_os().map(|argument| argument.as_bytes().to_vec()).collect();
    let program = program_name(&arguments);
    match parse(&arguments) {
        Request::Run => {}
        Request::Help => {
            let mut output = std::io::stdout().lock();
            let _ = output.write_all(help_text(&program).as_bytes());
            let _ = output.flush();
            std::process::exit(0);
        }
        Request::Error(error) => {
            let mut text = error;
            text.extend_from_slice(format!("\nTry '{program} --help' for more information.\n").as_bytes());
            let _ = std::io::stderr().write_all(&text);
            std::process::exit(1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn arguments(list: &[&str]) -> Vec<Vec<u8>> {
        list.iter().map(|argument| argument.as_bytes().to_vec()).collect()
    }

    #[test]
    fn reads_as_the_desktop_reads_command_lines() {
        assert_eq!(parse(&arguments(&["danphe-session"])), Request::Run);
        assert_eq!(parse(&arguments(&["s", "file", "-", "--", "--help"])), Request::Run);
        assert_eq!(parse(&arguments(&["s", "-h"])), Request::Help);
        assert_eq!(parse(&arguments(&["s", "--help", "x"])), Request::Help);
        assert_eq!(parse(&arguments(&["s", "-hh"])), Request::Help);
        assert_eq!(parse(&arguments(&["s", "--verbose"])), Request::Error(b"Unknown option 'verbose'.".to_vec()));
        assert_eq!(parse(&arguments(&["s", "-x"])), Request::Error(b"Unknown option 'x'.".to_vec()));
        assert_eq!(parse(&arguments(&["s", "-hx"])), Request::Error(b"Unknown option 'x'.".to_vec()));
        assert_eq!(parse(&arguments(&["s", "--help=1"])), Request::Error(b"Unexpected value after '--help'.".to_vec()));
        assert_eq!(program_name(&arguments(&["/usr/bin/danphe-session"])), "danphe-session");
        assert_eq!(
            help_text("danphe-session"),
            "Usage: danphe-session [options]\nDanphe Session\n\nOptions:\n  -h, --help  Displays help on command line options.\n"
        );
    }
}
