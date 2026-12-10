// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Drives a window as the compositor would, so tests can work views
//! without one: configures, keyboard focus, keys, the pointer, the input
//! method, and the window drawn into an image. Positions are in window
//! coordinates.

use skia_safe as sk;

use crate::event::{CursorShape, KeyEvent, Modifiers, MouseButton, NO_MODIFIER, ScrollEvent, TextInputEvent};
use crate::geometry::{PointF, SizeF};
use crate::painter::Painter;
use crate::wayland::{SurfaceEvent, SurfaceHandler, WindowStates};
use crate::window::Window;

pub struct TestInput;

impl TestInput {
    fn send(window: &Window, event: SurfaceEvent) {
        window.inner().surface_event(event);
    }

    /// A configure from the compositor; a zero size leaves the choice to
    /// the window.
    pub fn configure(window: &Window, width: i32, height: i32, states: WindowStates) {
        Self::send(window, SurfaceEvent::Configure { width, height, states });
    }

    /// The person dragging an edge of the window to `size`.
    pub fn resize_interactively(window: &Window, size: SizeF) {
        Self::send(window, SurfaceEvent::InteractiveResize(true));
        Self::configure(window, size.width as i32, size.height as i32, window.states());
        Self::send(window, SurfaceEvent::InteractiveResize(false));
    }

    /// The largest size the compositor lets the window take.
    pub fn configure_bounds(window: &Window, width: i32, height: i32) {
        Self::send(window, SurfaceEvent::ConfigureBounds { width, height });
    }

    /// The compositor's preferred scale.
    pub fn set_scale(window: &Window, scale: f64) {
        Self::send(window, SurfaceEvent::Scale(scale));
    }

    pub fn set_keyboard_focus(window: &Window, focused: bool) {
        Self::send(window, if focused { SurfaceEvent::KeyboardEnter } else { SurfaceEvent::KeyboardLeave });
    }

    /// The pointer coming in over the window.
    pub fn enter_pointer(window: &Window, position: PointF) {
        Self::send(window, SurfaceEvent::PointerEnter(position));
    }

    /// The pointer's look the window last asked for: none since the pointer
    /// came in, until it asks.
    pub fn cursor_shape(window: &Window) -> Option<CursorShape> {
        window.inner().last_cursor_shape()
    }

    pub fn move_pointer(window: &Window, position: PointF) {
        Self::send(window, SurfaceEvent::PointerMotion(position));
    }

    /// A wheel or touchpad scroll with the pointer at `position`.
    pub fn scroll(window: &Window, position: PointF, event: ScrollEvent) {
        Self::move_pointer(window, position);
        Self::send(window, SurfaceEvent::Scroll(event));
    }

    /// A touchpad gesture over the window, as the compositor sends it.
    pub fn gesture(window: &Window, event: crate::event::GestureEvent) {
        Self::send(window, SurfaceEvent::Gesture(event));
    }

    /// Fingers coming to rest on the touchpad.
    pub fn hold(window: &Window) {
        Self::send(window, SurfaceEvent::Hold);
    }

    pub fn leave_pointer(window: &Window) {
        Self::send(window, SurfaceEvent::PointerLeave);
    }

    pub fn press(window: &Window, position: PointF, button: MouseButton) {
        Self::move_pointer(window, position);
        Self::send(window, SurfaceEvent::PointerButton { button, pressed: true, serial: 1 });
    }

    pub fn release(window: &Window, position: PointF, button: MouseButton) {
        Self::move_pointer(window, position);
        Self::send(window, SurfaceEvent::PointerButton { button, pressed: false, serial: 1 });
    }

    pub fn click(window: &Window, position: PointF, button: MouseButton) {
        Self::press(window, position, button);
        Self::release(window, position, button);
    }

    pub fn press_key(window: &Window, event: KeyEvent) {
        Self::send(window, SurfaceEvent::Key { event, pressed: true });
    }

    pub fn release_key(window: &Window, event: KeyEvent) {
        Self::send(window, SurfaceEvent::Key { event, pressed: false });
    }

    /// A key event, not repeated, with no hardware code.
    pub fn key(key: u32, modifiers: Modifiers, text: &str) -> KeyEvent {
        KeyEvent { key, keycode: 0, text: text.to_owned(), modifiers, repeat: false }
    }

    /// A press and a release.
    pub fn type_key(window: &Window, key: u32, modifiers: Modifiers, text: &str) {
        let event = Self::key(key, modifiers, text);
        Self::press_key(window, event.clone());
        Self::release_key(window, event);
    }

    /// Each character as a key that produces it.
    pub fn type_text(window: &Window, text: &str) {
        for c in text.chars() {
            let key = if c.is_ascii() { c as u32 } else { 0 };
            Self::type_key(window, key, NO_MODIFIER, &c.to_string());
        }
    }

