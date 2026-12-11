// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The folder model: sorting, selection, history, the menus' actions, and
//! what the operations through the daemon do to the rows. (The C++ file's
//! test of an arranged icon grid belongs to the views and moves with them.)

mod common;

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;
use std::sync::Arc;

use common::{Directory, Session, event_loop, have, names, ready, run_until, url, write_file};
use danphe_filemanager_core::file_item::{BUNDLE_ICON_FALLBACK, FileItemPtr};
use danphe_filemanager_core::folder_contents::ContentsChange;
use danphe_filemanager_core::folder_model::FolderModel;
use danphe_filemanager_core::folder_size_cache::FolderSizeCache;
use danphe_filemanager_core::operations::{OperationTaskPtr, OperationsClient};
use danphe_filemanager_core::preferences::{Preferences, sort_column};
use danphe_filemanager_core::thumbnails;
use danphe_ui::clipboard::{Clipboard, ClipboardMode, MimeData};
use danphe_ui::drag::MOVE_ACTION;

fn sorted_by_name(model: &FolderModel) {
    model.set_sort_mode(sort_column::NAME);
    model.set_sort_desc(false);
}

#[test]
fn names_sort_numerically() {
    let event_loop = event_loop();
    // Names compare by value in a session language; the C locale compares bytes.
    if danphe_base::locale::Locale::system().name() == "C" {
        eprintln!("skipped: the en_US.UTF-8 locale is not installed here");
        return;
    }
    let directory = Directory::new();
    for name in ["img10.png", "img2.png", "img1.png", "img100.png", "Img3.png"] {
        assert!(write_file(&directory.file_path(name), "text\n"));
    }
    let expected = ["img1.png", "img2.png", "Img3.png", "img10.png", "img100.png"].map(str::to_owned).to_vec();

    let folder = FolderModel::new(None, false);
    sorted_by_name(&folder);
    folder.set_url(&directory.path());
    assert!(run_until(&event_loop, || ready(&folder) && folder.count() == 5, 5000));
    assert_eq!(names(&folder), expected);

    let reversed: Vec<String> = expected.iter().rev().cloned().collect();
    folder.set_sort_desc(true);
    assert!(run_until(&event_loop, || names(&folder) == reversed, 5000));
}

// A bundle with an icon file shows it; one whose icon is only in its asset
// catalog asks for a thumbnail.
#[test]
fn only_bundles_without_an_icon_file_show_thumbnails() {
    let event_loop = event_loop();
    let directory = Directory::new();
    let plist = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<plist version=\"1.0\"><dict>\
                 <key>CFBundleIconFile</key><string>AppIcon</string>\
                 <key>CFBundleIconName</key><string>AppIcon</string></dict></plist>\n";
    std::fs::create_dir_all(directory.file_path("Editor.app/Contents/Resources")).unwrap();
    std::fs::create_dir_all(directory.file_path("Catalog.app/Contents")).unwrap();
    assert!(write_file(&directory.file_path("Editor.app/Contents/Info.plist"), plist));
    assert!(write_file(&directory.file_path("Editor.app/Contents/Resources/AppIcon.icns"), "icns"));
    assert!(write_file(&directory.file_path("Catalog.app/Contents/Info.plist"), plist));

    let folder = FolderModel::new(None, false);
    sorted_by_name(&folder);
    folder.set_url(&directory.path());
    assert!(run_until(&event_loop, || ready(&folder) && folder.count() == 2, 5000));
    assert!(folder.item(0).unwrap().is_bundle && folder.item(1).unwrap().is_bundle);
    assert_eq!(folder.item(0).unwrap().icon_name, BUNDLE_ICON_FALLBACK);
    assert_eq!(folder.shows_thumbnail(0), thumbnails::can_thumbnail("application/x-apple-app"));
    assert!(!folder.shows_thumbnail(1));
}

