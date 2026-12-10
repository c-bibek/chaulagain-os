// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Command-line options and positional arguments, with the help, version
//! and error texts Danphe's programs print. One-letter names are written
//! -x, longer ones --name. With a value name an option takes a value, as
//! `--name value` or `--name=value` (`-x value` or `-xvalue` for a
//! one-letter name). Options and positional arguments may mix; everything
//! after `--` is positional.

use std::io::Write;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CommandLineOption {
    pub names: Vec<String>,
    pub description: String,
    /// Empty for a flag.
    pub value_name: String,
    /// What `value()` gives when the option is not on the command line.
    pub default_values: Vec<String>,
}

impl CommandLineOption {
    pub fn new(name: &str, description: &str, value_name: &str, default_value: &str) -> Self {
        CommandLineOption::with_names(&[name], description, value_name, default_value)
    }

    pub fn with_names(names: &[&str], description: &str, value_name: &str, default_value: &str) -> Self {
        CommandLineOption {
            names: names.iter().map(|name| name.to_string()).collect(),
            description: description.to_owned(),
            value_name: value_name.to_owned(),
            default_values: if default_value.is_empty() { Vec::new() } else { vec![default_value.to_owned()] },
        }
    }

    /// A flag: an option without a value.
    pub fn flag(name: &str, description: &str) -> Self {
        CommandLineOption::new(name, description, "", "")
    }

    /// The first name, by which the parser answers for the option.
    pub fn name(&self) -> &str {
        self.names.first().map_or("", String::as_str)
    }
}

#[derive(Clone, Debug)]
struct Positional {
    name: String,
    description: String,
    syntax: String,
}

#[derive(Clone, Debug, Default)]
pub struct CommandLineParser {
    description: String,
    version: String,
    program: String,
    options: Vec<CommandLineOption>,
    positional_help: Vec<Positional>,
    // Per option, the values given.
    values: Vec<Vec<String>>,
    set: Vec<bool>,
    positional: Vec<String>,
    error: String,
    help_index: Option<usize>,
    version_index: Option<usize>,
}

impl CommandLineParser {
    pub fn new() -> Self {
        CommandLineParser::default()
    }

    pub fn set_application_description(&mut self, description: &str) {
        self.description = description.to_owned();
    }

    pub fn set_application_version(&mut self, version: &str) {
        self.version = version.to_owned();
    }

    /// -h, --help.
    pub fn add_help_option(&mut self) {
        if self.add_option(CommandLineOption::with_names(&["h", "help"], "Displays help on command line options.", "", "")) {
            self.help_index = Some(self.options.len() - 1);
        }
    }

    /// -v, --version.
    pub fn add_version_option(&mut self) {
        if self.add_option(CommandLineOption::with_names(&["v", "version"], "Displays version information.", "", "")) {
            self.version_index = Some(self.options.len() - 1);
        }
    }

    /// False when one of its names is taken already or not a name.
    pub fn add_option(&mut self, option: CommandLineOption) -> bool {
        if option.names.is_empty()
            || option.names.iter().any(|name| name.is_empty() || name.starts_with('-') || self.find(name).is_some())
        {
            return false;
        }
        self.options.push(option);
        true
    }

    /// Only for the help text; `syntax` defaults to the name.
    pub fn add_positional_argument(&mut self, name: &str, description: &str, syntax: &str) {
        let syntax = if syntax.is_empty() { name } else { syntax };
        self.positional_help.push(Positional {
            name: name.to_owned(),
            description: description.to_owned(),
            syntax: syntax.to_owned(),
        });
    }

    fn find(&self, name: &str) -> Option<usize> {
        self.options.iter().position(|option| option.names.iter().any(|n| n == name))
    }

    /// `arguments` start with the program. False on an unknown option or a
    /// missing value, with [`CommandLineParser::error_text`] saying which.
    pub fn parse<S: AsRef<str>>(&mut self, arguments: &[S]) -> bool {
        self.values = vec![Vec::new(); self.options.len()];
        self.set = vec![false; self.options.len()];
        self.positional.clear();
        self.error.clear();
        self.program = arguments.first().map_or_else(String::new, |program| {
            let program = program.as_ref();
            program[program.rfind('/').map_or(0, |slash| slash + 1)..].to_owned()
        });

        let mut options_ended = false;
        let mut i = 1;
        while i < arguments.len() {
            let argument = arguments[i].as_ref();
            i += 1;
            if options_ended || argument.len() < 2 || !argument.starts_with('-') {
                self.positional.push(argument.to_owned());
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
                let first = argument[1..].chars().next().map_or(1, char::len_utf8);
                let rest = &argument[1 + first..];
                (argument[1..1 + first].to_owned(), (!rest.is_empty()).then(|| rest.to_owned()))
            };

            let Some(index) = self.find(&name) else {
                self.error = format!("Unknown option '{name}'.");
                return false;
            };
            self.set[index] = true;
            if self.options[index].value_name.is_empty() {
                if attached.is_some() && long {
                    let flag = &argument[..argument.find('=').unwrap_or(argument.len())];
                    self.error = format!("Unexpected value after '{flag}'.");
                    return false;
                }
                // Compacted one-letter flags: -abc.
                for c in attached.iter().flat_map(|letters| letters.chars()) {
                    match self.find(&c.to_string()) {
                        Some(flag) if self.options[flag].value_name.is_empty() => self.set[flag] = true,
                        _ => {
                            self.error = format!("Unknown option '{c}'.");
                            return false;
                        }
                    }
                }
                continue;
            }
            if let Some(attached) = attached {
                self.values[index].push(attached);
            } else if i < arguments.len() {
                self.values[index].push(arguments[i].as_ref().to_owned());
                i += 1;
            } else {
                self.error = format!("Missing value after '{argument}'.");
                return false;
            }
        }
        true
    }

