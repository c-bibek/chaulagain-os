// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The daemon's command line: --config <path> and --help, read as Danphe's
//! programs have always read theirs.

use crate::config::DEFAULT_PATH;

/// What the command line asks for.
#[derive(Debug, PartialEq, Eq)]
pub enum Command {
    Run { config: String },
    Help(String),
    /// What to print on standard error before exiting with 1.
    Error(String),
}

fn help_text(program: &str) -> String {
    let rows = [
        ("-h, --help", "Displays help on command line options.".to_owned()),
        ("--config <path>", format!("Configuration file to read. [default: {DEFAULT_PATH}]")),
    ];
    let width = rows.iter().map(|(left, _)| left.len()).max().unwrap_or(0);
    let mut text = format!("Usage: {program} [options]\n\nOptions:\n");
    for (left, right) in rows {
        text.push_str(&format!("  {left}{}{right}\n", " ".repeat(width - left.len() + 2)));
    }
    text
}

pub fn parse(arguments: &[String]) -> Command {
    let program = arguments
        .first()
        .map(|first| first.rsplit('/').next().unwrap_or_default().to_owned())
        .unwrap_or_default();
    let fail = |error: String| Command::Error(format!("{error}\nTry '{program} --help' for more information.\n"));
    let mut config: Option<String> = None;
    let mut help = false;
    let mut options_ended = false;
    let mut i = 1;
    while i < arguments.len() {
        let argument = &arguments[i];
        i += 1;
        if options_ended || argument.len() < 2 || !argument.starts_with('-') {
            continue;
        }
        if argument == "--" {
            options_ended = true;
            continue;
        }
        let long = argument.starts_with("--");
        let (name, attached) = if long {
            match argument[2..].split_once('=') {
                Some((name, value)) => (name.to_owned(), Some(value.to_owned())),
                None => (argument[2..].to_owned(), None),
            }
        } else {
            let mut characters = argument[1..].chars();
            let name = characters.next().map(String::from).unwrap_or_default();
            let rest: String = characters.collect();
            (name, (!rest.is_empty()).then_some(rest))
        };
        match name.as_str() {
            "h" | "help" => {
                help = true;
                if let Some(attached) = attached {
                    if long {
                        let option = argument.split('=').next().unwrap_or_default();
                        return fail(format!("Unexpected value after '{option}'."));
                    }
                    // Compacted one-letter flags: -abc.
                    for c in attached.chars() {
                        if c != 'h' {
                            return fail(format!("Unknown option '{c}'."));
                        }
                    }
                }
            }
            "config" => match attached {
                Some(value) => config = Some(value),
                None if i < arguments.len() => {
                    config = Some(arguments[i].clone());
                    i += 1;
                }
                None => return fail(format!("Missing value after '{argument}'.")),
            },
            _ => return fail(format!("Unknown option '{name}'.")),
        }
    }
    if help {
        return Command::Help(help_text(&program));
    }
    Command::Run { config: config.unwrap_or_else(|| DEFAULT_PATH.to_owned()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(arguments: &[&str]) -> Command {
        parse(&arguments.iter().map(|argument| argument.to_string()).collect::<Vec<_>>())
    }

    #[test]
    fn reads_the_configuration_path() {
        assert_eq!(run(&["/usr/bin/danphe-dm"]), Command::Run { config: "/etc/danphe-dm.conf".into() });
        assert_eq!(run(&["danphe-dm", "--config", "/a"]), Command::Run { config: "/a".into() });
        assert_eq!(run(&["danphe-dm", "--config=/b", "--config", "/c"]), Command::Run { config: "/c".into() });
        assert_eq!(run(&["danphe-dm", "extra", "-", "--", "--config", "/d"]), Command::Run { config: "/etc/danphe-dm.conf".into() });
    }

    #[test]
    fn helps_and_refuses_as_it_always_has() {
        assert_eq!(
            run(&["/usr/bin/danphe-dm", "-h"]),
            Command::Help(
                "Usage: danphe-dm [options]\n\nOptions:\n  -h, --help       Displays help on command line options.\n  \
                 --config <path>  Configuration file to read. [default: /etc/danphe-dm.conf]\n"
                    .into()
            )
        );
        assert_eq!(
            run(&["danphe-dm", "-x"]),
            Command::Error("Unknown option 'x'.\nTry 'danphe-dm --help' for more information.\n".into())
        );
        assert_eq!(
            run(&["danphe-dm", "--config"]),
            Command::Error("Missing value after '--config'.\nTry 'danphe-dm --help' for more information.\n".into())
        );
        assert_eq!(
            run(&["danphe-dm", "--help=1"]),
            Command::Error("Unexpected value after '--help'.\nTry 'danphe-dm --help' for more information.\n".into())
        );
        assert_eq!(run(&["danphe-dm", "-cfoo"]), Command::Error("Unknown option 'c'.\nTry 'danphe-dm --help' for more information.\n".into()));
    }
}