// The desktop and every folder window show hidden files or none together.
#[test]
fn hidden_files_follow_one_setting() {
    let event_loop = event_loop();
    let directory = Directory::new();
    assert!(write_file(&directory.file_path(".hidden"), "text\n"));
    assert!(write_file(&directory.file_path("shown"), "text\n"));
    Preferences::instance().set_show_hidden_files(false);

    let folder = FolderModel::new(None, false);
    folder.set_url(&directory.path());
    let desktop = FolderModel::new(None, true);
    desktop.set_url(&directory.path());
    assert!(run_until(&event_loop, || ready(&folder) && ready(&desktop) && folder.count() == 1, 5000));

    folder.set_show_hidden_files(true);
    assert!(desktop.show_hidden_files());
    assert!(Preferences::instance().show_hidden_files());
    assert!(run_until(&event_loop, || folder.count() == 2 && desktop.count() == 2, 5000));

    desktop.set_show_hidden_files(false);
    assert!(!folder.show_hidden_files());
    assert!(run_until(&event_loop, || folder.count() == 1 && desktop.count() == 1, 5000));
}

// A refresh merges changes into the rows: what did not change keeps its item.
#[test]
fn refresh_keeps_unchanged_items() {
    let event_loop = event_loop();
    let directory = Directory::new();
    let mut expected: BTreeMap<String, String> = BTreeMap::new();
    for i in 0..800 {
        let name = format!("{i:04}.txt");
        expected.insert(name.clone(), i.to_string());
        assert!(write_file(&directory.file_path(&name), &i.to_string()));
    }

    let folder = FolderModel::new(None, false);
    sorted_by_name(&folder);
    folder.set_url(&directory.path());
    assert!(run_until(&event_loop, || ready(&folder) && folder.count() == expected.len() as i32, 15000));

    for round in 0..3 {
        let mut previous: BTreeMap<String, FileItemPtr> = BTreeMap::new();
        for row in 0..folder.count() {
            let item = folder.item(row).unwrap();
            previous.insert(item.name.clone(), item);
        }

        let keys: Vec<String> = expected.keys().cloned().collect();
        let mut changed: BTreeMap<String, bool> = BTreeMap::new();
        for (i, name) in keys.iter().enumerate() {
            if (round == 0 && i < 300) || (round > 0 && i % 3 == 0) {
                std::fs::remove_file(directory.file_path(name)).unwrap();
                expected.remove(name);
            } else if i % 5 == 0 {
                expected.get_mut(name).unwrap().push_str("-updated");
                changed.insert(name.clone(), true);
                assert!(write_file(&directory.file_path(name), &expected[name]));
            }
        }
        for i in 0..270 {
            let name = format!("new-{round}-{i:04}.txt");
            expected.insert(name.clone(), "x".repeat(i % 31 + 1));
            assert!(write_file(&directory.file_path(&name), &expected[&name]));
        }

        let completed = Rc::new(RefCell::new(false));
        let flag = completed.clone();
        let _subscription = folder.listing_completed.connect(move |_| *flag.borrow_mut() = true);
        folder.refresh();
        assert!(run_until(
            &event_loop,
            || *completed.borrow() && ready(&folder) && folder.count() == expected.len() as i32,
            15000
        ));

        for (row, (name, contents)) in expected.iter().enumerate() {
            let item = folder.item(row as i32).unwrap();
            assert_eq!(&item.name, name);
            assert_eq!(item.size, contents.len() as u64);
            assert_eq!(folder.row_for_url(&url(&directory.file_path(name))), row as i32);
            // Unchanged files keep their item, so views keep what they made for it.
            if let Some(before) = previous.get(name) {
                if !changed.contains_key(name) {
                    assert!(Arc::ptr_eq(before, &item), "{name}");
                }
            }
        }
    }
}

#[test]
fn sorting_keeps_the_selection() {
    let event_loop = event_loop();
    let directory = Directory::new();
    for name in ["a.txt", "b.txt", "c.txt", "d.txt"] {
        assert!(write_file(&directory.file_path(name), "text\n"));
    }

    let folder = FolderModel::new(None, false);
    sorted_by_name(&folder);
    folder.set_url(&directory.path());
    assert!(run_until(&event_loop, || ready(&folder) && folder.count() == 4, 5000));
    folder.set_selected(folder.row_for_url(&url(&directory.file_path("b.txt"))));
    folder.toggle_selected(folder.row_for_url(&url(&directory.file_path("d.txt"))));

    folder.set_sort_desc(true);
    assert!(run_until(&event_loop, || folder.item(0).is_some_and(|item| item.name == "d.txt"), 5000));
    let mut selected = folder.selected_urls();
    selected.sort();
    assert_eq!(selected, vec![url(&directory.file_path("b.txt")), url(&directory.file_path("d.txt"))]);
}

