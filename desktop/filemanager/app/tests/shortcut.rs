// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The keys of the file view: what a page does with them.

mod common;

use std::cell::RefCell;
use std::rc::Rc;

use common::{CountingHost, Directory, find_view, harness, ready, run_until, show_at, url, write_file};
use danphe_filemanager::views::folder_page::{FolderPage, Start};
use danphe_filemanager_core::folder_model::FolderModelHost;
use danphe_ui::event::{CONTROL, NO_MODIFIER, SHIFT};
use danphe_ui::shortcut_convention::{command_keys, set_command_keys_for_test};
use danphe_ui::test_input::TestInput;
use danphe_ui::{View, Window, keys};

fn press(page: &FolderPage, key: u32, modifiers: u32) -> bool {
    page.view().send_key(&TestInput::key(key, modifiers, ""))
}

fn page_in_window(host: &Rc<dyn FolderModelHost>, folder: &str) -> (Window, Rc<FolderPage>) {
    let window = Window::new();
    window.resize(danphe_ui::SizeF::new(900.0, 580.0));
    let page = FolderPage::new(Some(host), &Start::at(&url(folder)));
    window.set_content_view(page.clone());
    show_at(&window, 900, 580);
    (window, page)
}

// Ctrl and the arrows, brackets and letters of the file view take the folder
// to other places only under the command convention, as plain Backspace
// always does.
#[test]
fn command_keys_work_only_under_the_command_convention() {
    let harness = harness();
    let directory = Directory::new();
    std::fs::create_dir_all(directory.file_path("a/b")).unwrap();
    let a = url(&directory.file_path("a"));
    let b = url(&directory.file_path("a/b"));
    let root = url(&directory.path());

    let host = Rc::new(CountingHost::default());
    let model_host: Rc<dyn FolderModelHost> = host.clone();
    let page = FolderPage::new(Some(&model_host), &Start::at(&b));
    let model = page.model().clone();
    assert!(run_until(&harness.event_loop, || ready(&model), 5000));
    set_command_keys_for_test(false);
    assert!(!command_keys());

    // Under the Ctrl convention Ctrl+Backspace is still Backspace: up a folder.
    press(&page, keys::BACKSPACE, CONTROL);
    assert!(run_until(&harness.event_loop, || model.resolved_url() == a, 5000));

    set_command_keys_for_test(true);
    assert!(command_keys());
    assert!(run_until(&harness.event_loop, || ready(&model), 5000));

    // Command+Backspace deletes, so the folder stays.
    press(&page, keys::BACKSPACE, CONTROL);
    run_until(&harness.event_loop, || false, 100);
    assert_eq!(model.resolved_url(), a);

    press(&page, keys::UP, CONTROL);
    assert!(run_until(&harness.event_loop, || model.resolved_url() == root, 5000));

    press(&page, '[' as u32, CONTROL);
    assert!(run_until(&harness.event_loop, || model.resolved_url() == a, 5000));
    press(&page, ']' as u32, CONTROL);
    assert!(run_until(&harness.event_loop, || model.resolved_url() == root, 5000));

    assert!(run_until(&harness.event_loop, || model.row_for_url(&a) >= 0, 5000));
    model.set_selected(model.row_for_url(&a));
    press(&page, 'i' as u32, CONTROL);
    assert_eq!(host.properties.get(), 1);
    press(&page, keys::DOWN, CONTROL);
    assert!(run_until(&harness.event_loop, || model.resolved_url() == a, 5000));

    let hidden = model.show_hidden_files();
    press(&page, '>' as u32, CONTROL | SHIFT);
    assert_ne!(model.show_hidden_files(), hidden);
    model.set_show_hidden_files(hidden);

    // Plain Backspace still goes up a folder.
    press(&page, keys::BACKSPACE, NO_MODIFIER);
    assert!(run_until(&harness.event_loop, || model.resolved_url() == root, 5000));
    set_command_keys_for_test(false);
}

