// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The Calculator's window: the history and the expression over the
//! keypad, a fixed size, with its menus and keyboard.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::{Rc, Weak};

use danphe_base::Subscription;
use danphe_base::i18n::tr;
use danphe_calculator_engine::Calculator;
use danphe_ui::about_dialog::AboutDialog;
use danphe_ui::clipboard::Clipboard;
use danphe_ui::event::{ALT, CONTROL, FocusReason, KeyEvent, SUPER};
use danphe_ui::menu::{Menu, MenuRole};
use danphe_ui::window_header::WindowHeader;
use danphe_ui::{Application, RectF, SizeF, Theme, View, ViewCore, Window, keys, new_view};

use crate::colors;
use crate::expression::ExpressionField;
use crate::history::{HistoryView, VISIBLE_ROWS};
use crate::keypad::{BACKSPACE, CLEAR, Keypad};

pub const HEADER_HEIGHT: f64 = 40.0;
pub const WIDTH: f64 = 280.0;
pub const EXPRESSION_HEIGHT: f64 = 40.0;

/// The keypad key a keyboard key stands for.
fn keypad_key(event: &KeyEvent) -> Option<&'static str> {
    if event.modifiers & (CONTROL | ALT | SUPER) != 0 {
        return None;
    }
    match event.key {
        keys::RETURN | keys::KEYPAD_ENTER => return Some("="),
        keys::BACKSPACE => return Some(BACKSPACE),
        keys::ESCAPE | keys::DELETE => return Some(CLEAR),
        _ => {}
    }
    Some(match event.text.as_str() {
        "0" => "0",
        "1" => "1",
        "2" => "2",
        "3" => "3",
        "4" => "4",
        "5" => "5",
        "6" => "6",
        "7" => "7",
        "8" => "8",
        "9" => "9",
        "." | "," => ".",
        "*" | "x" | "X" => "×",
        "/" => "÷",
        "-" => "−",
        "+" => "+",
        "%" => "%",
        "=" => "=",
        _ => return None,
    })
}

/// The keypad key a character of pasted text stands for; the rest, commas
/// among them as thousands separators usually are, is skipped.
fn pasted_key(character: char) -> Option<&'static str> {
    Some(match character {
        '0' => "0",
        '1' => "1",
        '2' => "2",
        '3' => "3",
        '4' => "4",
        '5' => "5",
        '6' => "6",
        '7' => "7",
        '8' => "8",
        '9' => "9",
        '.' => ".",
        '+' => "+",
        '-' | '−' => "−",
        '*' | 'x' | 'X' | '×' => "×",
        '/' | '÷' => "÷",
        '%' => "%",
        _ => return None,
    })
}

// The physical key when known, so the release finds the press under any
// layout or modifier.
fn held_key_id(event: &KeyEvent) -> u64 {
    if event.keycode != 0 { event.keycode as u64 } else { (1u64 << 32) | event.key as u64 }
}

struct Root {
    core: ViewCore,
    header: Rc<WindowHeader>,
    history: Rc<danphe_ui::scroll_view::ScrollView>,
    expression: Rc<ExpressionField>,
    keypad: Rc<Keypad>,
    owner: RefCell<Weak<Inner>>,
}

impl View for Root {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    fn accepts_focus(&self) -> bool {
        true
    }

    fn key_press(&self, event: &KeyEvent) -> bool {
        self.owner.borrow().upgrade().is_some_and(|inner| inner.key_press(event))
    }

    fn key_release(&self, event: &KeyEvent) -> bool {
        self.owner.borrow().upgrade().is_some_and(|inner| inner.key_release(event))
    }