#[test]
fn searching_clears_the_selection() {
    let event_loop = event_loop();
    let directory = Directory::new();
    for name in ["a.txt", "b.txt"] {
        assert!(write_file(&directory.file_path(name), "text\n"));
    }

    let folder = FolderModel::new(None, false);
    folder.set_url(&directory.path());
    assert!(run_until(&event_loop, || ready(&folder) && folder.count() == 2, 5000));
    folder.set_selected(folder.row_for_url(&url(&directory.file_path("a.txt"))));
    assert_eq!(folder.selected_path(), directory.file_path("a.txt"));

    let changes = Rc::new(RefCell::new(0));
    let counter = changes.clone();
    let _subscription = folder.selection_changed.connect(move |_| *counter.borrow_mut() += 1);
    folder.set_search_text("b");
    assert!(*changes.borrow() > 0);
    assert!(folder.selected_path().is_empty());
}

#[test]
fn opening_a_file_shows_its_folder() {
    let event_loop = event_loop();
    let directory = Directory::new();
    assert!(write_file(&directory.file_path("file.txt"), "text\n"));

    let folder = FolderModel::new(None, false);
    folder.set_url(&directory.file_path("file.txt"));
    assert!(run_until(&event_loop, || ready(&folder) && folder.count() == 1, 5000));
    assert_eq!(folder.resolved_url(), url(&directory.path()));
    assert!(!folder.can_go_back());

    let errors: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
    let collected = errors.clone();
    let _subscription = folder.notification.connect(move |message: &String| collected.borrow_mut().push(message.clone()));
    folder.set_url(&directory.file_path("missing"));
    assert!(run_until(&event_loop, || !errors.borrow().is_empty(), 5000));
}

#[test]
fn back_and_forward_keep_view_positions() {
    let event_loop = event_loop();
    let _ = &event_loop;
    let directory = Directory::new();
    std::fs::create_dir_all(directory.file_path("a/b")).unwrap();
    let root = url(&directory.path());
    let a = url(&directory.file_path("a"));
    let b = url(&directory.file_path("a/b"));

    let folder = FolderModel::new(None, false);
    let leaves = Rc::new(RefCell::new(0));
    let (counter, weak) = (leaves.clone(), Rc::downgrade(&folder));
    let _subscription = folder.about_to_leave_folder.connect(move |_| {
        *counter.borrow_mut() += 1;
        if let Some(folder) = weak.upgrade() {
            folder.set_view_position(f64::from(*counter.borrow() * 100));
        }
    });

    folder.set_url(&root);
    assert!(folder.view_position().is_nan());
    folder.set_url(&a);
    folder.set_url(&b);

    folder.go_back();
    assert_eq!(folder.resolved_url(), a);
    assert!(folder.can_go_back());
    assert!(folder.can_go_forward());
    assert_eq!(folder.view_position(), 300.0);

    folder.go_back();
    assert_eq!(folder.resolved_url(), root);
    assert!(!folder.can_go_back());
    assert_eq!(folder.view_position(), 200.0);

    folder.go_forward();
    assert_eq!(folder.resolved_url(), a);
    assert_eq!(folder.view_position(), 500.0);
    folder.go_forward();
    assert_eq!(folder.resolved_url(), b);
    assert!(!folder.can_go_forward());
    assert_eq!(folder.view_position(), 400.0);

    folder.go_back();
    folder.set_url(&root);
    assert!(!folder.can_go_forward());
    assert!(folder.view_position().is_nan());
}

