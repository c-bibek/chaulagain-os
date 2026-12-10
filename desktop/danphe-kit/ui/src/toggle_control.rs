// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! What the controls a person turns on and off share: an indicator with an
//! optional label beside it, padding around both, and the state, toggled by
//! a click or by Space released while the control has the focus. A control
//! holds a [`ToggleControl`] and hands its view calls to it.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use crate::colors::ColorRecipe;
use crate::event::{KeyEvent, MouseButton, NO_MODIFIER, PointerEvent};
use crate::geometry::{Margins, RectF, SizeF};
use crate::keys;
use crate::label::Label;
use crate::theme::Theme;
use crate::view::{View, ViewCore, ViewRc};

/// How the padding and the indicator go.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum ToggleKind {
    /// Padding across only without text, the indicator then centred.
    Switch,
    /// Padding on every side, the indicator at the left.
    Button,
}

/// The shared part of a toggle: its label (a child of the control), the
/// indicator's size and the state.
pub struct ToggleControl {
    label: Rc<Label>,
    indicator: SizeF,
    padding: f64,
    kind: ToggleKind,
    custom_padding: Cell<Option<Margins>>,
    checked: Cell<bool>,
    pressed: Cell<bool>,
    hovered: Cell<bool>,
    on_toggled: RefCell<Option<Rc<dyn Fn(bool)>>>,
}

/// A view that is a toggle, for what works any of them.
pub trait Toggle: View {
    fn toggle_control(&self) -> &ToggleControl;
}

impl ToggleControl {
    /// The parts of a toggle whose label says `text`; [`ToggleControl::attach`]
    /// then adds the label to the control.
    pub fn new(text: &str, indicator: SizeF, padding: f64, kind: ToggleKind) -> ToggleControl {
        let label = Label::new(text);
        label.set_vertically_centered(true);
        // A check box's and a radio button's label is plain text.
        label.edit(|block| block.set_fades_when_disabled(kind == ToggleKind::Switch));
        ToggleControl {
            label,
            indicator,
            padding,
            kind,
            custom_padding: Cell::new(None),
            checked: Cell::new(false),
            pressed: Cell::new(false),
            hovered: Cell::new(false),
            on_toggled: RefCell::new(None),
        }
    }

    /// Adds the label to the control's view.
    pub fn attach(&self, core: &ViewCore) {
        core.add_child(self.label.as_view());
    }

    pub fn label(&self) -> &Rc<Label> {
        &self.label
    }

    pub fn set_text(&self, text: &str) {
        self.label.set_text(text);
    }

    pub fn text(&self) -> String {
        self.label.text()
    }

    pub fn is_checked(&self) -> bool {
        self.checked.get()
    }

    /// Changes the state without calling the toggled handler; true when it
    /// changed.
    pub fn set_checked_quietly(&self, checked: bool) -> bool {
        self.checked.replace(checked) != checked
    }

    /// After the person changed the state.
    pub fn set_on_toggled(&self, handler: impl Fn(bool) + 'static) {
        *self.on_toggled.borrow_mut() = Some(Rc::new(handler));
    }

    /// Per side; the control's own unless set.
    pub fn set_padding(&self, core: &ViewCore, padding: Margins) {
        if self.custom_padding.replace(Some(padding)) == Some(padding) {
            return;
        }
        core.request_layout();
    }

    pub fn padding(&self) -> Margins {
        if let Some(padding) = self.custom_padding.get() {
            return padding;
        }
        let vertical = if self.kind == ToggleKind::Switch && self.label.text().is_empty() { 0.0 } else { self.padding };
        Margins::new(self.padding, vertical, self.padding, vertical)
    }

    pub fn is_pressed(&self) -> bool {
        self.pressed.get()
    }

    pub fn is_hovered(&self) -> bool {
        self.hovered.get()
    }

    pub fn size_hint(&self) -> SizeF {
        let pad = self.padding();
        if self.label.text().is_empty() {
            return SizeF::new(self.indicator.width + pad.left + pad.right, self.indicator.height + pad.top + pad.bottom);
        }
        let label = self.label.size_hint();
        let spacing = Theme::with(|theme| theme.medium_spacing);
        SizeF::new(
            pad.left + self.indicator.width + spacing + label.width + pad.right,
            self.indicator.height.max(label.height) + pad.top + pad.bottom,
        )
    }

    /// Where the indicator goes in the padded control.
    pub fn indicator_rect(&self, core: &ViewCore) -> RectF {
        let bounds = core.local_rect();
        let pad = self.padding();
        let available = bounds.width - pad.left - pad.right;
        let x = if self.kind == ToggleKind::Switch && self.label.text().is_empty() {
            pad.left + (available - self.indicator.width) / 2.0
        } else {
            pad.left
        };
        let y = pad.top + (bounds.height - pad.top - pad.bottom - self.indicator.height) / 2.0;
        RectF::new(x, y, self.indicator.width, self.indicator.height)
    }

    pub fn layout(&self, core: &ViewCore) {
        // Disabled, the label takes the disabled text colour; a switch's also
        // fades with the whole switch.
        let enabled = core.is_enabled();
        let (disabled_text, spacing) = Theme::with(|theme| (theme.disabled_text, theme.medium_spacing));
        self.label.set_color(if enabled { None } else { Some(ColorRecipe::from(disabled_text)) });
        self.label.core().set_opacity(if enabled || self.kind != ToggleKind::Switch { 1.0 } else { 0.5 });
        let pad = self.padding();
        let left = pad.left + self.indicator.width + spacing;
        let geometry = core.geometry();
        self.label.core().set_visible(!self.label.text().is_empty());
        self.label.core().set_geometry(RectF::new(
            left,
            pad.top,
            (geometry.width - left - pad.right).max(0.0),
            (geometry.height - pad.top - pad.bottom).max(0.0),
        ));
    }

    pub fn enabled_changed(&self, core: &ViewCore) {
        core.request_layout();
        core.request_paint();
    }

    pub fn pointer_enter(&self, core: &ViewCore) {
        self.hovered.set(true);
        core.request_paint();
    }

    pub fn pointer_leave(&self, core: &ViewCore) {
        self.hovered.set(false);
        core.request_paint();
    }

    pub fn pointer_press(&self, core: &ViewCore, event: &PointerEvent) {
        if event.button != MouseButton::Left {
            return;
        }
        self.pressed.set(true);
        core.request_paint();
    }

    /// True when the release toggles: the press was the control's and ends
    /// inside it.
    pub fn pointer_release(&self, core: &ViewCore, event: &PointerEvent) -> bool {
        if !self.pressed.replace(false) {
            return false;
        }
        core.request_paint();
        core.local_rect().contains(event.position)
    }

    pub fn key_press(&self, core: &ViewCore, event: &KeyEvent) -> bool {
        if event.key != keys::SPACE || event.modifiers != NO_MODIFIER {
            return false;
        }
        self.pressed.set(true);
        core.request_paint();
        true
    }

    /// True when handled; `toggles` is then set when the release toggles.
    pub fn key_release(&self, event: &KeyEvent) -> Option<bool> {
        if event.key != keys::SPACE || !self.pressed.get() {
            return None;
        }
        self.pressed.set(false);
        Some(true)
    }

    /// The person's action: turns the state over and says so.
    pub fn toggle(&self, core: &ViewCore, changed: impl FnOnce(bool)) {
        let checked = !self.checked.get();
        self.checked.set(checked);
        changed(checked);
        core.request_paint();
        let handler = self.on_toggled.borrow().clone();
        if let Some(handler) = handler {
            handler(checked);
        }
    }
}
