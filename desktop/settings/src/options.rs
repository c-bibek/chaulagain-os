// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The command line, and the options pages read from it.

use std::cell::Cell;

/// What the pages read: sample data in place of the real services.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Options {
    pub mock_network: bool,
    pub mock_battery: bool,
    /// With `mock_battery`: a second battery.
    pub mock_extra_battery: bool,
}

thread_local! {
    static CURRENT_OPTIONS: Cell<Options> = const { Cell::new(Options {
        mock_network: false,
        mock_battery: false,
        mock_extra_battery: false,
    }) };
}

pub fn options() -> Options {
    CURRENT_OPTIONS.with(Cell::get)
}

pub fn set_options(options: Options) {
    CURRENT_OPTIONS.with(|current| current.set(options));
}

/// What the command line asks for.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct CommandLine {
    /// `-m`: the page to open.
    pub module: String,
    /// `--join-wifi`: the access point to join.
    pub access_point: String,
    pub options: Options,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Parsed {
    Run(CommandLine),
    /// `-h`: print the help and end with success.
    Help,
    /// A message for standard error; end with this status.
    Error(String),
}

pub const SERVICE: &str = "org.danphe.SettingsUI";
pub const PATH: &str = "/SettingsUI";

pub fn help(program: &str) -> String {
    format!(
        "Usage: {program} [options]\n\
         Danphe Settings\n\
         \n\
         Options:\n\
         \x20 -h, --help                     Displays help on commandline options.\n\
         \x20 -m <module>                    Switch to module\n\
         \x20 --join-wifi <access point>     Join the Wi-Fi network of an access point\n\
         \x20 --mock-network                 Show sample network data\n\
         \x20 --mock-battery                 Show sample battery data\n\
         \x20 --mock-batteries               Show sample data of two batteries\n"
    )
}

/// Parses the arguments after the program name, as the program always has:
/// a value follows its option or joins it with `=`, and the first problem
/// ends the parse.
pub fn parse<I: IntoIterator<Item = String>>(arguments: I) -> Parsed {
    let mut result = CommandLine::default();
    let mut arguments = arguments.into_iter();
    while let Some(argument) = arguments.next() {
        if argument == "-h" || argument == "--help" {
            return Parsed::Help;
        }
        let mut matched = false;
        for name in ["-m", "--join-wifi"] {
            let value = if argument == name {
                match arguments.next() {
                    Some(value) => Some(value),
                    None => return Parsed::Error(format!("Missing value after '{argument}'.\n")),
                }
            } else {
                argument.strip_prefix(name).and_then(|rest| rest.strip_prefix('=')).map(str::to_owned)
            };
            if let Some(value) = value {
                if name == "-m" {
                    result.module = value;
                } else {
                    result.access_point = value;
                }
                matched = true;
                break;
            }
        }
        if matched {
            continue;
        }
        match argument.as_str() {
            "--mock-network" => result.options.mock_network = true,
            "--mock-battery" => result.options.mock_battery = true,
            "--mock-batteries" => {
                result.options.mock_battery = true;
                result.options.mock_extra_battery = true;
            }
            _ => return Parsed::Error(format!("Unknown option '{argument}'.\n")),
        }
    }
    Parsed::Run(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(arguments: &[&str]) -> Parsed {
        parse(arguments.iter().map(|a| a.to_string()))
    }

    #[test]
    fn module_and_access_point() {
        let Parsed::Run(line) = run(&["-m", "wlan", "--join-wifi=Cafe"]) else { panic!() };
        assert_eq!(line.module, "wlan");
        assert_eq!(line.access_point, "Cafe");
        let Parsed::Run(line) = run(&["-m=sound"]) else { panic!() };
        assert_eq!(line.module, "sound");
    }

    #[test]
    fn mocks() {
        let Parsed::Run(line) = run(&["--mock-network", "--mock-batteries"]) else { panic!() };
        assert!(line.options.mock_network && line.options.mock_battery && line.options.mock_extra_battery);
        let Parsed::Run(line) = run(&["--mock-battery"]) else { panic!() };
        assert!(!line.options.mock_extra_battery);
    }

    #[test]
    fn problems_end_the_parse() {
        assert_eq!(run(&["-m"]), Parsed::Error("Missing value after '-m'.\n".into()));
        assert_eq!(run(&["--bogus"]), Parsed::Error("Unknown option '--bogus'.\n".into()));
        assert_eq!(run(&["-h", "--bogus"]), Parsed::Help);
        assert_eq!(run(&["--bogus", "-h"]), Parsed::Error("Unknown option '--bogus'.\n".into()));
        // An option that only starts like another is not it.
        assert_eq!(run(&["-mx"]), Parsed::Error("Unknown option '-mx'.\n".into()));
    }

    #[test]
    fn help_text_is_unchanged() {
        let text = help("settings");
        assert!(text.starts_with("Usage: settings [options]\nDanphe Settings\n\nOptions:\n  -h, --help "));
        assert!(text.contains("\n  --mock-batteries               Show sample data of two batteries\n"));
    }
}