#[test]
fn back_forward_and_up_restore_the_selection() {
    let event_loop = event_loop();
    let directory = Directory::new();
    std::fs::create_dir_all(directory.file_path("a/b")).unwrap();
    std::fs::create_dir_all(directory.file_path("c")).unwrap();
    assert!(write_file(&directory.file_path("a/file.txt"), "text\n"));
    let root = url(&directory.path());
    let a = url(&directory.file_path("a"));
    let b = url(&directory.file_path("a/b"));
    let file = url(&directory.file_path("a/file.txt"));

    let folder = FolderModel::new(None, false);
    folder.set_url(&root);
    assert!(run_until(&event_loop, || ready(&folder) && folder.row_for_url(&a) >= 0, 5000));
    folder.set_selected(folder.row_for_url(&a));
    folder.set_url(&a);
    assert!(run_until(&event_loop, || ready(&folder) && folder.row_for_url(&b) >= 0, 5000));
    folder.set_selected(folder.row_for_url(&b));
    folder.set_url(&b);
    assert!(run_until(&event_loop, || ready(&folder), 5000));

    folder.go_back();
    assert!(run_until(&event_loop, || folder.selected_urls() == vec![b.clone()], 5000));
    folder.clear_selection();
    assert!(run_until(&event_loop, || folder.row_for_url(&file) >= 0, 5000));
    folder.set_selected(folder.row_for_url(&file));

    folder.go_back();
    assert!(run_until(&event_loop, || folder.selected_urls() == vec![a.clone()], 5000));

    folder.go_forward();
    assert!(run_until(&event_loop, || folder.selected_urls() == vec![file.clone()], 5000));

    folder.go_forward();
    assert!(run_until(&event_loop, || ready(&folder) && folder.resolved_url() == b, 5000));
    folder.up();
    assert!(run_until(&event_loop, || folder.resolved_url() == a, 5000));
    assert!(run_until(&event_loop, || folder.selected_urls() == vec![b.clone()], 5000));
}

// The menus follow the selection: a file, a folder, and the folder itself.
#[test]
fn context_menu_actions_follow_the_selection() {
    let event_loop = event_loop();
    let directory = Directory::new();
    assert!(write_file(&directory.file_path("notes.txt"), "text\n"));
    std::fs::create_dir_all(directory.file_path("folder")).unwrap();

    let folder = FolderModel::new(None, false);
    folder.set_url(&directory.path());
    assert!(run_until(&event_loop, || ready(&folder) && folder.count() == 2, 5000));

    folder.set_selected(folder.row_for_url(&url(&directory.file_path("notes.txt"))));
    folder.prepare_context_menu();
    assert!(folder.action("open").visible);
    assert!(folder.action("openWith").visible);
    assert!(folder.action("copy").enabled);
    assert!(folder.action("rename").visible);
    assert_eq!(folder.action("compress").text, "Compress “notes.txt”");
    assert!(!folder.action("pasteInto").visible);

    folder.clear_selection();
    folder.set_selected(folder.row_for_url(&url(&directory.file_path("folder"))));
    folder.prepare_context_menu();
    assert!(!folder.action("open").visible);
    assert!(!folder.action("openWith").visible);
    assert!(folder.action("pasteInto").visible);

    folder.set_selected(folder.row_for_url(&url(&directory.file_path("notes.txt"))));
    folder.prepare_context_menu();
    assert!(!folder.action("pasteInto").visible);

    folder.clear_selection();
    folder.prepare_context_menu();
    assert!(folder.action("newFolder").enabled);
    assert!(folder.action("newTextFile").visible);
}

// The clipboard's URLs while it holds a cut; empty otherwise.
fn cut_urls() -> Vec<String> {
    let types = Clipboard::mime_types(ClipboardMode::Clipboard);
    if !types.iter().any(|kind| kind == "application/x-danphe-cutselection") {
        return Vec::new();
    }
    let urls = Rc::new(RefCell::new(Vec::new()));
    let target = urls.clone();
    Clipboard::request_data("text/uri-list", ClipboardMode::Clipboard, move |data| {
        let mut mime = MimeData::new();
        mime.set_data("text/uri-list", data.unwrap_or_default());
        *target.borrow_mut() = mime.urls();
    });
    let result = urls.borrow().clone();
    result
}

// Cuts the named files of the source and pastes them into the destination;
// the move it submitted.
fn cut_and_paste(
    event_loop: &danphe_base::EventLoop,
    source: &FolderModel,
    file_names: &[&str],
    destination: &FolderModel,
) -> Option<OperationTaskPtr> {
    source.clear_selection();
    for name in file_names {
        source.set_selected(source.row_for_url(&url(&format!("{}/{name}", source.root_item().path))));
    }
    source.prepare_context_menu();
    source.cut();

    let moved: Rc<RefCell<Option<OperationTaskPtr>>> = Rc::new(RefCell::new(None));
    let target = moved.clone();
    let _added = OperationsClient::instance().task_added.connect(move |task: &OperationTaskPtr| *target.borrow_mut() = Some(task.clone()));
    destination.paste();
    run_until(event_loop, || moved.borrow().is_some(), 5000);
    let result = moved.borrow().clone();
    result
}

