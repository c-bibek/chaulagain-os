// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! A row of equal buttons, one of them current: a segmented control, a
//! pill, or its tab bar, a rounded box. Each button is a Tab stop of its
//! own; Space presses it and picks it on release. The plate glides to a
//! picked button on a critically damped spring, stretching a little with
//! its speed; a pick during the glide carries on from where the plate is
//! and how fast it moves.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::time::Duration;

use danphe_base::event_loop::{EventLoop, TimerId};

use crate::animation::{FrameClient, Ticker};
use crate::colors::{ColorId, ColorProvider, ColorRecipe};
use crate::event::{FocusReason, KeyEvent, MouseButton, NO_MODIFIER, PointerEvent};
use crate::geometry::{Color, PointF, RectF, SizeF};
use crate::keys;
use crate::label::Label;
use crate::painter::{Corners, Painter, RoundedShape, theme_corners};
use crate::text::TextAlignment;
use crate::theme::Theme;
use crate::view::{View, ViewCore, ViewRc, new_view};

// 32 high inside a padding of 2, the plate 2 inside its button. A tab bar: a
// tab button high, without padding.
const SEGMENTED_HEIGHT: f64 = 32.0;
const TAB_HEIGHT: f64 = 38.0;
const SEGMENTED_PADDING: f64 = 2.0;
const PLATE_INSET: f64 = 2.0;
const PRESS_DELAY: Duration = Duration::from_millis(50);
// The plate's spring: the period it would swing at undamped, in seconds.
const GLIDE_RESPONSE: f64 = 0.3;
// How much wider the plate grows at the top speed of a glide of a button,
// and at any faster.
const STRETCH: f64 = 0.08;

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum SegmentedStyle {
    Segmented,
    Tabs,
}

/// One button: a focusable view around its label.
pub struct Segment {
    core: ViewCore,
    control: Weak<SegmentedControl>,
    label: Rc<Label>,
}

impl Segment {
    fn new(control: Weak<SegmentedControl>, text: &str) -> Rc<Segment> {
        let label = Label::new(text);
        // Plain text, coloured rather than faded.
        label.edit(|block| block.set_fades_when_disabled(false));
        label.set_text_alignment(TextAlignment::Center);
        label.set_vertically_centered(true);
        let segment = new_view(|core| Segment { core, control, label: label.clone() });
        segment.core.add_child(label.as_view());
        segment
    }

    pub fn label(&self) -> &Rc<Label> {
        &self.label
    }

    fn index(&self) -> i32 {
        let Some(control) = self.control.upgrade() else { return -1 };
        let segments = control.segments.borrow();
        segments.iter().position(|segment| std::ptr::eq(&**segment, self)).map_or(-1, |index| index as i32)
    }
}

impl View for Segment {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    fn accepts_focus(&self) -> bool {
        true
    }

    fn layout(&self) {
        self.label.core().set_geometry(self.core.local_rect());
    }

    fn key_press(&self, event: &KeyEvent) -> bool {
        if event.key != keys::SPACE || event.modifiers != NO_MODIFIER {
            return false;
        }
        if let Some(control) = self.control.upgrade() {
            control.set_pressed(self.index());
        }
        true
    }

    fn key_release(&self, event: &KeyEvent) -> bool {
        let Some(control) = self.control.upgrade() else { return false };
        let index = self.index();
        if event.key != keys::SPACE || control.pressed.get() != index {
            return false;
        }
        control.set_pressed(-1);
        control.pick(index);
        true
    }

    fn focus_out(&self) {
        if let Some(control) = self.control.upgrade() {
            if control.pressed.get() == self.index() {
                control.set_pressed(-1);
            }
        }
    }
}

// The plate's spring, on the window's frames.
struct Glide {
    control: Weak<SegmentedControl>,
    ticker: Ticker,
    target: Cell<f64>,
    velocity: Cell<f64>,
    last_frame_ns: Cell<u64>,
}

impl Glide {
    fn new(control: Weak<SegmentedControl>, window: &crate::window::Window) -> Rc<Glide> {
        Rc::new_cyclic(|this: &Weak<Glide>| {
            let client: Weak<dyn FrameClient> = this.clone();
            Glide {
                control,
                ticker: Ticker::new(Some(window), client),
                target: Cell::new(0.0),
                velocity: Cell::new(0.0),
                last_frame_ns: Cell::new(0),
            }
        })
    }

