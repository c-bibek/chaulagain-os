// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The user's folders the base's paths do not give yet: ~/.cache, the
//! runtime folder and the XDG user folders, as the C++ base found them.

use danphe_base::paths::{config_home, home};

/// ~/.cache
pub fn cache_home() -> String {
    format!("{}/.cache", home())
}

/// /run/user/<uid>
pub fn runtime_directory() -> String {
    // SAFETY: a plain system call.
    format!("/run/user/{}", unsafe { libc::getuid() })
}

/// The XDG user folders.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UserDirectory {
    Desktop,
    Documents,
    Downloads,
    Music,
    Pictures,
    PublicShare,
    Templates,
    Videos,
}

/// The user's choice in ~/.config/user-dirs.dirs, with $HOME expanded,
/// else ~/Desktop, ~/Documents, ~/Downloads, ~/Music, ~/Pictures, ~/Public,
/// ~/Templates or ~/Videos. The folder may not exist.
pub fn user_directory(directory: UserDirectory) -> String {
    user_directory_in(directory, &format!("{}/user-dirs.dirs", config_home()))
}

pub fn user_directory_in(directory: UserDirectory, user_dirs_file: &str) -> String {
    let (key, fallback) = match directory {
        UserDirectory::Desktop => ("DESKTOP", "/Desktop"),
        UserDirectory::Documents => ("DOCUMENTS", "/Documents"),
        UserDirectory::Downloads => ("DOWNLOAD", "/Downloads"),
        UserDirectory::Music => ("MUSIC", "/Music"),
        UserDirectory::Pictures => ("PICTURES", "/Pictures"),
        UserDirectory::PublicShare => ("PUBLICSHARE", "/Public"),
        UserDirectory::Templates => ("TEMPLATES", "/Templates"),
        UserDirectory::Videos => ("VIDEOS", "/Videos"),
    };
    // The last line of the form XDG_<KEY>_DIR=<value> counts, its quotes and
    // one trailing slash go, and a leading $HOME is the home folder, whether
    // a slash follows or not.
    if let Ok(contents) = std::fs::read(user_dirs_file) {
        let contents = String::from_utf8_lossy(&contents);
        let mut result: Option<String> = None;
        for line in contents.split('\n') {
            let line = line.strip_suffix('\r').unwrap_or(line);
            if line.contains('\r') {
                continue;
            }
            let Some(rest) = line.strip_prefix("XDG_") else { continue };
            // The key runs to the last "_DIR=", as the pattern's greedy group.
            let Some(at) = rest.rfind("_DIR=") else { continue };
            if &rest[..at] != key {
                continue;
            }
            let mut value = rest[at + 5..].to_owned();
            if value.len() > 2 && value.starts_with('"') && value.ends_with('"') {
                value = value[1..value.len() - 1].to_owned();
            }
            if let Some(after) = value.strip_prefix("$HOME") {
                value = format!("{}{after}", home());
            }
            if value.len() > 1 && value.ends_with('/') {
                value.pop();
            }
            result = Some(value);
        }
        if let Some(result) = result {
            return result;
        }
    }
    format!("{}{fallback}", home())
}