// A rename that failed leaves no expectation behind: the file whose name it
// asked for keeps its own row when the old file goes later.
#[test]
fn failed_rename_leaves_the_taken_name_alone() {
    let event_loop = event_loop();
    let _session = Session::without_daemon(&event_loop);
    let directory = Directory::new();
    assert!(write_file(&directory.file_path("a"), "text\n"));
    assert!(write_file(&directory.file_path("z"), "text\n"));

    let folder = FolderModel::new(None, false);
    sorted_by_name(&folder);
    folder.set_url(&directory.path());
    assert!(run_until(&event_loop, || ready(&folder) && folder.count() == 2, 5000));

    let failed = Rc::new(RefCell::new(false));
    let flag = failed.clone();
    let _rename_failed = folder.rename_failed.connect(move |_| *flag.borrow_mut() = true);
    // There is no operations daemon, so the rename fails.
    folder.rename(folder.row_for_url(&url(&directory.file_path("a"))), "z");
    assert!(run_until(&event_loop, || *failed.borrow(), 5000));
    assert_eq!(folder.display_name(folder.row_for_url(&url(&directory.file_path("a")))), "a");

    let removed: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
    let collected = removed.clone();
    let _changed = folder.rows_changed.connect(move |change: &ContentsChange| collected.borrow_mut().extend(change.removed.iter().cloned()));
    std::fs::remove_file(directory.file_path("a")).unwrap();
    assert!(run_until(&event_loop, || folder.count() == 1, 5000));
    assert_eq!(*removed.borrow(), vec![url(&directory.file_path("a"))]);
    assert_eq!(names(&folder), vec!["z".to_owned()]);
}

// A cut stays until its move is done: one that fails leaves it whole.
#[test]
fn failed_move_keeps_the_cut() {
    let event_loop = event_loop();
    let Some(_session) = Session::without_daemon(&event_loop) else {
        eprintln!("skipped: no session bus to submit through");
        return;
    };
    let from = Directory::new();
    let to = Directory::new();
    assert!(write_file(&from.file_path("a"), "text\n"));
    let source = FolderModel::new(None, false);
    source.set_url(&from.path());
    let destination = FolderModel::new(None, false);
    destination.set_url(&to.path());
    assert!(run_until(&event_loop, || ready(&source) && source.count() == 1 && ready(&destination), 5000));

    // There is no operations daemon, so the move fails.
    let moved = cut_and_paste(&event_loop, &source, &["a"], &destination).expect("a move");
    assert!(run_until(&event_loop, || moved.is_finished(), 5000));
    assert_ne!(moved.error(), 0);
    assert_eq!(cut_urls(), vec![url(&from.file_path("a"))]);
    Clipboard::clear(ClipboardMode::Clipboard);
}

// A move cancelled at a conflict leaves the cut holding what it did not
// move; one that succeeds clears it.
#[test]
fn cut_follows_what_the_move_left() {
    let event_loop = event_loop();
    let Some(_session) = Session::with_daemon(&event_loop) else { return };
    OperationsClient::instance();

    let (from, to, other) = (Directory::new(), Directory::new(), Directory::new());
    assert!(write_file(&from.file_path("a"), "a"));
    assert!(write_file(&from.file_path("b"), "new b"));
    assert!(write_file(&to.file_path("b"), "old b"));
    let source = FolderModel::new(None, false);
    source.set_url(&from.path());
    let destination = FolderModel::new(None, false);
    destination.set_url(&to.path());
    let elsewhere = FolderModel::new(None, false);
    elsewhere.set_url(&other.path());
    assert!(run_until(
        &event_loop,
        || ready(&source) && source.count() == 2 && ready(&destination) && ready(&elsewhere),
        5000
    ));

    let cancelled = cut_and_paste(&event_loop, &source, &["a", "b"], &destination).expect("a move");
    assert!(run_until(&event_loop, || cancelled.waiting_for_conflict(), 5000));
    assert_eq!(cut_urls().len(), 2);
    cancelled.cancel();
    assert!(run_until(&event_loop, || cancelled.is_finished(), 5000));
    assert!(common::exists(to.file_path("a")));
    assert_eq!(cut_urls(), vec![url(&from.file_path("b"))]);

    let moved: Rc<RefCell<Option<OperationTaskPtr>>> = Rc::new(RefCell::new(None));
    let target = moved.clone();
    let _added = OperationsClient::instance().task_added.connect(move |task: &OperationTaskPtr| *target.borrow_mut() = Some(task.clone()));
    elsewhere.paste();
    assert!(run_until(&event_loop, || moved.borrow().as_ref().is_some_and(|task| task.is_finished()), 5000));
    assert_eq!(moved.borrow().as_ref().unwrap().error(), 0);
    assert!(common::exists(other.file_path("b")));
    assert!(Clipboard::mime_types(ClipboardMode::Clipboard).is_empty());
}