    fn is_running(&self) -> bool {
        self.ticker.is_ticking()
    }

    fn start(&self, target: f64) {
        self.target.set(target);
        if !self.ticker.is_ticking() {
            self.last_frame_ns.set(0);
            self.ticker.start();
        }
    }

    fn stop(&self) {
        self.velocity.set(0.0);
        self.ticker.stop();
    }
}

impl FrameClient for Glide {
    fn tick(&self, frame_time_ns: u64) {
        let Some(control) = self.control.upgrade() else { return };
        let last = self.last_frame_ns.get();
        let seconds = if last != 0 && frame_time_ns > last { (frame_time_ns - last) as f64 / 1e9 } else { 0.0 };
        self.last_frame_ns.set(frame_time_ns);
        let omega = 2.0 * std::f64::consts::PI / GLIDE_RESPONSE;
        let target = self.target.get();
        let offset = control.plate_position.get() - target;
        let coefficient = self.velocity.get() + omega * offset;
        let decay = (-omega * seconds).exp();
        let next = (offset + coefficient * seconds) * decay;
        let velocity = (coefficient - omega * (offset + coefficient * seconds)) * decay;
        self.velocity.set(velocity);
        if next.abs() < 1e-3 && velocity.abs() < 1e-2 {
            self.stop();
            control.set_plate_position(target, 0.0);
            return;
        }
        // From rest, a glide of one button peaks at omega / e buttons a
        // second.
        let top_speed = omega / std::f64::consts::E;
        control.set_plate_position(target + next, STRETCH * (velocity.abs() / top_speed).min(1.0));
    }
}

pub struct SegmentedControl {
    core: ViewCore,
    this: RefCell<Weak<SegmentedControl>>,
    style: SegmentedStyle,
    segments: RefCell<Vec<Rc<Segment>>>,
    current: Cell<i32>,
    pressed: Cell<i32>,
    press_shown: Cell<bool>,
    press_timer: Cell<Option<TimerId>>,
    content_height: Cell<f64>,
    plate_inset: Cell<f64>,
    font_size: Cell<f64>,
    track_color: Cell<Option<ColorRecipe>>,
    // In buttons: the current index at rest.
    plate_position: Cell<f64>,
    plate_stretch: Cell<f64>,
    glide: RefCell<Option<Rc<Glide>>>,
    on_current_changed: RefCell<Option<Rc<dyn Fn(i32)>>>,
}

/// A tab bar: a [`SegmentedControl`] in its tab style.
pub struct TabBar;

impl TabBar {
    #[allow(clippy::new_ret_no_self)]
    pub fn new<S: AsRef<str>>(items: &[S]) -> Rc<SegmentedControl> {
        SegmentedControl::with_style(items, SegmentedStyle::Tabs)
    }
}

impl SegmentedControl {
    pub fn new<S: AsRef<str>>(items: &[S]) -> Rc<SegmentedControl> {
        SegmentedControl::with_style(items, SegmentedStyle::Segmented)
    }

    pub fn with_style<S: AsRef<str>>(items: &[S], style: SegmentedStyle) -> Rc<SegmentedControl> {
        let control = new_view(|core| SegmentedControl {
            core,
            this: RefCell::new(Weak::new()),
            style,
            segments: RefCell::new(Vec::new()),
            current: Cell::new(0),
            pressed: Cell::new(-1),
            press_shown: Cell::new(false),
            press_timer: Cell::new(None),
            content_height: Cell::new(if style == SegmentedStyle::Segmented { SEGMENTED_HEIGHT } else { TAB_HEIGHT }),
            plate_inset: Cell::new(PLATE_INSET),
            font_size: Cell::new(0.0),
            track_color: Cell::new(None),
            plate_position: Cell::new(0.0),
            plate_stretch: Cell::new(0.0),
            glide: RefCell::new(None),
            on_current_changed: RefCell::new(None),
        });
        *control.this.borrow_mut() = Rc::downgrade(&control);
        control.set_items(items);
        control
    }

