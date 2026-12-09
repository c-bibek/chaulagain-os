// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The sessions of wayland-sessions a user can log in to, and the
//! environment pam_systemd reads for a session and for the login screen.

use std::collections::{BTreeMap, HashSet};
use std::ffi::OsString;
use std::os::unix::ffi::{OsStrExt, OsStringExt};

use danphe_base::paths;

use crate::config::split_command;

/// One entry of wayland-sessions.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SessionEntry {
    /// The file name without ".desktop", e.g. "danphe-wayland".
    pub id: String,
    pub name: String,
    pub exec: Vec<String>,
    pub desktop_names: Vec<String>,
}

fn is_ascii_space(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\x0B' | '\x0C' | '\r')
}

fn trimmed(text: &str) -> &str {
    text.trim_matches(is_ascii_space)
}

// The escapes the Desktop Entry specification defines for string values.
fn unescape(value: &str) -> String {
    let mut result = String::with_capacity(value.len());
    let mut characters = value.chars();
    while let Some(c) = characters.next() {
        if c != '\\' {
            result.push(c);
            continue;
        }
        match characters.next() {
            None => result.push(c),
            Some('s') => result.push(' '),
            Some('n') => result.push('\n'),
            Some('t') => result.push('\t'),
            Some('r') => result.push('\r'),
            Some(next) => result.push(next),
        }
    }
    result
}

fn is_true(value: &str) -> bool {
    trimmed(value) == "true"
}

fn executable_exists(program: &str) -> bool {
    if program.starts_with('/') {
        return std::ffi::CString::new(program).is_ok_and(|path| {
            // SAFETY: a NUL-terminated path.
            unsafe { libc::access(path.as_ptr(), libc::X_OK) == 0 }
        });
    }
    !paths::find_executable(program).is_empty()
}

/// The session a file describes; none for Hidden, NoDisplay, a missing
/// TryExec or no Exec.
pub fn read_session_file(path: &[u8]) -> Option<SessionEntry> {
    let contents = std::fs::read(std::ffi::OsStr::from_bytes(path)).ok()?;
    let text = String::from_utf8_lossy(&contents);
    // The first of a key wins.
    let mut keys: BTreeMap<String, String> = BTreeMap::new();
    let mut in_entry = false;
    for raw in text.split('\n') {
        let line = trimmed(raw);
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') {
            in_entry = line == "[Desktop Entry]";
            continue;
        }
        let Some(equals) = line.find('=') else { continue };
        if !in_entry || equals == 0 {
            continue;
        }
        let key = trimmed(&line[..equals]).to_owned();
        keys.entry(key).or_insert_with(|| trimmed(&line[equals + 1..]).to_owned());
    }
    let value = |key: &str| keys.get(key).map_or("", String::as_str);

    if is_true(value("Hidden")) || is_true(value("NoDisplay")) {
        return None;
    }
    let try_exec = unescape(value("TryExec"));
    if !try_exec.is_empty() && !executable_exists(&try_exec) {
        return None;
    }

    let file_name = &path[path.iter().rposition(|&c| c == b'/').map_or(0, |slash| slash + 1)..];
    let stem = &file_name[..file_name.iter().rposition(|&c| c == b'.').unwrap_or(file_name.len())];
    let id = String::from_utf8_lossy(stem).into_owned();
    let name = unescape(keys.get("Name").map_or(id.as_str(), String::as_str));

    // Field codes have no meaning for a session and are dropped.
    let exec: Vec<String> = split_command(&unescape(value("Exec")))
        .into_iter()
        .filter(|argument| !(argument.len() == 2 && argument.starts_with('%')))
        .collect();
    let desktop_names = value("DesktopNames")
        .split(';')
        .map(trimmed)
        .filter(|name| !name.is_empty())
        .map(unescape)
        .collect();
    if exec.is_empty() {
        return None;
    }
    Some(SessionEntry { id, name, exec, desktop_names })
}

