// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Copy and paste of text.

use crate::application::Application;

pub struct Clipboard;

impl Clipboard {
    /// Puts `text` on the clipboard, for this program and others.
    pub fn set_text(text: &str) {
        if let Some(app) = Application::instance() {
            app.connection().set_clipboard_text(text);
        }
    }

    /// Whether the clipboard holds text to paste.
    pub fn has_text() -> bool {
        Application::instance().is_some_and(|app| app.connection().clipboard_has_text())
    }

    /// Reads the clipboard's text and hands it to `done` once it has
    /// arrived; nothing is handed over when it holds no text.
    pub fn text(done: impl FnOnce(String) + 'static) {
        if let Some(app) = Application::instance() {
            app.connection().clipboard_text(done);
        }
    }
}