    /// After the person picked a button.
    pub fn set_on_current_changed(&self, handler: impl Fn(i32) + 'static) {
        *self.on_current_changed.borrow_mut() = Some(Rc::new(handler));
    }

    pub fn style(&self) -> SegmentedStyle {
        self.style
    }

    pub fn set_items<S: AsRef<str>>(&self, items: &[S]) {
        let old: Vec<Rc<Segment>> = std::mem::take(&mut *self.segments.borrow_mut());
        for segment in old {
            self.core.take_child(&segment.as_view());
        }
        let mut segments = Vec::new();
        for item in items {
            let segment = Segment::new(self.this.borrow().clone(), item.as_ref());
            segment.label.set_font_size(self.font_size.get());
            self.core.add_child(segment.as_view());
            segments.push(segment);
        }
        let count = segments.len() as i32;
        *self.segments.borrow_mut() = segments;
        self.current.set(self.current.get().clamp(0, (count - 1).max(0)));
        self.pressed.set(-1);
        if let Some(glide) = self.glide.borrow().as_ref() {
            glide.stop();
        }
        self.set_plate_position(f64::from(self.current.get()), 0.0);
        self.update_colors();
        self.core.request_layout();
    }

    pub fn count(&self) -> usize {
        self.segments.borrow().len()
    }

    /// The buttons, for what reaches into them.
    pub fn segments(&self) -> Vec<Rc<Segment>> {
        self.segments.borrow().clone()
    }

    pub fn current_index(&self) -> i32 {
        self.current.get()
    }

    /// Tells no one; glides only when asked to.
    pub fn set_current_index(&self, index: i32, animated: bool) {
        if index < 0 || index >= self.count() as i32 || index == self.current.get() {
            return;
        }
        self.move_to(index, animated);
    }

    pub fn is_gliding(&self) -> bool {
        self.glide.borrow().as_ref().is_some_and(|glide| glide.is_running())
    }

    /// The buttons' height inside the padding: 32 for a segmented control,
    /// 38 for a tab bar.
    pub fn set_content_height(&self, height: f64) {
        if self.content_height.replace(height) != height {
            self.core.request_layout();
        }
    }

    /// Between a button's edges and the plate on it: 2 unless set.
    pub fn set_plate_inset(&self, inset: f64) {
        if self.plate_inset.replace(inset) != inset {
            self.core.request_paint();
        }
    }

    /// Logical pixels; 0 follows the theme.
    pub fn set_font_size(&self, size: f64) {
        if self.font_size.replace(size) == size {
            return;
        }
        for segment in self.segments.borrow().iter() {
            segment.label.set_font_size(size);
        }
        self.core.request_layout();
    }

    /// The segmented track; unset is the translucent one.
    pub fn set_track_color(&self, color: Option<ColorRecipe>) {
        self.track_color.set(color);
        self.core.request_paint();
    }

    /// Around the buttons: 2 for a segmented control, none for a tab bar.
    pub fn padding(&self) -> f64 {
        if self.style == SegmentedStyle::Segmented { SEGMENTED_PADDING } else { 0.0 }
    }

    /// A button's own width, its label's.
    pub fn implicit_item_width(&self, index: usize) -> f64 {
        self.segments.borrow().get(index).map_or(0.0, |segment| segment.label.size_hint().width)
    }

    fn inner(&self) -> RectF {
        let padding = self.padding();
        self.core.local_rect().adjusted(padding, padding, -padding, -padding)
    }

    // Equal shares of what the padding leaves.
    fn item_rect(&self, index: usize) -> RectF {
        let inner = self.inner();
        let count = self.count();
        let width = if count == 0 { 0.0 } else { inner.width / count as f64 };
        RectF::new(inner.x + width * index as f64, inner.y, width, inner.height)
    }

    /// The plate's rect as now drawn, in the control's coordinates.
    pub fn plate_rect(&self) -> RectF {
        let count = self.count();
        if count == 0 {
            return RectF::default();
        }
        let inner = self.inner();
        let width = inner.width / count as f64;
        let grown = width * (1.0 + self.plate_stretch.get());
        // Kept inside the track while it stretches at an end button.
        let x = inner.x.max((inner.x + width * self.plate_position.get() - (grown - width) / 2.0).min(inner.right() - grown));
        let inset = self.plate_inset.get();
        RectF::new(x, inner.y, grown, inner.height).adjusted(inset, inset, -inset, -inset)
    }