// The visible regular *.desktop files of a folder, by name.
fn desktop_files(directory: &str) -> Vec<Vec<u8>> {
    let Ok(entries) = std::fs::read_dir(directory) else { return Vec::new() };
    let mut names: Vec<Vec<u8>> = entries
        .flatten()
        .map(|entry| entry.file_name().into_vec())
        .filter(|name| !name.starts_with(b".") && name.ends_with(b".desktop"))
        .filter(|name| {
            let mut path = directory.as_bytes().to_vec();
            path.push(b'/');
            path.extend_from_slice(name);
            std::fs::metadata(OsString::from_vec(path)).is_ok_and(|metadata| metadata.is_file())
        })
        .collect();
    names.sort();
    names
}

/// Every session of the folders; an id in an earlier folder hides the
/// same id in later ones, hidden or not.
pub fn find_sessions(directories: &[String]) -> Vec<SessionEntry> {
    let mut sessions = Vec::new();
    let mut seen: HashSet<Vec<u8>> = HashSet::new();
    for directory in directories {
        for name in desktop_files(directory) {
            let id = name[..name.len() - b".desktop".len()].to_vec();
            if !seen.insert(id) {
                continue;
            }
            let mut path = directory.as_bytes().to_vec();
            path.push(b'/');
            path.extend_from_slice(&name);
            if let Some(entry) = read_session_file(&path) {
                sessions.push(entry);
            }
        }
    }
    sessions
}

/// The session `id` names; an id comes from the login screen and must name
/// a file, not a path.
pub fn find_session(directories: &[String], id: &str) -> Option<SessionEntry> {
    if id.is_empty() || id.contains('/') || id.starts_with('.') {
        return None;
    }
    find_sessions(directories).into_iter().find(|session| session.id == id)
}

/// For pam_systemd, set before pam_open_session.
pub fn session_environment(session: &SessionEntry, vt: i32) -> Vec<String> {
    let mut environment = vec![
        "XDG_SESSION_TYPE=wayland".to_owned(),
        "XDG_SESSION_CLASS=user".to_owned(),
        "XDG_SEAT=seat0".to_owned(),
        format!("XDG_VTNR={vt}"),
    ];
    // A bare command, as other login screens send, names no session.
    if !session.id.is_empty() {
        environment.push(format!("DESKTOP_SESSION={}", session.id));
        let desktop = session.desktop_names.first().unwrap_or(&session.id);
        environment.push(format!("XDG_SESSION_DESKTOP={desktop}"));
    }
    if !session.desktop_names.is_empty() {
        environment.push(format!("XDG_CURRENT_DESKTOP={}", session.desktop_names.join(":")));
    }
    environment
}

