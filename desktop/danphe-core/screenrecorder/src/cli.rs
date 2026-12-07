// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Command-line options as Danphe's programs take them: one-letter names
//! are written -x, longer ones --name. An option with a value name takes a
//! value, as `--name value` or `--name=value` (`-x value` or `-xvalue` for a
//! one-letter name). Options and positional arguments may mix; everything
//! after `--` is positional. Arguments are bytes, as the system hands them
//! over, in whatever encoding they are.

pub struct CommandLineOption {
    names: Vec<Vec<u8>>,
    description: String,
    value_name: String,
}

impl CommandLineOption {
    /// A flag, or an option taking a value when `value_name` is not empty.
    pub fn new(name: &str, description: &str, value_name: &str) -> CommandLineOption {
        CommandLineOption::with_names(&[name], description, value_name)
    }

    pub fn with_names(names: &[&str], description: &str, value_name: &str) -> CommandLineOption {
        CommandLineOption {
            names: names.iter().map(|name| name.as_bytes().to_vec()).collect(),
            description: description.to_owned(),
            value_name: value_name.to_owned(),
        }
    }
}

struct Positional {
    name: String,
    description: String,
}

/// What [`CommandLineParser::process`] decided.
#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    /// Go on with the options parsed.
    Run,
    /// Write `stdout` and `stderr`, then exit with `code`.
    Exit { code: i32, stdout: Vec<u8>, stderr: Vec<u8> },
}

#[derive(Default)]
pub struct CommandLineParser {
    description: String,
    program: Vec<u8>,
    options: Vec<CommandLineOption>,
    positional_help: Vec<Positional>,
    values: Vec<Vec<Vec<u8>>>,
    set: Vec<bool>,
    positional: Vec<Vec<u8>>,
    error: Vec<u8>,
    help_index: Option<usize>,
}

fn concat(parts: &[&[u8]]) -> Vec<u8> {
    parts.concat()
}

impl CommandLineParser {
    pub fn new() -> CommandLineParser {
        CommandLineParser::default()
    }

    pub fn set_application_description(&mut self, description: &str) {
        self.description = description.to_owned();
    }

    /// -h, --help.
    pub fn add_help_option(&mut self) {
        if self.add_option(CommandLineOption::with_names(&["h", "help"], "Displays help on command line options.", ""))
        {
            self.help_index = Some(self.options.len() - 1);
        }
    }

    /// False when one of its names is taken already.
    pub fn add_option(&mut self, option: CommandLineOption) -> bool {
        if option.names.is_empty() {
            return false;
        }
        for name in &option.names {
            if name.is_empty() || name[0] == b'-' || self.find(name).is_some() {
                return false;
            }
        }
        self.options.push(option);
        true
    }

    /// Only for the help text.
    pub fn add_positional_argument(&mut self, name: &str, description: &str) {
        self.positional_help.push(Positional { name: name.to_owned(), description: description.to_owned() });
    }

    fn find(&self, name: &[u8]) -> Option<usize> {
        self.options.iter().position(|option| option.names.iter().any(|candidate| candidate == name))
    }

