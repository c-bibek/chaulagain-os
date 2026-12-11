// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The browser window's header, menus and what a new language keeps.

mod common;

use std::rc::Rc;

use common::{Directory, WindowHost, find_view, harness, maximized_states, ready, run_until, show_at, url, write_file};
use danphe_filemanager::views::folder_page::Start;
use danphe_filemanager::views::folder_window::{FileManagerHost, FolderWindow, Kind};
use danphe_ui::event::MouseButton;
use danphe_ui::menu::MenuRole;
use danphe_ui::test_input::TestInput;
use danphe_ui::{PointF, SizeF, View, Window};

fn drag_by(window: &Window, from: PointF, delta: PointF) {
    let to = PointF::new(from.x + delta.x, from.y + delta.y);
    TestInput::move_pointer(window, from);
    TestInput::press(window, from, MouseButton::Left);
    TestInput::move_pointer(window, to);
    TestInput::release(window, to, MouseButton::Left);
}

fn folder_window(host: &Rc<dyn FileManagerHost>, start_url: &str) -> Rc<FolderWindow> {
    FolderWindow::new(host, &Start::at(start_url), SizeF::default(), Kind::Browser)
}

// A maximized window still moves from the path bar, as from the rest of the
// header; a click there still opens the editor.
#[test]
fn path_bar_drags_move_the_window() {
    let harness = harness();
    let directory = Directory::new();
    std::fs::create_dir_all(directory.file_path("a/b")).unwrap();
    let start_url = url(&directory.file_path("a/b"));

    let host: Rc<dyn FileManagerHost> = Rc::new(WindowHost);
    let folder_window = folder_window(&host, &start_url);
    let window = folder_window.window().clone();
    folder_window.show();
    let model = folder_window.current_page().unwrap().model().clone();
    assert!(run_until(&harness.event_loop, || ready(&model), 5000));
    show_at(&window, 1280, 800);
    TestInput::configure(&window, 1280, 800, maximized_states());
    TestInput::layout(&window);
    assert!(window.states().maximized);

    let root = window.content_view().unwrap();
    let path_bar = find_view(&root, "pathBar").expect("the path bar");
    let editor = find_view(&root, "pathEditor").expect("the path editor");
    let middle = path_bar.core().geometry().height / 2.0;
    let empty = path_bar.core().map_to_window(PointF::new(path_bar.core().geometry().width - 10.0, middle));
    let crumb = path_bar.core().map_to_window(PointF::new(20.0, middle));

    drag_by(&window, empty, PointF::new(0.0, 20.0));
    assert_eq!(TestInput::move_requests(&window), 1);
    TestInput::layout(&window);
    assert!(!editor.core().is_visible());

    drag_by(&window, crumb, PointF::new(30.0, 0.0));
    assert_eq!(TestInput::move_requests(&window), 2);
    run_until(&harness.event_loop, || false, 100);
    assert_eq!(folder_window.current_page().unwrap().current_url(), directory.file_path("a/b"));

    TestInput::click(&window, empty, MouseButton::Left);
    TestInput::layout(&window);
    assert!(editor.core().is_visible());
    assert_eq!(TestInput::move_requests(&window), 2);
}

// A window can go in the turn its tabs changed: what the tab bar left for the
// next turn must not reach it.
#[test]
fn window_goes_right_after_its_tabs_change() {
    let harness = harness();
    let directory = Directory::new();
    let start_url = url(&directory.path());

    let host: Rc<dyn FileManagerHost> = Rc::new(WindowHost);
    let folder_window = folder_window(&host, &start_url);
    folder_window.show();
    run_until(&harness.event_loop, || false, 50);

    folder_window.open_tab(&start_url);
    assert_eq!(folder_window.tab_count(), 2);
    drop(folder_window);
    run_until(&harness.event_loop, || false, 50);
}

#[test]
fn window_shows_its_menus_in_the_menu_bar() {
    let harness = harness();
    let directory = Directory::new();

    let host: Rc<dyn FileManagerHost> = Rc::new(WindowHost);
    let folder_window = folder_window(&host, &url(&directory.path()));
    folder_window.show();
    run_until(&harness.event_loop, || false, 50);

    let menu = folder_window.window().main_menu().expect("a menu bar");
    let roles =
        [MenuRole::Application, MenuRole::None, MenuRole::None, MenuRole::None, MenuRole::None, MenuRole::Windows];
    for (i, role) in roles.iter().enumerate() {
        let submenu = menu.submenu(i).unwrap_or_else(|| panic!("menu {i}"));
        assert_eq!(submenu.role(), *role, "{i}");
    }
    assert!(menu.submenu(roles.len()).is_none());
    let root = folder_window.window().content_view().unwrap();
    assert!(find_view(&root, "optionsButton").is_none());

    // Opening a menu fills its rows from the folder's actions.
    let file = menu.submenu(1).unwrap();
    file.about_to_show();
    drop(folder_window);
    run_until(&harness.event_loop, || false, 50);
}

// A new session language takes the text again where the user was: the tabs,
// the folder and its history, the selection and an open rename with its text.
#[test]
fn language_change_keeps_where_the_user_was() {
    let harness = harness();
    let directory = Directory::new();
    std::fs::create_dir_all(directory.file_path("a")).unwrap();
    assert!(write_file(&directory.file_path("a/notes.txt"), "text\n"));
    assert!(write_file(&directory.file_path("a/other.txt"), "text\n"));
    let other = url(&directory.file_path("a/other.txt"));
    let start_url = url(&directory.path());

    let host: Rc<dyn FileManagerHost> = Rc::new(WindowHost);
    let folder_window = folder_window(&host, &start_url);
    let window = folder_window.window().clone();
    folder_window.show();
    show_at(&window, 900, 580);
    folder_window.open_tab(&start_url);
    folder_window.set_current_tab(0);
    let page = folder_window.current_page().unwrap();
    let model = page.model().clone();
    page.open_url(&directory.file_path("a"));
    assert!(run_until(&harness.event_loop, || ready(&model) && model.count() == 2, 5000));
    TestInput::layout(&window);
    let row = model.row_for_url(&other);
    assert!(row >= 0);
    let view = page.view();
    view.set_current_index(row);
    model.set_selected(row);
    TestInput::layout(&window);
    view.rename();
    assert!(view.is_renaming());
    let as_view: Rc<dyn View> = view.clone();
    assert!(find_view(&as_view, "renameEditor").is_some());
    let editor = view.editor().expect("an editor");
    editor.field().set_text("draft.txt");

    harness.app.language_changed().fire();
    run_until(&harness.event_loop, || false, 100);
    assert!(run_until(&harness.event_loop, || ready(&model), 5000));
    TestInput::layout(&window);

    assert_eq!(folder_window.tab_count(), 2);
    assert_eq!(folder_window.current_tab(), 0);
    assert!(Rc::ptr_eq(&folder_window.current_page().unwrap(), &page));
    assert_eq!(page.current_url(), directory.file_path("a"));
    assert!(model.can_go_back());
    assert_eq!(model.count(), 2);
    assert_eq!(model.selected_urls(), vec![other]);
    assert!(Rc::ptr_eq(&page.view(), &view));
    assert!(view.is_renaming());
    assert!(Rc::ptr_eq(&view.editor().unwrap(), &editor));
    assert_eq!(editor.field().text(), "draft.txt");
}