// A renamed file stays selected under its new name.
#[test]
fn rename_keeps_the_selection() {
    let event_loop = event_loop();
    let Some(_session) = Session::with_daemon(&event_loop) else { return };
    OperationsClient::instance();

    let directory = Directory::new();
    assert!(write_file(&directory.file_path("a"), "text\n"));
    assert!(write_file(&directory.file_path("b"), "text\n"));
    let folder = FolderModel::new(None, false);
    folder.set_url(&directory.path());
    assert!(run_until(&event_loop, || ready(&folder) && folder.count() == 2, 5000));

    folder.set_selected(folder.row_for_url(&url(&directory.file_path("a"))));
    folder.rename(folder.row_for_url(&url(&directory.file_path("a"))), "c");
    assert!(run_until(&event_loop, || folder.row_for_url(&url(&directory.file_path("c"))) >= 0, 5000));
    assert_eq!(folder.selected_urls(), vec![url(&directory.file_path("c"))]);
    assert!(folder.is_selected(folder.row_for_url(&url(&directory.file_path("c")))));
}

// Files dropped in from another folder are selected once they show.
#[test]
fn dropped_files_are_selected() {
    let event_loop = event_loop();
    let Some(_session) = Session::with_daemon(&event_loop) else { return };
    OperationsClient::instance();

    let (from, to) = (Directory::new(), Directory::new());
    assert!(write_file(&from.file_path("a"), "text\n"));
    assert!(write_file(&to.file_path("b"), "text\n"));
    let destination = FolderModel::new(None, false);
    destination.set_url(&to.path());
    assert!(run_until(&event_loop, || ready(&destination) && destination.count() == 1, 5000));

    destination.drop_urls(&[url(&from.file_path("a"))], -1, MOVE_ACTION, 10, 10);
    assert!(run_until(&event_loop, || destination.count() == 2, 5000));
    assert!(run_until(&event_loop, || !destination.selected_rows().is_empty(), 5000));
    assert_eq!(destination.selected_urls(), vec![url(&to.file_path("a"))]);
}

// Archives for the tests are written by the program that reads them best.
fn write_archive(path: &str, format: &str, entries: &[(&str, &[u8])], options: Option<&str>, passphrase: Option<&str>) -> bool {
    let work = Directory::new();
    let mut names = Vec::new();
    for (name, contents) in entries {
        let full = work.file_path(name);
        if let Some(parent) = std::path::Path::new(&full).parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(&full, contents).unwrap();
        names.push((*name).to_owned());
    }
    let mut command = std::process::Command::new("bsdtar");
    command.arg("--format").arg(format);
    if let Some(options) = options {
        command.arg("--options").arg(options);
    }
    if let Some(passphrase) = passphrase {
        command.arg("--passphrase").arg(passphrase);
    }
    command.arg("-cf").arg(path).arg("-C").arg(work.path());
    command.args(&names);
    command.status().is_ok_and(|status| status.success())
}

fn noise(size: usize) -> Vec<u8> {
    let mut state: u32 = 2463534242;
    (0..size)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            state as u8
        })
        .collect()
}

fn split_file(path: &str, part_size: usize) -> usize {
    let data = std::fs::read(path).unwrap();
    let mut parts = 0;
    for chunk in data.chunks(part_size) {
        parts += 1;
        std::fs::write(format!("{path}.{parts:03}"), chunk).unwrap();
    }
    std::fs::remove_file(path).unwrap();
    parts
}