    /// `arguments` start with the program. False on an unknown option or a
    /// missing value, with the error kept for process().
    pub fn parse(&mut self, arguments: &[Vec<u8>]) -> bool {
        self.values = vec![Vec::new(); self.options.len()];
        self.set = vec![false; self.options.len()];
        self.positional.clear();
        self.error.clear();
        // The file name: what follows the last slash.
        self.program = match arguments.first() {
            Some(program) => program.rsplit(|&c| c == b'/').next().unwrap_or_default().to_vec(),
            None => Vec::new(),
        };

        let mut options_ended = false;
        let mut i = 1;
        while i < arguments.len() {
            let argument = &arguments[i];
            i += 1;
            if options_ended || argument.len() < 2 || argument[0] != b'-' {
                self.positional.push(argument.clone());
                continue;
            }
            if argument == b"--" {
                options_ended = true;
                continue;
            }

            let long = argument.starts_with(b"--");
            let equals = argument.iter().position(|&c| c == b'=');
            let (name, attached): (&[u8], Option<&[u8]>) = if long {
                match equals {
                    Some(equals) => (&argument[2..equals], Some(&argument[equals + 1..])),
                    None => (&argument[2..], None),
                }
            } else {
                (&argument[1..2], if argument.len() > 2 { Some(&argument[2..]) } else { None })
            };

            let Some(index) = self.find(name) else {
                self.error = concat(&[b"Unknown option '", name, b"'."]);
                return false;
            };
            self.set[index] = true;
            if self.options[index].value_name.is_empty() {
                if let Some(attached) = attached {
                    if long {
                        let before = &argument[..equals.unwrap_or(argument.len())];
                        self.error = concat(&[b"Unexpected value after '", before, b"'."]);
                        return false;
                    }
                    // Compacted one-letter flags: -abc.
                    for flag in attached.chunks(1) {
                        match self.find(flag) {
                            Some(flag) if self.options[flag].value_name.is_empty() => self.set[flag] = true,
                            _ => {
                                self.error = concat(&[b"Unknown option '", flag, b"'."]);
                                return false;
                            }
                        }
                    }
                }
                continue;
            }
            if let Some(attached) = attached {
                self.values[index].push(attached.to_vec());
            } else if i < arguments.len() {
                self.values[index].push(arguments[i].clone());
                i += 1;
            } else {
                self.error = concat(&[b"Missing value after '", argument, b"'."]);
                return false;
            }
        }
        true
    }

    /// parse(), then the help when asked for it (exit 0), or the error and
    /// the hint (exit 1).
    pub fn process(&mut self, arguments: &[Vec<u8>]) -> Outcome {
        if !self.parse(arguments) {
            let mut stderr = concat(&[&self.error, b"\n"]);
            if self.help_index.is_some() {
                stderr.extend_from_slice(&concat(&[b"Try '", &self.program, b" --help' for more information.\n"]));
            }
            return Outcome::Exit { code: 1, stdout: Vec::new(), stderr };
        }
        if let Some(help) = self.help_index {
            if self.set[help] {
                return Outcome::Exit { code: 0, stdout: self.help_text(), stderr: Vec::new() };
            }
        }
        Outcome::Run
    }

    pub fn is_set(&self, name: &str) -> bool {
        self.find(name.as_bytes()).is_some_and(|index| self.set.get(index).copied().unwrap_or(false))
    }

    /// The last value given, or empty.
    pub fn value(&self, name: &str) -> Vec<u8> {
        self.find(name.as_bytes())
            .and_then(|index| self.values.get(index))
            .and_then(|values| values.last().cloned())
            .unwrap_or_default()
    }

    pub fn positional_arguments(&self) -> &[Vec<u8>] {
        &self.positional
    }

