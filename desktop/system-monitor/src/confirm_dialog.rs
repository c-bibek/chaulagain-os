// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! A confirmation alert: a title, an explanation and two buttons, the
//! confirming one in the accent colour or, when it destroys something, red.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use danphe_base::Subscription;
use danphe_base::i18n::tr;
use danphe_ui::dialog_window::AlertView;
use danphe_ui::event::{FocusReason, MouseButton, NO_MODIFIER, PointerEvent};
use danphe_ui::popup_glass::{PopupGlass, popup_glass};
use danphe_ui::view::ViewRc;
use danphe_ui::window_controls::DIALOG_HEADER_HEIGHT;
use danphe_ui::{Application, ColorId, Painter, SizeF, Theme, View, ViewCore, Window, WindowHeader, keys, new_view};

struct ConfirmContent {
    core: ViewCore,
    content: Rc<dyn View>,
    header: Option<Rc<WindowHeader>>,
    dark_mode: Cell<Option<bool>>,
}

impl ConfirmContent {
    fn new(content: Rc<dyn View>, controls: bool) -> Rc<ConfirmContent> {
        let header = if controls {
            let header = WindowHeader::new(DIALOG_HEADER_HEIGHT);
            header.set_close_only(true);
            Some(header)
        } else {
            None
        };
        let root = new_view(|core| ConfirmContent {
            core,
            content: content.clone(),
            header: header.clone(),
            dark_mode: Cell::new(None),
        });
        root.core.add_child(content);
        if let Some(header) = header {
            root.core.add_child(header.as_view());
        }
        root
    }
}

impl View for ConfirmContent {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    fn size_hint(&self) -> SizeF {
        self.content.size_hint()
    }

    fn height_for_width(&self, width: f64) -> f64 {
        self.content.height_for_width(width)
    }

    fn accepts_pointer(&self) -> bool {
        true
    }

    fn layout(&self) {
        let bounds = self.core.local_rect();
        self.content.core().set_geometry(bounds);
        if let Some(header) = &self.header {
            header.core().set_geometry(danphe_ui::RectF::new(0.0, 0.0, bounds.width, DIALOG_HEADER_HEIGHT));
        }
        if let Some(window) = self.core.window() {
            if window.background_glass_available() {
                window.set_background_blur(bounds, Theme::with(|theme| theme.window_radius));
            }
        }
    }

    fn paint(&self, _painter: &mut Painter) {
        let Some(window) = self.core.window() else { return };
        if !window.background_glass_available() {
            return;
        }
        let dark_mode = Theme::with(|theme| theme.dark_mode);
        if self.dark_mode.replace(Some(dark_mode)) == Some(dark_mode) {
            return;
        }
        // The menus' glass, its tint thicker: a dialog sits over the middle of
        // the screen, where the backdrop greys a thin one.
        let mut glass = popup_glass(dark_mode);
        glass.tint_alpha = 0.8;
        window.set_background_glass(Some(glass));
    }

    fn pointer_press(&self, event: &PointerEvent) {
        if event.button == MouseButton::Left {
            if let Some(window) = self.core.window() {
                window.start_move();
            }
        }
    }
}

struct Inner {
    parent: Option<Window>,
    title: RefCell<String>,
    text: RefCell<String>,
    confirm: RefCell<String>,
    cancel: RefCell<String>,
    default_confirm: Cell<bool>,
    default_cancel: Cell<bool>,
    destructive: Cell<bool>,
    cancel_visible: Cell<bool>,
    window: RefCell<Option<Window>>,
    alert: RefCell<Option<Rc<AlertView>>>,
    on_accepted: RefCell<Option<Rc<dyn Fn()>>>,
    on_rejected: RefCell<Option<Rc<dyn Fn()>>>,
    _language_changed: RefCell<Option<Subscription>>,
}

#[derive(Clone)]
pub struct ConfirmDialog(Rc<Inner>);

