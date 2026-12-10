// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! A horizontal slider: a thin track filled in the accent colour up to a
//! round white handle with a soft shadow. A stepped slider marks its steps
//! under the track and is taller.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use skia_safe as sk;

use crate::colors::{ColorId, ColorProvider};
use crate::event::{KeyEvent, MouseButton, PointerEvent};
use crate::geometry::{Color, PointF, RectF, SizeF};
use crate::keys;
use crate::painter::{Painter, RoundedShape};
use crate::shapes::draw_smooth_rounded_rectangle;
use crate::view::{View, ViewCore, new_view};

const TRACK: f64 = 4.0;
const HANDLE: f64 = 22.0;
// The handle's drop shadow: radius 10, 21 samples, four pixels down.
const SHADOW_SIGMA: f64 = 5.0;
const SHADOW_RADIUS: f64 = 10.0;
const SHADOW_OFFSET: f64 = 4.0;

/// When the handle lands on a step.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum SnapMode {
    NoSnap,
    SnapAlways,
    /// The handle follows the pointer and lands on a step when let go.
    SnapOnRelease,
}

pub struct Slider {
    core: ViewCore,
    from: Cell<f64>,
    to: Cell<f64>,
    step: Cell<f64>,
    value: Cell<f64>,
    stepped: Cell<bool>,
    snap_mode: Cell<Option<SnapMode>>,
    pressed: Cell<bool>,
    drag_position: Cell<f64>,
    grab_offset: Cell<f64>,
    value_tool_tip: RefCell<Option<Rc<dyn Fn(f64) -> String>>>,
    on_moved: RefCell<Option<Rc<dyn Fn(f64)>>>,
    on_pressed_changed: RefCell<Option<Rc<dyn Fn()>>>,
}

fn clamp(value: f64, low: f64, high: f64) -> f64 {
    value.max(low).min(high)
}

impl Slider {
    /// From 0 to 1, continuous.
    pub fn new() -> Rc<Slider> {
        new_view(|core| Slider {
            core,
            from: Cell::new(0.0),
            to: Cell::new(1.0),
            step: Cell::new(0.0),
            value: Cell::new(0.0),
            stepped: Cell::new(false),
            snap_mode: Cell::new(None),
            pressed: Cell::new(false),
            drag_position: Cell::new(0.0),
            grab_offset: Cell::new(0.0),
            value_tool_tip: RefCell::new(None),
            on_moved: RefCell::new(None),
            on_pressed_changed: RefCell::new(None),
        })
    }

    /// While the person moves the handle.
    pub fn set_on_moved(&self, handler: impl Fn(f64) + 'static) {
        *self.on_moved.borrow_mut() = Some(Rc::new(handler));
    }

    /// When the handle is taken or let go; see [`Slider::is_pressed`].
    pub fn set_on_pressed_changed(&self, handler: impl Fn() + 'static) {
        *self.on_pressed_changed.borrow_mut() = Some(Rc::new(handler));
    }

    pub fn set_range(&self, from: f64, to: f64) {
        self.from.set(from);
        self.to.set(to);
        self.set_value(self.value.get());
        // The handle moves for the same value in another range.
        self.core.request_paint();
    }

    pub fn from(&self) -> f64 {
        self.from.get()
    }

    pub fn to(&self) -> f64 {
        self.to.get()
    }

    /// Values the pointer and the arrow keys move between; zero is
    /// continuous, and the arrow keys then move by 0.1.
    pub fn set_step_size(&self, step: f64) {
        self.step.set(step.max(0.0));
        self.core.request_paint();
    }

    /// Marks the steps under the track. The snap mode then defaults to
    /// [`SnapMode::SnapAlways`], otherwise to [`SnapMode::SnapOnRelease`].
    pub fn set_stepped(&self, stepped: bool) {
        if self.stepped.replace(stepped) != stepped {
            self.core.request_layout();
        }
    }

    pub fn set_snap_mode(&self, mode: SnapMode) {
        self.snap_mode.set(Some(mode));
    }

    pub fn snap_mode(&self) -> SnapMode {
        self.snap_mode.get().unwrap_or(if self.stepped.get() { SnapMode::SnapAlways } else { SnapMode::SnapOnRelease })
    }

    pub fn value(&self) -> f64 {
        self.value.get()
    }

