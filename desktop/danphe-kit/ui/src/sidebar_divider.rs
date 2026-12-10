// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! A sidebar's edge, which resizes it: a drag moves the edge within the
//! width range, a double click puts back the default width. It is
//! [`SidebarDivider::WIDTH`] wide, centred on the edge, and shows the
//! horizontal resize pointer.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use crate::event::{CursorShape, MouseButton, PointerEvent};
use crate::view::{View, ViewCore, new_view};

pub struct SidebarDivider {
    core: ViewCore,
    minimum: f64,
    maximum: f64,
    default: f64,
    width: Cell<f64>,
    dragging: Cell<bool>,
    start_width: Cell<f64>,
    start_x: Cell<f64>,
    on_resized: RefCell<Option<Rc<dyn Fn(f64)>>>,
    on_finished: RefCell<Option<Rc<dyn Fn(f64)>>>,
}

impl SidebarDivider {
    pub const WIDTH: f64 = 9.0;

    pub fn new(minimum_width: f64, maximum_width: f64, default_width: f64) -> Rc<SidebarDivider> {
        new_view(|core| SidebarDivider {
            core,
            minimum: minimum_width,
            maximum: maximum_width,
            default: default_width,
            width: Cell::new(default_width),
            dragging: Cell::new(false),
            start_width: Cell::new(0.0),
            start_x: Cell::new(0.0),
            on_resized: RefCell::new(None),
            on_finished: RefCell::new(None),
        })
    }

    pub fn minimum_width(&self) -> f64 {
        self.minimum
    }

    pub fn maximum_width(&self) -> f64 {
        self.maximum
    }

    pub fn default_width(&self) -> f64 {
        self.default
    }

    /// The width the sidebar is laid out at, which a drag starts from.
    pub fn set_sidebar_width(&self, width: f64) {
        self.width.set(width);
    }

    pub fn sidebar_width(&self) -> f64 {
        self.width.get()
    }

    /// The width being dragged to: whole pixels within the range.
    pub fn set_on_resized(&self, handler: impl Fn(f64) + 'static) {
        *self.on_resized.borrow_mut() = Some(Rc::new(handler));
    }

    /// When the drag ends, the width kept; after a double click, the
    /// default.
    pub fn set_on_finished(&self, handler: impl Fn(f64) + 'static) {
        *self.on_finished.borrow_mut() = Some(Rc::new(handler));
    }

    fn clamped(&self, width: f64) -> f64 {
        width.round().max(self.minimum).min(self.maximum)
    }

    fn finished(&self, width: f64) {
        let handler = self.on_finished.borrow().clone();
        if let Some(handler) = handler {
            handler(width);
        }
    }
}

impl View for SidebarDivider {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    fn accepts_pointer(&self) -> bool {
        true
    }

    fn cursor_shape(&self) -> CursorShape {
        CursorShape::ResizeHorizontal
    }

    fn pointer_press(&self, event: &PointerEvent) {
        if event.button != MouseButton::Left {
            return;
        }
        if event.click_count == 2 {
            self.dragging.set(false);
            self.finished(self.default);
            return;
        }
        self.dragging.set(true);
        self.start_width.set(self.width.get());
        self.start_x.set(self.core.map_to_window(event.position).x);
    }

    fn pointer_move(&self, event: &PointerEvent) {
        let handler = self.on_resized.borrow().clone();
        let (true, Some(handler)) = (self.dragging.get(), handler) else { return };
        handler(self.clamped(self.start_width.get() + self.core.map_to_window(event.position).x - self.start_x.get()));
    }

    fn pointer_release(&self, event: &PointerEvent) {
        if !self.dragging.replace(false) {
            return;
        }
        self.finished(self.clamped(self.start_width.get() + self.core.map_to_window(event.position).x - self.start_x.get()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geometry::{PointF, RectF, SizeF};
    use crate::test_input::TestInput;
    use crate::view::{Container, ViewRc};
    use crate::window::Window;

    struct Host {
        window: Window,
        divider: Rc<SidebarDivider>,
        resized: Rc<RefCell<Vec<f64>>>,
        finished: Rc<RefCell<Vec<f64>>>,
    }

    fn host() -> Host {
        let root = Container::new();
        let divider = SidebarDivider::new(140.0, 400.0, 190.0);
        root.core().add_child(divider.as_view());
        let placed = divider.clone();
        root.set_layout(move |_| {
            placed.core().set_geometry(RectF::new(190.0 - SidebarDivider::WIDTH / 2.0, 0.0, SidebarDivider::WIDTH, 300.0))
        });
        let window = Window::new();
        window.resize(SizeF::new(600.0, 300.0));
        window.set_content_view(root.as_view());
        TestInput::configure(&window, 0, 0, TestInput::active_states());
        TestInput::layout(&window);
        let (resized, finished) = (Rc::new(RefCell::new(Vec::new())), Rc::new(RefCell::new(Vec::new())));
        let (r, f) = (resized.clone(), finished.clone());
        divider.set_on_resized(move |width| r.borrow_mut().push(width));
        divider.set_on_finished(move |width| f.borrow_mut().push(width));
        Host { window, divider, resized, finished }
    }

    // ControlsTest.SidebarDividerResizesWithinItsRange
    #[test]
    fn resizes_within_its_range() {
        let host = host();
        assert_eq!(host.divider.cursor_shape(), CursorShape::ResizeHorizontal);
        assert_eq!(host.divider.sidebar_width(), 190.0);
        host.divider.set_sidebar_width(300.0);
        TestInput::press(&host.window, PointF::new(190.0, 100.0), MouseButton::Left);
        TestInput::move_pointer(&host.window, PointF::new(250.4, 100.0));
        TestInput::move_pointer(&host.window, PointF::new(900.0, 100.0));
        TestInput::move_pointer(&host.window, PointF::new(-400.0, 100.0));
        TestInput::release(&host.window, PointF::new(-400.0, 100.0), MouseButton::Left);
        assert!(host.resized.borrow().len() >= 3);
        assert_eq!(host.resized.borrow()[..3], [360.0, 400.0, 140.0]);
        assert_eq!(*host.finished.borrow(), [140.0]);
    }

    // ControlsTest.SidebarDividerDoubleClickRestoresTheDefault
    #[test]
    fn double_click_restores_the_default() {
        let host = host();
        host.divider.set_sidebar_width(300.0);
        TestInput::click(&host.window, PointF::new(190.0, 100.0), MouseButton::Left);
        TestInput::click(&host.window, PointF::new(190.0, 100.0), MouseButton::Left);
        assert!(!host.finished.borrow().is_empty());
        assert_eq!(*host.finished.borrow().last().unwrap(), 190.0);
    }
}
