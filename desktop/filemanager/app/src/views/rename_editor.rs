// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The name edited in place over an item's label, in a highlighted rounded
//! frame; Return or Tab keeps it, Escape drops it, and a name that cannot be
//! used says why.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use danphe_base::i18n::tr;
use danphe_base::strings::trimmed;
use danphe_ui::geometry::Margins;
use danphe_ui::painter::{Corners, RoundedShape};
use danphe_ui::text_area::{HorizontalAlignment, WrapMode};
use danphe_ui::view::new_view_cyclic;
use danphe_ui::{Color, Painter, RectF, TextArea, Theme, View, ViewCore, keys};

use crate::style;

const PADDING: f64 = 4.0;

pub struct RenameEditor {
    core: ViewCore,
    original: String,
    selection_end: i32,
    centered: bool,
    finishing: Cell<bool>,
    error: RefCell<String>,
    label: Cell<RectF>,
    view_width: Cell<f64>,
    field: Rc<TextArea>,
    on_submitted: RefCell<Option<Rc<dyn Fn(&str)>>>,
    on_finished: RefCell<Option<Rc<dyn Fn()>>>,
}

impl RenameEditor {
    /// `selection_end` is the byte offset the first selection ends at: before
    /// the extension.
    pub fn new(name: &str, selection_end: i32, centered: bool) -> Rc<RenameEditor> {
        let field = TextArea::new("");
        field.set_frame_visible(false);
        field.set_padding(Margins::new(PADDING, PADDING, PADDING, PADDING));
        field.set_wrap_mode(if centered { WrapMode::Wrap } else { WrapMode::NoWrap });
        field.set_horizontal_alignment(if centered { HorizontalAlignment::Center } else { HorizontalAlignment::Left });
        field.set_vertically_centered(true);
        field.set_selection_colors(None, Some(Color::rgb(0xffffff)));
        field.set_persistent_selection(true);
        let editor = new_view_cyclic(|core, this: &Weak<RenameEditor>| {
            let weak = this.clone();
            field.set_key_filter(move |event| {
                let Some(editor) = weak.upgrade() else { return false };
                if event.key == keys::RETURN || event.key == keys::KEYPAD_ENTER {
                    // Return while composing belongs to the input method.
                    if field_preedit_empty(&editor.field) {
                        editor.commit();
                    }
                    return true;
                }
                if event.key == keys::ESCAPE {
                    editor.cancel();
                    return true;
                }
                if event.key == keys::TAB || event.key == style::key::BACKTAB {
                    editor.commit();
                    return true;
                }
                false
            });
            RenameEditor {
                core,
                original: name.to_owned(),
                selection_end,
                centered,
                finishing: Cell::new(false),
                error: RefCell::new(String::new()),
                label: Cell::new(RectF::default()),
                view_width: Cell::new(0.0),
                field: field.clone(),
                on_submitted: RefCell::new(None),
                on_finished: RefCell::new(None),
            }
        });
        editor.core.set_name("renameEditor");
        editor.core.add_child(editor.field.clone());
        let weak = Rc::downgrade(&editor);
        editor.field.set_on_text_changed(move || {
            let Some(editor) = weak.upgrade() else { return };
            if !editor.error.borrow().is_empty() {
                editor.set_error("");
            }
            editor.place();
        });
        editor
    }

    pub fn field(&self) -> &Rc<TextArea> {
        &self.field
    }

    pub fn set_on_submitted(&self, handler: impl Fn(&str) + 'static) {
        *self.on_submitted.borrow_mut() = Some(Rc::new(handler));
    }

    pub fn set_on_finished(&self, handler: impl Fn() + 'static) {
        *self.on_finished.borrow_mut() = Some(Rc::new(handler));
    }

    /// The label's pixel size (0 for the theme's) and weight.
    pub fn set_font(&self, pixel_size: f64, weight: i32) {
        self.field.set_font("", pixel_size, weight);
        self.place();
    }