    /// Parses the process's own arguments, then prints the help or version
    /// and exits 0 when asked for them, or prints the error and the hint to
    /// standard error and exits 1.
    pub fn process(&mut self) {
        let arguments: Vec<String> = std::env::args_os().map(|a| a.to_string_lossy().into_owned()).collect();
        self.process_arguments(&arguments);
    }

    /// As [`CommandLineParser::process`] with these arguments.
    pub fn process_arguments<S: AsRef<str>>(&mut self, arguments: &[S]) {
        if !self.parse(arguments) {
            let mut text = format!("{}\n", self.error);
            if self.help_index.is_some() {
                text.push_str(&format!("Try '{} --help' for more information.\n", self.program));
            }
            let _ = std::io::stderr().write_all(text.as_bytes());
            std::process::exit(1);
        }
        if self.help_index.is_some_and(|index| self.set[index]) {
            self.show_help(0);
        }
        if self.version_index.is_some_and(|index| self.set[index]) {
            self.show_version();
        }
    }

    pub fn is_set(&self, name: &str) -> bool {
        self.find(name).is_some_and(|index| self.set.get(index).copied().unwrap_or(false))
    }

    /// The last value given, the default when none was, or empty.
    pub fn value(&self, name: &str) -> String {
        self.values(name).pop().unwrap_or_default()
    }

    /// Every value given in order, or the defaults.
    pub fn values(&self, name: &str) -> Vec<String> {
        let Some(index) = self.find(name) else { return Vec::new() };
        match self.values.get(index) {
            Some(values) if !values.is_empty() => values.clone(),
            _ => self.options[index].default_values.clone(),
        }
    }

    pub fn positional_arguments(&self) -> &[String] {
        &self.positional
    }

    pub fn error_text(&self) -> &str {
        &self.error
    }

    pub fn program_name(&self) -> &str {
        &self.program
    }

    pub fn help_text(&self) -> String {
        let mut text = format!("Usage: {}", self.program);
        if !self.options.is_empty() {
            text.push_str(" [options]");
        }
        for positional in &self.positional_help {
            text.push(' ');
            text.push_str(&positional.syntax);
        }
        text.push('\n');
        if !self.description.is_empty() {
            text.push_str(&self.description);
            text.push('\n');
        }

        let rows: Vec<(String, String)> = self
            .options
            .iter()
            .map(|option| {
                let mut names = option
                    .names
                    .iter()
                    .map(|name| format!("{}{name}", if name.len() == 1 { "-" } else { "--" }))
                    .collect::<Vec<_>>()
                    .join(", ");
                if !option.value_name.is_empty() {
                    names.push_str(&format!(" <{}>", option.value_name));
                }
                let mut description = option.description.clone();
                if let Some(default) = option.default_values.first() {
                    description.push_str(&format!(" [default: {default}]"));
                }
                (names, description)
            })
            .collect();
        let width = rows
            .iter()
            .map(|(names, _)| names.len())
            .chain(self.positional_help.iter().map(|positional| positional.name.len()))
            .max()
            .unwrap_or(0);
        let row = |text: &mut String, left: &str, right: &str| {
            text.push_str(&format!("  {left}{}{right}\n", " ".repeat(width - left.len() + 2)));
        };
        if !rows.is_empty() {
            text.push_str("\nOptions:\n");
            for (left, right) in &rows {
                row(&mut text, left, right);
            }
        }
        if !self.positional_help.is_empty() {
            text.push_str("\nArguments:\n");
            for positional in &self.positional_help {
                row(&mut text, &positional.name, &positional.description);
            }
        }
        text
    }

    /// Prints the help to standard output and exits.
    pub fn show_help(&self, exit_code: i32) -> ! {
        let mut out = std::io::stdout().lock();
        let _ = out.write_all(self.help_text().as_bytes());
        let _ = out.flush();
        std::process::exit(exit_code);
    }