    fn item_at(&self, point: PointF) -> i32 {
        (0..self.count()).find(|&index| self.item_rect(index).contains(point)).map_or(-1, |index| index as i32)
    }

    fn pick(&self, index: i32) {
        if index < 0 || index >= self.count() as i32 || index == self.current.get() {
            return;
        }
        self.move_to(index, true);
        let handler = self.on_current_changed.borrow().clone();
        if let Some(handler) = handler {
            handler(index);
        }
    }

    fn move_to(&self, index: i32, animated: bool) {
        self.current.set(index);
        let window = self.core.window();
        let target = f64::from(index);
        let Some(window) = window.filter(|_| animated && (self.plate_position.get() - target).abs() >= 1e-6) else {
            if let Some(glide) = self.glide.borrow().as_ref() {
                glide.stop();
            }
            self.set_plate_position(target, 0.0);
            return;
        };
        let glide = self.glide.borrow_mut().get_or_insert_with(|| Glide::new(self.this.borrow().clone(), &window)).clone();
        glide.start(target);
    }

    fn set_plate_position(&self, position: f64, stretch: f64) {
        self.plate_position.set(position);
        self.plate_stretch.set(stretch.max(0.0));
        self.core.request_paint();
    }

    fn update_colors(&self) {
        let enabled = self.core.is_enabled();
        for (index, segment) in self.segments.borrow().iter().enumerate() {
            // The disabled text colour, half the text colour while pressed.
            let color = if !enabled {
                Some(ColorRecipe::Same(ColorId::DISABLED_TEXT))
            } else if index as i32 == self.pressed.get() && self.press_shown.get() {
                Some(ColorRecipe::Same(ColorId::SEGMENTED_CONTROL_TEXT_PRESSED))
            } else {
                None
            };
            segment.label.set_color(color);
        }
    }

    fn set_pressed(&self, index: i32) {
        if self.pressed.replace(index) == index {
            return;
        }
        // A quick click shows no pressed label; a held press does.
        self.press_shown.set(false);
        let event_loop = EventLoop::current();
        if let (Some(timer), Some(event_loop)) = (self.press_timer.take(), event_loop.as_ref()) {
            event_loop.stop_timer(timer);
        }
        if index >= 0 {
            if let Some(event_loop) = event_loop {
                let weak = self.this.borrow().clone();
                let timer = event_loop.start_timer(PRESS_DELAY, false, move || {
                    let Some(control) = weak.upgrade() else { return };
                    control.press_timer.set(None);
                    control.press_shown.set(true);
                    control.update_colors();
                });
                self.press_timer.set(Some(timer));
            }
        }
        self.update_colors();
    }
}

impl Drop for SegmentedControl {
    fn drop(&mut self) {
        if let (Some(timer), Some(event_loop)) = (self.press_timer.take(), EventLoop::current()) {
            event_loop.stop_timer(timer);
        }
    }
}

impl View for SegmentedControl {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    /// The buttons' own widths, the padding and a small spacing; the
    /// buttons share the width given equally.
    fn size_hint(&self) -> SizeF {
        let width: f64 = (0..self.count()).map(|index| self.implicit_item_width(index)).sum();
        let padding = self.padding();
        let spacing = Theme::with(|theme| theme.small_spacing);
        SizeF::new(width + 2.0 * padding + spacing, self.content_height.get() + 2.0 * padding)
    }

    fn accepts_pointer(&self) -> bool {
        true
    }

    fn layout(&self) {
        for (index, segment) in self.segments.borrow().iter().enumerate() {
            segment.core().set_geometry(self.item_rect(index));
        }
    }

