// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The command line: what to record, and where to.

use std::ffi::OsString;
use std::os::unix::ffi::OsStringExt;

use crate::cli::{CommandLineOption, CommandLineParser, Outcome};
use crate::geometry::Rect;
use crate::recorder::Options;

fn is_blank(c: u8) -> bool {
    matches!(c, b' ' | b'\t' | b'\n' | b'\x0b' | b'\x0c' | b'\r')
}

fn trimmed(text: &[u8]) -> &[u8] {
    let start = text.iter().position(|&c| !is_blank(c)).unwrap_or(text.len());
    let end = text.iter().rposition(|&c| !is_blank(c)).map_or(start, |last| last + 1);
    &text[start..end.max(start)]
}

/// The whole text as a decimal i32 after trimming blanks, with a sign or
/// not; nothing on any other character or out of range.
fn to_int(text: &[u8]) -> Option<i32> {
    let text = trimmed(text);
    let (negative, digits) = match text.first() {
        Some(b'+') => (false, &text[1..]),
        Some(b'-') => (true, &text[1..]),
        _ => (false, text),
    };
    if digits.is_empty() || !digits.iter().all(u8::is_ascii_digit) {
        return None;
    }
    let mut magnitude: u64 = 0;
    for &digit in digits {
        magnitude = magnitude.checked_mul(10)?.checked_add((digit - b'0') as u64)?;
    }
    let limit = if negative { 1u64 << 31 } else { i32::MAX as u64 };
    if magnitude > limit {
        return None;
    }
    Some(if negative { (-(magnitude as i64)) as i32 } else { magnitude as i32 })
}

/// "x,y,width,height"; anything else is no region, and a part that is no
/// number is 0.
fn region(text: &[u8]) -> Option<Rect> {
    let parts: Vec<&[u8]> = text.split(|&c| c == b',').collect();
    if parts.len() != 4 {
        return None;
    }
    let number = |part: &[u8]| to_int(trimmed(part)).unwrap_or(0);
    Some(Rect::new(number(parts[0]), number(parts[1]), number(parts[2]), number(parts[3])))
}