    /// Clamped to the range, not snapped; tells no one.
    pub fn set_value(&self, value: f64) {
        let value = clamp(value, self.from.get().min(self.to.get()), self.from.get().max(self.to.get()));
        if value == self.value.get() {
            return;
        }
        self.value.set(value);
        self.core.request_paint();
        self.update_value_tool_tip();
    }

    /// A tool tip over the handle while it is held, its text the value as
    /// given.
    pub fn set_value_tool_tip(&self, text: impl Fn(f64) -> String + 'static) {
        *self.value_tool_tip.borrow_mut() = Some(Rc::new(text));
        self.update_value_tool_tip();
    }

    /// While the handle is held.
    pub fn is_pressed(&self) -> bool {
        self.pressed.get()
    }

    fn update_value_tool_tip(&self) {
        let (Some(window), Some(text)) = (self.core.window(), self.value_tool_tip.borrow().clone()) else { return };
        let Some(view) = self.core.view() else { return };
        if self.pressed.get() {
            window.pin_tool_tip(&view, self.handle_rect(), &text(self.value.get()));
        } else {
            window.unpin_tool_tip(&view);
        }
    }

    // On a step whenever there are steps.
    fn value_at(&self, position: f64) -> f64 {
        let (from, to, step) = (self.from.get(), self.to.get(), self.step.get());
        let value = (to - from) * position;
        if step <= 0.0 {
            return from + value;
        }
        from + (value / step).round() * step
    }

    fn snap_position(&self, position: f64) -> f64 {
        let range = self.to.get() - self.from.get();
        if range == 0.0 || self.step.get() <= 0.0 {
            return position;
        }
        let step = self.step.get() / range;
        clamp((position / step).round() * step, 0.0, 1.0)
    }

    fn position(&self) -> f64 {
        let (from, to) = (self.from.get(), self.to.get());
        if to == from { 0.0 } else { clamp((self.value.get() - from) / (to - from), 0.0, 1.0) }
    }

    // Where the handle shows: under the pointer while dragged.
    fn visual_position(&self) -> f64 {
        if self.pressed.get() { self.drag_position.get() } else { self.position() }
    }

    /// The handle, in the slider's coordinates.
    pub fn handle_rect(&self) -> RectF {
        let bounds = self.core.local_rect();
        let travel = (bounds.width - HANDLE).max(0.0);
        RectF::new(travel * self.visual_position(), (bounds.height - HANDLE) / 2.0, HANDLE, HANDLE)
    }

    fn move_to(&self, value: f64) {
        let value = clamp(value, self.from.get().min(self.to.get()), self.from.get().max(self.to.get()));
        if value == self.value.get() {
            return;
        }
        self.value.set(value);
        self.core.request_paint();
        let handler = self.on_moved.borrow().clone();
        if let Some(handler) = handler {
            handler(value);
        }
    }

    fn pressed_changed(&self) {
        let handler = self.on_pressed_changed.borrow().clone();
        if let Some(handler) = handler {
            handler();
        }
    }

    // Enabled, the handle is a layer under a drop shadow: the layer is
    // copied into the effect's source, padded across by the blur radius
    // (device pixels counted as logical ones), and that drawn where the
    // handle lies. Each copy filters the edge again.
    fn paint_handle_layer(painter: &mut Painter, handle: RectF, fill: Color, border: Color) {
        let scale = painter.scale();
        let canvas = painter.canvas();
        let surface = |width: i32, height: i32| {
            let info = sk::ImageInfo::new_n32_premul((width, height), None);
            let mut made = canvas.new_surface(&info, None).or_else(|| sk::surfaces::raster(&info, None, None))?;
            made.canvas().clear(sk::Color::TRANSPARENT);
            Some(made)
        };
        let padding = SHADOW_RADIUS * scale;
        let texture = (HANDLE.ceil() * scale).round() as i32;
        let padded = ((HANDLE + 2.0 * padding).ceil() * scale).round() as i32;
        let (Some(mut layer), Some(mut source)) = (surface(texture, texture), surface(padded, texture)) else { return };
        draw_smooth_rounded_rectangle(
            layer.canvas(),
            RectF::new(0.0, 0.0, HANDLE, HANDLE),
            HANDLE / 2.0,
            scale,
            fill,
            0.5,
            border,
            1.0,
        );
        let linear = sk::SamplingOptions::new(sk::FilterMode::Linear, sk::MipmapMode::None);
        source.canvas().draw_image_rect_with_sampling_options(
            layer.image_snapshot(),
            None,
            sk::Rect::from_xywh((padding * scale) as f32, 0.0, (HANDLE * scale) as f32, (HANDLE * scale) as f32),
            linear,
            &sk::Paint::default(),
        );
        let origin: PointF = painter.offset() + handle.top_left();
        let mut paint = sk::Paint::default();
        paint.set_alpha_f(painter.opacity() as f32);
        painter.canvas().draw_image_rect_with_sampling_options(
            source.image_snapshot(),
            None,
            sk::Rect::from_xywh(
                ((origin.x - padding) * scale) as f32,
                (origin.y * scale) as f32,
                ((HANDLE + 2.0 * padding) * scale) as f32,
                (HANDLE * scale) as f32,
            ),
            linear,
            &paint,
        );
    }
}

