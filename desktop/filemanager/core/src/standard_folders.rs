// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The home folder and the XDG user folders, as the session set them up when
//! the process started: their shown names and icons, keyed by path. The
//! folders keep their names on disk. Also the path helpers every model uses.

use std::collections::BTreeMap;
use std::ffi::CString;
use std::sync::{Arc, Mutex, OnceLock};

use danphe_base::i18n::{tr, tr_noop};
use danphe_framework::files::internal::{UserDirectory, user_directory};

struct StandardFolder {
    name: &'static str,
    icon: &'static str,
}

fn standard_folders() -> &'static BTreeMap<String, StandardFolder> {
    static FOLDERS: OnceLock<BTreeMap<String, StandardFolder>> = OnceLock::new();
    FOLDERS.get_or_init(|| {
        let list: Vec<(String, StandardFolder)> = vec![
            (home_path(), StandardFolder { name: tr_noop("Home"), icon: "folder-home" }),
            (user_directory(UserDirectory::Desktop), StandardFolder { name: tr_noop("Desktop"), icon: "folder-desktop" }),
            (
                user_directory(UserDirectory::Documents),
                StandardFolder { name: tr_noop("Documents"), icon: "folder-documents" },
            ),
            (
                user_directory(UserDirectory::Downloads),
                StandardFolder { name: tr_noop("Downloads"), icon: "folder-download" },
            ),
            (user_directory(UserDirectory::Music), StandardFolder { name: tr_noop("Music"), icon: "folder-music" }),
            (user_directory(UserDirectory::Pictures), StandardFolder { name: tr_noop("Pictures"), icon: "folder-picture" }),
            (user_directory(UserDirectory::Videos), StandardFolder { name: tr_noop("Videos"), icon: "folder-video" }),
            (
                user_directory(UserDirectory::Templates),
                StandardFolder { name: tr_noop("Templates"), icon: "folder-templates" },
            ),
            (
                user_directory(UserDirectory::PublicShare),
                StandardFolder { name: tr_noop("Public"), icon: "folder-publicshare" },
            ),
            ("/Applications".to_owned(), StandardFolder { name: tr_noop("Applications"), icon: "folder" }),
        ];
        let mut result = BTreeMap::new();
        // Home first: a disabled XDG folder resolves to home, which keeps its own name.
        for (path, folder) in list {
            if !path.is_empty() {
                result.entry(clean_path(&path)).or_insert(folder);
            }
        }
        result
    })
}

// Read by the sorting workers as well as the UI thread.
static NAMES: Mutex<Option<Arc<BTreeMap<String, String>>>> = Mutex::new(None);

/// The shown name of each standard folder, by path, in the language of now.
pub fn standard_folder_names() -> Arc<BTreeMap<String, String>> {
    let mut names = NAMES.lock().unwrap_or_else(|e| e.into_inner());
    names
        .get_or_insert_with(|| {
            Arc::new(standard_folders().iter().map(|(path, folder)| (path.clone(), tr(folder.name))).collect())
        })
        .clone()
}

/// The shown names are made again on the next call, in the language of then.
pub fn forget_standard_folder_names() {
    *NAMES.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

/// Empty for any other path.
pub fn standard_folder_name(path: &str) -> String {
    if path.is_empty() {
        return String::new();
    }
    standard_folders().get(&clean_path(path)).map(|folder| tr(folder.name)).unwrap_or_default()
}

pub fn standard_folder_icon_name(path: &str) -> String {
    if path.is_empty() {
        return String::new();
    }
    standard_folders().get(&clean_path(path)).map(|folder| folder.icon.to_owned()).unwrap_or_default()
}

pub fn is_standard_folder(path: &str) -> bool {
    !standard_folder_icon_name(path).is_empty()
}

/// A standard folder moves only from home to home; others anywhere.
pub fn can_move_standard_folder_to(source_path: &str, destination_path: &str) -> bool {
    if !is_standard_folder(source_path) {
        return true;
    }
    let home = home_path();
    clean_path(source_path) != home && clean_path(destination_path) == home
}

/// Without repeated or trailing slashes and with "." and ".." resolved.
pub fn clean_path(path: &str) -> String {
    if path.is_empty() {
        return String::new();
    }
    let absolute = path.starts_with('/');
    let mut parts: Vec<&str> = Vec::new();
    for part in path.split('/') {
        if part == ".." {
            if parts.last().is_some_and(|last| *last != "..") {
                parts.pop();
            } else if !absolute {
                parts.push(part);
            }
        } else if !part.is_empty() && part != "." {
            parts.push(part);
        }
    }
    let mut result = String::from(if absolute { "/" } else { "" });
    result.push_str(&parts.join("/"));
    if result.is_empty() { ".".to_owned() } else { result }
}

pub fn file_name(path: &str) -> String {
    match path.rfind('/') {
        Some(slash) => path[slash + 1..].to_owned(),
        None => path.to_owned(),
    }
}

pub fn parent_path(path: &str) -> String {
    let clean = clean_path(path);
    match clean.rfind('/') {
        None => ".".to_owned(),
        Some(0) => "/".to_owned(),
        Some(slash) => clean[..slash].to_owned(),
    }
}

pub fn home_path() -> String {
    static HOME: OnceLock<String> = OnceLock::new();
    HOME.get_or_init(|| clean_path(danphe_base::paths::home())).clone()
}

/// Every path is on the file system that holds `folder`; false when one of
/// them cannot be read. A link counts where it is, not where it points.
pub fn is_on_same_volume(paths: &[String], folder: &str) -> bool {
    let Ok(folder_c) = CString::new(folder) else { return false };
    // SAFETY: plain system calls on valid C strings and zeroed buffers.
    unsafe {
        let mut target: libc::stat = std::mem::zeroed();
        if paths.is_empty() || folder.is_empty() || libc::stat(folder_c.as_ptr(), &mut target) != 0 {
            return false;
        }
        for path in paths {
            let Ok(path_c) = CString::new(path.as_str()) else { return false };
            let mut st: libc::stat = std::mem::zeroed();
            if path.is_empty() || libc::lstat(path_c.as_ptr(), &mut st) != 0 || st.st_dev != target.st_dev {
                return false;
            }
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cleans_paths() {
        assert_eq!(clean_path("/a//b/./c/../d/"), "/a/b/d");
        assert_eq!(clean_path("../a/.."), "..");
        assert_eq!(clean_path(""), "");
        assert_eq!(clean_path("."), ".");
        assert_eq!(clean_path("/.."), "/");
        assert_eq!(parent_path("/a/b"), "/a");
        assert_eq!(parent_path("/a"), "/");
        assert_eq!(parent_path("a"), ".");
        assert_eq!(file_name("/a/b.txt"), "b.txt");
    }
}
