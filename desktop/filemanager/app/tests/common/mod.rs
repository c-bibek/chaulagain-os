// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! What the window tests share: the models' helpers (a folder of their own,
//! the loop, a bus), a headless application and views found by name.

#![allow(dead_code)]

#[path = "../../../core/tests/common/mod.rs"]
mod models;

use std::rc::Rc;

pub use models::*;

use danphe_base::EventLoop;
use danphe_filemanager_core::file_item::FileItemList;
use danphe_filemanager_core::folder_model::FolderModelHost;
use danphe_filemanager as app;
use danphe_ui::wayland::WindowStates;
use danphe_ui::{Application, Theme, View, Window};

/// A headless application on the test's loop, in the light theme.
pub struct Harness {
    pub event_loop: EventLoop,
    pub app: Application,
}

pub fn harness() -> Harness {
    let event_loop = event_loop();
    let app = Application::new_embedded().expect("an embedded application");
    app::colors::register();
    Theme::set_current(Theme::light());
    Harness { event_loop, app }
}

/// A folder window's host that does nothing.
pub struct WindowHost;

impl app::views::folder_window::FileManagerHost for WindowHost {
    fn open_folder_window(&self, _start: &app::views::folder_page::Start, _from: Option<&Window>) -> Option<Rc<app::views::folder_window::FolderWindow>> {
        None
    }
    fn open_folders(&self, _paths: &[String]) {}
    fn show_properties(&self, _items: &FileItemList, _parent: Option<&Window>) {}
    fn show_open_with(&self, _url: &str, _parent: Option<&Window>) {}
    fn confirm_delete(&self, _urls: &[String], _parent: Option<&Window>) {}
    fn confirm_empty_trash(&self, _parent: Option<&Window>) {}
    fn confirm_launch(&self, _path: &str, _parent: Option<&Window>) {}
    fn window_closed(&self, _window: &Rc<app::views::folder_window::FolderWindow>) {}
}

/// A model host that counts the properties dialogs it was asked for.
#[derive(Default)]
pub struct CountingHost {
    pub properties: std::cell::Cell<i32>,
}

impl FolderModelHost for CountingHost {
    fn open_folders(&self, _paths: &[String]) {}
    fn show_properties(&self, _items: &FileItemList) {
        self.properties.set(self.properties.get() + 1);
    }
    fn show_open_with(&self, _url: &str) {}
    fn confirm_delete(&self, _urls: &[String]) {}
    fn confirm_empty_trash(&self) {}
    fn confirm_launch(&self, _path: &str) {}
    fn notify(&self, _message: &str) {}
}

pub fn find_view(view: &Rc<dyn View>, name: &str) -> Option<Rc<dyn View>> {
    if view.core().name() == name {
        return Some(view.clone());
    }
    for child in view.core().children() {
        if let Some(found) = find_view(&child, name) {
            return Some(found);
        }
    }
    None
}

/// The window shown at a size, as an active window of the compositor.
pub fn show_at(window: &Window, width: i32, height: i32) {
    window.show();
    danphe_ui::test_input::TestInput::configure(window, width, height, danphe_ui::test_input::TestInput::active_states());
    danphe_ui::test_input::TestInput::set_keyboard_focus(window, true);
    danphe_ui::test_input::TestInput::layout(window);
}

pub fn maximized_states() -> WindowStates {
    WindowStates { maximized: true, activated: true, ..WindowStates::default() }
}