    fn layout(&self) {
        let geometry = self.core.geometry();
        let width = geometry.width;
        let height = (geometry.height - HEADER_HEIGHT).max(0.0);
        let keys = height.min(Keypad::fitting_height(width));
        let display = height - keys;
        self.header.core().set_geometry(RectF::new(0.0, 0.0, width, HEADER_HEIGHT));
        self.history.core().set_geometry(RectF::new(0.0, HEADER_HEIGHT, width, (display - EXPRESSION_HEIGHT).max(0.0)));
        self.expression.core().set_geometry(RectF::new(0.0, HEADER_HEIGHT + display - EXPRESSION_HEIGHT, width, EXPRESSION_HEIGHT));
        self.keypad.core().set_geometry(RectF::new(0.0, HEADER_HEIGHT + display, width, keys));
        if let Some(window) = self.core.window() {
            window.set_background_blur(self.core.local_rect(), Theme::with(|theme| theme.window_radius));
        }
    }
}

struct Inner {
    calculator: RefCell<Calculator>,
    window: Window,
    root: Rc<Root>,
    history: HistoryView,
    main_menu: RefCell<Option<Menu>>,
    about: RefCell<Option<AboutDialog>>,
    // The keypad keys held down from the keyboard, by the keyboard key.
    held: RefCell<BTreeMap<u64, String>>,
    language_changed: RefCell<Option<Subscription>>,
    active_changed: RefCell<Option<Subscription>>,
}

/// The Calculator's window. Cheap to clone.
#[derive(Clone)]
pub struct CalculatorWindow(Rc<Inner>);

impl CalculatorWindow {
    /// Fixed: the history's visible rows, the expression and the keypad at the width.
    pub fn size() -> SizeF {
        let history = VISIBLE_ROWS as f64 * HistoryView::row_height();
        SizeF::new(WIDTH, (HEADER_HEIGHT + history + EXPRESSION_HEIGHT + Keypad::fitting_height(WIDTH)).ceil())
    }

    pub fn new() -> CalculatorWindow {
        let window = Window::new();
        let size = CalculatorWindow::size();
        window.resize(size);
        window.set_minimum_size(size);
        window.set_maximum_size(size);
        window.set_user_resizable(false);
        window.set_background_color(Some(colors::WINDOW_BACKGROUND.into()));

        let header = WindowHeader::new(HEADER_HEIGHT);
        header.set_maximize_enabled(false);
        let history = HistoryView::new();
        let expression = ExpressionField::new();
        let keypad = Keypad::new();
        let root = new_view(|core| Root {
            core,
            header: header.clone(),
            history: history.view(),
            expression: expression.clone(),
            keypad: keypad.clone(),
            owner: RefCell::new(Weak::new()),
        });
        root.core.add_child(header);
        root.core.add_child(history.view());
        root.core.add_child(expression);
        root.core.add_child(keypad.clone());
        window.set_content_view(root.clone());

        let inner = Rc::new(Inner {
            calculator: RefCell::new(Calculator::new()),
            window: window.clone(),
            root: root.clone(),
            history,
            main_menu: RefCell::new(None),
            about: RefCell::new(None),
            held: RefCell::new(BTreeMap::new()),
            language_changed: RefCell::new(None),
            active_changed: RefCell::new(None),
        });
        *root.owner.borrow_mut() = Rc::downgrade(&inner);

        let weak = Rc::downgrade(&inner);
        keypad.set_on_pressed(move |key| {
            if let Some(inner) = weak.upgrade() {
                inner.press(key);
            }
        });
        // A key let go in another window never comes back as a release here.
        let weak = Rc::downgrade(&inner);
        *inner.active_changed.borrow_mut() = Some(window.active_changed().connect(move |_| {
            if let Some(inner) = weak.upgrade() {
                if !inner.window.is_active() {
                    inner.release_keys();
                }
                inner.root.keypad.core().request_paint();
            }
        }));
        root.core.set_focus(FocusReason::Other);

        // The main menu's key equivalents.
        window.add_shortcut(CONTROL, keys::letter('q'), || {
            if let Some(app) = Application::instance() {
                app.quit(0);
            }
        });
        let weak = Rc::downgrade(&inner);
        window.add_shortcut(CONTROL, keys::letter('c'), move || {
            if let Some(inner) = weak.upgrade() {
                inner.copy();
            }
        });
        let weak = Rc::downgrade(&inner);
        window.add_shortcut(CONTROL, keys::letter('v'), move || {
            if let Some(inner) = weak.upgrade() {
                inner.paste_clipboard();
            }
        });

        inner.retranslate();
        if let Some(app) = Application::instance() {
            let weak = Rc::downgrade(&inner);
            *inner.language_changed.borrow_mut() = Some(app.language_changed().connect(move |_| {
                if let Some(inner) = weak.upgrade() {
                    inner.retranslate();
                }
            }));
        }
        inner.update();
        CalculatorWindow(inner)
    }

