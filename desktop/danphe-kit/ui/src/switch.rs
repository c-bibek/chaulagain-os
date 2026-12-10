// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! A switch: a pill in the accent colour when on, its white handle sliding
//! across. A person's toggle animates; a state set from code snaps.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::time::Duration;

use crate::animation::{Animation, Easing};
use crate::colors::{ColorId, ColorProvider};
use crate::event::{KeyEvent, PointerEvent};
use crate::geometry::{Color, Margins, RectF, SizeF};
use crate::painter::Painter;
use crate::toggle_control::{Toggle, ToggleControl, ToggleKind};
use crate::view::{View, ViewCore, new_view};

const INDICATOR: SizeF = SizeF { width: 38.0, height: 20.0 };
const HANDLE: f64 = 16.0;
const HANDLE_MARGIN: f64 = 2.0;

/// Between two colours, each channel rounded.
pub(crate) fn mix(from: Color, to: Color, t: f64) -> Color {
    let channel = |a: u8, b: u8| (f64::from(a) + (f64::from(b) - f64::from(a)) * t + 0.5) as u8;
    Color::new(channel(from.r, to.r), channel(from.g, to.g), channel(from.b, to.b), channel(from.a, to.a))
}

pub struct Switch {
    core: ViewCore,
    this: RefCell<Weak<Switch>>,
    toggle: ToggleControl,
    // 0 off, 1 on; animated between.
    handle: Cell<f64>,
    color: Cell<f64>,
    handle_from: Cell<f64>,
    color_from: Cell<f64>,
    animations: RefCell<Option<(Animation, Animation)>>,
}

impl Switch {
    pub fn new(text: &str) -> Rc<Switch> {
        let switch = new_view(|core| Switch {
            core,
            this: RefCell::new(Weak::new()),
            toggle: ToggleControl::new(text, INDICATOR, 8.0, ToggleKind::Switch),
            handle: Cell::new(0.0),
            color: Cell::new(0.0),
            handle_from: Cell::new(0.0),
            color_from: Cell::new(0.0),
            animations: RefCell::new(None),
        });
        *switch.this.borrow_mut() = Rc::downgrade(&switch);
        switch.toggle.attach(&switch.core);
        switch
    }

    /// After the person changed the state.
    pub fn set_on_toggled(&self, handler: impl Fn(bool) + 'static) {
        self.toggle.set_on_toggled(handler);
    }

    pub fn set_text(&self, text: &str) {
        self.toggle.set_text(text);
    }

    pub fn text(&self) -> String {
        self.toggle.text()
    }

    pub fn is_checked(&self) -> bool {
        self.toggle.is_checked()
    }

    /// Changes the state without calling the toggled handler; the handle
    /// snaps.
    pub fn set_checked(&self, checked: bool) {
        if !self.toggle.set_checked_quietly(checked) {
            return;
        }
        self.checked_changed(false);
        self.core.request_paint();
    }

    /// Per side; 8 across (and above and below with text) unless set.
    pub fn set_padding(&self, padding: Margins) {
        self.toggle.set_padding(&self.core, padding);
    }

    pub fn padding(&self) -> Margins {
        self.toggle.padding()
    }

    pub fn indicator_rect(&self) -> RectF {
        self.toggle.indicator_rect(&self.core)
    }

    pub fn is_pressed(&self) -> bool {
        self.toggle.is_pressed()
    }

    /// Where the handle is, from 0 (off) to 1 (on).
    pub fn handle_position(&self) -> f64 {
        self.handle.get()
    }

    fn checked_changed(&self, animated: bool) {
        let target = if self.toggle.is_checked() { 1.0 } else { 0.0 };
        let window = self.core.window();
        let Some(window) = window.filter(|_| animated) else {
            // A state set from code, such as a page loading its values, snaps.
            self.handle.set(target);
            self.color.set(target);
            return;
        };
        let mut animations = self.animations.borrow_mut();
        let (handle, color) = animations.get_or_insert_with(|| {
            let handle = Animation::new(Some(&window));
            handle.set_duration(Duration::from_millis(250));
            handle.set_easing(Easing::OutSine);
            let weak = self.this.borrow().clone();
            handle.set_on_update(move |value| {
                let Some(switch) = weak.upgrade() else { return };
                let target = if switch.toggle.is_checked() { 1.0 } else { 0.0 };
                let from = switch.handle_from.get();
                switch.handle.set(from + (target - from) * value);
                switch.core.request_paint();
            });
            let color = Animation::new(Some(&window));
            color.set_duration(Duration::from_millis(125));
            color.set_easing(Easing::InOutCubic);
            let weak = self.this.borrow().clone();
            color.set_on_update(move |value| {
                let Some(switch) = weak.upgrade() else { return };
                let target = if switch.toggle.is_checked() { 1.0 } else { 0.0 };
                let from = switch.color_from.get();
                switch.color.set(from + (target - from) * value);
                switch.core.request_paint();
            });
            (handle, color)
        });
        self.handle_from.set(self.handle.get());
        self.color_from.set(self.color.get());
        handle.start();
        color.start();
    }
}

impl Toggle for Switch {
    fn toggle_control(&self) -> &ToggleControl {
        &self.toggle
    }
}

impl View for Switch {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    fn size_hint(&self) -> SizeF {
        self.toggle.size_hint()
    }

    fn accepts_pointer(&self) -> bool {
        true
    }

    fn accepts_focus(&self) -> bool {
        true
    }

    fn layout(&self) {
        self.toggle.layout(&self.core);
    }

