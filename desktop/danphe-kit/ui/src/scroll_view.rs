// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! A viewport onto a larger content view, moved by the touchpad, the wheel
//! and its scroll bars, with Danphe's touchpad physics (see
//! [`crate::scroller`]). It scrolls vertically by default: the content then
//! gets the viewport's width and the height it asks for at that width.

use std::cell::{Cell, OnceCell, RefCell};
use std::rc::{Rc, Weak};

use danphe_base::Signal;

use crate::animation;
use crate::event::ScrollEvent;
use crate::geometry::{PointF, RectF, SizeF};
use crate::scroll_bar::{Orientation, ScrollBar};
use crate::scroller::{Axis, ScrollTarget, Scroller};
use crate::view::{View, ViewCore, new_view, preferred_size};
use crate::window::Window;

pub use crate::scroll_bar::BarPolicy;

pub struct ScrollView {
    core: ViewCore,
    this: OnceCell<Weak<ScrollView>>,
    content: RefCell<Option<Rc<dyn View>>>,
    vertical_bar: Rc<ScrollBar>,
    horizontal_bar: Rc<ScrollBar>,
    // Made on the first scroll, on the frames of the view's window.
    scroller: RefCell<Option<Rc<Scroller>>>,
    position: Cell<PointF>,
    content_size: Cell<SizeF>,
    horizontal: Cell<bool>,
    vertical: Cell<bool>,
    elastic: Cell<bool>,
    paged: Cell<bool>,
    bars_below: Cell<bool>,
    corner_radius: Cell<f64>,
    bottom_corner_radius: Cell<f64>,
    vertical_bar_top: Cell<f64>,
    vertical_bar_bottom: Cell<f64>,
    vertical_policy: Cell<BarPolicy>,
    on_scrolled: RefCell<Option<Rc<dyn Fn()>>>,
    on_laid_out: RefCell<Option<Rc<dyn Fn()>>>,
    scroll_filter: RefCell<Option<Rc<dyn Fn(&ScrollEvent) -> bool>>>,
    scrolled: Signal<()>,
}

// As the standard library's clamp, without its panic on crossed bounds.
fn clamp(value: f64, low: f64, high: f64) -> f64 {
    if value < low {
        low
    } else if high < value {
        high
    } else {
        value
    }
}

fn same_window(a: Option<Window>, b: &Option<Window>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => a.same(b),
        (None, None) => true,
        _ => false,
    }
}

impl ScrollView {
    pub fn new() -> Rc<ScrollView> {
        let view = new_view(|core| ScrollView {
            core,
            this: OnceCell::new(),
            content: RefCell::new(None),
            vertical_bar: ScrollBar::new(Orientation::Vertical),
            horizontal_bar: ScrollBar::new(Orientation::Horizontal),
            scroller: RefCell::new(None),
            position: Cell::new(PointF::default()),
            content_size: Cell::new(SizeF::default()),
            horizontal: Cell::new(false),
            vertical: Cell::new(true),
            elastic: Cell::new(true),
            paged: Cell::new(false),
            bars_below: Cell::new(false),
            corner_radius: Cell::new(0.0),
            bottom_corner_radius: Cell::new(0.0),
            vertical_bar_top: Cell::new(ScrollBar::INSET),
            vertical_bar_bottom: Cell::new(ScrollBar::INSET),
            vertical_policy: Cell::new(BarPolicy::AsNeeded),
            on_scrolled: RefCell::new(None),
            on_laid_out: RefCell::new(None),
            scroll_filter: RefCell::new(None),
            scrolled: Signal::new(),
        });
        let weak = Rc::downgrade(&view);
        let _ = view.this.set(weak.clone());
        view.core.set_clips_children(true);
        view.core.add_child(view.vertical_bar.clone());
        view.core.add_child(view.horizontal_bar.clone());
        let this = weak.clone();
        view.vertical_bar.set_on_position_requested(move |y| {
            if let Some(view) = this.upgrade() {
                view.set_scroll_position(PointF::new(view.position.get().x, y));
            }
        });
        view.horizontal_bar.set_on_position_requested(move |x| {
            if let Some(view) = weak.upgrade() {
                view.set_scroll_position(PointF::new(x, view.position.get().y));
            }
        });
        view
    }

    /// Puts `view` in the viewport, in place of the content before; gives
    /// it back.
    pub fn set_content<T: View>(&self, view: Rc<T>) -> Rc<T> {
        self.set_content_view(view.clone());
        view
    }

    pub fn set_content_view(&self, view: Rc<dyn View>) {
        if let Some(old) = self.content.replace(Some(view.clone())) {
            self.core.take_child(&old);
        }
        self.core.add_child(view.clone());
        if self.bars_below.get() {
            self.core.raise_child(&view);
        } else {
            self.raise_bars();
        }
    }

    pub fn content_view(&self) -> Option<Rc<dyn View>> {
        self.content.borrow().clone()
    }

    pub fn set_scroll_directions(&self, horizontal: bool, vertical: bool) {
        if horizontal == self.horizontal.get() && vertical == self.vertical.get() {
            return;
        }
        self.horizontal.set(horizontal);
        self.vertical.set(vertical);
        self.core.request_layout();
    }

    /// Past the ends the content stretches and springs back; on by default.
    pub fn set_elastic(&self, elastic: bool) {
        self.elastic.set(elastic);
        if let Some(scroller) = self.scroller.borrow().as_ref() {
            scroller.set_elastic(elastic);
        }
    }

    /// Settles on whole viewport-sized pages.
    pub fn set_paged(&self, paged: bool) {
        self.paged.set(paged);
        if let Some(scroller) = self.scroller.borrow().as_ref() {
            scroller.set_paged(paged);
        }
    }

    /// The vertical bar's track starts and ends this far in, e.g. to stop
    /// under a floating header; one inset by default.
    pub fn set_vertical_bar_padding(&self, top: f64, bottom: f64) {
        self.vertical_bar_top.set(top);
        self.vertical_bar_bottom.set(bottom);
        self.core.request_layout();
    }

    /// Clips to corners of this radius, those of the rounded plate it
    /// fills, and keeps the bars' handles clear of them.
    pub fn set_corner_radius(&self, radius: f64) {
        if self.corner_radius.replace(radius) == radius {
            return;
        }
        self.core.set_child_clip_radius(radius);
        self.core.request_layout();
    }

    /// Its bottom edge is that of a window or plate with corners of this
    /// radius: the bars keep clear of them, and the content isn't clipped.
    pub fn set_bottom_corner_radius(&self, radius: f64) {
        if self.bottom_corner_radius.replace(radius) == radius {
            return;
        }
        self.core.request_layout();
    }

    /// The content takes presses over the bars, for rows whose handles
    /// reach into the bar's strip.
    pub fn set_bars_below_content(&self, below: bool) {
        self.bars_below.set(below);
        if below {
            if let Some(content) = self.content_view() {
                self.core.raise_child(&content);
            }
        } else {
            self.raise_bars();
        }
        self.core.request_paint();
    }

    pub fn set_vertical_bar_policy(&self, policy: BarPolicy) {
        if self.vertical_policy.replace(policy) == policy {
            return;
        }
        self.vertical_bar.set_always_shown(policy == BarPolicy::AlwaysOn);
        self.core.request_layout();
    }

