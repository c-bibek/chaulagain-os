// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! A push button: its text centred on a rounded plate that darkens while
//! hovered and more while pressed. A click, Space (on release) or Return
//! while it has the focus calls its handler.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use crate::colors::{ColorId, ColorProvider, ColorRecipe};
use crate::event::{KeyEvent, MouseButton, NO_MODIFIER, PointerEvent};
use crate::geometry::{Color, SizeF};
use crate::keys;
use crate::label::Label;
use crate::painter::{Painter, RoundedShape, theme_corners};
use crate::text::TextAlignment;
use crate::theme::Theme;
use crate::view::{View, ViewCore, ViewRc, new_view};

const MINIMUM_WIDTH: f64 = 64.0;
const MINIMUM_HEIGHT: f64 = 32.0;

pub struct Button {
    core: ViewCore,
    label: Rc<Label>,
    hovered: Cell<bool>,
    pressed: Cell<bool>,
    on_clicked: RefCell<Option<Rc<dyn Fn()>>>,
}

impl Button {
    pub fn new(text: &str) -> Rc<Button> {
        let label = Label::new(text);
        label.set_text_alignment(TextAlignment::Center);
        label.set_vertically_centered(true);
        // A button colours its label instead of fading it.
        label.edit(|block| block.set_fades_when_disabled(false));
        let button = new_view(|core| Button {
            core,
            label: label.clone(),
            hovered: Cell::new(false),
            pressed: Cell::new(false),
            on_clicked: RefCell::new(None),
        });
        button.core.add_child(label.as_view());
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

    /// The label inside, for what reads the button's text.
    pub fn label(&self) -> &Rc<Label> {
        &self.label
    }

    pub fn is_pressed(&self) -> bool {
        self.pressed.get()
    }

    pub fn is_hovered(&self) -> bool {
        self.hovered.get()
    }

    fn clicked(&self) {
        let handler = self.on_clicked.borrow().clone();
        if let Some(handler) = handler {
            handler();
        }
    }
}

impl View for Button {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    fn size_hint(&self) -> SizeF {
        let (large, small) = Theme::with(|theme| (theme.large_spacing, theme.small_spacing));
        let text = self.label.size_hint();
        SizeF::new(MINIMUM_WIDTH.max(text.width + 2.0 * large), MINIMUM_HEIGHT.max(text.height + 2.0 * small))
    }

    fn accepts_pointer(&self) -> bool {
        true
    }

    fn accepts_focus(&self) -> bool {
        true
    }

    fn layout(&self) {
        let (padding, disabled_text) = Theme::with(|theme| (theme.large_spacing, theme.disabled_text));
        self.label.core().set_geometry(self.core.local_rect().adjusted(padding, 0.0, -padding, 0.0));
        let enabled = self.core.is_enabled();
        self.label.set_color(if enabled { None } else { Some(ColorRecipe::from(disabled_text)) });
    }

    fn paint(&self, painter: &mut Painter) {
        let radius = Theme::with(|theme| theme.medium_radius);
        let enabled = self.core.is_enabled();
        let background = if enabled && self.pressed.get() {
            ColorId::BUTTON_BACKGROUND_PRESSED
        } else if enabled && self.hovered.get() {
            ColorId::BUTTON_BACKGROUND_HOVERED
        } else {
            ColorId::BUTTON_BACKGROUND
        };
        let colors = ColorProvider::current();
        let ring = if self.core.has_visible_focus() { colors.get(ColorId::BUTTON_FOCUS_RING) } else { Color::TRANSPARENT };
        let scale = painter.scale();
        painter.draw_rounded_rect(
            self.core.local_rect(),
            RoundedShape::new(radius, 0.0, theme_corners()),
            colors.get(background),
            1.0 / scale,
            ring,
        );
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
            self.clicked();
        }
    }

    fn key_press(&self, event: &KeyEvent) -> bool {
        if event.modifiers != NO_MODIFIER {
            return false;
        }
        if event.key == keys::SPACE {
            self.pressed.set(true);
            self.core.request_paint();
            return true;
        }
        if event.key == keys::RETURN || event.key == keys::KEYPAD_ENTER {
            self.clicked();
            return true;
        }
        false
    }

    fn key_release(&self, event: &KeyEvent) -> bool {
        if event.key != keys::SPACE || !self.pressed.get() {
            return false;
        }
        self.pressed.set(false);
        self.core.request_paint();
        self.clicked();
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::FocusReason;
    use crate::geometry::{PointF, RectF};
    use crate::test_input::TestInput;
    use crate::window::Window;

    // As input_test's ButtonClicksFromPointerAndKeyboard.
    #[test]
    fn clicks_from_the_pointer_and_the_keyboard() {
        let button = Button::new("OK");
        let window = Window::new();
        window.set_content_view(button.as_view());
        window.resize(SizeF::new(100.0, 40.0));
        TestInput::configure(&window, 0, 0, TestInput::active_states());
        TestInput::set_keyboard_focus(&window, true);
        TestInput::layout(&window);
        let clicks = Rc::new(Cell::new(0));
        let count = clicks.clone();
        button.set_on_clicked(move || count.set(count.get() + 1));

        TestInput::click(&window, PointF::new(50.0, 20.0), MouseButton::Left);
        assert_eq!(clicks.get(), 1);
        // A press that leaves before the release does not click.
        TestInput::press(&window, PointF::new(50.0, 20.0), MouseButton::Left);
        TestInput::release(&window, PointF::new(300.0, 20.0), MouseButton::Left);
        assert_eq!(clicks.get(), 1);

        button.core().set_focus(FocusReason::Keyboard);
        // Space clicks on release.
        TestInput::press_key(&window, TestInput::key(keys::SPACE, NO_MODIFIER, " "));
        assert_eq!(clicks.get(), 1);
        assert!(button.is_pressed());
        TestInput::release_key(&window, TestInput::key(keys::SPACE, NO_MODIFIER, " "));
        assert_eq!(clicks.get(), 2);
        TestInput::type_key(&window, keys::RETURN, NO_MODIFIER, "\r");
        assert_eq!(clicks.get(), 3);
        TestInput::type_key(&window, keys::KEYPAD_ENTER, NO_MODIFIER, "");
        assert_eq!(clicks.get(), 4);
        // Not with a modifier.
        TestInput::type_key(&window, keys::RETURN, crate::event::CONTROL, "");
        assert_eq!(clicks.get(), 4);
        // Nor disabled.
        button.core().set_enabled(false);
        TestInput::click(&window, PointF::new(50.0, 20.0), MouseButton::Left);
        assert_eq!(clicks.get(), 4);
    }

    #[test]
    fn sizes_around_its_text() {
        let button = Button::new("");
        assert_eq!(button.size_hint(), SizeF::new(64.0, 32.0));
        let long = Button::new("A rather long button text");
        let text = long.label.size_hint();
        assert_eq!(long.size_hint().width, text.width + 24.0);
        long.core().set_geometry(RectF::new(0.0, 0.0, 300.0, 32.0));
        long.layout();
        assert_eq!(long.label.core().geometry(), RectF::new(12.0, 0.0, 276.0, 32.0));
    }
}
