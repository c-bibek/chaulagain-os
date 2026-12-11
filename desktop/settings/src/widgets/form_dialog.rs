// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The program's own form dialogs (add a user, change a password, add a
//! language, join a network, edit a shortcut): the shared dialog window over
//! the settings window, closed by its Cancel or Done button, or Escape, and
//! a column of content below the title. Its height follows the content
//! unless fixed. A dialog is shown once: after it closes, make a new one.

use std::cell::RefCell;
use std::rc::{Rc, Weak};

use danphe_ui::dialog_window::DialogWindow;
use danphe_ui::event::NO_MODIFIER;
use danphe_ui::view::{Alignment, LayoutHints};
use danphe_ui::{CellLayout, View, Window, keys};

use crate::metrics;

pub struct FormDialog {
    this: Weak<FormDialog>,
    dialog: DialogWindow,
    content: Rc<CellLayout>,
    can_close: RefCell<Option<Rc<dyn Fn() -> bool>>>,
    on_shown: RefCell<Option<Rc<dyn Fn()>>>,
    on_closed: RefCell<Option<Rc<dyn Fn()>>>,
}

impl FormDialog {
    pub fn new(parent: &Window, title: &str, width: f64) -> Rc<FormDialog> {
        let dialog = DialogWindow::new(Some(parent), title, width);
        dialog.set_close_visible(false);
        let content = CellLayout::column();
        content.set_spacing(metrics::DIALOG_SPACING);
        dialog.set_content_view(content.clone());
        let form = Rc::new_cyclic(|this| FormDialog {
            this: this.clone(),
            dialog,
            content,
            can_close: RefCell::new(None),
            on_shown: RefCell::new(None),
            on_closed: RefCell::new(None),
        });
        let weak = form.this.clone();
        form.dialog.set_on_closed(move || {
            let Some(form) = weak.upgrade() else { return };
            let handler = form.on_closed.borrow().clone();
            if let Some(handler) = handler {
                handler();
            }
        });
        if let Some(window) = form.dialog.window() {
            let weak = form.this.clone();
            window.set_on_close_requested(move || {
                if let Some(form) = weak.upgrade() {
                    form.request_close();
                }
            });
            let weak = form.this.clone();
            window.add_shortcut(NO_MODIFIER, keys::ESCAPE, move || {
                if let Some(form) = weak.upgrade() {
                    form.request_close();
                }
            });
        }
        form
    }

    /// `None` once the dialog has closed.
    pub fn window(&self) -> Option<Window> {
        self.dialog.window()
    }

    /// The dialog's column, inside its padding, with the dialog's spacing.
    pub fn content(&self) -> &Rc<CellLayout> {
        &self.content
    }

    pub fn set_title(&self, title: &str) {
        // The title's label goes with the window.
        if self.is_open() {
            self.dialog.set_title(title);
        }
    }

    /// A row of buttons aligned to the right, as the last item of the content.
    pub fn add_button_row(&self) -> Rc<CellLayout> {
        let row = CellLayout::row();
        self.content.core().add_child(row.clone());
        row.set_spacing(metrics::DIALOG_BUTTON_SPACING);
        row.core().set_layout_hints(LayoutHints { horizontal_alignment: Alignment::End, ..LayoutHints::default() });
        row
    }

    /// The whole window's height; lets the content's filling items share the space.
    pub fn set_fixed_height(&self, height: f64) {
        self.dialog.set_height(height);
    }

    pub fn show(&self) {
        if !self.is_open() {
            return;
        }
        self.dialog.show();
        let handler = self.on_shown.borrow().clone();
        if let Some(handler) = handler {
            handler();
        }
    }

    /// Asks `can_close` first, as the close control and Escape do.
    pub fn request_close(&self) {
        let ask = self.can_close.borrow().clone();
        if let Some(ask) = ask {
            if !ask() {
                return;
            }
        }
        self.close();
    }

    /// Closes at once; the window goes once the event being handled is over.
    pub fn close(&self) {
        if !self.is_open() {
            return;
        }
        self.dialog.close();
    }

    pub fn is_open(&self) -> bool {
        self.window().is_some()
    }

    /// Returns false to keep the dialog open, e.g. while waiting for a reply.
    pub fn set_can_close(&self, handler: impl Fn() -> bool + 'static) {
        *self.can_close.borrow_mut() = Some(Rc::new(handler));
    }

    pub fn set_on_shown(&self, handler: impl Fn() + 'static) {
        *self.on_shown.borrow_mut() = Some(Rc::new(handler));
    }

    pub fn set_on_closed(&self, handler: impl Fn() + 'static) {
        *self.on_closed.borrow_mut() = Some(Rc::new(handler));
    }
}