impl ConfirmDialog {
    pub fn new(parent: Option<&Window>, title: &str, text: &str) -> ConfirmDialog {
        let inner = Rc::new(Inner {
            parent: parent.cloned(),
            title: RefCell::new(title.to_owned()),
            text: RefCell::new(text.to_owned()),
            confirm: RefCell::new(tr("Confirm")),
            cancel: RefCell::new(tr("Cancel")),
            default_confirm: Cell::new(true),
            default_cancel: Cell::new(true),
            destructive: Cell::new(false),
            cancel_visible: Cell::new(true),
            window: RefCell::new(None),
            alert: RefCell::new(None),
            on_accepted: RefCell::new(None),
            on_rejected: RefCell::new(None),
            _language_changed: RefCell::new(None),
        });
        let weak: Weak<Inner> = Rc::downgrade(&inner);
        let subscription = Application::instance().map(|app| {
            app.language_changed().connect(move |_| {
                if let Some(inner) = weak.upgrade() {
                    let dialog = ConfirmDialog(inner);
                    let confirm = if dialog.0.default_confirm.get() { tr("Confirm") } else { dialog.0.confirm.borrow().clone() };
                    let cancel = if dialog.0.default_cancel.get() { tr("Cancel") } else { dialog.0.cancel.borrow().clone() };
                    dialog.set_button_texts(&confirm, &cancel);
                }
            })
        });
        *inner._language_changed.borrow_mut() = subscription;
        ConfirmDialog(inner)
    }

    pub fn set_confirm_text(&self, text: &str) {
        self.0.default_confirm.set(false);
        let cancel = self.0.cancel.borrow().clone();
        self.set_button_texts(text, &cancel);
    }

    pub fn set_cancel_text(&self, text: &str) {
        self.0.default_cancel.set(false);
        let confirm = self.0.confirm.borrow().clone();
        self.set_button_texts(&confirm, text);
    }

    pub fn set_button_texts(&self, confirm: &str, cancel: &str) {
        *self.0.confirm.borrow_mut() = confirm.to_owned();
        *self.0.cancel.borrow_mut() = cancel.to_owned();
        let Some(window) = self.window() else { return };
        if let Some(alert) = self.0.alert.borrow().as_ref() {
            alert.confirm().set_text(confirm);
            alert.cancel().set_text(cancel);
        }
        window.resize(SizeF::new(AlertView::WIDTH, 0.0));
    }

    pub fn set_destructive(&self, destructive: bool) {
        self.0.destructive.set(destructive);
    }

    pub fn set_cancel_visible(&self, visible: bool) {
        self.0.cancel_visible.set(visible);
    }

    pub fn set_title(&self, title: &str) {
        *self.0.title.borrow_mut() = title.to_owned();
        if let Some(window) = self.window() {
            window.set_title(title);
        }
        if let Some(alert) = self.0.alert.borrow().as_ref() {
            alert.title().set_text(title);
        }
    }

    pub fn set_text(&self, text: &str) {
        *self.0.text.borrow_mut() = text.to_owned();
        if let Some(alert) = self.0.alert.borrow().as_ref() {
            alert.set_text(text);
        }
    }

    pub fn set_on_accepted(&self, handler: impl Fn() + 'static) {
        *self.0.on_accepted.borrow_mut() = Some(Rc::new(handler));
    }

    pub fn set_on_rejected(&self, handler: impl Fn() + 'static) {
        *self.0.on_rejected.borrow_mut() = Some(Rc::new(handler));
    }

    pub fn window(&self) -> Option<Window> {
        self.0.window.borrow().clone()
    }

