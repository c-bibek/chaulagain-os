// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Files: listing folders and the trash, file items and their MIME types,
//! file operations with undo, the trash, file watching, the Applications
//! folder's packaged applications and UDisks2 volumes.
//!
//! Paths and names are bytes ([`std::ffi::OsStr`], [`std::path::Path`]), so
//! a file name that is not UTF-8 goes through every operation unchanged.

mod applications_folder;
mod directory_lister;
mod error;
mod file_enumerator;
mod file_item;
mod file_system_url;
mod file_watcher;
mod helpers;
mod local_file_system;
pub mod mime;
mod mime_sniffer;
mod operation_context;
mod package_backend;
mod packaged_applications;
mod path_utils;
mod posix;
mod task;
#[cfg(feature = "thumbnails")]
pub mod thumbnails;
mod trash;
mod trash_directory;
mod url;
mod user_paths;
mod volume_manager;

pub use directory_lister::{DirectoryLister, ItemPreparer};
pub use error::{Error, Result, error_message};
pub use file_enumerator::FileEnumerator;
pub use file_item::{
    FileItem, FileItemList, FileTime, TypeDetails, can_move_standard_folder_to, convert_size, is_hidden_name,
    is_standard_folder, standard_folder_icon_name,
};
pub use file_system_url::FileSystemUrl;
pub use file_watcher::{Entries, FileWatcher};
pub use local_file_system::LocalFileSystem;
pub use operation_context::{ConflictPolicy, OperationContext};
pub use packaged_applications::{ApplicationPackage, application_name, application_package, is_packaged_application};
pub use task::{
    DropAction, Operation, Task, TaskController, TaskProgress, TaskRequest, TaskResult, TaskState, copy_to, del,
    drop_urls, empty_trash, mkdir, move_to, paste, restore_from_trash, trash,
};
#[cfg(feature = "thumbnails")]
pub use thumbnails::{Thumbnail, ThumbnailCache};
pub use url::{Url, up_url};
pub use volume_manager::{Interfaces, Objects, Volume, VolumeManager};

/// What the tests and the comparisons reach inside: the places the trash,
/// the mount table, the MIME data, the Applications folder and the package
/// system are taken from.
#[doc(hidden)]
pub mod internal {
    pub use super::applications_folder::{folder as applications_folder, set_folder as set_applications_folder};
    pub use super::mime_sniffer::{
        canonical_name as sniffer_canonical_name, mime_type_for_file, set_user_data_directory, user_data_directory,
    };
    pub use super::packaged_applications::{
        Application, Backend, Locations, Outcome, PackageDetails, find as find_application, find_icon,
        owner_from_search, package_names, record_contents, set_backend, set_locations,
    };
    pub use super::trash_directory::{
        TrashDirectory, WatchEntries, home_trash_root, set_home_trash_root, set_mount_table, trash_directories,
        trash_directories_and_mount_points, trash_watches, volume_takes_trash,
    };
    #[cfg(feature = "thumbnails")]
    pub use super::thumbnails::{md5_hex, set_thumbnail_cache_root};
    pub use super::user_paths::{UserDirectory, runtime_directory, user_directory};
}