    pub fn window(&self) -> &Window {
        &self.0.window
    }
}

impl Inner {
    fn press(&self, key: &str) {
        self.calculator.borrow_mut().press(key);
        self.update();
        // A click on the keypad keeps the keyboard here.
        self.root.core.set_focus(FocusReason::Other);
    }

    /// The expression as shown, to the clipboard.
    fn copy(&self) {
        let expression = self.calculator.borrow().expression().to_owned();
        if !expression.is_empty() {
            Clipboard::set_text(&expression);
        }
    }

    /// Text as if typed: the characters the keypad has, by the same rules.
    fn paste(&self, text: &str) {
        {
            let mut calculator = self.calculator.borrow_mut();
            for key in text.chars().filter_map(pasted_key) {
                calculator.press(key);
            }
        }
        self.update();
    }

    fn paste_clipboard(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        Clipboard::text(move |text| {
            if let Some(inner) = weak.upgrade() {
                inner.paste(&text);
            }
        });
    }

    fn clear_history(&self) {
        self.calculator.borrow_mut().clear_history();
        self.update();
    }

    // After the expression or the history changed.
    fn update(&self) {
        let calculator = self.calculator.borrow();
        let expression = calculator.expression();
        self.root.expression.set_text(expression);
        if self.history.count() != calculator.history().len() {
            self.history.set_entries(calculator.history());
        }
        // C clears the expression; AC, on an empty one, the history.
        if let Some(clear) = self.root.keypad.button(CLEAR) {
            clear.set_text(if expression.is_empty() { "AC" } else { "C" });
        }
    }

    fn key_press(&self, event: &KeyEvent) -> bool {
        let id = held_key_id(event);
        if event.repeat {
            // Only a held backspace repeats; the other keys count once.
            let held = self.held.borrow().get(&id).cloned();
            return match held {
                Some(key) => {
                    if key == BACKSPACE {
                        self.press(&key);
                    }
                    true
                }
                None => false,
            };
        }
        let Some(key) = keypad_key(event) else { return false };
        let Some(button) = self.root.keypad.button(key) else { return false };
        self.held.borrow_mut().insert(id, key.to_owned());
        button.set_key_down(true);
        self.press(key);
        true
    }

    fn key_release(&self, event: &KeyEvent) -> bool {
        let Some(key) = self.held.borrow_mut().remove(&held_key_id(event)) else { return false };
        // Another keyboard key may still hold the same button, as Return and the keypad's Enter do.
        if self.held.borrow().values().any(|other| *other == key) {
            return true;
        }
        if let Some(button) = self.root.keypad.button(&key) {
            button.set_key_down(false);
        }
        true
    }

    fn release_keys(&self) {
        let held = std::mem::take(&mut *self.held.borrow_mut());
        for key in held.values() {
            if let Some(button) = self.root.keypad.button(key) {
                button.set_key_down(false);
            }
        }
    }