impl View for Slider {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    fn size_hint(&self) -> SizeF {
        SizeF::new(200.0, if self.stepped.get() { 32.0 } else { 27.0 })
    }

    fn visual_rect(&self) -> RectF {
        // The handle's shadow, wherever the handle is.
        let reach = Painter::shadow_reach(SHADOW_SIGMA);
        self.core.local_rect().adjusted(-reach, (SHADOW_OFFSET - reach).min(0.0), reach, SHADOW_OFFSET + reach)
    }

    fn accepts_pointer(&self) -> bool {
        true
    }

    fn accepts_focus(&self) -> bool {
        true
    }

    fn paint(&self, painter: &mut Painter) {
        let colors = ColorProvider::current();
        let enabled = self.core.is_enabled();
        let bounds = self.core.local_rect();
        let handle = self.handle_rect();
        let centre_y = bounds.height / 2.0;
        // The track runs between the handle's centres at both ends, its
        // round caps reaching a little past them.
        let start = HANDLE / 2.0 - TRACK / 2.0;
        let length = (bounds.width - HANDLE).max(0.0) + TRACK;
        let caps = RoundedShape::new(TRACK / 2.0, 0.0, crate::painter::Corners::Circular);

        painter.save();
        if !enabled {
            painter.multiply_opacity(0.4);
        }
        // Rounded rectangles, snapped as the rounded-rectangle shader draws
        // them.
        painter.draw_rounded_rect(
            RectF::new(start, centre_y - TRACK / 2.0, length, TRACK),
            caps,
            colors.get(ColorId::SLIDER_TRACK),
            0.0,
            Color::TRANSPARENT,
        );
        let position = self.visual_position();
        if position > 0.0 {
            let filled = (bounds.width - HANDLE).max(0.0) * position + TRACK;
            painter.draw_rounded_rect(
                RectF::new(start, centre_y - TRACK / 2.0, filled, TRACK),
                caps,
                colors.get(ColorId::SLIDER_TRACK_FILLED),
                0.0,
                Color::TRANSPARENT,
            );
        }
        let (from, to, step) = (self.from.get(), self.to.get(), self.step.get());
        if self.stepped.get() && step > 0.0 && to != from {
            let intervals = ((to - from).abs() / step).ceil() as i32;
            let travel = (bounds.width - HANDLE).max(0.0);
            // Marks only while they stay apart.
            if intervals > 0 && intervals <= (travel / 6.0) as i32 {
                let mark = colors.get(ColorId::SLIDER_TICK_MARK);
                for i in 0..=intervals {
                    let x = HANDLE / 2.0 + travel * (f64::from(i) / f64::from(intervals)).min(1.0);
                    painter.draw_rounded_rect(
                        RectF::new(x - 0.5, centre_y + 12.0, 1.0, 3.0),
                        RoundedShape::new(0.5, 0.0, crate::painter::Corners::Circular),
                        mark,
                        0.0,
                        Color::TRANSPARENT,
                    );
                }
            }
        }
        painter.restore();

        painter.save();
        if !enabled {
            painter.multiply_opacity(0.55);
        }
        let scale = painter.scale();
        let pressed = self.pressed.get();
        if enabled {
            // A drop shadow of radius 10 in device pixels: deviation
            // (radius + 1) / 3.3333.
            let sigma = (SHADOW_RADIUS * scale + 1.0) / 3.3333 / scale;
            painter.draw_shadow(
                handle,
                HANDLE / 2.0,
                sigma,
                colors.get(if pressed { ColorId::SLIDER_HANDLE_SHADOW_PRESSED } else { ColorId::SLIDER_HANDLE_SHADOW }),
                PointF::new(0.0, SHADOW_OFFSET),
            );
        }
        // A plain antialiased rectangle, its border not pixel aligned.
        let fill = colors.get(if pressed { ColorId::SLIDER_HANDLE_PRESSED } else { ColorId::SLIDER_HANDLE });
        let border = colors.get(ColorId::SLIDER_HANDLE_BORDER);
        if enabled {
            Self::paint_handle_layer(painter, handle, fill, border);
        } else {
            painter.draw_smooth_rectangle(handle, HANDLE / 2.0, fill, 0.5, border);
        }
        painter.restore();
    }

