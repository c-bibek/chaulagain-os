// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The path bar's crumbs, and the folders that complete what is typed in a
//! path editor.

use std::os::unix::ffi::OsStrExt;
use std::path::Path;

use danphe_base::collator::Collator;
use danphe_base::i18n::tr;
use danphe_base::strings::{CaseSensitivity, starts_with};
use danphe_base::url as base_url;

use crate::mounts::MountsClient;
use crate::standard_folders::{clean_path, file_name, home_path, parent_path, standard_folder_name};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Crumb {
    pub name: String,
    /// A local path, or the URL for the trash.
    pub path: String,
}

/// The path bar's crumbs for a folder, root first: folders under home start
/// from Home, a phone or server from its own name, the rest from Computer.
/// The URL comes back as a path when it is local.
pub fn path_crumbs(url: &str) -> (Vec<Crumb>, String) {
    let mut path = url.to_owned();
    if let Some(local) = base_url::to_local_file(url) {
        path = local.to_string_lossy().into_owned();
    }
    let resolved = path.clone();

    let mut crumbs = Vec::new();
    if path.starts_with("trash:/") {
        crumbs.push(Crumb { name: path.clone(), path });
        return (crumbs, resolved);
    }

    let home = home_path();
    let mut directory = clean_path(&if path.starts_with('/') { path.clone() } else { format!("/{path}") });
    loop {
        if home != "/" && directory == home {
            crumbs.push(Crumb { name: standard_folder_name(&home), path: home.clone() });
            break;
        }
        // A phone or server starts from its own name, not the folder it is mounted at.
        let mount = MountsClient::instance().mount_at(&directory);
        if !mount.path.is_empty() && directory == mount.path {
            crumbs.push(Crumb { name: mount.name, path: mount.path });
            break;
        }
        if directory == "/" {
            crumbs.push(Crumb { name: tr("Computer"), path: "/".to_owned() });
            break;
        }
        let standard = standard_folder_name(&directory);
        crumbs.push(Crumb { name: if standard.is_empty() { file_name(&directory) } else { standard }, path: directory.clone() });
        directory = parent_path(&directory);
    }
    crumbs.reverse();
    (crumbs, resolved)
}

/// PathCompletionModel: the folders that complete what is typed in a path
/// editor; it lists a directory once and filters it as the text grows.
#[derive(Default)]
pub struct PathCompletion {
    text: String,
    typed_dir: String,
    dir: String,
    listed_dir: String,
    entries: Vec<String>,
    matches: Vec<String>,
}

impl PathCompletion {
    pub fn new() -> PathCompletion {
        PathCompletion::default()
    }

    pub fn set_text(&mut self, text: &str) {
        if self.text == text {
            return;
        }
        self.text = text.to_owned();
        self.update();
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn count(&self) -> usize {
        self.matches.len()
    }

    pub fn name(&self, row: usize) -> &str {
        &self.matches[row]
    }

    /// What all matches share, appended to the typed folder.
    pub fn common_completion(&self) -> String {
        let Some(first) = self.matches.first() else { return String::new() };
        let first = first.as_bytes();
        let mut length = first.len();
        for candidate in &self.matches {
            let candidate = candidate.as_bytes();
            let mut i = 0;
            while i < length && i < candidate.len() && first[i].to_ascii_lowercase() == candidate[i].to_ascii_lowercase() {
                i += 1;
            }
            length = i;
        }
        format!("{}{}", self.typed_dir, String::from_utf8_lossy(&first[..length]))
    }

    pub fn completion(&self, row: i32) -> String {
        if row >= 0 && (row as usize) < self.count() {
            format!("{}{}", self.typed_dir, self.matches[row as usize])
        } else {
            String::new()
        }
    }

    pub fn path(&self, row: i32) -> String {
        if row >= 0 && (row as usize) < self.count() {
            clean_path(&format!("{}/{}", self.dir, self.matches[row as usize]))
        } else {
            String::new()
        }
    }

    fn update(&mut self) {
        self.matches.clear();
        let slash = self.text.rfind('/');
        self.typed_dir = slash.map(|at| self.text[..at + 1].to_owned()).unwrap_or_default();
        let prefix = slash.map_or(self.text.clone(), |at| self.text[at + 1..].to_owned());
        if self.typed_dir.starts_with("~/") {
            self.dir = format!("{}{}", home_path(), &self.typed_dir[1..]);
        } else if self.typed_dir.starts_with("file://") {
            self.dir = base_url::to_local_file(&self.typed_dir).map(|path| path.to_string_lossy().into_owned()).unwrap_or_default();
        } else if self.typed_dir.starts_with('/') {
            self.dir = self.typed_dir.clone();
        } else {
            self.dir.clear();
        }

        // Folders made since the editor opened show up the next time it does.
        if self.dir.is_empty() {
            self.listed_dir.clear();
            return;
        }

        // Every keystroke refilters; only a new directory part lists again.
        if self.dir != self.listed_dir {
            self.entries.clear();
            if let Ok(entries) = std::fs::read_dir(&self.dir) {
                for entry in entries {
                    let Ok(entry) = entry else { break };
                    let name = entry.file_name();
                    if name.as_bytes() == b"." || name.as_bytes() == b".." {
                        continue;
                    }
                    if std::fs::metadata(Path::new(&self.dir).join(&name)).is_ok_and(|metadata| metadata.is_dir()) {
                        self.entries.push(name.to_string_lossy().into_owned());
                    }
                }
            }
            let mut collator = Collator::default();
            collator.set_numeric_mode(true);
            collator.set_case_sensitive(false);
            self.entries.sort_by(|a, b| collator.compare(a, b));
            self.listed_dir = self.dir.clone();
        }

        // Hidden folders only once a dot asks for them.
        let hidden = prefix.starts_with('.');
        for entry in &self.entries {
            if entry.starts_with('.') != hidden {
                continue;
            }
            if starts_with(entry, &prefix, CaseSensitivity::Insensitive) {
                self.matches.push(entry.clone());
            }
        }
        // Nothing left to complete once the name is typed out.
        if self.matches.len() == 1 && self.matches[0] == prefix {
            self.matches.clear();
        }
    }
}