    fn paint(&self, painter: &mut Painter) {
        let theme = Theme::current();
        let colors = ColorProvider::current();
        let bounds = self.core.local_rect();
        let plate = colors.get(ColorId::SEGMENTED_CONTROL_PLATE);
        let tab_radius = theme.small_radius + 2.0;
        if self.style == SegmentedStyle::Segmented {
            let track = self.track_color.get().map_or_else(|| colors.get(ColorId::SEGMENTED_CONTROL_TRACK), ColorRecipe::resolve);
            painter.draw_rounded_rect(
                bounds,
                RoundedShape::new(bounds.height / 2.0, 0.0, Corners::Circular),
                track,
                0.0,
                Color::TRANSPARENT,
            );
        } else {
            painter.draw_rounded_rect(
                bounds,
                RoundedShape::new(tab_radius, 0.0, theme_corners()),
                colors.get(ColorId::SEGMENTED_TAB_BACKGROUND),
                0.0,
                Color::TRANSPARENT,
            );
        }
        let current = self.current.get();
        if current < 0 || current >= self.count() as i32 {
            return;
        }

        let highlight = self.plate_rect();
        if self.style == SegmentedStyle::Segmented {
            // A plain rectangle with a drop shadow: Gaussian deviation
            // (radius + 1) / 3.33.
            painter.draw_shadow(
                highlight,
                highlight.height / 2.0,
                1.2,
                colors.get(ColorId::SEGMENTED_CONTROL_PLATE_SHADOW),
                PointF::new(0.0, 1.0),
            );
            painter.draw_smooth_rectangle(highlight, highlight.height / 2.0, plate, 0.0, Color::TRANSPARENT);
        } else {
            // Concentric with the bar through the inset.
            let shadow = colors.get(ColorId::SEGMENTED_TAB_PLATE_SHADOW);
            if shadow.a > 0 {
                painter.draw_shadow(highlight, theme.small_radius, 0.9, shadow, PointF::default());
            }
            painter.draw_rounded_rect(
                highlight,
                RoundedShape::new(tab_radius, self.plate_inset.get(), theme_corners()),
                plate,
                0.0,
                Color::TRANSPARENT,
            );
        }
    }

    fn enabled_changed(&self) {
        self.update_colors();
    }

    fn pointer_press(&self, event: &PointerEvent) {
        if event.button != MouseButton::Left {
            return;
        }
        let index = self.item_at(event.position);
        if index >= 0 {
            let segment = self.segments.borrow()[index as usize].clone();
            segment.core().set_focus(FocusReason::Mouse);
        }
        self.set_pressed(index);
    }

