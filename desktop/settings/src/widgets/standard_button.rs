// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! A full-width button standing alone between cards: a flat plate that
//! only darkens while pressed.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use danphe_ui::colors::color;
use danphe_ui::event::{KeyEvent, MouseButton, PointerEvent, FocusReason};
use danphe_ui::painter::{Painter, RoundedShape, theme_corners};
use danphe_ui::text::TextAlignment;
use danphe_ui::view::{LayoutHints, ViewRc};
use danphe_ui::{Color, Label, Margins, SizeF, Theme, View, ViewCore, keys, new_view};

use super::colors::STANDARD_BUTTON_BACKGROUND;
use crate::metrics;

pub struct StandardButton {
    core: ViewCore,
    label: Rc<Label>,
    background: Cell<Option<Color>>,
    pressed: Cell<bool>,
    on_clicked: RefCell<Option<Rc<dyn Fn()>>>,
}

impl StandardButton {
    pub fn new(text: &str) -> Rc<StandardButton> {
        let label = Label::new(text);
        label.set_text_alignment(TextAlignment::Center);
        label.set_vertically_centered(true);
        let button = new_view(|core| StandardButton {
            core,
            label: label.clone(),
            background: Cell::new(None),
            pressed: Cell::new(false),
            on_clicked: RefCell::new(None),
        });
        button.core.add_child(label.as_view());
        button.core.set_layout_hints(LayoutHints { fill_width: true, ..LayoutHints::default() });
        button
    }

    pub fn set_on_clicked(&self, handler: impl Fn() + 'static) {
        *self.on_clicked.borrow_mut() = Some(Rc::new(handler));
    }

    pub fn set_text(&self, text: &str) {
        self.label.set_text(text);
        self.core.request_layout();
    }

    pub fn text(&self) -> String {
        self.label.text()
    }

    pub fn label(&self) -> &Rc<Label> {
        &self.label
    }

    /// Unset: #363636 in dark mode, white otherwise.
    pub fn set_background_color(&self, color: Option<Color>) {
        self.background.set(color);
        self.core.request_paint();
    }

    fn background_color(&self) -> Color {
        self.background.get().unwrap_or_else(|| color(STANDARD_BUTTON_BACKGROUND))
    }

    fn clicked(&self) {
        let handler = self.on_clicked.borrow().clone();
        if let Some(handler) = handler {
            handler();
        }
    }
}

impl View for StandardButton {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    fn size_hint(&self) -> SizeF {
        let label = self.label.size_hint();
        let small = Theme::with(|theme| theme.small_spacing);
        SizeF::new(
            label.width + 2.0 * metrics::CARD_HORIZONTAL_PADDING,
            metrics::BUTTON_HEIGHT.max(label.height + 2.0 * small),
        )
    }

    fn accepts_pointer(&self) -> bool {
        true
    }

    fn accepts_focus(&self) -> bool {
        true
    }

    fn layout(&self) {
        self.label.core().set_geometry(
            self.core.local_rect().shrunk(Margins::new(metrics::CARD_HORIZONTAL_PADDING, 0.0, metrics::CARD_HORIZONTAL_PADDING, 0.0)),
        );
    }

    fn paint(&self, painter: &mut Painter) {
        let (dark, radius) = Theme::with(|theme| (theme.dark_mode, theme.medium_radius));
        let background = self.background_color();
        let mut fill = background;
        if self.core.is_enabled() && self.pressed.get() {
            fill = if dark { background.lighter(1.1) } else { background.darker(1.2) };
        }
        painter.draw_rounded_rect(
            self.core.local_rect(),
            RoundedShape::new(radius, 0.0, theme_corners()),
            fill,
            0.0,
            Color::TRANSPARENT,
        );
    }

    fn pointer_press(&self, event: &PointerEvent) {
        if event.button != MouseButton::Left {
            return;
        }
        self.pressed.set(true);
        self.core.request_paint();
    }

    fn pointer_release(&self, event: &PointerEvent) {
        if !self.pressed.replace(false) {
            return;
        }
        self.core.request_paint();
        if self.core.local_rect().contains(event.position) {
            self.core.set_focus(FocusReason::Mouse);
            self.clicked();
        }
    }

    fn key_press(&self, event: &KeyEvent) -> bool {
        if event.key == keys::SPACE || event.key == keys::RETURN || event.key == keys::KEYPAD_ENTER {
            self.clicked();
            return true;
        }
        false
    }
}