    pub fn help_text(&self) -> Vec<u8> {
        let mut text = concat(&[b"Usage: ", &self.program]);
        if !self.options.is_empty() {
            text.extend_from_slice(b" [options]");
        }
        for positional in &self.positional_help {
            text.push(b' ');
            text.extend_from_slice(positional.name.as_bytes());
        }
        text.push(b'\n');
        if !self.description.is_empty() {
            text.extend_from_slice(self.description.as_bytes());
            text.push(b'\n');
        }

        let rows: Vec<(String, &str)> = self
            .options
            .iter()
            .map(|option| {
                let mut names = option
                    .names
                    .iter()
                    .map(|name| {
                        let name = String::from_utf8_lossy(name);
                        format!("{}{name}", if name.len() == 1 { "-" } else { "--" })
                    })
                    .collect::<Vec<_>>()
                    .join(", ");
                if !option.value_name.is_empty() {
                    names += &format!(" <{}>", option.value_name);
                }
                (names, option.description.as_str())
            })
            .collect();
        let width = rows
            .iter()
            .map(|row| row.0.len())
            .chain(self.positional_help.iter().map(|positional| positional.name.len()))
            .max()
            .unwrap_or(0);
        let line = |left: &str, right: &str| format!("  {left}{}{right}\n", " ".repeat(width - left.len() + 2));
        if !rows.is_empty() {
            text.extend_from_slice(b"\nOptions:\n");
            for (left, right) in &rows {
                text.extend_from_slice(line(left, right).as_bytes());
            }
        }
        if !self.positional_help.is_empty() {
            text.extend_from_slice(b"\nArguments:\n");
            for positional in &self.positional_help {
                text.extend_from_slice(line(&positional.name, &positional.description).as_bytes());
            }
        }
        text
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn arguments(list: &[&str]) -> Vec<Vec<u8>> {
        list.iter().map(|argument| argument.as_bytes().to_vec()).collect()
    }

    fn parser() -> CommandLineParser {
        let mut parser = CommandLineParser::new();
        parser.add_help_option();
        parser.add_option(CommandLineOption::new("output", "Output to record.", "name"));
        parser.add_option(CommandLineOption::new("cursor", "Include the pointer.", ""));
        parser.add_option(CommandLineOption::new("q", "Quiet.", ""));
        parser.add_positional_argument("file", "The file.");
        parser
    }

    fn exit(code: i32, stdout: &str, stderr: &str) -> Outcome {
        Outcome::Exit { code, stdout: stdout.as_bytes().to_vec(), stderr: stderr.as_bytes().to_vec() }
    }

    #[test]
    fn values_come_separate_or_attached_and_the_last_wins() {
        let mut parser = parser();
        assert!(parser.parse(&arguments(&["/usr/bin/x", "--output", "a", "f", "--output=b", "--cursor"])));
        assert_eq!(parser.value("output"), b"b");
        assert!(parser.is_set("cursor"));
        assert!(!parser.is_set("q"));
        assert_eq!(parser.positional_arguments(), [b"f".to_vec()]);
        assert!(parser.parse(&arguments(&["x", "--output="])));
        assert!(parser.is_set("output"));
        assert_eq!(parser.value("output"), b"");
    }

    #[test]
    fn a_double_dash_ends_the_options_and_a_lone_dash_is_positional() {
        let mut parser = parser();
        assert!(parser.parse(&arguments(&["x", "-", "--", "--cursor"])));
        assert_eq!(parser.positional_arguments(), [b"-".to_vec(), b"--cursor".to_vec()]);
        assert!(!parser.is_set("cursor"));
    }

    #[test]
    fn errors_name_the_option() {
        let mut parser = parser();
        assert_eq!(
            parser.process(&arguments(&["/a/prog", "--nope"])),
            exit(1, "", "Unknown option 'nope'.\nTry 'prog --help' for more information.\n")
        );
        assert!(!parser.parse(&arguments(&["x", "--output"])));
        assert_eq!(parser.error, b"Missing value after '--output'.");
        assert!(!parser.parse(&arguments(&["x", "--cursor=yes"])));
        assert_eq!(parser.error, b"Unexpected value after '--cursor'.");
        assert!(!parser.parse(&arguments(&["x", "-qz"])));
        assert_eq!(parser.error, b"Unknown option 'z'.");
        assert!(parser.parse(&arguments(&["x", "-hq"])));
        assert!(parser.is_set("q") && parser.is_set("help"));
        // One byte after a single dash, whatever the encoding.
        assert!(!parser.parse(&[b"x".to_vec(), b"-\xc3\xa9".to_vec()]));
        assert_eq!(parser.error, b"Unknown option '\xc3'.");
    }

    #[test]
    fn help_lines_up_the_descriptions() {
        let mut parser = parser();
        parser.set_application_description("Does things.");
        // Errors come first, wherever the help option is.
        assert_eq!(
            parser.process(&arguments(&["/bin/prog", "--help", "--nothing"])),
            exit(1, "", "Unknown option 'nothing'.\nTry 'prog --help' for more information.\n")
        );
        assert_eq!(
            parser.process(&arguments(&["/bin/prog", "-h"])),
            exit(
                0,
                "Usage: prog [options] file\nDoes things.\n\nOptions:\n  -h, --help       Displays help on command line options.\n  --output <name>  Output to record.\n  --cursor         Include the pointer.\n  -q               Quiet.\n\nArguments:\n  file             The file.\n",
                ""
            )
        );
    }

    #[test]
    fn the_program_is_the_file_name() {
        let mut parser = parser();
        parser.parse(&arguments(&["/usr/libexec/danphe-screenrecorder"]));
        assert_eq!(parser.program, b"danphe-screenrecorder");
        parser.parse(&arguments(&["relative"]));
        assert_eq!(parser.program, b"relative");
    }
}