pub fn greeter_environment(vt: i32, socket: &str) -> Vec<String> {
    vec![
        "XDG_SESSION_TYPE=wayland".to_owned(),
        "XDG_SESSION_CLASS=greeter".to_owned(),
        "XDG_SEAT=seat0".to_owned(),
        format!("XDG_VTNR={vt}"),
        format!("GREETD_SOCK={socket}"),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use danphe_base::file::{TemporaryDirectory, write_atomically};

    fn folder() -> (TemporaryDirectory, String) {
        let directory = TemporaryDirectory::new("/tmp", "dm-test").unwrap();
        let path = directory.path().to_str().unwrap().to_owned();
        (directory, path)
    }

    #[test]
    fn session_files_parse() {
        let (_directory, path) = folder();
        write_atomically(
            format!("{path}/other-desktop.desktop"),
            "[Desktop Entry]\n# a comment\nName=Other Desktop (Wayland)\nName=Second\nComment=Another desktop\n\
             Exec=/usr/bin/start-other-desktop --arg \"two words\" %f\nDesktopNames=Other;Desktop;\n\
             [Other Group]\nExec=ignored\n",
        )
        .unwrap();
        let entry = read_session_file(format!("{path}/other-desktop.desktop").as_bytes()).unwrap();
        assert_eq!(entry.id, "other-desktop");
        assert_eq!(entry.name, "Other Desktop (Wayland)");
        assert_eq!(entry.exec, ["/usr/bin/start-other-desktop", "--arg", "two words"]);
        assert_eq!(entry.desktop_names, ["Other", "Desktop"]);
    }

    #[test]
    fn escapes_and_names_without_an_extension() {
        let (_directory, path) = folder();
        write_atomically(format!("{path}/bare"), "[Desktop Entry]\nExec=/bin/a\\sb c\\\\d\nDesktopNames= X\\sY ;\n")
            .unwrap();
        let entry = read_session_file(format!("{path}/bare").as_bytes()).unwrap();
        assert_eq!(entry.id, "bare");
        assert_eq!(entry.name, "bare");
        assert_eq!(entry.exec, ["/bin/a", "b", "c\\d"]);
        assert_eq!(entry.desktop_names, ["X Y"]);
    }

    #[test]
    fn hidden_missing_or_commandless_sessions_are_not_offered() {
        let (_directory, path) = folder();
        let write = |name: &str, contents: &str| write_atomically(format!("{path}/{name}"), contents).unwrap();
        write("hidden.desktop", "[Desktop Entry]\nName=Hidden\nExec=/bin/true\nHidden=true\n");
        write("nodisplay.desktop", "[Desktop Entry]\nName=NoDisplay\nExec=/bin/true\nNoDisplay=true\n");
        write("missing.desktop", "[Desktop Entry]\nName=Missing\nExec=/bin/true\nTryExec=/nonexistent/program\n");
        write("noexec.desktop", "[Desktop Entry]\nName=NoExec\n");
        write("good.desktop", "[Desktop Entry]\nName=Good\nExec=/bin/true\nTryExec=true\n");
        write(".dot.desktop", "[Desktop Entry]\nName=Dot\nExec=/bin/true\n");
        std::fs::create_dir(format!("{path}/folder.desktop")).unwrap();
        let sessions = find_sessions(&[path.clone()]);
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].id, "good");
    }

    #[test]
    fn earlier_directories_win_and_ids_name_files_only() {
        let (_local, local) = folder();
        let (_system, system) = folder();
        write_atomically(format!("{local}/danphe.desktop"), "[Desktop Entry]\nName=Local\nExec=/bin/true\n").unwrap();
        write_atomically(format!("{system}/danphe.desktop"), "[Desktop Entry]\nName=System\nExec=/bin/false\n").unwrap();
        write_atomically(format!("{local}/other.desktop"), "[Desktop Entry]\nName=Other\nExec=/bin/true\nHidden=true\n")
            .unwrap();
        write_atomically(format!("{system}/other.desktop"), "[Desktop Entry]\nName=Other\nExec=/bin/true\n").unwrap();
        let directories = [local, system];
        assert_eq!(find_session(&directories, "danphe").unwrap().name, "Local");
        // A hidden local entry masks the system one.
        assert!(find_session(&directories, "other").is_none());
        assert!(find_session(&directories, "../danphe").is_none());
        assert!(find_session(&directories, ".hidden").is_none());
        assert!(find_session(&directories, "").is_none());
    }

    #[test]
    fn environments_carry_what_pam_systemd_reads() {
        let other = SessionEntry { id: "other".into(), desktop_names: vec!["OTHER".into()], ..Default::default() };
        assert_eq!(
            session_environment(&other, 2),
            [
                "XDG_SESSION_TYPE=wayland",
                "XDG_SESSION_CLASS=user",
                "XDG_SEAT=seat0",
                "XDG_VTNR=2",
                "DESKTOP_SESSION=other",
                "XDG_SESSION_DESKTOP=OTHER",
                "XDG_CURRENT_DESKTOP=OTHER"
            ]
        );
        let two = SessionEntry { id: "x".into(), desktop_names: vec!["A".into(), "B".into()], ..Default::default() };
        assert_eq!(session_environment(&two, 7)[4..], ["DESKTOP_SESSION=x", "XDG_SESSION_DESKTOP=A", "XDG_CURRENT_DESKTOP=A:B"]);
        let plain = SessionEntry { id: "plain".into(), ..Default::default() };
        assert_eq!(session_environment(&plain, 2)[4..], ["DESKTOP_SESSION=plain", "XDG_SESSION_DESKTOP=plain"]);
        let bare = session_environment(&SessionEntry::default(), 2);
        assert_eq!(bare, ["XDG_SESSION_TYPE=wayland", "XDG_SESSION_CLASS=user", "XDG_SEAT=seat0", "XDG_VTNR=2"]);
        assert_eq!(
            greeter_environment(1, "/run/x.sock"),
            [
                "XDG_SESSION_TYPE=wayland",
                "XDG_SESSION_CLASS=greeter",
                "XDG_SEAT=seat0",
                "XDG_VTNR=1",
                "GREETD_SOCK=/run/x.sock"
            ]
        );
    }
}
