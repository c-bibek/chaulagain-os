// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The person's folders (Desktop, Downloads, ...), made at the first login.

use std::path::Path;

use danphe_base::file::write_atomically;

use crate::warning;

const DIRECTORIES: [(&str, &str); 8] = [
    ("DESKTOP", "Desktop"),
    ("DOWNLOAD", "Downloads"),
    ("TEMPLATES", "Templates"),
    ("PUBLICSHARE", "Public"),
    ("DOCUMENTS", "Documents"),
    ("MUSIC", "Music"),
    ("PICTURES", "Pictures"),
    ("VIDEOS", "Videos"),
];

/// Makes the folders under their English names and writes user-dirs.dirs
/// when that file is missing; an existing one is left as the person has
/// it. Names on disk never follow the language: the file manager shows
/// them translated.
pub fn ensure(home: &str, config_home: &str) {
    let file = format!("{config_home}/user-dirs.dirs");
    if home.is_empty() || config_home.is_empty() || Path::new(&file).exists() {
        return;
    }

    let mut contents = String::new();
    for (key, name) in DIRECTORIES {
        let path = format!("{home}/{name}");
        // A folder that cannot be made stays unset, so lookups fall back to home.
        let _ = std::fs::create_dir_all(&path);
        if !Path::new(&path).is_dir() {
            warning!("Could not create", path);
            continue;
        }
        contents.push_str(&format!("XDG_{key}_DIR=\"$HOME/{name}\"\n"));
    }

    if write_atomically(&file, contents).is_err() {
        warning!("Could not write", file);
    }
}
