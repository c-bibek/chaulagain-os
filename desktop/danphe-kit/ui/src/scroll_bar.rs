// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Scroll bars: a thin handle over the edge of a view, shown while the
//! view moves and while hovered, fading out a second after.

use std::cell::{Cell, OnceCell, RefCell};
use std::rc::{Rc, Weak};
use std::time::Duration;

use danphe_base::event_loop::{EventLoop, TimerId};

use crate::animation::{Animation, Easing};
use crate::colors::{ColorId, ColorProvider};
use crate::event::{MouseButton, PointerEvent};
use crate::geometry::{Color, PointF, RectF};
use crate::painter::Painter;
use crate::theme::Theme;
use crate::view::{View, ViewCore, new_view};

// Two lines of the default font, so long content keeps a handle to grab.
const MINIMUM_HANDLE_LENGTH: f64 = 32.0;
const FADE_DURATION: Duration = Duration::from_millis(250);
const HIDE_DELAY: Duration = Duration::from_millis(1000);

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Orientation {
    Horizontal,
    Vertical,
}

/// When a scroll view's bar shows.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum BarPolicy {
    /// While the content moves or the bar is hovered, when it overflows.
    #[default]
    AsNeeded,
    /// Whenever the content overflows.
    AlwaysOn,
    AlwaysOff,
}

pub struct ScrollBar {
    core: ViewCore,
    this: OnceCell<Weak<ScrollBar>>,
    orientation: Orientation,
    viewport: Cell<f64>,
    content: Cell<f64>,
    position: Cell<f64>,
    moving: Cell<bool>,
    always_shown: Cell<bool>,
    dark_mode: Cell<Option<bool>>,
    hovered: Cell<bool>,
    dragging: Cell<bool>,
    drag_offset: Cell<f64>,
    start_padding: Cell<f64>,
    end_padding: Cell<f64>,
    opacity: Cell<f64>,
    fade_from: Cell<f64>,
    fade_to: Cell<f64>,
    hide_timer: Cell<Option<TimerId>>,
    fade: RefCell<Option<Animation>>,
    on_position_requested: RefCell<Option<Rc<dyn Fn(f64)>>>,
}

impl ScrollBar {
    /// Across the bar, padding included.
    pub const THICKNESS: f64 = 8.0;
    /// The handle's gap to the bar's sides and, unless padded, its track's ends.
    pub const INSET: f64 = 1.0;

    pub fn new(orientation: Orientation) -> Rc<ScrollBar> {
        let bar = new_view(|core| ScrollBar {
            core,
            this: OnceCell::new(),
            orientation,
            viewport: Cell::new(0.0),
            content: Cell::new(0.0),
            position: Cell::new(0.0),
            moving: Cell::new(false),
            always_shown: Cell::new(false),
            dark_mode: Cell::new(None),
            hovered: Cell::new(false),
            dragging: Cell::new(false),
            drag_offset: Cell::new(0.0),
            start_padding: Cell::new(ScrollBar::INSET),
            end_padding: Cell::new(ScrollBar::INSET),
            opacity: Cell::new(0.0),
            fade_from: Cell::new(0.0),
            fade_to: Cell::new(0.0),
            hide_timer: Cell::new(None),
            fade: RefCell::new(None),
            on_position_requested: RefCell::new(None),
        });
        let _ = bar.this.set(Rc::downgrade(&bar));
        bar
    }

    pub fn orientation(&self) -> Orientation {
        self.orientation
    }

    /// Lengths along the bar; the position may overshoot.
    pub fn set_range(&self, viewport: f64, content: f64, position: f64) {
        if viewport == self.viewport.get() && content == self.content.get() && position == self.position.get() {
            return;
        }
        self.viewport.set(viewport);
        self.content.set(content);
        self.position.set(position);
        if self.opacity.get() > 0.0 {
            self.core.request_paint();
        }
        self.update_shown();
    }

    /// The content moves, so the bar shows.
    pub fn set_moving(&self, moving: bool) {
        self.moving.set(moving);
        self.update_shown();
    }

    /// Shown whenever the content overflows.
    pub fn set_always_shown(&self, shown: bool) {
        self.always_shown.set(shown);
        self.update_shown();
    }

    /// Before and after the handle's track, along the bar; one inset unless set.
    pub fn set_padding(&self, start: f64, end: f64) {
        self.start_padding.set(start);
        self.end_padding.set(end);
        self.core.request_paint();
    }