    pub fn show_version(&self) -> ! {
        let mut out = std::io::stdout().lock();
        let _ = writeln!(out, "{} {}", self.program, self.version);
        let _ = out.flush();
        std::process::exit(0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn options_and_positionals() {
        let mut parser = CommandLineParser::new();
        parser.add_help_option();
        let socket = CommandLineOption::new("socket", "Socket name.", "name", "");
        let scale = CommandLineOption::new("scale", "Scale.", "factor", "1.0");
        let client = CommandLineOption::new("clipboard-client", "Repeatable.", "path", "");
        let no_drm = CommandLineOption::flag("no-drm", "Flag.");
        let verbose = CommandLineOption::with_names(&["V", "verbose"], "Two names.", "", "");
        for option in [&socket, &scale, &client, &no_drm, &verbose] {
            assert!(parser.add_option(option.clone()));
        }
        assert!(!parser.add_option(CommandLineOption::flag("socket", "")));
        parser.add_positional_argument("command", "What to do.", "");

        assert!(parser.parse(&[
            "/usr/bin/tool",
            "--socket",
            "wayland-1",
            "list",
            "--clipboard-client=/a",
            "--clipboard-client",
            "/b",
            "-V",
            "--no-drm",
            "--",
            "--not-an-option",
        ]));
        assert_eq!(parser.program_name(), "tool");
        assert!(parser.is_set(socket.name()));
        assert_eq!(parser.value(socket.name()), "wayland-1");
        assert!(!parser.is_set("scale"));
        assert_eq!(parser.value(scale.name()), "1.0");
        assert_eq!(parser.values(client.name()), ["/a", "/b"]);
        assert!(parser.is_set("no-drm"));
        assert!(parser.is_set("verbose"));
        assert!(!parser.is_set("help"));
        assert_eq!(parser.positional_arguments(), ["list", "--not-an-option"]);
        assert_eq!(parser.value("unknown"), "");
    }

    #[test]
    fn errors() {
        let mut parser = CommandLineParser::new();
        parser.add_option(CommandLineOption::new("socket", "Socket name.", "name", ""));
        parser.add_option(CommandLineOption::flag("x", ""));
        parser.add_option(CommandLineOption::flag("y", ""));
        assert!(!parser.parse(&["tool", "--bogus"]));
        assert_eq!(parser.error_text(), "Unknown option 'bogus'.");
        assert!(!parser.parse(&["tool", "--socket"]));
        assert_eq!(parser.error_text(), "Missing value after '--socket'.");
        assert!(!parser.parse(&["tool", "--x=1"]));
        assert_eq!(parser.error_text(), "Unexpected value after '--x'.");
        assert!(!parser.parse(&["tool", "-xz"]));
        assert_eq!(parser.error_text(), "Unknown option 'z'.");
        assert!(parser.parse(&["tool", "-xy", "-"]));
        assert!(parser.is_set("x"));
        assert!(parser.is_set("y"));
        assert_eq!(parser.positional_arguments(), ["-"]);
    }

    #[test]
    fn help_text() {
        let mut parser = CommandLineParser::new();
        parser.set_application_description("Capture an output.");
        parser.add_help_option();
        parser.add_option(CommandLineOption::new("output", "Output to capture.", "name", ""));
        parser.add_positional_argument("file", "Destination PNG file.", "[file]");
        parser.parse(&["screenshot"]);
        assert_eq!(
            parser.help_text(),
            "Usage: screenshot [options] [file]\n\
             Capture an output.\n\
             \n\
             Options:\n\
             \x20 -h, --help       Displays help on command line options.\n\
             \x20 --output <name>  Output to capture.\n\
             \n\
             Arguments:\n\
             \x20 file             Destination PNG file.\n"
        );
    }

    // The exits of process(), in a child process of the test binary.
    #[test]
    fn help_and_errors_exit() {
        if let Ok(arguments) = std::env::var("DANPHE_COMMAND_LINE_TEST") {
            let mut parser = CommandLineParser::new();
            parser.add_help_option();
            let arguments: Vec<&str> = arguments.split(' ').collect();
            parser.process_arguments(&arguments);
            std::process::exit(7);
        }
        let run = |arguments: &str| {
            std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "command_line::tests::help_and_errors_exit", "--nocapture", "--test-threads=1"])
                .env("DANPHE_COMMAND_LINE_TEST", arguments)
                .output()
                .unwrap()
        };
        let help = run("tool --help");
        assert_eq!(help.status.code(), Some(0));
        assert!(String::from_utf8_lossy(&help.stdout).contains("Usage: tool [options]\n"));
        let bad = run("tool --nope");
        assert_eq!(bad.status.code(), Some(1));
        let stderr = String::from_utf8_lossy(&bad.stderr);
        assert!(stderr.contains("Unknown option 'nope'.\nTry 'tool --help' for more information.\n"), "{stderr}");
        assert_eq!(run("tool").status.code(), Some(7));
    }
}
