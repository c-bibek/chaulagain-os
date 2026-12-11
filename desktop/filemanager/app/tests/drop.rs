// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Which actions a drop of files may take, by volume.

mod common;

use std::os::unix::fs::MetadataExt;

use common::{Directory, harness, ready, run_until, url, write_file};
use danphe_filemanager_core::folder_model::FolderModel;
use danphe_filemanager_core::places::PlacesModel;
use danphe_ui::drag::{ASK_ACTION, COPY_ACTION, MOVE_ACTION, NO_ACTION, drop_actions};

// A directory on another file system than the temporary directory's.
struct OtherVolumeDir {
    path: String,
    other_volume: bool,
}

impl OtherVolumeDir {
    fn new() -> OtherVolumeDir {
        let made = tempfile::Builder::new().prefix("fmtest-").tempdir_in("/dev/shm").ok();
        let Some(made) = made else { return OtherVolumeDir { path: String::new(), other_volume: false } };
        let path = made.keep().to_string_lossy().into_owned();
        let here = std::fs::metadata(std::env::temp_dir()).map(|metadata| metadata.dev()).ok();
        let there = std::fs::metadata(&path).map(|metadata| metadata.dev()).ok();
        OtherVolumeDir { other_volume: here.is_some() && there.is_some() && here != there, path }
    }

    fn file_path(&self, name: &str) -> String {
        format!("{}/{name}", self.path)
    }
}

impl Drop for OtherVolumeDir {
    fn drop(&mut self) {
        if !self.path.is_empty() {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }
}

const COPY_OR_MOVE: u32 = COPY_ACTION | MOVE_ACTION;

#[test]
fn folder_prefers_a_move_within_its_volume_and_a_copy_to_another() {
    let harness = harness();
    let target = Directory::new();
    let same = Directory::new();
    let other = OtherVolumeDir::new();
    if !other.other_volume {
        eprintln!("skipped: no second file system at /dev/shm");
        return;
    }
    assert!(write_file(&same.file_path("a"), "text\n"));
    assert!(write_file(&other.file_path("b"), "text\n"));
    let folder = FolderModel::new(None, false);
    folder.set_url(&target.path());
    assert!(run_until(&harness.event_loop, || ready(&folder), 5000));

    let a = url(&same.file_path("a"));
    let b = url(&other.file_path("b"));
    let all = COPY_OR_MOVE | ASK_ACTION;
    assert_eq!(folder.drop_actions(&[a.clone()], -1, all), drop_actions(COPY_OR_MOVE, MOVE_ACTION));
    assert_eq!(folder.drop_actions(&[b.clone()], -1, all), drop_actions(COPY_OR_MOVE, COPY_ACTION));
    assert_eq!(folder.drop_actions(&[a.clone(), b.clone()], -1, all), drop_actions(COPY_OR_MOVE, COPY_ACTION));
    // Where the volume cannot be told, a copy.
    assert_eq!(folder.drop_actions(&[url(&same.file_path("missing"))], -1, all), drop_actions(COPY_OR_MOVE, COPY_ACTION));
    assert_eq!(
        folder.drop_actions(&["https://example.com/page".to_owned()], -1, all),
        drop_actions(COPY_OR_MOVE, COPY_ACTION)
    );
    // A source allowing one action gets that one wherever it goes.
    assert_eq!(folder.drop_actions(&[b], -1, MOVE_ACTION), drop_actions(MOVE_ACTION, MOVE_ACTION));
    assert_eq!(folder.drop_actions(&[a.clone()], -1, COPY_ACTION), drop_actions(COPY_ACTION, COPY_ACTION));
    assert_eq!(folder.drop_actions(&[a], -1, ASK_ACTION), NO_ACTION);
    // Refused as before: the folder the files are in already.
    assert_eq!(folder.drop_actions(&[url(&target.file_path("c"))], -1, all), NO_ACTION);
}

#[test]
fn places_rows_prefer_a_move_within_their_volume_and_the_trash_only_moves() {
    let _harness = harness();
    let config = Directory::new();
    let target = Directory::new();
    let same = Directory::new();
    let other = OtherVolumeDir::new();
    if !other.other_volume {
        eprintln!("skipped: no second file system at /dev/shm");
        return;
    }
    let settings = config.file_path("filemanager.conf");
    assert!(write_file(&settings, "[Sidebar]\nfavorites=\n"));
    assert!(write_file(&same.file_path("a"), "text\n"));
    assert!(write_file(&other.file_path("b"), "text\n"));
    let places = PlacesModel::new(false, &settings, None);
    assert!(places.add_favorites(&[url(&target.path())], 0));
    let trash = places.favorite_count();
    assert!(places.at(trash).url.starts_with("trash:"));

    let a = url(&same.file_path("a"));
    let b = url(&other.file_path("b"));
    let all = COPY_OR_MOVE | ASK_ACTION;
    assert_eq!(places.drop_actions(&[a.clone()], 0, all), drop_actions(COPY_OR_MOVE, MOVE_ACTION));
    assert_eq!(places.drop_actions(&[b.clone()], 0, all), drop_actions(COPY_OR_MOVE, COPY_ACTION));
    assert_eq!(places.drop_actions(&[b.clone()], 0, MOVE_ACTION), drop_actions(MOVE_ACTION, MOVE_ACTION));
    assert_eq!(places.drop_actions(&[a], 0, COPY_ACTION), drop_actions(COPY_ACTION, COPY_ACTION));
    assert_eq!(places.drop_actions(&[b.clone()], trash, all), MOVE_ACTION);
    assert_eq!(places.drop_actions(&[b], trash, COPY_ACTION), NO_ACTION);
}