    /// The padding at an end of a bar along the edge of a plate or window
    /// with corners of `radius`, which keeps the handle's rounded end
    /// concentric with the corner, one inset clear of it.
    pub fn corner_padding(radius: f64) -> f64 {
        ScrollBar::INSET.max(radius - ScrollBar::THICKNESS / 2.0 + ScrollBar::INSET)
    }

    /// The content overflows the viewport.
    pub fn is_needed(&self) -> bool {
        self.content.get() > self.viewport.get()
    }

    /// The handle as drawn over a dark or a light background whatever the
    /// theme; `None` follows the theme.
    pub fn set_dark_mode(&self, dark: Option<bool>) {
        if self.dark_mode.replace(dark) != dark {
            self.core.request_paint();
        }
    }

    /// With the content position the bar was dragged or paged to.
    pub fn set_on_position_requested(&self, callback: impl Fn(f64) + 'static) {
        *self.on_position_requested.borrow_mut() = Some(Rc::new(callback));
    }

    /// How far the handle shows, from 0 to 1.
    pub fn opacity(&self) -> f64 {
        self.opacity.get()
    }

    fn request_position(&self, position: f64) {
        let callback = self.on_position_requested.borrow().clone();
        if let Some(callback) = callback {
            callback(position);
        }
    }

    fn along(&self, point: PointF) -> f64 {
        match self.orientation {
            Orientation::Vertical => point.y,
            Orientation::Horizontal => point.x,
        }
    }

    fn track_length(&self) -> f64 {
        let geometry = self.core.geometry();
        let length = match self.orientation {
            Orientation::Vertical => geometry.height,
            Orientation::Horizontal => geometry.width,
        };
        0.0f64.max(length - self.start_padding.get() - self.end_padding.get())
    }

    fn handle_length(&self) -> f64 {
        let track = self.track_length();
        let content = self.content.get();
        if content <= 0.0 {
            return track;
        }
        track.min(MINIMUM_HANDLE_LENGTH.max(track * self.viewport.get() / content))
    }

    fn handle_start(&self) -> f64 {
        let range = self.content.get() - self.viewport.get();
        let fraction = if range > 0.0 { (self.position.get() / range).clamp(0.0, 1.0) } else { 0.0 };
        self.start_padding.get() + (self.track_length() - self.handle_length()) * fraction
    }

    fn update_shown(&self) {
        let shown = self.is_needed() && (self.always_shown.get() || self.moving.get() || self.hovered.get() || self.dragging.get());
        let event_loop = EventLoop::current();
        if shown {
            if let Some(timer) = self.hide_timer.take() {
                if let Some(event_loop) = &event_loop {
                    event_loop.stop_timer(timer);
                }
            }
            self.fade_to(1.0);
            return;
        }
        // A bar that never started to show stays hidden.
        if self.opacity.get() <= 0.0 || self.hide_timer.get().is_some() || self.fade_to.get() == 0.0 {
            return;
        }
        let Some(event_loop) = event_loop else { return };
        let this = self.this.get().cloned().unwrap_or_default();
        let timer = event_loop.start_timer(HIDE_DELAY, false, move || {
            if let Some(bar) = this.upgrade() {
                bar.hide_timer.set(None);
                bar.fade_to(0.0);
            }
        });
        self.hide_timer.set(Some(timer));
    }

    fn fade_to(&self, opacity: f64) {
        let window = self.core.window();
        let mut fade = self.fade.borrow_mut();
        // A bar moved to another window fades on that one's frames.
        let same_window = match (fade.as_ref().and_then(Animation::window), &window) {
            (Some(a), Some(b)) => a.same(b),
            (None, None) => true,
            _ => false,
        };
        if fade.is_some() && !same_window {
            *fade = None;
        }
        let running = fade.as_ref().is_some_and(Animation::is_running);
        if opacity == self.fade_to.get() && (self.opacity.get() == opacity || running) {
            return;
        }
        let Some(window) = window else {
            self.opacity.set(opacity);
            self.fade_to.set(opacity);
            return;
        };
        let animation = fade.get_or_insert_with(|| {
            let animation = Animation::new(Some(&window));
            animation.set_duration(FADE_DURATION);
            animation.set_easing(Easing::Linear);
            let this = self.this.get().cloned().unwrap_or_default();
            animation.set_on_update(move |value| {
                if let Some(bar) = this.upgrade() {
                    bar.opacity.set(bar.fade_from.get() + (bar.fade_to.get() - bar.fade_from.get()) * value);
                    bar.core.request_paint();
                }
            });
            animation
        });
        self.fade_from.set(self.opacity.get());
        self.fade_to.set(opacity);
        animation.start();
    }
}

