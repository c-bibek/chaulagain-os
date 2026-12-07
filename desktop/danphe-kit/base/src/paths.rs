// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Where things live: the user's folders, the data folders applications
//! are found in, and programs on the standard program folders. The user's
//! folders come from the account database, never from the environment, so
//! every program of the session agrees on them.

use std::ffi::CString;
use std::sync::OnceLock;

use crate::users;

/// The user's home folder, or "/" when the account has none.
pub fn home() -> &'static str {
    static HOME: OnceLock<String> = OnceLock::new();
    HOME.get_or_init(|| {
        users::user_by_id(users::current_uid())
            .map(|user| user.home.to_string_lossy().into_owned())
            .unwrap_or_else(|| "/".to_owned())
    })
}

/// ~/.config
pub fn config_home() -> String {
    format!("{}/.config", home())
}

/// ~/.local/share
pub fn data_home() -> String {
    format!("{}/.local/share", home())
}

/// The system's data folders, after the user's own: where Flatpak exports
/// its applications' entries and icons, ahead of the system's as Flatpak
/// orders them, and Snap's after the system's.
pub fn data_directories() -> Vec<String> {
    vec![
        format!("{}/flatpak/exports/share", data_home()),
        "/var/lib/flatpak/exports/share".to_owned(),
        "/usr/local/share".to_owned(),
        "/usr/share".to_owned(),
        "/var/lib/snapd/desktop".to_owned(),
    ]
}

/// A Danphe program's settings file, such as ~/.config/danphe/services.conf.
pub fn danphe_config(name: &str) -> String {
    format!("{}/danphe/{name}.conf", config_home())
}

/// Where a program runs from: the path given when it holds a slash and may
/// be run, or else the first of the standard program folders that holds
/// it; empty when none does.
pub fn find_executable(program: &str) -> String {
    if program.is_empty() {
        return String::new();
    }
    if program.contains('/') {
        return if executable(program) { program.to_owned() } else { String::new() };
    }
    let folders = [
        &format!("{}/.local/bin", home()),
        "/usr/local/sbin",
        "/usr/local/bin",
        "/usr/sbin",
        "/usr/bin",
        "/sbin",
        "/bin",
        "/snap/bin",
    ];
    folders.iter().map(|folder| format!("{folder}/{program}")).find(|path| executable(path)).unwrap_or_default()
}

fn executable(path: &str) -> bool {
    let Ok(path) = CString::new(path) else { return false };
    // SAFETY: `path` is NUL-terminated and outlives the call.
    unsafe { libc::access(path.as_ptr(), libc::X_OK) == 0 }
}

/// The part after the last slash: empty for a path that ends in one.
pub fn file_name(path: &str) -> &str {
    path.rfind('/').map_or(path, |slash| &path[slash + 1..])
}

/// Everything before the last slash, the slash itself kept only when it
/// is the root: "/a/b" has "/a", "/a" and "/" have "/", "a" has "".
pub fn parent_path(path: &str) -> &str {
    let Some(slash) = path.rfind('/') else { return "" };
    let parent = path[..slash].trim_end_matches('/');
    if parent.is_empty() && path.starts_with('/') { "/" } else { parent }
}

/// The path from the current folder when it is relative, in its lexically
/// normal form; empty when the current folder cannot be read.
pub fn absolute_normal(path: &str) -> String {
    if path.is_empty() || path.starts_with('/') {
        return lexically_normal(path);
    }
    match std::env::current_dir() {
        Ok(current) => {
            let current = current.to_string_lossy();
            let separator = if current.ends_with('/') { "" } else { "/" };
            lexically_normal(&format!("{current}{separator}{path}"))
        }
        Err(_) => String::new(),
    }
}

/// The path with repeated slashes as one, without "." and with each
/// "name/.." taken out, and no ".." right under the root; a path that ends
/// in a folder keeps its trailing slash. Nothing is read from the disk.
pub fn lexically_normal(path: &str) -> String {
    if path.is_empty() {
        return String::new();
    }
    let rooted = path.starts_with('/');
    let mut names: Vec<&str> = Vec::new();
    // Whether the result ends in a slash after its last name.
    let mut trailing = false;
    for name in path.split('/').filter(|name| !name.is_empty()) {
        match name {
            "." => trailing = true,
            ".." if names.last().is_some_and(|last| *last != "..") => {
                names.pop();
                trailing = true;
            }
            ".." if rooted => trailing = true,
            _ => {
                names.push(name);
                trailing = false;
            }
        }
    }
    if path.ends_with('/') {
        trailing = true;
    }
    // A last ".." keeps no slash after it.
    if names.last() == Some(&"..") {
        trailing = false;
    }
    let mut result = String::with_capacity(path.len());
    if rooted {
        result.push('/');
    }
    result.push_str(&names.join("/"));
    if trailing && !names.is_empty() {
        result.push('/');
    }
    if result.is_empty() {
        result.push('.');
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_as_the_filesystem_library_does() {
        for (path, normal) in [
            ("/a/b/../Editor.app", "/a/Editor.app"),
            ("/a//b/./c/", "/a/b/c/"),
            ("/a/b/.", "/a/b/"),
            ("/a/b/..", "/a/"),
            ("/../a", "/a"),
            ("/..", "/"),
            ("/", "/"),
            ("//a", "/a"),
            ("a/..", "."),
            ("./", "."),
            ("a/../../b", "../b"),
            ("../..", "../.."),
            ("a/b/../../..", ".."),
            ("a/../b/", "b/"),
            ("", ""),
        ] {
            assert_eq!(lexically_normal(path), normal, "{path}");
        }
    }

    #[test]
    fn names_and_parents() {
        assert_eq!(file_name("/a/b"), "b");
        assert_eq!(file_name("/a/b/"), "");
        assert_eq!(file_name("b"), "b");
        assert_eq!(parent_path("/a/b"), "/a");
        assert_eq!(parent_path("/a"), "/");
        assert_eq!(parent_path("a"), "");
        assert_eq!(parent_path("/a//b"), "/a");
        assert_eq!(parent_path("/"), "/");
        assert_eq!(parent_path("-x/y"), "-x");
    }

    #[test]
    fn finds_programs() {
        assert_eq!(find_executable("/bin/sh"), "/bin/sh");
        assert!(find_executable("sh").ends_with("/sh"));
        assert_eq!(find_executable("danphe-no-such-program"), "");
        assert_eq!(find_executable(""), "");
        assert_eq!(find_executable("/nonexistent/sh"), "");
    }

    #[test]
    fn absolute_paths_start_from_the_current_folder() {
        let current = std::env::current_dir().unwrap().to_string_lossy().into_owned();
        assert_eq!(absolute_normal("x/../y"), lexically_normal(&format!("{current}/y")));
        assert_eq!(absolute_normal("/x/./y"), "/x/y");
    }
}
