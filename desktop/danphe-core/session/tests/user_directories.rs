// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The person's folders at the first login.

mod support;

use danphe_session::user_directories::ensure;

fn folder_names(path: &str) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(path)
        .unwrap()
        .flatten()
        .filter(|entry| entry.path().is_dir())
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

#[test]
fn first_login() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path().to_str().unwrap().to_owned();
    let config = format!("{home}/.config");
    ensure(&home, &config);

    assert_eq!(
        folder_names(&home),
        [".config", "Desktop", "Documents", "Downloads", "Music", "Pictures", "Public", "Templates", "Videos"]
    );
    assert_eq!(
        support::read_file(format!("{config}/user-dirs.dirs")),
        "XDG_DESKTOP_DIR=\"$HOME/Desktop\"\n\
         XDG_DOWNLOAD_DIR=\"$HOME/Downloads\"\n\
         XDG_TEMPLATES_DIR=\"$HOME/Templates\"\n\
         XDG_PUBLICSHARE_DIR=\"$HOME/Public\"\n\
         XDG_DOCUMENTS_DIR=\"$HOME/Documents\"\n\
         XDG_MUSIC_DIR=\"$HOME/Music\"\n\
         XDG_PICTURES_DIR=\"$HOME/Pictures\"\n\
         XDG_VIDEOS_DIR=\"$HOME/Videos\"\n"
    );
}

#[test]
fn an_existing_file_is_kept() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path().to_str().unwrap().to_owned();
    let config = format!("{home}/.config");
    let contents = "XDG_DESKTOP_DIR=\"$HOME/Schreibtisch\"\n";
    support::write_file(format!("{config}/user-dirs.dirs"), contents);

    ensure(&home, &config);

    assert_eq!(folder_names(&home), [".config"]);
    assert_eq!(support::read_file(format!("{config}/user-dirs.dirs")), contents);
}

#[test]
fn a_folder_that_cannot_be_made_stays_unset() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path().to_str().unwrap().to_owned();
    let config = format!("{home}/.config");
    // A file where the folder would go.
    support::write_file(format!("{home}/Music"), "");
    ensure(&home, &config);
    let written = support::read_file(format!("{config}/user-dirs.dirs"));
    assert!(!written.contains("MUSIC"), "{written}");
    assert!(written.contains("XDG_VIDEOS_DIR=\"$HOME/Videos\"\n"));
    // Nothing without a home or a settings folder.
    ensure("", &config);
    ensure(&home, "");
}