impl View for ScrollBar {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    fn accepts_pointer(&self) -> bool {
        self.is_needed()
    }

    fn paint(&self, painter: &mut Painter) {
        if self.opacity.get() <= 0.0 || !self.is_needed() {
            return;
        }
        let (dark, radius) = Theme::with(|theme| (theme.dark_mode, theme.small_radius));
        let colors = ColorProvider::for_mode(self.dark_mode.get().unwrap_or(dark));
        let thumb = colors.get(if self.dragging.get() { ColorId::SCROLL_BAR_THUMB_DRAGGING } else { ColorId::SCROLL_BAR_THUMB });
        let color = thumb.with_alpha(thumb.a as f64 / 255.0 * self.opacity.get());
        let width = ScrollBar::THICKNESS - 2.0 * ScrollBar::INSET;
        let handle = match self.orientation {
            Orientation::Vertical => RectF::new(ScrollBar::INSET, self.handle_start(), width, self.handle_length()),
            Orientation::Horizontal => RectF::new(self.handle_start(), ScrollBar::INSET, self.handle_length(), width),
        };
        painter.draw_smooth_rectangle(handle, radius, color, 0.0, Color::TRANSPARENT);
    }

    fn pointer_enter(&self) {
        self.hovered.set(true);
        self.update_shown();
    }

    fn pointer_leave(&self) {
        self.hovered.set(false);
        self.update_shown();
    }

    fn pointer_press(&self, event: &PointerEvent) {
        if event.button != MouseButton::Left || !self.is_needed() {
            return;
        }
        let point = self.along(event.position);
        let start = self.handle_start();
        if point >= start && point < start + self.handle_length() {
            self.dragging.set(true);
            self.drag_offset.set(point - start);
            self.core.request_paint();
            return;
        }
        // Outside the handle a press turns a page towards it.
        let viewport = self.viewport.get();
        self.request_position(self.position.get() + if point < start { -viewport } else { viewport });
    }

    fn pointer_move(&self, event: &PointerEvent) {
        if !self.dragging.get() {
            return;
        }
        let travel = self.track_length() - self.handle_length();
        if travel <= 0.0 {
            return;
        }
        let fraction = (self.along(event.position) - self.drag_offset.get() - self.start_padding.get()) / travel;
        self.request_position(fraction.clamp(0.0, 1.0) * (self.content.get() - self.viewport.get()));
    }

    fn pointer_release(&self, _event: &PointerEvent) {
        if !self.dragging.replace(false) {
            return;
        }
        self.core.request_paint();
        self.update_shown();
    }
}

impl Drop for ScrollBar {
    fn drop(&mut self) {
        if let (Some(timer), Some(event_loop)) = (self.hide_timer.take(), EventLoop::current()) {
            event_loop.stop_timer(timer);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn corner_padding_keeps_the_handle_concentric() {
        assert_eq!(ScrollBar::corner_padding(0.0), ScrollBar::INSET);
        assert_eq!(ScrollBar::corner_padding(12.0), 9.0);
        assert_eq!(ScrollBar::corner_padding(14.0), 11.0);
    }

    #[test]
    fn the_handle_follows_the_range() {
        let bar = ScrollBar::new(Orientation::Vertical);
        bar.core().set_geometry(RectF::new(0.0, 0.0, 8.0, 302.0));
        bar.set_range(300.0, 1200.0, 0.0);
        assert!(bar.is_needed());
        assert_eq!(bar.handle_length(), 75.0);
        assert_eq!(bar.handle_start(), 1.0);
        bar.set_range(300.0, 1200.0, 900.0);
        assert_eq!(bar.handle_start(), 1.0 + 300.0 - 75.0);
        // Overshooting keeps the handle at its end, and long content keeps it grabbable.
        bar.set_range(300.0, 100_000.0, -50.0);
        assert_eq!(bar.handle_start(), 1.0);
        assert_eq!(bar.handle_length(), MINIMUM_HANDLE_LENGTH);
    }

    #[test]
    fn without_a_window_it_shows_at_once_and_only_when_needed() {
        let bar = ScrollBar::new(Orientation::Horizontal);
        bar.set_range(300.0, 300.0, 0.0);
        bar.set_moving(true);
        assert_eq!(bar.opacity(), 0.0);
        bar.set_range(100.0, 300.0, 0.0);
        assert_eq!(bar.opacity(), 1.0);
    }
}
