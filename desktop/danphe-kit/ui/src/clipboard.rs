// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The session's clipboard and primary selection (what selecting text sets
//! and a middle click pastes). Setting one makes this program its owner
//! until another one sets it. Without a compositor connection both stay
//! within the process.

use std::cell::RefCell;

use danphe_base::Signal;

use crate::application::Application;
use crate::wayland::selection::TEXT_MIME_TYPES;

pub use crate::wayland::connection::ClipboardMode;

/// Data in several MIME types, kept in the order set.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MimeData {
    formats: Vec<(String, Vec<u8>)>,
}

impl MimeData {
    pub fn new() -> MimeData {
        MimeData::default()
    }

    /// Replaces the bytes of a type already set.
    pub fn set_data(&mut self, mime_type: &str, bytes: impl Into<Vec<u8>>) {
        let bytes = bytes.into();
        if let Some((_, data)) = self.formats.iter_mut().find(|(mime, _)| mime == mime_type) {
            *data = bytes;
            return;
        }
        self.formats.push((mime_type.to_owned(), bytes));
    }

    /// None when the type is not set.
    pub fn data(&self, mime_type: &str) -> Option<&[u8]> {
        self.formats.iter().find(|(mime, _)| mime == mime_type).map(|(_, data)| &data[..])
    }

    pub fn has_format(&self, mime_type: &str) -> bool {
        self.data(mime_type).is_some()
    }

    /// In the order set.
    pub fn formats(&self) -> Vec<String> {
        self.formats.iter().map(|(mime, _)| mime.clone()).collect()
    }

    pub fn is_empty(&self) -> bool {
        self.formats.is_empty()
    }

    /// As "text/plain;charset=utf-8"; offered under the other text types too.
    pub fn set_text(&mut self, text: &str) {
        self.set_data(TEXT_MIME_TYPES[0], text.as_bytes());
    }

    /// The first text type set, in the text types' order of preference.
    pub fn text(&self) -> Option<String> {
        self.text_bytes().map(|bytes| String::from_utf8_lossy(bytes).into_owned())
    }

    pub(crate) fn text_bytes(&self) -> Option<&[u8]> {
        TEXT_MIME_TYPES.iter().find_map(|mime| self.data(mime))
    }

    /// As "text/uri-list": one URL per line, CRLF ended.
    pub fn set_urls(&mut self, urls: &[String]) {
        let mut list = String::new();
        for url in urls {
            list.push_str(url);
            list.push_str("\r\n");
        }
        self.set_data("text/uri-list", list);
    }

    /// The "text/uri-list" lines, comments and blank lines left out.
    pub fn urls(&self) -> Vec<String> {
        let Some(list) = self.data("text/uri-list") else { return Vec::new() };
        let list = String::from_utf8_lossy(list);
        list.split('\n')
            .map(|line| line.strip_suffix('\r').unwrap_or(line))
            .filter(|line| !line.is_empty() && !line.starts_with('#'))
            .map(str::to_owned)
            .collect()
    }

    /// Each type with its bytes, in the order set.
    pub fn entries(&self) -> &[(String, Vec<u8>)] {
        &self.formats
    }
}

pub struct Clipboard;

thread_local! {
    // Without a compositor (tests), both selections stay in the process.
    static HEADLESS: RefCell<[MimeData; 2]> = RefCell::new([MimeData::new(), MimeData::new()]);
    static CHANGED: Signal<ClipboardMode> = Signal::new();
}

fn slot(mode: ClipboardMode) -> usize {
    match mode {
        ClipboardMode::Clipboard => 0,
        ClipboardMode::Selection => 1,
    }
}

fn connection() -> Option<std::rc::Rc<crate::wayland::Connection>> {
    let app = Application::instance()?;
    // A window on the trusted connection may hold the keyboard.
    crate::wayland::connection::with_keyboard_focus().or_else(|| app.try_connection())
}

fn headless() -> bool {
    Application::instance().is_none_or(|app| !app.has_connection())
}

fn post(task: impl FnOnce() + 'static) {
    danphe_base::event_loop::post(task);
}

impl Clipboard {
    /// After the held data changed, this program's own changes included.
    /// Connect within a thread with the kit's loop.
    pub fn changed<R>(with: impl FnOnce(&Signal<ClipboardMode>) -> R) -> R {
        CHANGED.with(with)
    }

    pub(crate) fn emit_changed(mode: ClipboardMode) {
        CHANGED.with(|signal| signal.emit(&mode));
    }