    pub fn show(&self) {
        let window = Window::new();
        if window.background_glass_available() {
            PopupGlass::prepare(&window);
        } else {
            window.set_background_color(Some(ColorId::ALERT_BACKGROUND.into()));
        }
        window.set_transient_parent(self.0.parent.as_ref(), true);
        let title = self.0.title.borrow().clone();
        window.set_title(&title);

        let weak = Rc::downgrade(&self.0);
        window.set_on_close_requested(move || {
            if let Some(inner) = weak.upgrade() {
                ConfirmDialog(inner).finish(false);
            }
        });

        let alert = AlertView::new();
        let cancel_visible = self.0.cancel_visible.get();
        if !cancel_visible {
            alert.set_top_inset(DIALOG_HEADER_HEIGHT);
        }
        alert.title().set_text(&title);
        alert.set_text(&self.0.text.borrow());
        alert.set_cancel_visible(cancel_visible);
        let cancel = alert.cancel().clone();
        let confirm = alert.confirm().clone();
        cancel.set_text(&self.0.cancel.borrow());
        confirm.set_text(&self.0.confirm.borrow());
        confirm.set_destructive(self.0.destructive.get());

        let weak = Rc::downgrade(&self.0);
        cancel.set_on_clicked(move || {
            if let Some(inner) = weak.upgrade() {
                ConfirmDialog(inner).finish(false);
            }
        });
        let weak = Rc::downgrade(&self.0);
        confirm.set_on_clicked(move || {
            if let Some(inner) = weak.upgrade() {
                ConfirmDialog(inner).finish(true);
            }
        });

        let weak = Rc::downgrade(&self.0);
        window.add_shortcut(NO_MODIFIER, keys::ESCAPE, move || {
            if let Some(inner) = weak.upgrade() {
                ConfirmDialog(inner).finish(false);
            }
        });
        for key in [keys::RETURN, keys::KEYPAD_ENTER] {
            let weak = Rc::downgrade(&self.0);
            window.add_shortcut(NO_MODIFIER, key, move || {
                if let Some(inner) = weak.upgrade() {
                    ConfirmDialog(inner).finish(true);
                }
            });
        }

        window.set_content_view(ConfirmContent::new(alert.as_view(), !cancel_visible));
        window.resize(SizeF::new(AlertView::WIDTH, 0.0));
        window.set_fits_content_height(true);
        if self.0.destructive.get() && cancel_visible {
            cancel.core().set_focus(FocusReason::Other);
        } else {
            confirm.core().set_focus(FocusReason::Other);
        }
        *self.0.alert.borrow_mut() = Some(alert);
        *self.0.window.borrow_mut() = Some(window.clone());
        window.show();
    }

    pub fn accept(&self) {
        self.finish(true);
    }

    fn finish(&self, accepted: bool) {
        let window = self.0.window.borrow_mut().take();
        *self.0.alert.borrow_mut() = None;
        if let Some(window) = window {
            danphe_base::event_loop::post(move || {
                window.hide();
                drop(window);
            });
        }
        let callback = if accepted { self.0.on_accepted.borrow().clone() } else { self.0.on_rejected.borrow().clone() };
        if let Some(callback) = callback {
            callback();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use danphe_ui::Application;
    use danphe_ui::test_input::TestInput;
    use std::cell::Cell;

    #[test]
    fn confirm_and_escape_invoke_expected_handlers() {
        let _app = Application::new_embedded().unwrap();
        let dialog = ConfirmDialog::new(None, "Quit app?", "Unsaved work may be lost.");
        dialog.set_confirm_text("Quit");
        dialog.set_destructive(true);

        let accepted = Rc::new(Cell::new(0));
        let rejected = Rc::new(Cell::new(0));
        let a = accepted.clone();
        let r = rejected.clone();
        dialog.set_on_accepted(move || a.set(a.get() + 1));
        dialog.set_on_rejected(move || r.set(r.get() + 1));

        dialog.show();
        assert!(dialog.window().unwrap().is_open());
        dialog.accept();
        assert_eq!(accepted.get(), 1);
        assert_eq!(rejected.get(), 0);
        assert!(dialog.window().is_none());

        let dialog2 = ConfirmDialog::new(None, "Force quit?", "Immediate stop.");
        let r2 = rejected.clone();
        dialog2.set_on_rejected(move || r2.set(r2.get() + 1));
        dialog2.show();
        let win = dialog2.window().unwrap();
        TestInput::type_key(&win, keys::ESCAPE, NO_MODIFIER, "");
        assert_eq!(rejected.get(), 1);
        assert!(dialog2.window().is_none());
    }
}