    fn build_main_menu(self: &Rc<Self>) {
        self.window.set_main_menu(None);
        let menu = Menu::new();

        let application = menu.add_submenu(&tr("Calculator"));
        application.set_role(MenuRole::Application);
        let weak = Rc::downgrade(self);
        application.add_item(&tr("About Calculator"), move || {
            if let Some(inner) = weak.upgrade() {
                inner.open_about();
            }
        });
        application.add_separator();
        let window = self.window.clone();
        application.add_item(&tr("Hide Calculator"), move || window.hide_application());
        application.add_separator();
        let quit = application.add_item(&tr("Quit Calculator"), || {
            if let Some(app) = Application::instance() {
                app.quit(0);
            }
        });
        application.set_item_key_equivalent(quit, "q", CONTROL);

        let edit = menu.add_submenu(&tr("Edit"));
        let weak = Rc::downgrade(self);
        let copy = edit.add_item(&tr("Copy"), move || {
            if let Some(inner) = weak.upgrade() {
                inner.copy();
            }
        });
        edit.set_item_key_equivalent(copy, "c", CONTROL);
        let weak = Rc::downgrade(self);
        let paste = edit.add_item(&tr("Paste"), move || {
            if let Some(inner) = weak.upgrade() {
                inner.paste_clipboard();
            }
        });
        edit.set_item_key_equivalent(paste, "v", CONTROL);
        edit.add_separator();
        let weak = Rc::downgrade(self);
        let clear = edit.add_item(&tr("Clear History"), move || {
            if let Some(inner) = weak.upgrade() {
                inner.clear_history();
            }
        });
        let (weak, edit_menu) = (Rc::downgrade(self), edit.clone());
        edit.set_on_about_to_show(move || {
            let Some(inner) = weak.upgrade() else { return };
            let calculator = inner.calculator.borrow();
            edit_menu.set_item_enabled(copy, !calculator.expression().is_empty());
            edit_menu.set_item_enabled(paste, Clipboard::has_text());
            edit_menu.set_item_enabled(clear, !calculator.history().is_empty());
        });

        let windows = menu.add_submenu(&tr("Window"));
        windows.set_role(MenuRole::Windows);
        let window = self.window.clone();
        windows.add_item(&tr("Minimize"), move || window.minimize());

        self.window.set_main_menu(Some(&menu));
        *self.main_menu.borrow_mut() = Some(menu);
    }

    fn open_about(&self) {
        let about = self.about.borrow_mut().get_or_insert_with(|| {
            let about = AboutDialog::new(&self.window);
            about.set_name(&tr("Calculator"));
            about.set_description(&tr("A simple calculator"));
            about.set_icon_source("accessories-calculator");
            about
        }).clone();
        about.show();
    }

    // The menu and an open About window are made again in the new language.
    fn retranslate(self: &Rc<Self>) {
        self.window.set_title(&tr("Calculator"));
        self.build_main_menu();
        let about = self.about.borrow_mut().take();
        if let Some(about) = about {
            let shown = about.is_shown();
            about.close();
            if shown {
                self.open_about();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(text: &str, key: u32, modifiers: u32) -> KeyEvent {
        KeyEvent { key, keycode: 0, text: text.into(), modifiers, repeat: false }
    }

    #[test]
    fn keyboard_keys_stand_for_keypad_keys() {
        assert_eq!(keypad_key(&key("7", '7' as u32, 0)), Some("7"));
        assert_eq!(keypad_key(&key(",", ',' as u32, 0)), Some("."));
        assert_eq!(keypad_key(&key("*", '*' as u32, 0)), Some("×"));
        assert_eq!(keypad_key(&key("x", 'x' as u32, 0)), Some("×"));
        assert_eq!(keypad_key(&key("/", '/' as u32, 0)), Some("÷"));
        assert_eq!(keypad_key(&key("-", '-' as u32, 0)), Some("−"));
        assert_eq!(keypad_key(&key("", keys::RETURN, 0)), Some("="));
        assert_eq!(keypad_key(&key("", keys::KEYPAD_ENTER, 0)), Some("="));
        assert_eq!(keypad_key(&key("", keys::BACKSPACE, 0)), Some(BACKSPACE));
        assert_eq!(keypad_key(&key("", keys::ESCAPE, 0)), Some(CLEAR));
        assert_eq!(keypad_key(&key("", keys::DELETE, 0)), Some(CLEAR));
        assert_eq!(keypad_key(&key("c", 'c' as u32, CONTROL)), None);
        assert_eq!(keypad_key(&key("a", 'a' as u32, 0)), None);
    }

    #[test]
    fn pasted_text_keeps_the_keypad_characters() {
        let keys: Vec<_> = "1,234.5 × 2 - 3".chars().filter_map(pasted_key).collect();
        assert_eq!(keys, ["1", "2", "3", "4", ".", "5", "×", "2", "−", "3"]);
    }
}