    fn pointer_release(&self, event: &PointerEvent) {
        let pressed = self.pressed.get();
        self.set_pressed(-1);
        if pressed >= 0 && self.item_at(event.position) == pressed {
            self.pick(pressed);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::animation;
    use crate::event::SHIFT;
    use crate::layout::BoxLayout;
    use crate::test_input::TestInput;
    use crate::window::Window;

    fn hosted(control: &Rc<SegmentedControl>) -> Window {
        let column = BoxLayout::column();
        column.core().add_child(control.as_view());
        let window = Window::new();
        window.resize(SizeF::new(300.0, 120.0));
        window.set_content_view(column.as_view());
        TestInput::configure(&window, 0, 0, TestInput::active_states());
        TestInput::set_keyboard_focus(&window, true);
        TestInput::layout(&window);
        window
    }

    // ControlsTest.SegmentedControlPicksByPointerAndSpace
    #[test]
    fn picks_by_pointer_and_space() {
        let control = SegmentedControl::new(&["A", "B", "C"]);
        let window = hosted(&control);
        assert_eq!(control.size_hint().height, 36.0);
        let picked = Rc::new(Cell::new(-1));
        let into = picked.clone();
        control.set_on_current_changed(move |index| into.set(index));
        let bounds = control.core().geometry();
        TestInput::click(&window, PointF::new(bounds.x + bounds.width / 6.0, bounds.y + 10.0), MouseButton::Left);
        assert_eq!(control.current_index(), 0);
        TestInput::click(&window, PointF::new(bounds.x + bounds.width * 5.0 / 6.0, bounds.y + 10.0), MouseButton::Left);
        assert_eq!(control.current_index(), 2);
        assert_eq!(picked.get(), 2);

        // The click focused the third button; Shift+Tab goes to the second.
        TestInput::type_key(&window, keys::TAB, SHIFT, "");
        TestInput::press_key(&window, TestInput::key(keys::SPACE, NO_MODIFIER, " "));
        assert_eq!(control.current_index(), 2);
        TestInput::release_key(&window, TestInput::key(keys::SPACE, NO_MODIFIER, " "));
        assert_eq!(control.current_index(), 1);
        assert_eq!(picked.get(), 1);
    }

    // ControlsTest.SegmentedControlPlateGlides
    #[test]
    fn plate_glides() {
        animation::set_manual_frames(true);
        let control = SegmentedControl::new(&["A", "B", "C"]);
        let window = hosted(&control);
        let time = Cell::new(1_000_000_000u64);
        let frames = |count: usize| {
            for _ in 0..count {
                time.set(time.get() + 16_666_667);
                animation::run_frame(&window, time.get());
                TestInput::layout(&window);
            }
        };
        let mut rest = Vec::new();
        for i in [0, 1, 2, 0] {
            control.set_current_index(i, false);
            assert!(!control.is_gliding());
            if rest.len() < 3 {
                rest.push(control.plate_rect());
            }
        }
        frames(1);

        let bounds = control.core().geometry();
        TestInput::click(&window, PointF::new(bounds.x + bounds.width * 5.0 / 6.0, bounds.y + 10.0), MouseButton::Left);
        assert_eq!(control.current_index(), 2);
        assert!(control.is_gliding());
        let (mut widest, mut furthest) = (0.0f64, 0.0f64);
        for _ in 0..60 {
            if !control.is_gliding() {
                break;
            }
            frames(1);
            widest = widest.max(control.plate_rect().width);
            furthest = furthest.max(control.plate_rect().x);
        }
        assert!(!control.is_gliding());
        assert!(widest > rest[0].width * 1.04);
        assert!((furthest - rest[2].x).abs() < 1e-9);
        assert!((control.plate_rect().x - rest[2].x).abs() < 1e-9);
        assert!((control.plate_rect().width - rest[2].width).abs() < 1e-9);

        // From the last button to the middle one the plate stops at it.
        TestInput::click(&window, PointF::new(bounds.x + bounds.width / 2.0, bounds.y + 10.0), MouseButton::Left);
        let mut nearest = rest[2].x;
        for _ in 0..60 {
            if !control.is_gliding() {
                break;
            }
            frames(1);
            nearest = nearest.min(control.plate_rect().x);
        }
        assert!(nearest >= rest[1].x - 1e-9);
        assert!((control.plate_rect().x - rest[1].x).abs() < 1e-9);

        // A pick during a glide carries on from where the plate is.
        control.set_current_index(0, true);
        frames(5);
        let midway = control.plate_rect().x;
        assert!(midway < rest[1].x);
        assert!(midway > rest[0].x);
        control.set_current_index(2, true);
        frames(1);
        assert!((control.plate_rect().x - midway).abs() < (rest[1].x - rest[0].x) / 2.0);
        frames(60);
        assert!((control.plate_rect().x - rest[2].x).abs() < 1e-9);
        animation::set_manual_frames(false);
    }

    // ControlsTest.SegmentedControlPlateInset
    #[test]
    fn plate_inset() {
        let control = SegmentedControl::new(&["A", "B", "C"]);
        let _window = hosted(&control);
        let track = control.core().local_rect();
        let padding = control.padding();
        let button = (track.width - 2.0 * padding) / 3.0;
        for inset in [2.0, 0.0, 3.5] {
            control.set_plate_inset(inset);
            for i in 0..3 {
                control.set_current_index(i, false);
                let plate = control.plate_rect();
                assert!((plate.x - (track.x + padding + button * f64::from(i) + inset)).abs() < 1e-9);
                assert!((plate.width - (button - 2.0 * inset)).abs() < 1e-9);
                assert_eq!(plate.y, track.y + padding + inset);
                assert_eq!(track.bottom() - plate.bottom(), padding + inset);
            }
        }
    }

    #[test]
    fn a_tab_bar_has_no_padding() {
        let bar = TabBar::new(&["One", "Two"]);
        assert_eq!(bar.style(), SegmentedStyle::Tabs);
        assert_eq!(bar.padding(), 0.0);
        assert_eq!(bar.size_hint().height, 38.0);
        bar.set_items(&["Only"]);
        assert_eq!(bar.count(), 1);
        assert_eq!(bar.current_index(), 0);
    }
}