    /// The label's rect in the parent's coordinates and the parent's width.
    pub fn set_target(&self, label: RectF, view_width: f64) {
        self.label.set(label);
        self.view_width.set(view_width);
        self.place();
    }

    fn place(&self) {
        let label = self.label.get();
        let view_width = self.view_width.get();
        let (width, x);
        if self.centered {
            let center = label.x + label.width / 2.0;
            // Shrinks at the edges without leaving the icon's centre.
            width = (label.width + PADDING * 2.0).min(2.0 * (center - 4.0).min(view_width - center - 4.0)).max(0.0);
            x = center - width / 2.0;
        } else {
            width = (view_width - 8.0).min((label.width + 8.0).max(120.0)).max(0.0);
            x = 4.0f64.max((view_width - width - 4.0).min(label.x - PADDING));
        }
        self.core.set_geometry(RectF::new(x, label.y - PADDING, width, self.field.height_for_width(width)));
    }

    pub fn begin(&self) {
        self.field.set_text(&self.original);
        self.field.core().set_focus(danphe_ui::event::FocusReason::Other);
        let end = self.selection_end.clamp(0, self.original.len() as i32) as usize;
        self.field.select(0, end);
        self.place();
    }

    fn set_error(&self, message: &str) {
        *self.error.borrow_mut() = message.to_owned();
        if let (Some(window), Some(view)) = (self.core.window(), self.core.view()) {
            if message.is_empty() {
                window.unpin_tool_tip(&view);
            } else {
                window.pin_tool_tip(&view, self.core.local_rect(), message);
            }
        }
        self.core.request_paint();
    }

    /// False, with the reason shown, when the name cannot be used.
    pub fn commit(&self) -> bool {
        if self.finishing.get() {
            return true;
        }
        let text = self.field.text();
        // An emptied name keeps the old one, as Escape does.
        if trimmed(&text).is_empty() {
            self.cancel();
            return true;
        }
        if text == "." || text == ".." {
            self.set_error(&tr("Choose a name other than . or .."));
        } else if text.contains(['/', '\r', '\n', '\0']) {
            self.set_error(&tr("Names cannot contain / or line breaks."));
        } else {
            self.set_error("");
        }
        if !self.error.borrow().is_empty() {
            self.field.core().set_focus(danphe_ui::event::FocusReason::Other);
            return false;
        }
        self.finishing.set(true);
        if text != self.original {
            let handler = self.on_submitted.borrow().clone();
            if let Some(handler) = handler {
                handler(&text);
            }
        }
        self.finish();
        true
    }

    pub fn cancel(&self) {
        if self.finishing.replace(true) {
            return;
        }
        self.finish();
    }

    fn finish(&self) {
        if let (Some(window), Some(view)) = (self.core.window(), self.core.view()) {
            window.unpin_tool_tip(&view);
        }
        let handler = self.on_finished.borrow().clone();
        if let Some(handler) = handler {
            handler();
        }
    }
}

fn field_preedit_empty(field: &TextArea) -> bool {
    field.preedit().is_empty()
}

impl View for RenameEditor {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    fn accepts_pointer(&self) -> bool {
        true
    }

    fn layout(&self) {
        self.field.core().set_geometry(self.core.local_rect());
    }

    fn paint(&self, painter: &mut Painter) {
        let (highlight, background) = Theme::with(|theme| (theme.highlight, theme.background));
        let border = if self.error.borrow().is_empty() { highlight } else { style::DANGER };
        let rect = self.core.local_rect();
        painter.draw_rounded_rect(rect, RoundedShape::new(4.0, 0.0, Corners::Circular), background, 1.0, border);
        // A parallel curve of the field, so the ring snaps where the field does.
        painter.save();
        painter.multiply_opacity(0.25);
        painter.draw_rounded_rect(
            RectF::new(rect.x - 2.0, rect.y - 2.0, rect.width + 4.0, rect.height + 4.0),
            RoundedShape::new(4.0, -2.0, Corners::Circular),
            Color { r: 0, g: 0, b: 0, a: 0 },
            2.0,
            border,
        );
        painter.restore();
    }
}