    fn pointer_press(&self, event: &PointerEvent) {
        if event.button != MouseButton::Left {
            return;
        }
        let handle = self.handle_rect();
        self.pressed.set(true);
        self.pressed_changed();
        self.drag_position.set(self.position());
        // Grabbing the handle keeps it where it was taken; elsewhere it
        // jumps there.
        self.grab_offset.set(if handle.contains(event.position) {
            event.position.x - (handle.x + HANDLE / 2.0)
        } else {
            0.0
        });
        self.pointer_move(event);
    }

    fn pointer_move(&self, event: &PointerEvent) {
        if !self.pressed.get() {
            return;
        }
        let travel = self.core.geometry().width - HANDLE;
        if travel <= 0.0 {
            return;
        }
        let mut fraction = clamp((event.position.x - self.grab_offset.get() - HANDLE / 2.0) / travel, 0.0, 1.0);
        if self.snap_mode() == SnapMode::SnapAlways {
            fraction = self.snap_position(fraction);
        }
        self.drag_position.set(fraction);
        self.core.request_paint();
        self.move_to(self.value_at(fraction));
        self.update_value_tool_tip();
    }

    fn pointer_release(&self, _event: &PointerEvent) {
        if !self.pressed.replace(false) {
            return;
        }
        self.pressed_changed();
        // The handle lands where the value is: on its step unless nothing
        // snaps.
        if self.snap_mode() == SnapMode::NoSnap {
            self.move_to(self.value_at(self.drag_position.get()));
        }
        self.core.request_paint();
        self.update_value_tool_tip();
    }