    fn paint(&self, painter: &mut Painter) {
        let rect = self.indicator_rect();
        let colors = ColorProvider::current();
        painter.save();
        if !self.core.is_enabled() {
            painter.multiply_opacity(0.5);
        }
        // Plain antialiased rectangles, not snapped.
        let track = mix(colors.get(ColorId::SWITCH_TRACK), colors.get(ColorId::SWITCH_TRACK_ON), self.color.get());
        painter.draw_smooth_rectangle(rect, rect.height / 2.0, track, 0.0, Color::TRANSPARENT);
        let travel = rect.width - HANDLE - 2.0 * HANDLE_MARGIN;
        let handle = RectF::new(
            rect.x + HANDLE_MARGIN + travel * self.handle.get(),
            rect.y + (rect.height - HANDLE) / 2.0,
            HANDLE,
            HANDLE,
        );
        painter.draw_smooth_rectangle(handle, HANDLE / 2.0, colors.get(ColorId::SWITCH_HANDLE), 0.0, Color::TRANSPARENT);
        painter.restore();
    }

    fn enabled_changed(&self) {
        self.toggle.enabled_changed(&self.core);
    }

    fn pointer_enter(&self) {
        self.toggle.pointer_enter(&self.core);
    }

    fn pointer_leave(&self) {
        self.toggle.pointer_leave(&self.core);
    }

    fn pointer_press(&self, event: &PointerEvent) {
        self.toggle.pointer_press(&self.core, event);
    }

    fn pointer_release(&self, event: &PointerEvent) {
        if self.toggle.pointer_release(&self.core, event) {
            self.toggle.toggle(&self.core, |_| self.checked_changed(true));
        }
    }

    fn key_press(&self, event: &KeyEvent) -> bool {
        self.toggle.key_press(&self.core, event)
    }

    fn key_release(&self, event: &KeyEvent) -> bool {
        match self.toggle.key_release(event) {
            Some(_) => {
                self.toggle.toggle(&self.core, |_| self.checked_changed(true));
                true
            }
            None => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::animation;
    use crate::event::{FocusReason, MouseButton, NO_MODIFIER};
    use crate::geometry::PointF;
    use crate::keys;
    use crate::layout::BoxLayout;
    use crate::test_input::TestInput;
    use crate::view::ViewRc;
    use crate::window::Window;

    fn hosted(switch: &Rc<Switch>) -> Window {
        let column = BoxLayout::column();
        column.core().add_child(switch.as_view());
        let window = Window::new();
        window.resize(SizeF::new(300.0, 120.0));
        window.set_content_view(column.as_view());
        TestInput::configure(&window, 0, 0, TestInput::active_states());
        TestInput::set_keyboard_focus(&window, true);
        TestInput::layout(&window);
        window
    }

    // ControlsTest.SwitchTogglesByPointerAndSpace
    #[test]
    fn toggles_by_pointer_and_space() {
        let control = Switch::new("Wi-Fi");
        let window = hosted(&control);
        let changes = Rc::new(RefCell::new(Vec::new()));
        let into = changes.clone();
        control.set_on_toggled(move |on| into.borrow_mut().push(on));
        assert_eq!(control.size_hint().height, 20.0 + 2.0 * 8.0);
        TestInput::click(&window, PointF::new(20.0, 18.0), MouseButton::Left);
        control.core().set_focus(FocusReason::Other);
        TestInput::type_key(&window, keys::SPACE, NO_MODIFIER, "");
        assert_eq!(*changes.borrow(), [true, false]);
        // From code, quietly.
        control.set_checked(true);
        assert_eq!(changes.borrow().len(), 2);
    }

    // ControlsTest.TogglesKeepTheirPadding, for the switch: 8 across only
    // without text.
    #[test]
    fn keeps_its_padding() {
        let toggle = Switch::new("");
        assert_eq!(toggle.size_hint(), SizeF::new(54.0, 20.0));
        toggle.core().set_geometry(RectF::new(0.0, 0.0, 100.0, 30.0));
        // Centred across without text.
        assert_eq!(toggle.indicator_rect(), RectF::new(31.0, 5.0, 38.0, 20.0));
        let labelled = Switch::new("On");
        let width = labelled.size_hint().width;
        labelled.set_padding(Margins::new(0.0, 4.0, 0.0, 4.0));
        assert_eq!(labelled.size_hint().width, width - 16.0);
    }

    // A toggle glides the handle over 250 ms; a state from code snaps.
    #[test]
    fn the_handle_glides_on_a_toggle() {
        animation::set_manual_frames(true);
        let control = Switch::new("");
        let window = hosted(&control);
        control.set_checked(true);
        assert_eq!(control.handle_position(), 1.0);
        let center = control.core().map_to_window(control.indicator_rect().center());
        TestInput::click(&window, center, MouseButton::Left);
        assert!(!control.is_checked());
        let start = 1_000_000_000;
        animation::run_frame(&window, start);
        assert_eq!(control.handle_position(), 1.0);
        animation::run_frame(&window, start + 125_000_000);
        let half = control.handle_position();
        assert!(half > 0.0 && half < 0.5, "{half}");
        animation::run_frame(&window, start + 260_000_000);
        assert_eq!(control.handle_position(), 0.0);
        animation::set_manual_frames(false);
    }

    #[test]
    fn mixes_channels_rounded() {
        assert_eq!(mix(Color::new(0, 0, 0, 0), Color::new(255, 255, 255, 255), 0.5), Color::new(128, 128, 128, 128));
        assert_eq!(mix(Color::new(200, 10, 0, 255), Color::new(100, 20, 0, 255), 0.25), Color::new(175, 13, 0, 255));
    }
}