#[test]
fn f2_renames_the_current_item() {
    let harness = harness();
    let directory = Directory::new();
    write_file(&directory.file_path("notes.txt"), "text\n");
    let host: Rc<dyn FolderModelHost> = Rc::new(CountingHost::default());
    let (window, page) = page_in_window(&host, &directory.path());
    let model = page.model().clone();
    assert!(run_until(&harness.event_loop, || ready(&model) && model.count() == 1, 5000));
    TestInput::layout(&window);
    page.view().set_current_index(0);
    model.set_selected(0);
    TestInput::layout(&window);
    press(&page, 0xffbf, NO_MODIFIER);
    assert!(page.view().is_renaming());
    // It stays open: nothing takes the keys back from it.
    run_until(&harness.event_loop, || false, 300);
    TestInput::layout(&window);
    assert!(page.view().is_renaming());
}

// An item selected without becoming current, as a band selects it, is where the arrow keys start.
#[test]
fn arrow_keys_move_from_the_selection() {
    let harness = harness();
    let directory = Directory::new();
    for name in ["a.txt", "b.txt", "c.txt", "d.txt"] {
        write_file(&directory.file_path(name), "text\n");
    }
    let host: Rc<dyn FolderModelHost> = Rc::new(CountingHost::default());
    let (window, page) = page_in_window(&host, &directory.path());
    let model = page.model().clone();
    assert!(run_until(&harness.event_loop, || ready(&model) && model.count() == 4, 5000));
    TestInput::layout(&window);
    let selected = || {
        let rows = model.selected_rows();
        if rows.len() == 1 { model.item(rows[0]).unwrap().name.clone() } else { String::new() }
    };

    assert_eq!(page.view().current_index(), -1);
    model.update_selection(&[model.row_for_url(&url(&directory.file_path("c.txt")))], false, false);
    press(&page, keys::LEFT, NO_MODIFIER);
    assert_eq!(selected(), "b.txt");

    model.update_selection(&[model.row_for_url(&url(&directory.file_path("d.txt")))], false, false);
    press(&page, keys::LEFT, NO_MODIFIER);
    assert_eq!(selected(), "c.txt");

    model.update_selection(&[0, 1], false, false);
    press(&page, keys::RIGHT, NO_MODIFIER);
    assert_eq!(selected(), "c.txt");
}

// A file that comes in while a name is typed moves the rows; the file renamed stays the one edited.
#[test]
fn rename_follows_its_file_when_rows_move() {
    let harness = harness();
    let directory = Directory::new();
    write_file(&directory.file_path("b.txt"), "text\n");
    let host: Rc<dyn FolderModelHost> = Rc::new(CountingHost::default());
    let (window, page) = page_in_window(&host, &directory.path());
    let model = page.model().clone();
    assert!(run_until(&harness.event_loop, || ready(&model) && model.count() == 1, 5000));
    TestInput::layout(&window);
    page.view().set_current_index(0);
    model.set_selected(0);
    TestInput::layout(&window);
    press(&page, 0xffbf, NO_MODIFIER);
    assert!(page.view().is_renaming());

    write_file(&directory.file_path("a.txt"), "text\n");
    model.refresh();
    assert!(run_until(&harness.event_loop, || model.count() == 2, 5000));
    assert_eq!(model.row_for_url(&url(&directory.file_path("b.txt"))), 1);

    let renamed = Rc::new(RefCell::new(String::new()));
    let _subscription = model.renaming.connect({
        let renamed = renamed.clone();
        move |(from, _)| *renamed.borrow_mut() = from.clone()
    });
    let as_view: Rc<dyn View> = page.view();
    assert!(find_view(&as_view, "renameEditor").is_some());
    let editor = page.view().editor().expect("an editor");
    editor.field().set_text("c.txt");
    editor.commit();
    assert_eq!(*renamed.borrow(), url(&directory.file_path("b.txt")));
}
