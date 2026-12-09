// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The command line: -h/--help and -v/--version, as Danphe's programs have
//! always read them. Arguments that are not options are ignored.

pub const DESCRIPTION: &str = "Danphe desktop portal backend";
pub const VERSION: &str = "1.0";

/// What the command line asks for.
#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    /// Go on and serve the portals.
    Run,
    /// Print this and exit with the code.
    Exit { code: i32, stdout: String, stderr: String },
}

struct Flag {
    names: [&'static str; 2],
    description: &'static str,
}

const FLAGS: [Flag; 2] = [
    Flag { names: ["h", "help"], description: "Displays help on command line options." },
    Flag { names: ["v", "version"], description: "Displays version information." },
];

fn find(name: &str) -> Option<usize> {
    FLAGS.iter().position(|flag| flag.names.contains(&name))
}

fn help_text(program: &str) -> String {
    let rows: Vec<(String, &str)> =
        FLAGS.iter().map(|flag| (format!("-{}, --{}", flag.names[0], flag.names[1]), flag.description)).collect();
    let width = rows.iter().map(|(names, _)| names.len()).max().unwrap_or(0);
    let mut text = format!("Usage: {program} [options]\n{DESCRIPTION}\n\nOptions:\n");
    for (names, description) in rows {
        text += &format!("  {names}{}{description}\n", " ".repeat(width - names.len() + 2));
    }
    text
}

/// Reads the arguments, the program's path first.
pub fn process(arguments: &[String]) -> Outcome {
    let program = arguments.first().map(|path| path.rsplit('/').next().unwrap_or(path).to_owned()).unwrap_or_default();
    let mut set = [false; 2];
    let mut options_ended = false;
    let error = |message: String| Outcome::Exit {
        code: 1,
        stdout: String::new(),
        stderr: format!("{message}\nTry '{program} --help' for more information.\n"),
    };
    for argument in arguments.iter().skip(1) {
        if options_ended || argument.len() < 2 || !argument.starts_with('-') {
            continue;
        }
        if argument == "--" {
            options_ended = true;
            continue;
        }
        let (name, attached) = if let Some(long) = argument.strip_prefix("--") {
            match long.split_once('=') {
                Some((name, value)) => (name.to_owned(), Some(value.to_owned())),
                None => (long.to_owned(), None),
            }
        } else {
            let mut chars = argument[1..].chars();
            let first = chars.next().map(String::from).unwrap_or_default();
            let rest: String = chars.collect();
            (first, (!rest.is_empty()).then_some(rest))
        };
        let Some(index) = find(&name) else {
            return error(format!("Unknown option '{name}'."));
        };
        set[index] = true;
        if let Some(attached) = attached {
            if argument.starts_with("--") {
                let flag = argument.split('=').next().unwrap_or(argument);
                return error(format!("Unexpected value after '{flag}'."));
            }
            // Compacted one-letter flags: -hv.
            for c in attached.chars() {
                let Some(flag) = find(&c.to_string()) else {
                    return error(format!("Unknown option '{c}'."));
                };
                set[flag] = true;
            }
        }
    }
    if set[0] {
        return Outcome::Exit { code: 0, stdout: help_text(&program), stderr: String::new() };
    }
    if set[1] {
        return Outcome::Exit { code: 0, stdout: format!("{program} {VERSION}\n"), stderr: String::new() };
    }
    Outcome::Run
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(arguments: &[&str]) -> Outcome {
        let mut all = vec!["/usr/libexec/xdg-desktop-portal-danphe".to_owned()];
        all.extend(arguments.iter().map(|argument| (*argument).to_owned()));
        process(&all)
    }

    fn exit(code: i32, stdout: &str, stderr: &str) -> Outcome {
        Outcome::Exit { code, stdout: stdout.into(), stderr: stderr.into() }
    }

    #[test]
    fn help_and_version() {
        let help = "Usage: xdg-desktop-portal-danphe [options]\nDanphe desktop portal backend\n\nOptions:\n  \
                    -h, --help     Displays help on command line options.\n  \
                    -v, --version  Displays version information.\n";
        assert_eq!(run(&["--help"]), exit(0, help, ""));
        assert_eq!(run(&["-hv"]), exit(0, help, ""));
        assert_eq!(run(&["-v"]), exit(0, "xdg-desktop-portal-danphe 1.0\n", ""));
        assert_eq!(run(&["--version", "extra"]), exit(0, "xdg-desktop-portal-danphe 1.0\n", ""));
        assert_eq!(run(&[]), Outcome::Run);
        assert_eq!(run(&["-", "positional", "--", "--help"]), Outcome::Run);
    }

    #[test]
    fn errors_name_the_option() {
        let try_help = "Try 'xdg-desktop-portal-danphe --help' for more information.\n";
        assert_eq!(run(&["--nope"]), exit(1, "", &format!("Unknown option 'nope'.\n{try_help}")));
        assert_eq!(run(&["-hx"]), exit(1, "", &format!("Unknown option 'x'.\n{try_help}")));
        assert_eq!(run(&["--help=1"]), exit(1, "", &format!("Unexpected value after '--help'.\n{try_help}")));
    }
}