    fn key_press(&self, event: &KeyEvent) -> bool {
        // A step, or 0.1 without one.
        let step = if self.step.get() > 0.0 { self.step.get() } else { 0.1 };
        let direction = if self.to.get() >= self.from.get() { 1.0 } else { -1.0 };
        match event.key {
            keys::LEFT | keys::DOWN => self.move_to(self.value.get() - step * direction),
            keys::RIGHT | keys::UP => self.move_to(self.value.get() + step * direction),
            keys::HOME => self.move_to(self.from.get()),
            keys::END => self.move_to(self.to.get()),
            _ => return false,
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::NO_MODIFIER;
    use crate::layout::BoxLayout;
    use crate::test_input::TestInput;
    use crate::view::{LayoutHints, ViewRc};
    use crate::window::Window;

    fn hosted(slider: &Rc<Slider>) -> Window {
        slider.core().set_layout_hints(LayoutHints { preferred_width: 222.0, ..LayoutHints::default() });
        let column = BoxLayout::column();
        column.core().add_child(slider.as_view());
        let window = Window::new();
        window.resize(SizeF::new(300.0, 120.0));
        window.set_content_view(column.as_view());
        TestInput::configure(&window, 0, 0, TestInput::active_states());
        TestInput::set_keyboard_focus(&window, true);
        TestInput::layout(&window);
        window
    }

    fn pixels(image: &sk::Image) -> Vec<u8> {
        let pixmap = image.peek_pixels().unwrap();
        pixmap.bytes().unwrap().to_vec()
    }

    // ControlsTest.SliderSnapsToSteps
    #[test]
    fn snaps_to_steps() {
        let control = Slider::new();
        control.set_range(0.0, 10.0);
        control.set_step_size(1.0);
        let window = hosted(&control);
        let moved = Rc::new(Cell::new(-1.0));
        let into = moved.clone();
        control.set_on_moved(move |value| into.set(value));
        // The handle's centre travels 200 pixels, from 11 to 211.
        TestInput::click(&window, PointF::new(11.0 + 200.0 * 0.36, 16.0), MouseButton::Left);
        assert_eq!(control.value(), 4.0);
        assert_eq!(moved.get(), 4.0);
        control.core().set_focus(crate::event::FocusReason::Other);
        TestInput::type_key(&window, keys::RIGHT, NO_MODIFIER, "");
        assert_eq!(control.value(), 5.0);
        TestInput::type_key(&window, keys::END, NO_MODIFIER, "");
        assert_eq!(control.value(), 10.0);
    }

    // ControlsTest.SliderRepaintsForANewRange: the same value in another
    // range moves the handle.
    #[test]
    fn repaints_for_a_new_range() {
        let control = Slider::new();
        control.set_value(0.5);
        let window = hosted(&control);
        let before = pixels(&TestInput::grab(&window, 1.0));
        control.set_range(0.0, 100.0);
        assert_eq!(control.value(), 0.5);
        let after = pixels(&TestInput::grab(&window, 1.0));
        assert_ne!(before, after);
    }

    // ControlsTest.SliderSnapModes
    #[test]
    fn snap_modes() {
        let control = Slider::new();
        control.set_range(0.0, 10.0);
        control.set_step_size(1.0);
        let window = hosted(&control);
        let pressed = Rc::new(RefCell::new(Vec::new()));
        let (into, slider) = (pressed.clone(), Rc::downgrade(&control));
        control.set_on_pressed_changed(move || into.borrow_mut().push(slider.upgrade().unwrap().is_pressed()));
        // Unstepped: 27 tall, no marks, and the handle follows the pointer
        // between steps until it is let go.
        assert_eq!(control.core().geometry().height, 27.0);
        TestInput::press(&window, PointF::new(11.0 + 200.0 * 0.36, 13.0), MouseButton::Left);
        assert_eq!(control.value(), 4.0);
        assert_eq!(*pressed.borrow(), [true]);
        TestInput::move_pointer(&window, PointF::new(11.0 + 200.0 * 0.53, 13.0));
        assert_eq!(control.value(), 5.0);
        let dragged = pixels(&TestInput::grab(&window, 1.0));
        TestInput::release(&window, PointF::new(11.0 + 200.0 * 0.53, 13.0), MouseButton::Left);
        let landed = pixels(&TestInput::grab(&window, 1.0));
        assert_eq!(*pressed.borrow(), [true, false]);
        assert_ne!(dragged, landed);

        control.set_stepped(true);
        TestInput::layout(&window);
        assert_eq!(control.core().geometry().height, 32.0);
    }

    // ControlsTest.SliderShowsItsValueWhileHeld
    #[test]
    fn shows_its_value_while_held() {
        let control = Slider::new();
        control.set_range(0.0, 100.0);
        control.set_step_size(1.0);
        let window = hosted(&control);
        let texts = Rc::new(RefCell::new(Vec::<String>::new()));
        let into = texts.clone();
        control.set_value_tool_tip(move |value| {
            let text = (value as i32).to_string();
            into.borrow_mut().push(text.clone());
            text
        });
        TestInput::press(&window, PointF::new(11.0 + 200.0 * 0.5, 13.0), MouseButton::Left);
        assert_eq!(TestInput::tool_tip(&window).as_deref(), Some("50"));
        TestInput::move_pointer(&window, PointF::new(11.0 + 200.0 * 0.75, 13.0));
        assert_eq!(texts.borrow().last().map(String::as_str), Some("75"));
        assert_eq!(TestInput::tool_tip(&window).as_deref(), Some("75"));
        TestInput::release(&window, PointF::new(11.0 + 200.0 * 0.75, 13.0), MouseButton::Left);
        assert_eq!(TestInput::tool_tip(&window), None);
    }

    #[test]
    fn keys_move_by_a_tenth_without_steps() {
        let control = Slider::new();
        let window = hosted(&control);
        control.core().set_focus(crate::event::FocusReason::Other);
        TestInput::type_key(&window, keys::UP, NO_MODIFIER, "");
        assert!((control.value() - 0.1).abs() < 1e-12);
        TestInput::type_key(&window, keys::HOME, NO_MODIFIER, "");
        assert_eq!(control.value(), 0.0);
        // A reversed range moves the other way.
        control.set_range(1.0, 0.0);
        TestInput::type_key(&window, keys::RIGHT, NO_MODIFIER, "");
        assert_eq!(control.value(), 0.0);
    }
}
