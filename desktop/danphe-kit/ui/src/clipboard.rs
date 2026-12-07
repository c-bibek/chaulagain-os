// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Copy and paste of text, through the clipboard or the primary selection
//! (what selecting text sets and a middle click pastes).

use crate::application::Application;

pub use crate::wayland::connection::ClipboardMode;

pub struct Clipboard;

thread_local! {
    // Without a compositor (tests), both selections stay in the process.
    static HEADLESS: std::cell::RefCell<[Option<String>; 2]> = const { std::cell::RefCell::new([None, None]) };
}

fn slot(mode: ClipboardMode) -> usize {
    match mode {
        ClipboardMode::Clipboard => 0,
        ClipboardMode::Selection => 1,
    }
}

impl Clipboard {
    /// Puts `text` on the clipboard, for this program and others.
    pub fn set_text(text: &str) {
        Clipboard::set_text_in(text, ClipboardMode::Clipboard);
    }

    /// Puts `text` in the selection `mode` names.
    pub fn set_text_in(text: &str, mode: ClipboardMode) {
        let Some(app) = Application::instance() else {
            HEADLESS.with(|headless| headless.borrow_mut()[slot(mode)] = Some(text.to_owned()));
            return;
        };
        match mode {
            ClipboardMode::Clipboard => app.connection().set_clipboard_text(text),
            ClipboardMode::Selection => app.connection().set_primary_selection_text(text),
        }
    }

    /// Whether the clipboard holds text to paste.
    pub fn has_text() -> bool {
        match Application::instance() {
            Some(app) => app.connection().clipboard_has_text(),
            None => HEADLESS.with(|headless| headless.borrow()[0].is_some()),
        }
    }

    /// Reads the clipboard's text and hands it to `done` once it has
    /// arrived; nothing is handed over when it holds no text.
    pub fn text(done: impl FnOnce(String) + 'static) {
        Clipboard::text_in(ClipboardMode::Clipboard, done);
    }

    /// [`Clipboard::text`] of the selection `mode` names.
    pub fn text_in(mode: ClipboardMode, done: impl FnOnce(String) + 'static) {
        let Some(app) = Application::instance() else {
            if let Some(text) = HEADLESS.with(|headless| headless.borrow()[slot(mode)].clone()) {
                done(text);
            }
            return;
        };
        match mode {
            ClipboardMode::Clipboard => app.connection().clipboard_text(done),
            ClipboardMode::Selection => app.connection().primary_selection_text(done),
        }
    }
}
