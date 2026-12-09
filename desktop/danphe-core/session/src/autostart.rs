// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The autostart entries of the user's and the system's autostart folders.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::CString;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

use danphe_base::paths;

/// What the session starts and restarts itself, so no autostart entry may
/// start it again.
pub fn is_started_by_session(executable: &str) -> bool {
    const PROGRAMS: [&str; 6] = [
        "danphe-services",
        "danphe-appruntime",
        "danphe-filemanager",
        "danphe-compositor",
        "danphe-polkit-agent",
        "xdg-user-dirs-update",
    ];
    PROGRAMS.contains(&executable)
}

fn is_space(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\x0b' | '\x0c' | '\r')
}

fn trimmed(text: &str) -> &str {
    text.trim_matches(is_space)
}

// The .desktop files of a folder, in the order of their names' bytes.
fn desktop_files(directory: &str) -> Vec<Vec<u8>> {
    let Ok(entries) = std::fs::read_dir(directory) else { return Vec::new() };
    let mut names: Vec<Vec<u8>> = entries
        .flatten()
        .filter(|entry| entry.file_name().as_bytes().ends_with(b".desktop") && entry.path().is_file())
        .map(|entry| entry.file_name().as_bytes().to_vec())
        .collect();
    names.sort();
    names
}

fn is_executable_file(path: &str) -> bool {
    Path::new(path).is_file()
        // SAFETY: a NUL-terminated path.
        && CString::new(path).is_ok_and(|path| unsafe { libc::access(path.as_ptr(), libc::X_OK) } == 0)
}

/// The Exec lines of the entries that start in one of `desktops`. The
/// folders come from the highest precedence to the lowest: an entry of a
/// name masks the same name below it, even one that is switched off.
pub fn autostart_entries(directories: &[String], desktops: &[String]) -> Vec<String> {
    let mut result = Vec::new();
    let mut seen: BTreeSet<Vec<u8>> = BTreeSet::new();
    for directory in directories {
        for name in desktop_files(directory) {
            if !seen.insert(name.clone()) {
                continue;
            }
            let mut path = directory.as_bytes().to_vec();
            path.push(b'/');
            path.extend_from_slice(&name);
            let Ok(contents) = std::fs::read(std::ffi::OsStr::from_bytes(&path)) else { continue };
            let contents = String::from_utf8_lossy(&contents);
            let mut entry: BTreeMap<&str, &str> = BTreeMap::new();
            let mut desktop_group = false;
            for raw_line in contents.split('\n') {
                let line = trimmed(raw_line);
                if line.starts_with('[') {
                    desktop_group = line == "[Desktop Entry]";
                    continue;
                }
                if !desktop_group || line.starts_with('#') {
                    continue;
                }
                if let Some(equals) = line.find('=').filter(|&at| at > 0) {
                    entry.insert(trimmed(&line[..equals]), trimmed(&line[equals + 1..]));
                }
            }
            let value = |key: &str| entry.get(key).copied().unwrap_or("");
            // The second key is how settings tools of other desktops switch
            // an entry off.
            if value("Hidden") == "true" || value("X-GNOME-Autostart-enabled") == "false" || value("Type") != "Application" {
                continue;
            }
            let matches = |key: &str| {
                let names: Vec<&str> = value(key).split(';').filter(|name| !name.is_empty()).collect();
                desktops.iter().any(|desktop| names.contains(&desktop.as_str()))
            };
            if (entry.contains_key("OnlyShowIn") && !matches("OnlyShowIn")) || matches("NotShowIn") {
                continue;
            }
            let executable = value("TryExec");
            if !executable.is_empty() {
                if executable.starts_with('/') {
                    if !is_executable_file(executable) {
                        continue;
                    }
                } else if executable.contains('/') || paths::find_executable(executable).is_empty() {
                    continue;
                }
            }
            let command = value("Exec");
            if !trimmed(command).is_empty() {
                result.push(command.to_owned());
            }
        }
    }
    result
}

/// A command line split at white space, double quotes grouping, as the
/// Exec lines of autostart entries are written; three quotes stand for one.
pub fn split_command(command: &str) -> Vec<String> {
    let mut arguments = Vec::new();
    let mut current: Vec<u8> = Vec::new();
    let mut quote_count = 0;
    let mut in_quote = false;
    for &c in command.as_bytes() {
        if c == b'"' {
            quote_count += 1;
            if quote_count == 3 {
                quote_count = 0;
                current.push(c);
            }
            continue;
        }
        if quote_count != 0 {
            if quote_count == 1 {
                in_quote = !in_quote;
            }
            quote_count = 0;
        }
        if !in_quote && matches!(c, b' ' | b'\t' | b'\n' | b'\x0b' | b'\x0c' | b'\r') {
            if !current.is_empty() {
                arguments.push(String::from_utf8_lossy(&current).into_owned());
                current.clear();
            }
        } else {
            current.push(c);
        }
    }
    if !current.is_empty() {
        arguments.push(String::from_utf8_lossy(&current).into_owned());
    }
    arguments
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands_split_as_exec_lines_are_written() {
        assert_eq!(split_command("a  \"b c\"\td"), ["a", "b c", "d"]);
        assert_eq!(split_command("say \"\"\"quoted\"\"\""), ["say", "\"quoted\""]);
        assert_eq!(split_command("x \"\" y"), ["x", "y"]);
        assert_eq!(split_command("  "), Vec::<String>::new());
        assert_eq!(split_command("app %U --flag"), ["app", "%U", "--flag"]);
    }
}