    /// As an input method sends it to the focused view.
    pub fn input_method(window: &Window, event: TextInputEvent) {
        Self::send(window, SurfaceEvent::TextInput(event));
    }

    /// A drag entering the window at `position`, offered `offer`; the
    /// action the target would take.
    pub fn drag_enter(window: &Window, position: PointF, offer: std::rc::Rc<dyn crate::drag::DropOffer>) -> u32 {
        window.inner().drag_enter(position, offer, NO_MODIFIER)
    }

    pub fn drag_move(window: &Window, position: PointF) -> u32 {
        window.inner().drag_motion(position, NO_MODIFIER)
    }

    pub fn drag_leave(window: &Window) {
        window.inner().drag_leave();
    }

    /// The drop; the action the target took.
    pub fn drop(window: &Window) -> u32 {
        window.inner().drop_here()
    }

    /// The compositor asking the window to close, as its close control or
    /// a shortcut does.
    pub fn request_close(window: &Window) {
        Self::send(window, SurfaceEvent::CloseRequested);
    }

    /// Lays the window out as a frame would.
    pub fn layout(window: &Window) {
        window.inner().layout_for_test();
    }

    /// The window's content drawn at `scale` into an image of its size,
    /// over its background colour, as a frame draws it.
    pub fn grab(window: &Window, scale: f64) -> sk::Image {
        Self::layout(window);
        let size: SizeF = window.size();
        let width = (size.width * scale).round().max(1.0) as i32;
        let height = (size.height * scale).round().max(1.0) as i32;
        let mut surface = sk::surfaces::raster_n32_premul((width, height)).expect("a raster surface");
        let background = window.background_color();
        surface.canvas().clear(sk::Color::from_argb(background.a, background.r, background.g, background.b));
        let mut painter = Painter::new(surface.canvas(), scale);
        window.inner().paint_views(&mut painter);
        surface.image_snapshot()
    }

    /// The window drawn as a frame draws it on screen: at the scale the
    /// compositor gave it, with its surface's text settings, over its
    /// background colour, into premultiplied BGRA.
    pub fn frame(window: &Window) -> Option<sk::Image> {
        window.inner().grab_frame()
    }

    /// Renders a frame as on screen into a chain of three buffers, repainting
    /// only what changed since each buffer's last frame; returns the buffer.
    pub fn present_frame(window: &Window, frame_time_ns: u64) -> Option<sk::Image> {
        let time = if frame_time_ns != 0 { frame_time_ns } else { crate::animation::monotonic_ns() };
        if !window.inner().render_frame(time) {
            return None;
        }
        window.inner().headless_presented_image()
    }

    /// The whole window composed into a buffer at another scale than its
    /// own, as for an output of a fractional scale.
    pub fn compose_frame(window: &Window, buffer_scale: f64) -> Option<sk::Image> {
        window.inner().compose_frame(buffer_scale)
    }

    /// The device pixels the view's own paint inks at the scale, without its
    /// children, relative to its top left.
    pub fn ink_rect(view: &std::rc::Rc<dyn crate::view::View>, scale: f64) -> crate::geometry::Rect {
        const MARGIN: i32 = 64;
        let geometry = view.core().geometry();
        let width = (geometry.width * scale).ceil() as i32 + 2 * MARGIN;
        let height = (geometry.height * scale).ceil() as i32 + 2 * MARGIN;
        let info = sk::ImageInfo::new((width, height), sk::ColorType::BGRA8888, sk::AlphaType::Premul, None);
        let mut surface = sk::surfaces::raster(&info, None, None).expect("a raster surface");
        surface.canvas().clear(sk::Color::TRANSPARENT);
        {
            let mut painter = Painter::new(surface.canvas(), scale);
            painter.translate(PointF::new(f64::from(MARGIN) / scale, f64::from(MARGIN) / scale));
            view.paint(&mut painter);
        }
        let pixmap = surface.peek_pixels().expect("raster pixels");
        let mut left = i32::MAX;
        let mut top = i32::MAX;
        let mut right = i32::MIN;
        let mut bottom = i32::MIN;
        for y in 0..height {
            for x in 0..width {
                if pixmap.get_color((x, y)).a() == 0 {
                    continue;
                }
                left = left.min(x);
                top = top.min(y);
                right = right.max(x + 1);
                bottom = bottom.max(y + 1);
            }
        }
        if left > right {
            return crate::geometry::Rect::default();
        }
        crate::geometry::Rect::new(left - MARGIN, top - MARGIN, right - left, bottom - top)
    }

    /// How many times the window asked the compositor to let the person
    /// move it.
    pub fn move_requests(window: &Window) -> u32 {
        window.inner().move_requests()
    }

    /// The text of the tool tip the window shows, if any.
    pub fn tool_tip(window: &Window) -> Option<String> {
        window.tool_tip_text()
    }

    /// The states of an active, focused window.
    pub fn active_states() -> WindowStates {
        WindowStates { activated: true, ..WindowStates::default() }
    }
}