    /// The content's offset under the viewport's top left.
    pub fn scroll_position(&self) -> PointF {
        self.position.get()
    }

    /// Clamped to the content; stops a coast.
    pub fn set_scroll_position(&self, position: PointF) {
        let maximum = self.maximum_position();
        let scroller = self.scroller.borrow().clone();
        if let Some(scroller) = scroller {
            scroller.cancel(false);
        }
        self.apply_position(PointF::new(clamp(position.x, 0.0, maximum.x), clamp(position.y, 0.0, maximum.y)));
    }

    /// Scrolls as little as needed to show `rect`, in content coordinates.
    pub fn ensure_visible(&self, rect: RectF) {
        let mut position = self.position.get();
        let viewport = self.core.geometry().size();
        if rect.y < position.y {
            position.y = rect.y;
        } else if rect.bottom() > position.y + viewport.height {
            position.y = rect.bottom() - viewport.height;
        }
        if rect.x < position.x {
            position.x = rect.x;
        } else if rect.right() > position.x + viewport.width {
            position.x = rect.right() - viewport.width;
        }
        if position != self.position.get() {
            self.set_scroll_position(position);
        }
    }

    /// The content's size, as the last layout gave it.
    pub fn content_size(&self) -> SizeF {
        self.content_size.get()
    }

    /// Called after every change of the position, and after every layout,
    /// before the frame is painted.
    pub fn set_on_scrolled(&self, callback: impl Fn() + 'static) {
        *self.on_scrolled.borrow_mut() = Some(Rc::new(callback));
    }

    /// The same, for any number of listeners.
    pub fn scrolled(&self) -> &Signal<()> {
        &self.scrolled
    }

    /// Sees every scroll event over the view, its bars included, before the
    /// view scrolls; true takes it. For views built on a scroll view that
    /// handle some steps themselves, as a picture viewer zooms on Ctrl and
    /// the wheel.
    pub fn set_scroll_filter(&self, filter: impl Fn(&ScrollEvent) -> bool + 'static) {
        *self.scroll_filter.borrow_mut() = Some(Rc::new(filter));
    }

    /// Called at the end of every layout, the content's size known, for
    /// views built on a scroll view, e.g. to keep its end in sight.
    pub fn set_on_laid_out(&self, callback: impl Fn() + 'static) {
        *self.on_laid_out.borrow_mut() = Some(Rc::new(callback));
    }

    fn raise_bars(&self) {
        self.core.raise_child(&(self.vertical_bar.clone() as Rc<dyn View>));
        self.core.raise_child(&(self.horizontal_bar.clone() as Rc<dyn View>));
    }

    fn maximum_position(&self) -> PointF {
        let size = self.content_size.get();
        let geometry = self.core.geometry();
        PointF::new(0.0f64.max(size.width - geometry.width), 0.0f64.max(size.height - geometry.height))
    }

    fn axis(&self, vertical: bool) -> Axis {
        let geometry = self.core.geometry();
        let size = self.content_size.get();
        let (viewport, content, scrolls) = if vertical {
            (geometry.height, size.height, self.vertical.get())
        } else {
            (geometry.width, size.width, self.horizontal.get())
        };
        Axis { minimum: 0.0, maximum: 0.0f64.max(content - viewport), viewport, enabled: scrolls && content > viewport }
    }

    fn apply_position(&self, position: PointF) {
        self.position.set(position);
        let size = self.content_size.get();
        let moved = self.content_view().is_some_and(|content| {
            let geometry = RectF::new(-position.x, -position.y, size.width, size.height);
            let moved = content.core().geometry() != geometry;
            content.core().set_geometry(geometry);
            moved
        });
        self.update_bars();
        if moved {
            if let Some(window) = self.core.window() {
                animation::content_moved(&window);
            }
        }
        let callback = self.on_scrolled.borrow().clone();
        if let Some(callback) = callback {
            callback();
        }
        self.scrolled.fire();
    }

    fn update_bars(&self) {
        let bounds = self.core.local_rect();
        let size = self.content_size.get();
        let position = self.position.get();
        self.vertical_bar.set_range(bounds.height, size.height, position.y);
        self.horizontal_bar.set_range(bounds.width, size.width, position.x);
    }

    // The view's scroller, on the frames of the window it is in now: content
    // that moves to another window, as a drop-down's between openings, needs
    // one on the new window's frames.
    fn scroller(&self) -> Option<Rc<Scroller>> {
        let window = self.core.window();
        let mut slot = self.scroller.borrow_mut();
        if slot.as_ref().is_some_and(|scroller| !same_window(scroller.window(), &window)) {
            *slot = None;
        }
        if let (None, Some(window)) = (slot.as_ref(), &window) {
            let target = Rc::new(Target(self.this.get().cloned().unwrap_or_default()));
            let scroller = Scroller::new(Some(window), target);
            scroller.set_elastic(self.elastic.get());
            scroller.set_paged(self.paged.get());
            *slot = Some(scroller);
        }
        slot.clone()
    }
}

impl View for ScrollView {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    fn layout(&self) {
        let bounds = self.core.local_rect();
        let (horizontal, vertical) = (self.horizontal.get(), self.vertical.get());
        let size = match self.content_view() {
            Some(content) => {
                let hints = content.core().layout_hints();
                let preferred = preferred_size(&*content);
                let mut width = if horizontal { preferred.width } else { bounds.width };
                if horizontal && hints.fill_width {
                    width = width.max(bounds.width);
                }
                let mut height = if vertical { content.height_for_width(width) } else { bounds.height };
                if vertical && hints.fill_height {
                    height = height.max(bounds.height);
                }
                SizeF::new(width, height)
            }
            None => SizeF::default(),
        };
        self.content_size.set(size);

        let thickness = ScrollBar::THICKNESS;
        self.vertical_bar.core().set_geometry(RectF::new(bounds.width - thickness, 0.0, thickness, bounds.height));
        self.horizontal_bar.core().set_geometry(RectF::new(0.0, bounds.height - thickness, bounds.width, thickness));
        self.vertical_bar.core().set_visible(vertical && self.vertical_policy.get() != BarPolicy::AlwaysOff);

        let corner = ScrollBar::corner_padding(self.corner_radius.get());
        let bottom_corner = corner.max(ScrollBar::corner_padding(self.bottom_corner_radius.get()));
        self.vertical_bar
            .set_padding(self.vertical_bar_top.get().max(corner), self.vertical_bar_bottom.get().max(bottom_corner));
        self.horizontal_bar.set_padding(bottom_corner, bottom_corner);
        self.horizontal_bar.core().set_visible(horizontal);

        // A resize keeps the position inside the content, unless a gesture
        // overscrolls it on purpose.
        let mut position = self.position.get();
        let active = self.scroller.borrow().as_ref().is_some_and(|scroller| scroller.is_active());
        if !active {
            let maximum = self.maximum_position();
            position = PointF::new(clamp(position.x, 0.0, maximum.x), clamp(position.y, 0.0, maximum.y));
        }
        self.apply_position(position);

        let callback = self.on_laid_out.borrow().clone();
        if let Some(callback) = callback {
            callback();
        }
    }

