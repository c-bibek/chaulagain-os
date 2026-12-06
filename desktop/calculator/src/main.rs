// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Danphe Calculator.

mod colors;
mod expression;
mod history;
mod keypad;
mod window;

use danphe_base::i18n;
use danphe_ui::Application;

const VERSION: &str = env!("CARGO_PKG_VERSION");

/// The glyphs of the keys, built in.
const GLYPHS: [(&str, &str); 6] = [
    ("backspace", include_str!("../icons/backspace.svg")),
    ("divide", include_str!("../icons/divide.svg")),
    ("equals", include_str!("../icons/equals.svg")),
    ("minus", include_str!("../icons/minus.svg")),
    ("multiply", include_str!("../icons/multiply.svg")),
    ("plus", include_str!("../icons/plus.svg")),
];

/// What the command line asks for: `Some(code)` to exit at once.
fn parse_arguments(program: &str, arguments: &[String]) -> Option<i32> {
    let argument = arguments.first()?;
    match argument.as_str() {
        "-h" | "--help" | "-?" => {
            print!(
                "Usage: {program} [options]\nDanphe Calculator\n\nOptions:\n  -h, --help     Displays help on commandline options.\n  -v, --version  Displays version information.\n"
            );
            Some(0)
        }
        "-v" | "--version" => {
            println!("danphe-calculator {VERSION}");
            Some(0)
        }
        other => {
            eprintln!("Unknown option '{}'.", other.trim_start_matches('-'));
            Some(1)
        }
    }
}

fn main() {
    let arguments: Vec<String> = std::env::args().collect();
    let program = arguments.first().cloned().unwrap_or_else(|| "danphe-calculator".into());
    if let Some(code) = parse_arguments(&program, &arguments[1.min(arguments.len())..]) {
        std::process::exit(code);
    }

    let app = match Application::new() {
        Ok(app) => app,
        Err(error) => {
            eprintln!("danphe-calculator: {error}");
            std::process::exit(1);
        }
    };
    app.set_application_id("danphe-calculator");
    i18n::set_domain("danphe-calculator");
    colors::register();
    for (name, svg) in GLYPHS {
        danphe_ui::icon::Icon::register_glyph(name, svg);
    }

    let window = window::CalculatorWindow::new();
    window.window().show();
    std::process::exit(app.run());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn options_are_answered_or_refused() {
        assert_eq!(parse_arguments("calc", &[]), None);
        assert_eq!(parse_arguments("calc", &["--help".into()]), Some(0));
        assert_eq!(parse_arguments("calc", &["-v".into()]), Some(0));
        assert_eq!(parse_arguments("calc", &["--bogus".into()]), Some(1));
    }
}