    /// Puts `text` on the clipboard, for this program and others.
    pub fn set_text(text: &str) {
        Clipboard::set_text_in(text, ClipboardMode::Clipboard);
    }

    /// Puts `text` in the selection `mode` names.
    pub fn set_text_in(text: &str, mode: ClipboardMode) {
        let mut data = MimeData::new();
        data.set_text(text);
        Clipboard::set_mime_data(&data, mode);
    }

    /// Several types at once, such as a file copy's "text/uri-list" and
    /// text. Empty data clears.
    pub fn set_mime_data(data: &MimeData, mode: ClipboardMode) {
        if headless() {
            HEADLESS.with(|headless| headless.borrow_mut()[slot(mode)] = data.clone());
            Clipboard::emit_changed(mode);
            return;
        }
        if let Some(connection) = connection() {
            connection.set_selection(mode, data);
        }
    }

    pub fn clear(mode: ClipboardMode) {
        Clipboard::set_mime_data(&MimeData::new(), mode);
    }

    /// What the owner offers now; empty when nothing is held.
    pub fn mime_types(mode: ClipboardMode) -> Vec<String> {
        if headless() {
            return HEADLESS.with(|headless| {
                let held = &headless.borrow()[slot(mode)];
                // As offered on Wayland: text under every text type.
                let mut types = held.formats();
                if held.text_bytes().is_some() {
                    for mime in TEXT_MIME_TYPES {
                        if !types.iter().any(|held| held == mime) {
                            types.push(mime.to_owned());
                        }
                    }
                }
                types
            });
        }
        connection().map(|connection| connection.selection_types(mode)).unwrap_or_default()
    }

    /// Whether the clipboard holds text to paste.
    pub fn has_text() -> bool {
        Clipboard::has_text_in(ClipboardMode::Clipboard)
    }

    pub fn has_text_in(mode: ClipboardMode) -> bool {
        if headless() {
            return HEADLESS.with(|headless| headless.borrow()[slot(mode)].text_bytes().is_some());
        }
        connection().is_some_and(|connection| crate::wayland::selection::text_mime_type(&connection.selection_types(mode)).is_some())
    }

    /// Reads the clipboard's text and hands it to `done` once it has
    /// arrived; nothing is handed over when it holds no text.
    pub fn text(done: impl FnOnce(String) + 'static) {
        Clipboard::text_in(ClipboardMode::Clipboard, done);
    }

    /// [`Clipboard::text`] of the selection `mode` names.
    pub fn text_in(mode: ClipboardMode, done: impl FnOnce(String) + 'static) {
        if headless() {
            if let Some(text) = HEADLESS.with(|headless| headless.borrow()[slot(mode)].text()) {
                done(text);
            }
            return;
        }
        let Some(connection) = connection() else { return };
        let Some(mime) = crate::wayland::selection::text_mime_type(&connection.selection_types(mode)) else { return };
        connection.request_selection(mode, &mime, Box::new(move |bytes| {
            if let Some(bytes) = bytes {
                done(String::from_utf8_lossy(&bytes).into_owned());
            }
        }));
    }

    /// Answers from the event loop, or at once without a compositor; the
    /// text is empty when the clipboard holds none.
    pub fn request_text(mode: ClipboardMode, done: impl FnOnce(String) + 'static) {
        if headless() {
            done(HEADLESS.with(|headless| headless.borrow()[slot(mode)].text()).unwrap_or_default());
            return;
        }
        let connection = connection();
        let mime = connection.as_ref().and_then(|connection| crate::wayland::selection::text_mime_type(&connection.selection_types(mode)));
        let (Some(connection), Some(mime)) = (connection, mime) else {
            post(move || done(String::new()));
            return;
        };
        connection.request_selection(mode, &mime, Box::new(move |bytes| {
            done(bytes.map(|bytes| String::from_utf8_lossy(&bytes).into_owned()).unwrap_or_default());
        }));
    }

    /// The bytes in one type, from the event loop (at once without a
    /// compositor); nothing when the owner offers no such type or failed.
    pub fn request_data(mime_type: &str, mode: ClipboardMode, done: impl FnOnce(Option<Vec<u8>>) + 'static) {
        if headless() {
            let bytes = HEADLESS.with(|headless| {
                let held = &headless.borrow()[slot(mode)];
                match held.data(mime_type) {
                    Some(bytes) => Some(bytes.to_vec()),
                    None if TEXT_MIME_TYPES.contains(&mime_type) => held.text_bytes().map(<[u8]>::to_vec),
                    None => None,
                }
            });
            done(bytes);
            return;
        }
        let Some(connection) = connection() else {
            post(move || done(None));
            return;
        };
        connection.request_selection(mode, mime_type, Box::new(done));
    }