// An archive opened from elsewhere extracts as soon as its folder's page
// opens, before the listing is done, and ends with what it held selected.
#[test]
fn extracts_archive_by_path_and_selects_result() {
    let event_loop = event_loop();
    if !have("bsdtar") {
        eprintln!("skipped: no bsdtar to write archives with");
        return;
    }
    let Some(_session) = Session::with_daemon(&event_loop) else { return };
    OperationsClient::instance();

    let directory = Directory::new();
    assert!(write_archive(&directory.file_path("bundle.zip"), "zip", &[("demo/a.txt", b"alpha")], None, None));
    assert!(write_file(&directory.file_path("notes.txt"), "text\n"));
    assert!(FolderModel::is_archive_file(&directory.file_path("bundle.zip")));
    assert!(!FolderModel::is_archive_file(&directory.file_path("notes.txt")));
    assert!(!FolderModel::is_archive_file(&directory.path()));

    let folder = FolderModel::new(None, false);
    folder.set_url(&directory.path());
    folder.extract_archive(&directory.file_path("bundle.zip"));
    assert!(folder.archive_busy());
    assert!(run_until(&event_loop, || !folder.archive_busy(), 10000));
    assert!(run_until(&event_loop, || !folder.selected_rows().is_empty(), 5000));
    assert_eq!(folder.selected_urls(), vec![url(&directory.file_path("demo"))]);
    assert_eq!(std::fs::read_to_string(directory.file_path("demo/a.txt")).unwrap(), "alpha");
}

// Opening any part of a split archive extracts the whole of it; an encrypted
// one asks until the password fits.
#[test]
fn extracts_split_and_encrypted_archives() {
    let event_loop = event_loop();
    if !have("bsdtar") {
        eprintln!("skipped: no bsdtar to write archives with");
        return;
    }
    let Some(_session) = Session::with_daemon(&event_loop) else { return };
    OperationsClient::instance();

    let directory = Directory::new();
    let payload = noise(300 * 1024);
    assert!(write_archive(&directory.file_path("data.7z"), "7zip", &[("noise.bin", &payload)], None, None));
    assert_eq!(split_file(&directory.file_path("data.7z"), 128 * 1024), 3);
    assert!(write_archive(
        &directory.file_path("secret.zip"),
        "zip",
        &[("a.txt", b"alpha")],
        Some("zip:encryption=aes256"),
        Some("right")
    ));

    let folder = FolderModel::new(None, false);
    folder.set_url(&directory.path());
    assert!(run_until(&event_loop, || ready(&folder) && folder.count() == 4, 5000));
    let open = |name: &str| {
        let listed = names(&folder);
        let found = listed.iter().position(|listed| listed == name).expect("the file is listed");
        folder.clear_selection();
        folder.set_selected(found as i32);
        folder.open_selected();
        assert!(folder.archive_busy());
    };

    open("data.7z.002");
    assert!(run_until(&event_loop, || !folder.archive_busy(), 10000));
    assert!(std::fs::read(directory.file_path("noise.bin")).unwrap() == payload);

    open("secret.zip");
    assert!(run_until(&event_loop, || folder.archive_password_id() != 0, 5000));
    let first = folder.archive_password_id();
    assert!(!folder.archive_password_retry());
    assert_eq!(folder.archive_source_name(), "secret.zip");
    folder.answer_archive_password(first, "wrong");
    assert!(run_until(&event_loop, || folder.archive_password_id() != 0 && folder.archive_password_id() != first, 5000));
    assert!(folder.archive_password_retry());
    folder.answer_archive_password(folder.archive_password_id(), "right");
    assert!(run_until(&event_loop, || !folder.archive_busy(), 10000));
    assert_eq!(std::fs::read_to_string(directory.file_path("a.txt")).unwrap(), "alpha");
}

#[test]
fn recount_keeps_the_known_count() {
    let event_loop = event_loop();
    let directory = Directory::new();
    write_file(&directory.file_path("a.txt"), "text\n");
    write_file(&directory.file_path("b.txt"), "text\n");

    let cache = FolderSizeCache::new();
    let announced = Rc::new(RefCell::new(0));
    let counter = announced.clone();
    let _subscription = cache.ready.connect(move |_| *counter.borrow_mut() += 1);
    assert_eq!(cache.count(&directory.path()), -1);
    assert!(run_until(&event_loop, || *announced.borrow() == 1, 5000));
    assert_eq!(cache.count(&directory.path()), 2);

    write_file(&directory.file_path("c.txt"), "text\n");
    cache.clear();
    assert_eq!(cache.count(&directory.path()), 2);
    assert!(run_until(&event_loop, || *announced.borrow() == 2, 5000));
    assert_eq!(cache.count(&directory.path()), 3);

    cache.reset();
    assert_eq!(cache.count(&directory.path()), -1);
}
