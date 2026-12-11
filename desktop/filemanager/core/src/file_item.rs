// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! A file as a folder listing found it: what the views show and sort by.

use std::sync::Arc;

use danphe_framework::files;

/// What an application bundle without an icon file of its own shows.
pub const BUNDLE_ICON_FALLBACK: &str = "application-x-executable";

/// A file as a folder listing found it: what the views show and sort by,
/// read on the worker that listed it. Times are milliseconds since the
/// epoch, UTC.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FileItem {
    /// file:///… for local files; trash:/… for the top of the trash.
    pub url: String,
    /// The file on disk, also for an item in the trash.
    pub path: String,
    pub name: String,
    /// A .desktop file's own name; empty for the file name.
    pub display_name: String,
    pub mime_type: String,
    pub icon_name: String,
    pub type_description: String,
    /// A link's or .desktop file's target, when it has one.
    pub target_url: String,
    /// For an item at the top of a trash: where it was trashed from and when.
    pub original_path: String,
    pub deletion_time: i64,
    /// The collation key of the name the folder sorts it by (a standard
    /// folder's shown name), made with the snapshot; empty until then.
    pub sort_key: Vec<u8>,
    pub size: u64,
    pub modified: i64,
    pub accessed: i64,
    pub created: i64,
    /// A folder is no folder when it is an application bundle.
    pub is_dir: bool,
    pub is_bundle: bool,
    pub is_file: bool,
    pub is_link: bool,
    /// A link of the Applications folder to an installed application: the
    /// application itself, shown without the link emblem.
    pub is_application: bool,
    pub is_hidden: bool,
    pub is_writable: bool,
}

impl FileItem {
    pub fn text(&self) -> &str {
        if self.display_name.is_empty() { &self.name } else { &self.display_name }
    }

    pub fn is_desktop_file(&self) -> bool {
        self.name.ends_with(".desktop")
    }

    pub fn is_local_file(&self) -> bool {
        self.url.starts_with("file://")
    }

    /// Kind, size and times: what tells a file changed.
    pub fn same_stat(&self, other: &FileItem) -> bool {
        self.is_dir == other.is_dir
            && self.is_link == other.is_link
            && self.size == other.size
            && self.modified == other.modified
    }

    pub fn same_metadata(&self, other: &FileItem) -> bool {
        self.url == other.url
            && self.text() == other.text()
            && self.same_stat(other)
            && self.is_hidden == other.is_hidden
            && self.is_writable == other.is_writable
            && self.mime_type == other.mime_type
            && self.icon_name == other.icon_name
            && self.target_url == other.target_url
            && self.type_description == other.type_description
            && self.original_path == other.original_path
            && self.deletion_time == other.deletion_time
    }
}

pub type FileItemPtr = Arc<FileItem>;
pub type FileItemList = Vec<FileItemPtr>;

/// "450 kB", "1.5 MB": powers of 1000, as the file manager writes sizes.
pub fn format_size(bytes: u64) -> String {
    files::convert_size(bytes)
}

/// The type description of a MIME type in the session language; the type
/// itself when there is none.
pub fn mime_comment(mime_type: &str) -> String {
    files::mime::description(mime_type)
}