    fn scroll(&self, event: &ScrollEvent) -> bool {
        let filter = self.scroll_filter.borrow().clone();
        if filter.is_some_and(|filter| filter(event)) {
            return true;
        }
        self.scroller().is_some_and(|scroller| scroller.handle_scroll(event))
    }
}

// What the scroller moves: the view, held weakly as the view holds it.
struct Target(Weak<ScrollView>);

impl ScrollTarget for Target {
    fn horizontal_axis(&self) -> Axis {
        self.0.upgrade().map_or_else(Axis::default, |view| view.axis(false))
    }

    fn vertical_axis(&self) -> Axis {
        self.0.upgrade().map_or_else(Axis::default, |view| view.axis(true))
    }

    fn position(&self) -> PointF {
        self.0.upgrade().map_or_else(PointF::default, |view| view.position.get())
    }

    fn apply_position(&self, position: PointF) {
        if let Some(view) = self.0.upgrade() {
            view.apply_position(position);
        }
    }

    fn moving_changed(&self, moving: bool) {
        if let Some(view) = self.0.upgrade() {
            view.vertical_bar.set_moving(moving);
            view.horizontal_bar.set_moving(moving);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use danphe_base::event_loop::EventLoop;

    use super::*;
    use crate::animation::Interruption;
    use crate::event::{CONTROL, Modifiers, MouseButton, NO_MODIFIER, SHIFT};
    use crate::painter::Painter;
    use crate::view::{self, Container, LayoutHints};
    use crate::wayland::{SurfaceEvent, SurfaceHandler};

    thread_local!(static NOW: Cell<f64> = const { Cell::new(0.0) });

    fn set_now(time: f64) {
        NOW.with(|now| now.set(time));
    }

    fn test_clock() -> f64 {
        NOW.with(Cell::get)
    }

    const CENTRE: PointF = PointF::new(50.0, 50.0);

    /// A view of a fixed size that may count presses.
    struct Block {
        core: ViewCore,
        size: SizeF,
        takes_pointer: bool,
        presses: Cell<u32>,
    }

    impl View for Block {
        fn core(&self) -> &ViewCore {
            &self.core
        }
        fn size_hint(&self) -> SizeF {
            self.size
        }
        fn accepts_pointer(&self) -> bool {
            self.takes_pointer
        }
        fn pointer_press(&self, _: &crate::event::PointerEvent) {
            self.presses.set(self.presses.get() + 1);
        }
    }

    fn block(width: f64, height: f64) -> Rc<Block> {
        new_view(|core| Block { core, size: SizeF::new(width, height), takes_pointer: false, presses: Cell::new(0) })
    }

    fn pressable(width: f64, height: f64) -> Rc<Block> {
        new_view(|core| Block { core, size: SizeF::new(width, height), takes_pointer: true, presses: Cell::new(0) })
    }

    /// Children one under the other, each its preferred height, full width.
    struct Column {
        core: ViewCore,
    }

    impl View for Column {
        fn core(&self) -> &ViewCore {
            &self.core
        }
        fn size_hint(&self) -> SizeF {
            let sizes = self.core.children().iter().map(|child| preferred_size(&**child)).collect::<Vec<_>>();
            SizeF::new(sizes.iter().map(|s| s.width).fold(0.0, f64::max), sizes.iter().map(|s| s.height).sum())
        }
        fn layout(&self) {
            let width = self.core.geometry().width;
            let mut y = 0.0;
            for child in self.core.children() {
                let height = preferred_size(&*child).height;
                child.core().set_geometry(RectF::new(0.0, y, width, height));
                y += height;
            }
        }
    }

    /// A row that tracks hover and counts all it hears of the pointer.
    struct HoverRow {
        core: ViewCore,
        entered: Cell<bool>,
        events: Cell<u32>,
    }

    impl HoverRow {
        fn count(&self) {
            self.events.set(self.events.get() + 1);
        }
    }

    impl View for HoverRow {
        fn core(&self) -> &ViewCore {
            &self.core
        }
        fn accepts_pointer(&self) -> bool {
            true
        }
        fn hover_changed(&self) {
            self.count();
        }
        fn hover_move(&self, _: &crate::event::PointerEvent) {
            self.count();
        }
        fn pointer_enter(&self) {
            self.entered.set(true);
            self.count();
        }
        fn pointer_leave(&self) {
            self.entered.set(false);
            self.count();
        }
    }

    struct Image {
        width: i32,
        height: i32,
        bytes: Vec<u8>,
    }

    impl Image {
        /// 0xAARRGGBB.
        fn pixel(&self, x: i32, y: i32) -> u32 {
            let i = ((y * self.width + x) * 4) as usize;
            let b = &self.bytes[i..i + 4];
            u32::from_be_bytes([b[3], b[2], b[1], b[0]])
        }
    }

    /// Drives a window as the compositor would, with frames at set times on
    /// a clock of its own. Touchpad gestures go where they started and a
    /// new contact settles every coast, as the window is to route them.
    struct Driver {
        window: Window,
        gesture_target: RefCell<Option<Rc<dyn View>>>,
        event_loop: Option<EventLoop>,
    }

    impl Driver {
        fn new(size: SizeF, content: Rc<dyn View>) -> Driver {
            Driver::with_loop(size, content, false)
        }

        /// With an event loop, for the hover the window updates on it.
        fn with_loop(size: SizeF, content: Rc<dyn View>, with_loop: bool) -> Driver {
            Scroller::set_clock(Some(test_clock));
            animation::set_manual_frames(true);
            set_now(0.0);
            let event_loop = with_loop.then(|| EventLoop::new().expect("an event loop"));
            let window = Window::new();
            window.resize(size);
            window.set_content_view(content);
            let driver = Driver { window, gesture_target: RefCell::new(None), event_loop };
            driver.lay_out();
            driver
        }

        fn content(&self) -> Rc<dyn View> {
            self.window.content_view().expect("content")
        }

        fn lay_out(&self) {
            let content = self.content();
            for _ in 0..8 {
                if !view::tree_needs_layout(&content) {
                    break;
                }
                view::layout_tree(&content);
            }
        }

        fn settle_loop(&self) {
            if let Some(event_loop) = &self.event_loop {
                event_loop.turn(Some(Duration::ZERO));
            }
        }

        fn handle(&self, event: SurfaceEvent) {
            self.window.inner().surface_event(event);
            self.settle_loop();
        }

        fn move_pointer(&self, point: PointF) {
            self.handle(SurfaceEvent::PointerMotion(point));
        }

        fn press(&self, point: PointF) {
            self.move_pointer(point);
            animation::interrupt(&self.window, Interruption::Input);
            self.handle(SurfaceEvent::PointerButton { button: MouseButton::Left, pressed: true, serial: 1 });
        }

        fn release(&self, point: PointF) {
            self.move_pointer(point);
            self.handle(SurfaceEvent::PointerButton { button: MouseButton::Left, pressed: false, serial: 2 });
        }

        fn click(&self, point: PointF) {
            self.press(point);
            self.release(point);
        }

        fn hold(&self) {
            animation::interrupt(&self.window, Interruption::FingersDown);
        }

        fn scroll(&self, position: PointF, event: ScrollEvent) {
            self.move_pointer(position);
            let target = self.gesture_target.borrow().clone();
            if let (true, Some(target)) = (event.precise, target) {
                if event.stop {
                    self.gesture_target.replace(None);
                }
                target.scroll(&event);
                return;
            }
            if event.precise && !event.stop {
                animation::interrupt(&self.window, Interruption::ScrollBegan);
            }
            let mut current = view::view_at(&self.content(), position, false);
            while let Some(candidate) = current {
                if candidate.core().is_enabled() && candidate.scroll(&event) {
                    if event.precise && !event.stop {
                        self.gesture_target.replace(Some(candidate));
                    }
                    return;
                }
                current = candidate.core().parent();
            }
        }

        fn touchpad(&self, delta: PointF, time: u32, position: PointF) {
            set_now(time as f64);
            let event = ScrollEvent { delta_x: delta.x, delta_y: delta.y, precise: true, time, ..ScrollEvent::default() };
            self.scroll(position, event);
        }

        fn lift(&self, time: u32, position: PointF) {
            set_now(time as f64);
            self.scroll(position, ScrollEvent { precise: true, stop: true, time, ..ScrollEvent::default() });
        }

        fn wheel(&self, time: u32, value120: (i32, i32), delta: PointF, modifiers: Modifiers, position: PointF) {
            set_now(time as f64);
            let event = ScrollEvent {
                delta_x: delta.x,
                delta_y: delta.y,
                value120_x: value120.0,
                value120_y: value120.1,
                modifiers,
                time,
                ..ScrollEvent::default()
            };
            self.scroll(position, event);
        }

        fn swipe(&self, step: f64, start: u32, position: PointF) {
            for i in 1..=3 {
                self.touchpad(PointF::new(0.0, step), start + 16 * i, position);
            }
            self.lift(start + 50, position);
        }

        /// The frame that samples the fingers at `time`.
        fn frame(&self, time: f64) {
            set_now(time + Scroller::RESAMPLE_LATENCY);
            animation::run_frame(&self.window, (test_clock() * 1e6) as u64);
            self.lay_out();
            self.settle_loop();
        }

        fn grab(&self, time: f64) -> Image {
            self.frame(time);
            let size = self.window.size();
            let (width, height) = (size.width as i32, size.height as i32);
            let mut surface = skia_safe::surfaces::raster_n32_premul((width, height)).expect("a raster surface");
            let background = self.window.background_color();
            surface.canvas().clear(skia_safe::Color::from_argb(background.a, background.r, background.g, background.b));
            let mut painter = Painter::new(surface.canvas(), 1.0);
            view::paint_tree(&self.content(), &mut painter);
            let info = surface.image_info();
            let mut bytes = vec![0u8; info.compute_min_byte_size()];
            assert!(surface.read_pixels(&info, &mut bytes, info.min_row_bytes(), (0, 0)));
            Image { width, height, bytes }
        }
    }

    impl Drop for Driver {
        fn drop(&mut self) {
            Scroller::set_clock(None);
            animation::set_manual_frames(false);
        }
    }

    fn both_ways(content: SizeF) -> Rc<ScrollView> {
        let view = ScrollView::new();
        view.set_scroll_directions(true, true);
        view.set_content(block(content.width, content.height));
        view
    }

    // Two views side by side, 300 wide, both scrolled to 500.
    fn scene() -> (Driver, Rc<ScrollView>, Rc<ScrollView>) {
        let row = Container::new();
        let (left, right) = (both_ways(SizeF::new(2000.0, 2000.0)), both_ways(SizeF::new(2000.0, 2000.0)));
        row.core().add_child(left.clone());
        row.core().add_child(right.clone());
        row.set_layout(|row| {
            let height = row.core().geometry().height;
            for (i, child) in row.core().children().iter().enumerate() {
                child.core().set_geometry(RectF::new(300.0 * i as f64, 0.0, 300.0, height));
            }
        });
        let driver = Driver::new(SizeF::new(600.0, 300.0), row);
        left.set_scroll_position(PointF::new(0.0, 500.0));
        right.set_scroll_position(PointF::new(0.0, 500.0));
        (driver, left, right)
    }

    #[test]
    fn touchpad_scrolls_and_coasts() {
        let (driver, left, _) = scene();
        driver.touchpad(PointF::new(0.0, 10.0), 1016, CENTRE);
        driver.frame(1016.0);
        assert_eq!(left.scroll_position().y, 510.0);
        driver.lift(1020, CENTRE);

        driver.swipe(16.0, 2000, CENTRE);
        driver.frame(2048.0);
        let released = left.scroll_position().y;
        driver.frame(2200.0);
        assert!(left.scroll_position().y > released);
    }

    #[test]
    fn wheel_steps_at_once() {
        let (driver, left, _) = scene();
        driver.wheel(1000, (0, 120), PointF::new(0.0, 10.0), NO_MODIFIER, CENTRE);
        assert_eq!(left.scroll_position().y, 545.0);
        // A wheel without clicks, a page with Control, sideways with Shift.
        driver.wheel(1010, (0, 0), PointF::new(0.0, 10.0), NO_MODIFIER, CENTRE);
        assert_eq!(left.scroll_position().y, 590.0);
        driver.wheel(1020, (0, 120), PointF::new(0.0, 10.0), CONTROL, CENTRE);
        assert_eq!(left.scroll_position().y, 890.0);
        driver.wheel(1030, (0, 120), PointF::new(0.0, 10.0), SHIFT, CENTRE);
        assert_eq!(left.scroll_position(), PointF::new(45.0, 890.0));
    }

    // Through the window as it routes scrolling now, to the view under the pointer.
    #[test]
    fn the_window_hands_wheel_steps_to_the_view() {
        let (driver, left, right) = scene();
        driver.move_pointer(PointF::new(350.0, 50.0));
        let event = ScrollEvent { value120_y: -120, delta_y: -10.0, time: 1000, ..ScrollEvent::default() };
        driver.handle(SurfaceEvent::Scroll(event));
        assert_eq!(right.scroll_position().y, 455.0);
        assert_eq!(left.scroll_position().y, 500.0);
    }

    #[test]
    fn stop_at_bounds_does_not_overshoot() {
        let (driver, left, right) = scene();
        left.set_scroll_position(PointF::default());
        right.set_scroll_position(PointF::default());
        left.set_elastic(false);
        driver.swipe(-10.0, 1000, CENTRE);
        driver.frame(1040.0);
        assert_eq!(left.scroll_position().y, 0.0);

        driver.swipe(-10.0, 2000, PointF::new(350.0, 50.0));
        driver.frame(2040.0);
        assert!(right.scroll_position().y < 0.0);
        for time in (2056..=3000).step_by(16) {
            driver.frame(time as f64);
        }
        assert_eq!(right.scroll_position().y, 0.0);
    }

    #[test]
    fn gesture_stays_with_its_first_view() {
        let (driver, left, right) = scene();
        driver.touchpad(PointF::new(0.0, 10.0), 1016, CENTRE);
        driver.touchpad(PointF::new(0.0, 10.0), 1032, PointF::new(350.0, 50.0));
        driver.frame(1032.0);
        assert_eq!(left.scroll_position().y, 520.0);
        assert_eq!(right.scroll_position().y, 500.0);
    }

    #[test]
    fn perpendicular_gesture_reaches_the_parent() {
        let outer = ScrollView::new();
        let column = outer.set_content(new_view(|core| Column { core }));
        let inner = ScrollView::new();
        inner.core().set_layout_hints(LayoutHints { fill_width: true, preferred_height: 300.0, ..LayoutHints::default() });
        inner.set_scroll_directions(true, false);
        inner.set_content(block(2000.0, 300.0));
        column.core().add_child(inner.clone());
        column.core().add_child(block(300.0, 1700.0));
        let driver = Driver::new(SizeF::new(300.0, 300.0), outer.clone());

        driver.touchpad(PointF::new(0.0, 10.0), 1016, CENTRE);
        driver.frame(1016.0);
        assert_eq!(inner.scroll_position().x, 0.0);
        assert_eq!(outer.scroll_position().y, 10.0);
    }

    #[test]
    fn resting_fingers_stop_a_coast() {
        let (driver, left, _) = scene();
        driver.swipe(16.0, 2000, CENTRE);
        driver.frame(2100.0);
        let stopped = left.scroll_position().y;
        driver.hold();
        driver.frame(2200.0);
        assert_eq!(left.scroll_position().y, stopped);
    }

    #[test]
    fn press_stops_a_coast() {
        let (driver, left, _) = scene();
        driver.swipe(16.0, 2000, CENTRE);
        driver.frame(2100.0);
        let stopped = left.scroll_position().y;
        driver.click(CENTRE);
        driver.frame(2200.0);
        assert_eq!(left.scroll_position().y, stopped);
    }

    // A drop-down's content goes to a new popup window at every opening:
    // the coast and the bar's fade run on the frames of the window it is in now.
    #[test]
    fn coasts_and_fades_in_the_window_it_moved_to() {
        let view = ScrollView::new();
        view.set_content(block(300.0, 2000.0));
        let first = Driver::new(SizeF::new(300.0, 300.0), view.clone());
        view.set_scroll_position(PointF::new(0.0, 500.0));
        first.swipe(16.0, 1000, CENTRE);
        first.frame(1048.0);
        drop(first);

        let second = Driver::new(SizeF::new(300.0, 300.0), Container::new());
        second.window.set_content_view(view.clone());
        second.lay_out();
        let before = second.grab(4000.0);
        second.swipe(16.0, 5000, CENTRE);
        second.frame(5048.0);
        let released = view.scroll_position().y;
        second.frame(5200.0);
        assert!(view.scroll_position().y > released);

        // Faded in by now, the handle shows at the right edge.
        let after = second.grab(5600.0);
        let strip = after.width - ScrollBar::THICKNESS as i32..after.width;
        let shown = (0..after.height).any(|y| strip.clone().any(|x| after.pixel(x, y) != before.pixel(x, y)));
        assert!(shown);
    }

    struct RowScene {
        driver: Driver,
        view: Rc<ScrollView>,
        rows: Vec<Rc<HoverRow>>,
    }

    impl RowScene {
        fn new() -> RowScene {
            let view = ScrollView::new();
            let content = view.set_content(block(300.0, 4000.0));
            let rows: Vec<Rc<HoverRow>> = (0..200)
                .map(|row| {
                    let item = new_view(|core| HoverRow { core, entered: Cell::new(false), events: Cell::new(0) });
                    item.core().set_tracks_hover(true);
                    content.core().add_child(item.clone());
                    item.core().set_geometry(RectF::new(0.0, row as f64 * 20.0, 300.0, 20.0));
                    item
                })
                .collect();
            let driver = Driver::with_loop(SizeF::new(300.0, 300.0), view.clone(), true);
            view.set_scroll_position(PointF::new(0.0, 500.0));
            driver.lay_out();
            driver.settle_loop();
            RowScene { driver, view, rows }
        }

        fn row_under(&self, point: PointF) -> Rc<HoverRow> {
            self.rows[((point.y + self.view.scroll_position().y) / 20.0).floor() as usize].clone()
        }

        fn events(&self) -> u32 {
            self.rows.iter().map(|row| row.events.get()).sum()
        }

        fn forget_events(&self) {
            for row in &self.rows {
                row.events.set(0);
            }
        }
    }

    // The row under a resting pointer stays hovered while a coast carries
    // it away, and the pointer hovers the row it is over once the coast slows.
    #[test]
    fn fast_coast_keeps_the_hovered_row() {
        let scene = RowScene::new();
        scene.driver.move_pointer(CENTRE);
        let hovered = scene.row_under(CENTRE);
        assert!(hovered.core().is_hovered());
        assert!(hovered.entered.get());

        scene.driver.swipe(16.0, 2000, CENTRE);
        scene.forget_events();
        let released = scene.view.scroll_position().y;
        for time in (2066..=2300).step_by(16) {
            scene.driver.frame(time as f64);
            assert!(hovered.core().is_hovered());
            assert!(hovered.entered.get());
            assert_eq!(scene.events(), 0);
        }
        assert!(scene.view.scroll_position().y > released + 60.0);

        // Slower than the threshold, with some way still to go.
        scene.driver.frame(2600.0);
        let slow = scene.view.scroll_position().y;
        let under = scene.row_under(CENTRE);
        assert!(!Rc::ptr_eq(&under, &hovered));
        assert!(!hovered.core().is_hovered());
        assert!(!hovered.entered.get());
        assert!(under.core().is_hovered());
        assert!(under.entered.get());

        for time in (2616..=4000).step_by(16) {
            scene.driver.frame(time as f64);
        }
        assert!(scene.view.scroll_position().y > slow);
        let under = scene.row_under(CENTRE);
        assert!(under.core().is_hovered());
        assert!(under.entered.get());
    }

    #[test]
    fn pointer_motion_during_a_fast_coast_hovers_at_once() {
        let scene = RowScene::new();
        scene.driver.move_pointer(CENTRE);
        scene.driver.swipe(16.0, 2000, CENTRE);
        scene.driver.frame(2066.0);
        scene.driver.frame(2082.0);

        let point = PointF::new(50.0, 150.0);
        scene.driver.move_pointer(point);
        let under = scene.row_under(point);
        assert!(under.core().is_hovered());
        assert!(under.entered.get());
        assert!(!scene.row_under(CENTRE).core().is_hovered());
    }

    #[test]
    fn wheel_step_hovers_in_the_next_frame() {
        let scene = RowScene::new();
        scene.driver.move_pointer(CENTRE);
        let hovered = scene.row_under(CENTRE);
        scene.driver.wheel(1000, (0, 120), PointF::new(0.0, 10.0), NO_MODIFIER, CENTRE);
        scene.driver.frame(1000.0);
        let under = scene.row_under(CENTRE);
        assert!(!Rc::ptr_eq(&under, &hovered));
        assert!(!hovered.core().is_hovered());
        assert!(under.core().is_hovered());
    }

    // Fingers that stop on the touchpad tick no more frames; the next frame
    // hovers what the gesture brought under the pointer.
    #[test]
    fn paused_gesture_hovers_without_input() {
        let scene = RowScene::new();
        scene.driver.move_pointer(CENTRE);
        for time in (1016..=1048).step_by(16) {
            scene.driver.touchpad(PointF::new(0.0, 10.0), time, CENTRE);
            scene.driver.frame(time as f64);
        }
        let hovered = scene.rows.iter().find(|row| row.core().is_hovered()).cloned().expect("a hovered row");
        assert!(!Rc::ptr_eq(&hovered, &scene.row_under(CENTRE)));

        for time in (1064..=1160).step_by(16) {
            scene.driver.frame(time as f64);
        }
        let under = scene.row_under(CENTRE);
        assert!(!hovered.core().is_hovered());
        assert!(under.core().is_hovered());
        assert!(under.entered.get());
    }

    // The bar's strip takes presses unless the bars lie below the content;
    // its padding moves the track, so a press above the track pages up no more.
    #[test]
    fn bars_below_the_content_and_padded() {
        let view = ScrollView::new();
        let content = view.set_content(pressable(200.0, 1000.0));
        let driver = Driver::new(SizeF::new(200.0, 100.0), view.clone());

        driver.click(PointF::new(196.0, 50.0));
        assert_eq!(content.presses.get(), 0);
        assert_eq!(view.scroll_position().y, 100.0);
        view.set_bars_below_content(true);
        driver.click(PointF::new(196.0, 50.0));
        assert_eq!(content.presses.get(), 1);
        view.set_bars_below_content(false);
        view.set_scroll_position(PointF::default());

        // Dragging the handle from its top: the track starts 40 down.
        view.set_vertical_bar_padding(40.0, 4.0);
        driver.lay_out();
        driver.press(PointF::new(196.0, 41.0));
        let middle = PointF::new(196.0, 41.0 + (100.0 - 40.0 - 4.0 - 32.0) / 2.0);
        driver.move_pointer(middle);
        driver.release(middle);
        assert!((view.scroll_position().y - 450.0).abs() <= 1.0);
    }

    // Rows that fill the height at the bottom, as a calculator's history:
    // the view keeps the newest in sight as rows come.
    #[test]
    fn content_filling_the_height_keeps_its_end_in_sight() {
        struct Rows {
            core: ViewCore,
            count: Cell<u32>,
        }
        impl View for Rows {
            fn core(&self) -> &ViewCore {
                &self.core
            }
            fn height_for_width(&self, _: f64) -> f64 {
                self.count.get() as f64 * 40.0
            }
        }
        let view = ScrollView::new();
        let rows = view.set_content(new_view(|core| Rows { core, count: Cell::new(2) }));
        rows.core().set_layout_hints(LayoutHints { fill_height: true, ..LayoutHints::default() });
        let to_end = Rc::new(Cell::new(false));
        let (weak, flag) = (Rc::downgrade(&view), to_end.clone());
        view.set_on_laid_out(move || {
            if let (true, Some(view)) = (flag.replace(false), weak.upgrade()) {
                view.set_scroll_position(PointF::new(0.0, view.content_size().height - view.core().geometry().height));
            }
        });
        let driver = Driver::new(SizeF::new(200.0, 100.0), view.clone());
        assert_eq!(view.content_size(), SizeF::new(200.0, 100.0));
        assert_eq!(rows.core().geometry(), RectF::new(0.0, 0.0, 200.0, 100.0));

        rows.count.set(10);
        to_end.set(true);
        view.core().request_layout();
        driver.lay_out();
        assert_eq!(view.content_size(), SizeF::new(200.0, 400.0));
        assert_eq!(view.scroll_position().y, 300.0);
        assert_eq!(rows.core().geometry(), RectF::new(0.0, -300.0, 200.0, 400.0));
    }

    #[test]
    fn ensure_visible_scrolls_as_little_as_needed() {
        let view = ScrollView::new();
        view.set_content(block(200.0, 1000.0));
        let _driver = Driver::new(SizeF::new(200.0, 100.0), view.clone());
        view.ensure_visible(RectF::new(0.0, 250.0, 10.0, 20.0));
        assert_eq!(view.scroll_position().y, 170.0);
        view.ensure_visible(RectF::new(0.0, 200.0, 10.0, 20.0));
        assert_eq!(view.scroll_position().y, 170.0);
        view.ensure_visible(RectF::new(0.0, 100.0, 10.0, 20.0));
        assert_eq!(view.scroll_position().y, 100.0);
        // Clamped to the content.
        view.set_scroll_position(PointF::new(-5.0, 5000.0));
        assert_eq!(view.scroll_position(), PointF::new(0.0, 900.0));
    }

    // Until windows run their clients from their own frames, a timer on the
    // event loop does, on the monotonic clock, and stops when all rests.
    #[test]
    fn the_event_loop_runs_frames_until_the_view_rests() {
        Scroller::set_clock(None);
        animation::set_manual_frames(false);
        let event_loop = EventLoop::new().expect("an event loop");
        let view = ScrollView::new();
        view.set_content(block(300.0, 4000.0));
        let window = Window::new();
        window.resize(SizeF::new(300.0, 300.0));
        window.set_content_view(view.clone());
        let content: Rc<dyn View> = view.clone();
        view::layout_tree(&content);
        view.set_scroll_position(PointF::new(0.0, 500.0));

        let run = |duration: Duration| {
            let end = std::time::Instant::now() + duration;
            while std::time::Instant::now() < end {
                event_loop.turn(Some(Duration::from_millis(2)));
            }
        };
        for _ in 0..4 {
            assert!(view.scroll(&ScrollEvent { delta_y: 20.0, precise: true, ..ScrollEvent::default() }));
            run(Duration::from_millis(8));
        }
        view.scroll(&ScrollEvent { precise: true, stop: true, ..ScrollEvent::default() });
        run(Duration::from_millis(200));
        assert!(view.scroll_position().y > 580.0);
        assert!(animation::has_ticking_clients(&window));

        view.set_scroll_position(view.scroll_position());
        run(Duration::from_millis(400));
        assert!(!animation::has_ticking_clients(&window));
    }

    // Plays a script as the window would see it and says what the view
    // showed after each command, in the words of the C++ toolkit's run of
    // the same script, for comparing the two. Commands, one a line:
    //   scene W H CONTENT_W CONTENT_H HORIZONTAL VERTICAL ELASTIC PAGED X Y
    //   touch T DX DY | lift T | wheel T V120X V120Y DX DY MODIFIERS
    //   frame T | hold | press | set X Y | pixels T
    // Pointer events land in the middle of the window; times are in
    // milliseconds, positions are printed with their bits.
    fn play(script: &str) -> Vec<String> {
        let mut out = Vec::new();
        let mut scene: Option<(Driver, Rc<ScrollView>, PointF)> = None;
        let show = |value: f64| format!("{:016x} {:.6}", value.to_bits(), value);
        for line in script.lines() {
            let words: Vec<&str> = line.split_whitespace().collect();
            let Some((&command, args)) = words.split_first() else { continue };
            if command.starts_with('#') {
                continue;
            }
            let number = |i: usize| args[i].parse::<f64>().expect("a number");
            if command == "scene" {
                // Gone before the next is made: a driver's end resets the clock.
                drop(scene.take());
                let view = ScrollView::new();
                view.set_scroll_directions(number(4) != 0.0, number(5) != 0.0);
                view.set_elastic(number(6) != 0.0);
                view.set_paged(number(7) != 0.0);
                view.set_content(block(number(2), number(3)));
                let driver = Driver::new(SizeF::new(number(0), number(1)), view.clone());
                view.set_scroll_position(PointF::new(number(8), number(9)));
                out.push(format!("scene {}", args.join(" ")));
                scene = Some((driver, view, PointF::new(number(0) / 2.0, number(1) / 2.0)));
                continue;
            }
            let (driver, view, centre) = scene.as_ref().expect("a scene first");
            match command {
                "touch" => driver.touchpad(PointF::new(number(1), number(2)), number(0) as u32, *centre),
                "lift" => driver.lift(number(0) as u32, *centre),
                "wheel" => driver.wheel(
                    number(0) as u32,
                    (number(1) as i32, number(2) as i32),
                    PointF::new(number(3), number(4)),
                    number(5) as Modifiers,
                    *centre,
                ),
                "frame" => driver.frame(number(0)),
                "hold" => driver.hold(),
                "press" => driver.click(*centre),
                "set" => view.set_scroll_position(PointF::new(number(0), number(1))),
                "pixels" => {
                    let image = driver.grab(number(0));
                    let background = image.pixel(0, 0);
                    out.push(format!("pixels {} background {:08x}", args[0], background));
                    // The vertical bar's strip row by row, the horizontal one's
                    // column by column, where they show.
                    let differs = |pixels: &[u32]| pixels.iter().any(|&p| p != background);
                    let join = |pixels: &[u32]| pixels.iter().map(|p| format!("{p:08x}")).collect::<Vec<_>>().join(" ");
                    for y in 0..image.height {
                        let row: Vec<u32> = (image.width - 8..image.width).map(|x| image.pixel(x, y)).collect();
                        if differs(&row) {
                            out.push(format!("  y {y} {}", join(&row)));
                        }
                    }
                    for x in 0..image.width {
                        let column: Vec<u32> = (image.height - 8..image.height).map(|y| image.pixel(x, y)).collect();
                        if differs(&column) {
                            out.push(format!("  x {x} {}", join(&column)));
                        }
                    }
                }
                other => panic!("unknown command {other}"),
            }
            let position = view.scroll_position();
            out.push(format!("{command} {} {} {}", args.first().unwrap_or(&"-"), show(position.x), show(position.y)));
        }
        out
    }

    // Runs the script in DANPHE_SCROLL_SCRIPT and prints the trace:
    //   cargo test -p danphe-ui trace -- --ignored --nocapture
    #[test]
    #[ignore]
    fn trace() {
        let Ok(path) = std::env::var("DANPHE_SCROLL_SCRIPT") else { return };
        let script = std::fs::read_to_string(path).expect("the script");
        for line in play(&script) {
            println!("{line}");
        }
    }

    // Shows to the bit what the C++ toolkit's scroll view showed for the
    // same input: a flick's coast, a flick into the top edge that springs
    // back, and a page turned by a flick.
    #[test]
    fn moves_as_the_cpp_toolkit_did() {
        let trace = play(GOLDEN_SCRIPT);
        let expected: Vec<&str> = GOLDEN_TRACE.trim().lines().collect();
        assert_eq!(trace.len(), expected.len());
        for (line, expected) in trace.iter().zip(expected) {
            assert_eq!(line, expected);
        }
    }

    // A short part of the comparison of the two toolkits, with fewer frames.
    const GOLDEN_SCRIPT: &str = r"
scene 300 300 300 4000 0 1 1 0 0 500
frame 1000.0
touch 1008 0 5
touch 1016 0 10
touch 1024 0 15
touch 1032 0 20
touch 1040 0 25
touch 1048 0 30
touch 1056 0 30
touch 1064 0 30
frame 1066.6666666666667
lift 1070
frame 1133.3333333333333
frame 1200.0
frame 1266.6666666666667
frame 1333.3333333333335
frame 1400.0
frame 1466.6666666666667
frame 1533.3333333333335
frame 1600.0
frame 1666.6666666666667
frame 1733.3333333333335
frame 1800.0
frame 1866.6666666666667
frame 1933.3333333333335
frame 2000.0
frame 2066.666666666667
frame 2133.3333333333335
frame 2200.0
frame 2266.666666666667
frame 2333.3333333333335
frame 2400.0
frame 2466.666666666667
frame 2533.3333333333335
frame 2600.0
frame 2666.666666666667
frame 2733.3333333333335
frame 2800.0
frame 2866.666666666667
frame 2933.3333333333335
frame 3000.0
scene 300 300 300 4000 0 1 1 0 0 150
frame 1000.0
touch 1008 0 -20
touch 1016 0 -20
touch 1024 0 -20
touch 1032 0 -20
touch 1040 0 -20
touch 1048 0 -20
touch 1056 0 -20
touch 1064 0 -20
frame 1066.6666666666667
lift 1070
frame 1133.3333333333333
frame 1200.0
frame 1266.6666666666667
frame 1333.3333333333335
frame 1400.0
frame 1466.6666666666667
frame 1533.3333333333335
frame 1600.0
frame 1666.6666666666667
frame 1733.3333333333335
frame 1800.0
frame 1866.6666666666667
frame 1933.3333333333335
frame 2000.0
frame 2066.666666666667
frame 2133.3333333333335
frame 2200.0
frame 2266.666666666667
frame 2333.3333333333335
frame 2400.0
frame 2466.666666666667
scene 300 300 1500 300 1 0 1 1 0 0
frame 1000.0
touch 1008 15 0
touch 1016 15 0
touch 1024 15 0
touch 1032 15 0
frame 1033.3333333333333
touch 1040 15 0
touch 1048 15 0
lift 1060
frame 1066.6666666666667
frame 1100.0
frame 1133.3333333333333
frame 1166.6666666666667
frame 1200.0
frame 1233.3333333333333
frame 1266.6666666666667
frame 1300.0
frame 1333.3333333333335
frame 1366.6666666666667
frame 1400.0
frame 1433.3333333333335
frame 1466.6666666666667
frame 1500.0
";

    // The C++ toolkit's run of it.
    const GOLDEN_TRACE: &str = r"
scene 300 300 300 4000 0 1 1 0 0 500
frame 1000.0 0000000000000000 0.000000 407f400000000000 500.000000
touch 1008 0000000000000000 0.000000 407f400000000000 500.000000
touch 1016 0000000000000000 0.000000 407f400000000000 500.000000
touch 1024 0000000000000000 0.000000 407f400000000000 500.000000
touch 1032 0000000000000000 0.000000 407f400000000000 500.000000
touch 1040 0000000000000000 0.000000 407f400000000000 500.000000
touch 1048 0000000000000000 0.000000 407f400000000000 500.000000
touch 1056 0000000000000000 0.000000 407f400000000000 500.000000
touch 1064 0000000000000000 0.000000 407f400000000000 500.000000
frame 1066.6666666666667 0000000000000000 0.000000 408517fffeb074aa 674.999998
lift 1070 0000000000000000 0.000000 408517fffeb074aa 674.999998
frame 1133.3333333333333 0000000000000000 0.000000 408a3cd0dad6e817 839.601980
frame 1200.0 0000000000000000 0.000000 408e198c7ef30a7c 963.193602
frame 1266.6666666666667 0000000000000000 0.000000 40907b02960541ef 1054.752525
frame 1333.3333333333335 0000000000000000 0.000000 40918a52fd9c47e7 1122.581046
frame 1400.0 0000000000000000 0.000000 409253518f89b77f 1172.829649
frame 1466.6666666666667 0000000000000000 0.000000 4092e8380b0cb576 1210.054730
frame 1533.3333333333335 0000000000000000 0.000000 40935686e8f39dc0 1237.631748
frame 1600.0 0000000000000000 0.000000 4093a83ec6e938a0 1258.061306
frame 1666.6666666666667 0000000000000000 0.000000 4093e4c8986ef0e2 1273.195894
frame 1733.3333333333335 0000000000000000 0.000000 409411a1a9730074 1284.407873
frame 1800.0 0000000000000000 0.000000 409432db0b8db103 1292.713911
frame 1866.6666666666667 0000000000000000 0.000000 40944b77fce73c2c 1298.867176
frame 1933.3333333333335 0000000000000000 0.000000 40945db3d75847e0 1303.425626
frame 2000.0 0000000000000000 0.000000 40946b35df384630 1306.802609
frame 2066.666666666667 0000000000000000 0.000000 40947537a4e47e0d 1309.304340
frame 2133.3333333333335 0000000000000000 0.000000 40947ca1739e4e63 1311.157668
frame 2200.0 0000000000000000 0.000000 4094821f61cc5a74 1312.530647
frame 2266.666666666667 0000000000000000 0.000000 40948630ebbd728e 1313.547774
frame 2333.3333333333335 0000000000000000 0.000000 40948934830685ea 1314.301281
frame 2400.0 0000000000000000 0.000000 40948b701ed66039 1314.859493
frame 2466.666666666667 0000000000000000 0.000000 40948d17941bbf53 1315.273026
frame 2533.3333333333335 0000000000000000 0.000000 40948e5148b5a9e6 1315.579379
frame 2600.0 0000000000000000 0.000000 40948e5148b5a9e6 1315.579379
frame 2666.666666666667 0000000000000000 0.000000 40948e5148b5a9e6 1315.579379
frame 2733.3333333333335 0000000000000000 0.000000 40948e5148b5a9e6 1315.579379
frame 2800.0 0000000000000000 0.000000 40948e5148b5a9e6 1315.579379
frame 2866.666666666667 0000000000000000 0.000000 40948e5148b5a9e6 1315.579379
frame 2933.3333333333335 0000000000000000 0.000000 40948e5148b5a9e6 1315.579379
frame 3000.0 0000000000000000 0.000000 40948e5148b5a9e6 1315.579379
scene 300 300 300 4000 0 1 1 0 0 150
frame 1000.0 0000000000000000 0.000000 4062c00000000000 150.000000
touch 1008 0000000000000000 0.000000 4062c00000000000 150.000000
touch 1016 0000000000000000 0.000000 4062c00000000000 150.000000
touch 1024 0000000000000000 0.000000 4062c00000000000 150.000000
touch 1032 0000000000000000 0.000000 4062c00000000000 150.000000
touch 1040 0000000000000000 0.000000 4062c00000000000 150.000000
touch 1048 0000000000000000 0.000000 4062c00000000000 150.000000
touch 1056 0000000000000000 0.000000 4062c00000000000 150.000000
touch 1064 0000000000000000 0.000000 4062c00000000000 150.000000
frame 1066.6666666666667 0000000000000000 0.000000 c021ca2d6dbbed59 -8.894878
lift 1070 0000000000000000 0.000000 c021ca2d6dbbed59 -8.894878
frame 1133.3333333333333 0000000000000000 0.000000 c04a256890f2f889 -52.292254
frame 1200.0 0000000000000000 0.000000 c03e7207e003b9ff -30.445433
frame 1266.6666666666667 0000000000000000 0.000000 c02b3137f6e81297 -13.596130
frame 1333.3333333333335 0000000000000000 0.000000 c015b67b1bce7c4d -5.428204
frame 1400.0 0000000000000000 0.000000 c0004ab2f58685c6 -2.036474
frame 1466.6666666666667 0000000000000000 0.000000 bfe77f7dc7db0b40 -0.734313
frame 1533.3333333333335 0000000000000000 0.000000 0000000000000000 0.000000
frame 1600.0 0000000000000000 0.000000 0000000000000000 0.000000
frame 1666.6666666666667 0000000000000000 0.000000 0000000000000000 0.000000
frame 1733.3333333333335 0000000000000000 0.000000 0000000000000000 0.000000
frame 1800.0 0000000000000000 0.000000 0000000000000000 0.000000
frame 1866.6666666666667 0000000000000000 0.000000 0000000000000000 0.000000
frame 1933.3333333333335 0000000000000000 0.000000 0000000000000000 0.000000
frame 2000.0 0000000000000000 0.000000 0000000000000000 0.000000
frame 2066.666666666667 0000000000000000 0.000000 0000000000000000 0.000000
frame 2133.3333333333335 0000000000000000 0.000000 0000000000000000 0.000000
frame 2200.0 0000000000000000 0.000000 0000000000000000 0.000000
frame 2266.666666666667 0000000000000000 0.000000 0000000000000000 0.000000
frame 2333.3333333333335 0000000000000000 0.000000 0000000000000000 0.000000
frame 2400.0 0000000000000000 0.000000 0000000000000000 0.000000
frame 2466.666666666667 0000000000000000 0.000000 0000000000000000 0.000000
scene 300 300 1500 300 1 0 1 1 0 0
frame 1000.0 0000000000000000 0.000000 0000000000000000 0.000000
touch 1008 0000000000000000 0.000000 0000000000000000 0.000000
touch 1016 0000000000000000 0.000000 0000000000000000 0.000000
touch 1024 0000000000000000 0.000000 0000000000000000 0.000000
touch 1032 0000000000000000 0.000000 0000000000000000 0.000000
frame 1033.3333333333333 404f3ffffac1d2a8 62.499999 0000000000000000 0.000000
touch 1040 404f3ffffac1d2a8 62.499999 0000000000000000 0.000000
touch 1048 404f3ffffac1d2a8 62.499999 0000000000000000 0.000000
lift 1060 404f3ffffac1d2a8 62.499999 0000000000000000 0.000000
frame 1066.6666666666667 405ed1d1ec9a8c54 123.278438 0000000000000000 0.000000
frame 1100.0 4065b362899d88ea 173.605779 0000000000000000 0.000000
frame 1133.3333333333333 406aaaca8276fa92 213.337220 0000000000000000 0.000000
frame 1166.6666666666667 406e7735208e1ccc 243.725235 0000000000000000 0.000000
frame 1200.0 4070a05b509ebf98 266.022294 0000000000000000 0.000000
frame 1233.3333333333333 407197b19efaca06 281.480865 0000000000000000 0.000000
frame 1266.6666666666667 407235a79a4492a1 291.353419 0000000000000000 0.000000
frame 1300.0 40728e4760b18e30 296.892426 0000000000000000 0.000000
frame 1333.3333333333335 4072b59b1007de1c 299.350357 0000000000000000 0.000000
frame 1366.6666666666667 4072bfacc69ad219 299.979682 0000000000000000 0.000000
frame 1400.0 4072c00000000000 300.000000 0000000000000000 0.000000
frame 1433.3333333333335 4072c00000000000 300.000000 0000000000000000 0.000000
frame 1466.6666666666667 4072c00000000000 300.000000 0000000000000000 0.000000
frame 1500.0 4072c00000000000 300.000000 0000000000000000 0.000000
";
}