/// The options `arguments` (the program first) ask for, or what to write
/// and the exit status when they ask for no recording.
pub fn parse(arguments: &[Vec<u8>]) -> Result<Options, Outcome> {
    let mut parser = CommandLineParser::new();
    parser.set_application_description("Records the screen to an MP4 file.");
    parser.add_help_option();
    parser.add_option(CommandLineOption::new("output", "Output to record.", "name"));
    parser.add_option(CommandLineOption::new(
        "region",
        "Part of the output, in global logical coordinates.",
        "x,y,width,height",
    ));
    parser.add_option(CommandLineOption::new("window", "Window to record.", "identifier"));
    parser.add_option(CommandLineOption::new("cursor", "Include the pointer.", ""));
    parser.add_option(CommandLineOption::new("microphone", "Record this input, or \"default\".", "node"));
    parser.add_positional_argument("file", "The MP4 file to write.");
    let outcome = parser.process(arguments);
    if outcome != Outcome::Run {
        return Err(outcome);
    }

    let mut options = Options {
        output: parser.value("output"),
        window: parser.value("window"),
        cursor: parser.is_set("cursor"),
        ..Options::default()
    };
    if parser.is_set("microphone") {
        options.microphone = true;
        let target = parser.value("microphone");
        if target != b"default" {
            options.microphone_target = target;
        }
    }
    if parser.is_set("region") {
        if let Some(region) = region(&parser.value("region")) {
            options.region = region;
        }
    }
    if parser.positional_arguments().len() != 1 || options.output.is_empty() == options.window.is_empty() {
        return Err(Outcome::Exit {
            code: 2,
            stdout: Vec::new(),
            stderr: b"Give one file and either --output or --window.\n".to_vec(),
        });
    }
    options.path = OsString::from_vec(parser.positional_arguments()[0].clone());
    Ok(options)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parsed(list: &[&str]) -> Result<Options, Outcome> {
        let mut arguments = vec![b"/usr/libexec/danphe-screenrecorder".to_vec()];
        arguments.extend(list.iter().map(|argument| argument.as_bytes().to_vec()));
        parse(&arguments)
    }

    fn give_one_file() -> Outcome {
        Outcome::Exit {
            code: 2,
            stdout: Vec::new(),
            stderr: b"Give one file and either --output or --window.\n".to_vec(),
        }
    }

    #[test]
    fn what_the_shell_passes() {
        // As the compositor's ScreenRecording::arguments() builds them.
        let options = parsed(&[
            "--output",
            "eDP-1",
            "--region",
            "10,20,300,200",
            "--cursor",
            "--microphone",
            "alsa_input.x",
            "/v/a.mp4",
        ])
        .unwrap();
        assert_eq!(options.output, b"eDP-1");
        assert_eq!(options.region, Rect::new(10, 20, 300, 200));
        assert!(options.cursor);
        assert!(options.microphone);
        assert_eq!(options.microphone_target, b"alsa_input.x");
        assert_eq!(options.path, "/v/a.mp4");

        let options = parsed(&["--window", "danphe-42", "/v/b.mp4"]).unwrap();
        assert_eq!(options.window, b"danphe-42");
        assert!(options.output.is_empty() && !options.cursor && !options.microphone);
        assert!(options.region.is_empty());
    }

    #[test]
    fn the_default_microphone_has_no_target() {
        let options = parsed(&["--output", "x", "--microphone", "default", "f"]).unwrap();
        assert!(options.microphone);
        assert!(options.microphone_target.is_empty());
    }

    #[test]
    fn one_file_and_one_source() {
        assert_eq!(parsed(&["f"]).unwrap_err(), give_one_file());
        assert_eq!(parsed(&["--output", "a", "--window", "b", "f"]).unwrap_err(), give_one_file());
        assert_eq!(parsed(&["--output", "a"]).unwrap_err(), give_one_file());
        assert_eq!(parsed(&["--output", "a", "f", "g"]).unwrap_err(), give_one_file());
        assert_eq!(parsed(&["--output", "", "f"]).unwrap_err(), give_one_file());
    }

    #[test]
    fn regions_read_as_the_base_library_reads_numbers() {
        let region = |text: &str| parsed(&["--output", "o", "--region", text, "f"]).unwrap().region;
        assert_eq!(region(" 1 , +2,\t3 ,4\n"), Rect::new(1, 2, 3, 4));
        assert_eq!(region("-5,x,7,8"), Rect::new(-5, 0, 7, 8));
        assert_eq!(region("1,2,3"), Rect::default());
        assert_eq!(region("1,2,3,4,5"), Rect::default());
        assert_eq!(region("1,2,99999999999,4"), Rect::new(1, 2, 0, 4));
        assert_eq!(region("1,2,-3,4"), Rect::new(1, 2, 0, 4));
        assert_eq!(region("--1,2,3,4"), Rect::new(0, 2, 3, 4));
        assert_eq!(to_int(b"-2147483648"), Some(i32::MIN));
        assert_eq!(to_int(b"2147483648"), None);
        assert_eq!(to_int(b"\x0b7"), Some(7));
    }

    #[test]
    fn help_and_errors() {
        let Err(Outcome::Exit { code: 0, stdout, .. }) = parsed(&["--help"]) else { panic!("help") };
        assert_eq!(
            String::from_utf8(stdout).unwrap(),
            "Usage: danphe-screenrecorder [options] file\n\
             Records the screen to an MP4 file.\n\
             \n\
             Options:\n\
             \x20 -h, --help                   Displays help on command line options.\n\
             \x20 --output <name>              Output to record.\n\
             \x20 --region <x,y,width,height>  Part of the output, in global logical coordinates.\n\
             \x20 --window <identifier>        Window to record.\n\
             \x20 --cursor                     Include the pointer.\n\
             \x20 --microphone <node>          Record this input, or \"default\".\n\
             \n\
             Arguments:\n\
             \x20 file                         The MP4 file to write.\n"
        );
        assert_eq!(
            parsed(&["--frames", "f"]).unwrap_err(),
            Outcome::Exit {
                code: 1,
                stdout: Vec::new(),
                stderr: b"Unknown option 'frames'.\nTry 'danphe-screenrecorder --help' for more information.\n"
                    .to_vec()
            }
        );
    }
}
