// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! A check box: a rounded square beside an optional label, filled with the
//! accent colour and checked when on. Clicking it or pressing Space while it
//! has the focus turns it over.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use crate::colors::{ColorId, ColorProvider, ColorRecipe};
use crate::event::{KeyEvent, MouseButton, NO_MODIFIER, PointerEvent};
use crate::geometry::{Color, Margins, RectF, SizeF};
use crate::icon::Icon;
use crate::keys;
use crate::label::Label;
use crate::painter::{Corners, Painter, RoundedShape};
use crate::theme::Theme;
use crate::view::{View, ViewCore, ViewRc, new_view};

const INDICATOR: SizeF = SizeF { width: 20.0, height: 20.0 };
const PADDING: f64 = 4.0;
const RADIUS: f64 = 6.0;
const CHECK_SIZE: f64 = 14.0;
// The focus ring, three pixels outside the indicator.
const RING_INSET: f64 = 3.0;

fn color(id: ColorId) -> Color {
    ColorProvider::current().get(id)
}

// The indicator plate: the accent colour when on, the second background with
// a faint border when off; a focus ring and an inner light edge, both
// concentric through the rounded shape's inset.
fn paint_plate(painter: &mut Painter, rect: RectF, radius: f64, on: bool, focused: bool) {
    if focused {
        painter.draw_rounded_rect(
            rect.adjusted(-RING_INSET, -RING_INSET, RING_INSET, RING_INSET),
            RoundedShape::new(radius, -RING_INSET, Corners::Circular),
            Color::TRANSPARENT,
            2.0,
            color(ColorId::TOGGLE_FOCUS_RING),
        );
    }
    painter.draw_rounded_rect(
        rect,
        RoundedShape::new(radius, 0.0, Corners::Circular),
        color(if on { ColorId::TOGGLE_BACKGROUND_CHECKED } else { ColorId::TOGGLE_BACKGROUND }),
        1.0,
        color(if on { ColorId::TOGGLE_BORDER_CHECKED } else { ColorId::TOGGLE_BORDER }),
    );
    painter.draw_rounded_rect(
        rect.adjusted(1.0, 1.0, -1.0, -1.0),
        RoundedShape::new(radius, 1.0, Corners::Circular),
        Color::TRANSPARENT,
        1.0,
        color(if on { ColorId::CHECK_BOX_INNER_EDGE_CHECKED } else { ColorId::CHECK_BOX_INNER_EDGE }),
    );
}

pub struct CheckBox {
    core: ViewCore,
    label: Rc<Label>,
    check: Rc<Icon>,
    custom_padding: Cell<Option<Margins>>,
    checked: Cell<bool>,
    pressed: Cell<bool>,
    hovered: Cell<bool>,
    on_toggled: RefCell<Option<Rc<dyn Fn(bool)>>>,
}

impl CheckBox {
    pub fn new(text: &str) -> Rc<CheckBox> {
        let label = Label::new(text);
        label.set_vertically_centered(true);
        // A check box's label is plain text: it takes the disabled colour
        // but does not fade.
        label.edit(|block| block.set_fades_when_disabled(false));
        let check = Icon::new("check", CHECK_SIZE);
        check.set_color(Some(ColorId::TOGGLE_MARK.into()));
        check.core().set_visible(false);
        let check_box = new_view(|core| CheckBox {
            core,
            label: label.clone(),
            check: check.clone(),
            custom_padding: Cell::new(None),
            checked: Cell::new(false),
            pressed: Cell::new(false),
            hovered: Cell::new(false),
            on_toggled: RefCell::new(None),
        });
        check_box.core.add_child(label.as_view());
        check_box.core.add_child(check.as_view());
        check_box
    }

    /// After the person changed the state.
    pub fn set_on_toggled(&self, handler: impl Fn(bool) + 'static) {
        *self.on_toggled.borrow_mut() = Some(Rc::new(handler));
    }

    pub fn set_text(&self, text: &str) {
        self.label.set_text(text);
        self.core.request_layout();
    }

    pub fn text(&self) -> String {
        self.label.text()
    }

    pub fn is_checked(&self) -> bool {
        self.checked.get()
    }

    /// Changes the state without calling the toggled handler.
    pub fn set_checked(&self, checked: bool) {
        if self.checked.replace(checked) == checked {
            return;
        }
        self.check.core().set_visible(checked);
        self.core.request_paint();
    }

    /// Per side; 4 on every side unless set.
    pub fn set_padding(&self, padding: Margins) {
        if self.custom_padding.replace(Some(padding)) == Some(padding) {
            return;
        }
        self.core.request_layout();
    }

    /// How far the box sits inside the control.
    pub fn padding(&self) -> Margins {
        self.custom_padding.get().unwrap_or(Margins { left: PADDING, top: PADDING, right: PADDING, bottom: PADDING })
    }

    pub fn is_pressed(&self) -> bool {
        self.pressed.get()
    }

    pub fn is_hovered(&self) -> bool {
        self.hovered.get()
    }

    /// Where the box goes in the padded control.
    pub fn indicator_rect(&self) -> RectF {
        let bounds = self.core.local_rect();
        let pad = self.padding();
        let y = pad.top + (bounds.height - pad.top - pad.bottom - INDICATOR.height) / 2.0;
        RectF::new(pad.left, y, INDICATOR.width, INDICATOR.height)
    }

    // The person's action.
    fn toggle(&self) {
        let checked = !self.checked.get();
        self.checked.set(checked);
        self.check.core().set_visible(checked);
        self.core.request_paint();
        let handler = self.on_toggled.borrow().clone();
        if let Some(handler) = handler {
            handler(checked);
        }
    }
}

