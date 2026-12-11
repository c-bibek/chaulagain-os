// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The file manager's models and operations: listing, sorting, grouping,
//! selection, places, the desktop's icon cells, and the file operations the
//! operations daemon runs. No window; the views build on these.
//!
//! Everything here lives on the thread that owns the event loop; the sorting
//! of a listing runs on a worker.

pub mod config;
pub mod dates;
pub mod dsstore;
pub mod file_item;
pub mod folder_contents;
pub mod folder_model;
pub mod folder_size_cache;
pub mod launcher;
pub mod lister;
pub mod mounts;
pub mod notifications;
pub mod operations;
pub mod path_bar_model;
pub mod path_history;
pub mod places;
pub mod positioner;
pub mod preferences;
pub mod preview_keys;
pub mod standard_folders;
pub mod thumbnails;