    /// Whether this program set what is held now.
    pub fn owns_data(mode: ClipboardMode) -> bool {
        if headless() {
            return HEADLESS.with(|headless| !headless.borrow()[slot(mode)].is_empty());
        }
        connection().is_some_and(|connection| connection.owns_selection(mode))
    }

    /// False when the compositor has no primary selection.
    pub fn supports_selection() -> bool {
        headless() || connection().is_some_and(|connection| connection.globals().primary_selection_manager.is_some())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mime_data_keeps_types_in_order() {
        let mut data = MimeData::new();
        data.set_data("text/uri-list", "file:///a\r\n");
        data.set_text("a");
        data.set_data("text/uri-list", "file:///b\r\n");
        assert_eq!(data.formats(), ["text/uri-list", "text/plain;charset=utf-8"]);
        assert_eq!(data.data("text/uri-list"), Some(&b"file:///b\r\n"[..]));
        assert_eq!(data.text().as_deref(), Some("a"));
    }

    #[test]
    fn uri_list_skips_comments_and_blank_lines() {
        let mut data = MimeData::new();
        data.set_data("text/uri-list", "# a comment\r\nfile:///one\r\n\r\nfile:///two\nfile:///three");
        assert_eq!(data.urls(), ["file:///one", "file:///two", "file:///three"]);
        let mut written = MimeData::new();
        written.set_urls(&["file:///a".to_owned(), "file:///b".to_owned()]);
        assert_eq!(written.data("text/uri-list"), Some(&b"file:///a\r\nfile:///b\r\n"[..]));
    }

    #[test]
    fn text_under_any_text_type() {
        for mime in TEXT_MIME_TYPES {
            let mut data = MimeData::new();
            data.set_data(mime, "hello");
            assert_eq!(data.text().as_deref(), Some("hello"), "{mime}");
        }
        // The preferred type wins.
        let mut data = MimeData::new();
        data.set_data("TEXT", "old");
        data.set_data("text/plain", "new");
        assert_eq!(data.text().as_deref(), Some("new"));
    }

    #[test]
    fn clipboard_and_selection_are_separate() {
        Clipboard::set_text_in("copied", ClipboardMode::Clipboard);
        Clipboard::set_text_in("selected", ClipboardMode::Selection);
        let got = std::rc::Rc::new(RefCell::new(Vec::new()));
        for mode in [ClipboardMode::Clipboard, ClipboardMode::Selection] {
            let got = got.clone();
            Clipboard::request_text(mode, move |text| got.borrow_mut().push(text));
        }
        assert_eq!(*got.borrow(), ["copied", "selected"]);
        Clipboard::clear(ClipboardMode::Selection);
        assert!(!Clipboard::has_text_in(ClipboardMode::Selection));
        assert!(Clipboard::has_text_in(ClipboardMode::Clipboard));
    }

    #[test]
    fn several_types_and_text_aliases() {
        let mut data = MimeData::new();
        data.set_data("text/uri-list", "file:///x\r\n");
        data.set_text("x");
        Clipboard::set_mime_data(&data, ClipboardMode::Clipboard);
        assert_eq!(
            Clipboard::mime_types(ClipboardMode::Clipboard),
            ["text/uri-list", "text/plain;charset=utf-8", "text/plain", "UTF8_STRING", "STRING", "TEXT"]
        );
        let got = std::rc::Rc::new(RefCell::new(None));
        let slot = got.clone();
        Clipboard::request_data("UTF8_STRING", ClipboardMode::Clipboard, move |bytes| *slot.borrow_mut() = bytes);
        assert_eq!(got.borrow().as_deref(), Some(&b"x"[..]));
        assert!(Clipboard::owns_data(ClipboardMode::Clipboard));
        let missing = std::rc::Rc::new(RefCell::new(Some(Vec::new())));
        let slot = missing.clone();
        Clipboard::request_data("image/png", ClipboardMode::Clipboard, move |bytes| *slot.borrow_mut() = bytes);
        assert_eq!(*missing.borrow(), None);
    }
}