impl View for CheckBox {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    fn size_hint(&self) -> SizeF {
        let pad = self.padding();
        if self.label.text().is_empty() {
            return SizeF::new(INDICATOR.width + pad.left + pad.right, INDICATOR.height + pad.top + pad.bottom);
        }
        let label = self.label.size_hint();
        let spacing = Theme::with(|theme| theme.medium_spacing);
        SizeF::new(
            pad.left + INDICATOR.width + spacing + label.width + pad.right,
            INDICATOR.height.max(label.height) + pad.top + pad.bottom,
        )
    }

    fn accepts_pointer(&self) -> bool {
        true
    }

    fn accepts_focus(&self) -> bool {
        true
    }

    fn layout(&self) {
        // Disabled, the label takes the disabled text colour.
        let enabled = self.core.is_enabled();
        let (disabled_text, spacing) = Theme::with(|theme| (theme.disabled_text, theme.medium_spacing));
        self.label.set_color(if enabled { None } else { Some(ColorRecipe::from(disabled_text)) });
        self.label.core().set_opacity(1.0);
        let pad = self.padding();
        let left = pad.left + INDICATOR.width + spacing;
        let geometry = self.core.geometry();
        self.label.core().set_visible(!self.label.text().is_empty());
        self.label.core().set_geometry(RectF::new(
            left,
            pad.top,
            (geometry.width - left - pad.right).max(0.0),
            (geometry.height - pad.top - pad.bottom).max(0.0),
        ));
        self.check.core().set_geometry(self.indicator_rect());
    }

    fn paint(&self, painter: &mut Painter) {
        let rect = self.indicator_rect();
        let enabled = self.core.is_enabled();
        painter.save();
        if !enabled {
            painter.multiply_opacity(0.45);
        }
        paint_plate(painter, rect, RADIUS, self.checked.get(), self.core.has_visible_focus());
        painter.restore();
        self.check.core().set_opacity(if enabled { 1.0 } else { 0.45 });
    }

    fn enabled_changed(&self) {
        self.core.request_layout();
        self.core.request_paint();
    }

    fn pointer_enter(&self) {
        self.hovered.set(true);
        self.core.request_paint();
    }

    fn pointer_leave(&self) {
        self.hovered.set(false);
        self.core.request_paint();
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
            self.toggle();
        }
    }

    fn key_press(&self, event: &KeyEvent) -> bool {
        if event.key != keys::SPACE || event.modifiers != NO_MODIFIER {
            return false;
        }
        self.pressed.set(true);
        self.core.request_paint();
        true
    }

    fn key_release(&self, event: &KeyEvent) -> bool {
        if event.key != keys::SPACE || !self.pressed.get() {
            return false;
        }
        self.pressed.set(false);
        self.toggle();
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::FocusReason;
    use crate::geometry::PointF;
    use crate::test_input::TestInput;
    use crate::window::Window;

    fn shown(check: &Rc<CheckBox>) -> Window {
        let window = Window::new();
        window.set_content_view(check.as_view());
        window.resize(SizeF::new(240.0, 28.0));
        TestInput::configure(&window, 0, 0, TestInput::active_states());
        TestInput::layout(&window);
        window
    }

    #[test]
    fn a_click_or_space_turns_it_over() {
        let check = CheckBox::new("Always allow this app");
        let window = shown(&check);
        let toggles = Rc::new(RefCell::new(Vec::new()));
        let into = toggles.clone();
        check.set_on_toggled(move |on| into.borrow_mut().push(on));
        TestInput::click(&window, PointF::new(14.0, 14.0), MouseButton::Left);
        assert!(check.is_checked());
        check.core().set_focus(FocusReason::Keyboard);
        TestInput::type_key(&window, keys::SPACE, NO_MODIFIER, " ");
        assert!(!check.is_checked());
        // Set by code, it tells no one.
        check.set_checked(true);
        assert_eq!(*toggles.borrow(), [true, false]);
        // A press that leaves before the release does nothing.
        TestInput::press(&window, PointF::new(14.0, 14.0), MouseButton::Left);
        TestInput::release(&window, PointF::new(400.0, 14.0), MouseButton::Left);
        assert!(check.is_checked());
    }

    #[test]
    fn the_box_sits_inside_the_padding() {
        let check = CheckBox::new("");
        assert_eq!(check.size_hint(), SizeF::new(28.0, 28.0));
        check.core().set_geometry(RectF::new(0.0, 0.0, 100.0, 40.0));
        assert_eq!(check.indicator_rect(), RectF::new(4.0, 10.0, 20.0, 20.0));
        check.set_padding(Margins { left: 0.0, top: 2.0, right: 0.0, bottom: 2.0 });
        assert_eq!(check.indicator_rect(), RectF::new(0.0, 10.0, 20.0, 20.0));
        let labelled = CheckBox::new("x");
        let label = labelled.label.size_hint();
        let spacing = Theme::with(|theme| theme.medium_spacing);
        assert_eq!(labelled.size_hint().width, 4.0 + 20.0 + spacing + label.width + 4.0);
    }

    #[test]
    fn checked_it_shows_the_mark_in_the_accent() {
        let check = CheckBox::new("");
        let window = shown(&check);
        window.resize(SizeF::new(28.0, 28.0));
        let off = TestInput::grab(&window, 1.0);
        check.set_checked(true);
        let on = TestInput::grab(&window, 1.0);
        let accent = Theme::with(|theme| theme.highlight);
        let pixel = |image: &skia_safe::Image, x, y| image.peek_pixels().unwrap().get_color((x, y));
        // Inside the plate's edges, left of the mark.
        assert_eq!(pixel(&on, 6, 14), skia_safe::Color::from_argb(255, accent.r, accent.g, accent.b));
        assert_ne!(pixel(&off, 6, 14), pixel(&on, 6, 14));
    }
}
