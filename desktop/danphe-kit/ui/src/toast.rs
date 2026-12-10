// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! A toast: short messages at the bottom centre of a window, the newest on
//! top, each sliding and fading in and out over 400 ms. A message goes
//! after its time unless the pointer rests on it, or when clicked. The
//! messages live in the window's overlay.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::time::Duration;

use danphe_base::event_loop::{EventLoop, TimerId};

use crate::animation::{Animation, Easing};
use crate::button::Button;
use crate::colors::{ColorId, ColorProvider};
use crate::event::PointerEvent;
use crate::geometry::{PointF, RectF, SizeF};
use crate::label::Label;
use crate::painter::{Painter, RoundedShape, theme_corners};
use crate::text::Elide;
use crate::theme::Theme;
use crate::view::{View, ViewCore, ViewRc, downcast, new_view};
use crate::window::Window;

const ANIMATION: Duration = Duration::from_millis(400);
// A row's and a grid's default spacing.
const LAYOUT_SPACING: f64 = 5.0;
// A drop shadow of radius 32: a deviation of (32 + 1) / 3.3333.
const SHADOW_SIGMA: f64 = 9.9;
// At most this many earlier messages stay when another comes.
const KEPT: usize = 3;

// One message: a plate with large padding, a label and an optional button.
struct Bubble {
    core: ViewCore,
    this: RefCell<Weak<Bubble>>,
    label: Rc<Label>,
    button: Option<Rc<Button>>,
    timeout: Duration,
    changed: Rc<dyn Fn()>,
    animation: RefCell<Option<Animation>>,
    bottom_margin: Cell<f64>,
    timer: Cell<Option<TimerId>>,
    closing: Cell<bool>,
    pressed: Cell<bool>,
}

impl Bubble {
    fn new(
        message: &str,
        action_text: &str,
        action: Option<Rc<dyn Fn()>>,
        timeout: Duration,
        changed: Rc<dyn Fn()>,
    ) -> Rc<Bubble> {
        let label = Label::new(message);
        label.set_wrap(true);
        label.set_maximum_line_count(4);
        label.set_elide(Elide::Right);
        label.set_vertically_centered(true);
        let button = (!action_text.is_empty()).then(|| Button::new(action_text));
        let bubble = new_view(|core| Bubble {
            core,
            this: RefCell::new(Weak::new()),
            label: label.clone(),
            button: button.clone(),
            timeout,
            changed,
            animation: RefCell::new(None),
            bottom_margin: Cell::new(0.0),
            timer: Cell::new(None),
            closing: Cell::new(false),
            pressed: Cell::new(false),
        });
        *bubble.this.borrow_mut() = Rc::downgrade(&bubble);
        bubble.core.add_child(label.as_view());
        if let Some(button) = &button {
            bubble.core.add_child(button.as_view());
            let weak = Rc::downgrade(&bubble);
            button.set_on_clicked(move || {
                if let Some(bubble) = weak.upgrade() {
                    bubble.close();
                }
                if let Some(action) = &action {
                    action();
                }
            });
        }
        bubble.core.set_tracks_hover(true);
        bubble.core.set_opacity(0.0);
        bubble
    }

    fn is_closing(&self) -> bool {
        self.closing.get()
    }

    // The label at most the window's width less four large spacings.
    fn bubble_size(&self, window_width: f64) -> SizeF {
        let padding = Theme::with(|theme| theme.large_spacing);
        let label_width = (window_width - 4.0 * padding).min(self.label.size_hint().width);
        let label_height = self.label.height_for_width(label_width);
        let (mut width, mut height) = (label_width, label_height);
        if let Some(button) = &self.button {
            let button = button.size_hint();
            width += LAYOUT_SPACING + button.width;
            height = height.max(button.height);
        }
        SizeF::new(width + 2.0 * padding, height + 2.0 * padding)
    }

    fn open(&self) {
        self.animate(true);
        self.restart_timer();
    }

    fn close(&self) {
        if self.closing.replace(true) {
            return;
        }
        self.stop_timer();
        self.animate(false);
    }

    fn animate(&self, entering: bool) {
        let Some(window) = self.core.window() else { return };
        let animation = Animation::new(Some(&window));
        animation.set_duration(ANIMATION);
        animation.set_easing(Easing::InOutQuad);
        let from_opacity = if entering { 0.0 } else { self.core.opacity() };
        let to_opacity = if entering { 1.0 } else { 0.0 };
        let height = self.core.geometry().height;
        let from_margin = if entering { -height } else { self.bottom_margin.get() };
        let to_margin = if entering { 0.0 } else { -height };
        let weak = self.this.borrow().clone();
        animation.set_on_update(move |value| {
            let Some(bubble) = weak.upgrade() else { return };
            bubble.core.set_opacity(from_opacity + (to_opacity - from_opacity) * value);
            bubble.bottom_margin.set(from_margin + (to_margin - from_margin) * value);
            (bubble.changed)();
        });
        if !entering {
            // Taken out after the frame that shows it gone.
            let weak = self.this.borrow().clone();
            animation.set_on_finished(move || {
                let weak = weak.clone();
                danphe_base::event_loop::post(move || {
                    if let Some(bubble) = weak.upgrade() {
                        bubble.remove_from_parent();
                    }
                });
            });
        }
        self.bottom_margin.set(from_margin);
        animation.start();
        *self.animation.borrow_mut() = Some(animation);
    }

    fn restart_timer(&self) {
        self.stop_timer();
        let Some(event_loop) = EventLoop::current() else { return };
        let weak = self.this.borrow().clone();
        let timer = event_loop.start_timer(self.timeout, false, move || {
            if let Some(bubble) = weak.upgrade() {
                bubble.timer.set(None);
                bubble.close();
            }
        });
        self.timer.set(Some(timer));
    }

    fn stop_timer(&self) {
        if let (Some(timer), Some(event_loop)) = (self.timer.take(), EventLoop::current()) {
            event_loop.stop_timer(timer);
        }
    }

    fn remove_from_parent(&self) {
        let (Some(parent), Some(this)) = (self.core.parent(), self.core.view()) else { return };
        let changed = self.changed.clone();
        parent.core().take_child(&this);
        changed();
    }

    fn content_rect(&self) -> RectF {
        let padding = Theme::with(|theme| theme.large_spacing);
        self.core.local_rect().adjusted(padding, padding, -padding, -padding)
    }
}

impl Drop for Bubble {
    fn drop(&mut self) {
        if let (Some(timer), Some(event_loop)) = (self.timer.take(), EventLoop::current()) {
            event_loop.stop_timer(timer);
        }
    }
}

impl View for Bubble {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    fn accepts_pointer(&self) -> bool {
        true
    }

    fn layout(&self) {
        let content = self.content_rect();
        let mut label_width = content.width;
        if let Some(button) = &self.button {
            let size = button.size_hint();
            label_width -= LAYOUT_SPACING + size.width;
            button.core().set_geometry(RectF::new(
                content.right() - size.width,
                content.y + (content.height - size.height) / 2.0,
                size.width,
                size.height,
            ));
        }
        self.label.core().set_geometry(RectF::new(content.x, content.y, label_width.max(0.0), content.height));
    }

    fn paint(&self, painter: &mut Painter) {
        let theme = Theme::current();
        let bounds = self.core.local_rect();
        painter.save();
        painter.multiply_opacity(0.9);
        painter.draw_shadow(
            bounds,
            theme.medium_radius,
            SHADOW_SIGMA,
            ColorProvider::current().get(ColorId::TOAST_SHADOW),
            PointF::default(),
        );
        painter.draw_rounded_rect(
            bounds,
            RoundedShape::new(theme.medium_radius, 0.0, theme_corners()),
            theme.background,
            0.0,
            crate::geometry::Color::TRANSPARENT,
        );
        painter.restore();
    }

    fn visual_rect(&self) -> RectF {
        let reach = Painter::shadow_reach(SHADOW_SIGMA);
        self.core.local_rect().adjusted(-reach, -reach, reach, reach)
    }

    // The timer runs while the pointer is away, and starts over when it
    // leaves.
    fn hover_changed(&self) {
        if self.closing.get() {
            return;
        }
        if self.core.is_hovered() {
            self.stop_timer();
        } else {
            self.restart_timer();
        }
    }

    fn pointer_press(&self, _event: &PointerEvent) {
        self.pressed.set(true);
    }

    fn pointer_release(&self, event: &PointerEvent) {
        if self.pressed.replace(false) && self.content_rect().contains(event.position) {
            self.close();
        }
    }
}

// The column of messages at the bottom centre: a small spacing around it
// and a large spacing below, a large spacing above the window's bottom.
struct Stack {
    core: ViewCore,
}

impl Stack {
    fn bubbles(&self) -> Vec<Rc<Bubble>> {
        self.core.children().iter().filter_map(downcast::<Bubble>).collect()
    }

    fn add(&self, bubble: Rc<Bubble>) {
        let bubbles = self.bubbles();
        for (i, earlier) in bubbles.iter().enumerate() {
            if i + KEPT < bubbles.len() {
                earlier.close();
            }
        }
        self.core.add_child(bubble.as_view());
        // Placed now, so the slide starts from the message's own height.
        if let Some(window) = self.core.window() {
            self.core.set_geometry(RectF::from_size(window.size()));
        }
        self.layout();
        bubble.open();
    }
}

impl View for Stack {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    fn layout(&self) {
        let theme = Theme::current();
        let geometry = self.core.geometry();
        let window_width = geometry.width;
        // The newest on top.
        let mut bubbles = self.bubbles();
        bubbles.reverse();
        let mut sizes = Vec::with_capacity(bubbles.len());
        let (mut content_width, mut content_height) = (0.0f64, 0.0f64);
        for (i, bubble) in bubbles.iter().enumerate() {
            let size = bubble.bubble_size(window_width);
            content_width = content_width.max(size.width);
            content_height +=
                (if i > 0 { LAYOUT_SPACING } else { 0.0 }) + (size.height + bubble.bottom_margin.get()).max(0.0);
            sizes.push(size);
        }
        let popup_width = content_width + 2.0 * theme.small_spacing;
        let popup_height = content_height + theme.small_spacing + theme.large_spacing;
        let popup_x = (window_width / 2.0 - popup_width / 2.0).round();
        let popup_y = geometry.height - popup_height - theme.large_spacing;
        let mut y = popup_y + theme.small_spacing;
        for (bubble, size) in bubbles.iter().zip(&sizes) {
            let x = popup_x + theme.small_spacing + (content_width - size.width) / 2.0;
            bubble.core().set_geometry(RectF::new(x, y, size.width, size.height));
            y += (size.height + bubble.bottom_margin.get()).max(0.0) + LAYOUT_SPACING;
        }
    }
}

/// A window's toasts.
pub struct Toast {
    window: Window,
    stack: RefCell<Option<Rc<Stack>>>,
}

impl Toast {
    /// As a notification's short, default and long times.
    pub const SHORT: Duration = Duration::from_millis(4000);
    pub const NORMAL: Duration = Duration::from_millis(7000);
    pub const LONG: Duration = Duration::from_millis(12000);

    pub fn new(window: &Window) -> Toast {
        Toast { window: window.clone(), stack: RefCell::new(None) }
    }

    /// With action text, a button that closes the message and calls the
    /// action.
    pub fn show(&self, message: &str, timeout: Duration, action_text: &str, action: Option<Rc<dyn Fn()>>) {
        if message.is_empty() {
            return;
        }
        let stack = self
            .stack
            .borrow_mut()
            .get_or_insert_with(|| {
                let stack = new_view(|core| Stack { core });
                self.window.overlay().core().add_child(stack.as_view());
                stack
            })
            .clone();
        let weak = Rc::downgrade(&stack);
        let changed: Rc<dyn Fn()> = Rc::new(move || {
            if let Some(stack) = weak.upgrade() {
                stack.core.request_layout();
            }
        });
        stack.add(Bubble::new(message, action_text, action, timeout, changed));
    }

    /// The messages shown, closing ones too, oldest first.
    pub fn messages(&self) -> Vec<String> {
        let stack = self.stack.borrow().clone();
        stack.map(|stack| stack.bubbles().iter().map(|bubble| bubble.label.text()).collect()).unwrap_or_default()
    }

    /// The messages shown and not closing.
    pub fn open_messages(&self) -> Vec<String> {
        let stack = self.stack.borrow().clone();
        stack
            .map(|stack| {
                stack.bubbles().iter().filter(|bubble| !bubble.is_closing()).map(|bubble| bubble.label.text()).collect()
            })
            .unwrap_or_default()
    }
}

impl Drop for Toast {
    fn drop(&mut self) {
        if let Some(stack) = self.stack.borrow_mut().take() {
            self.window.overlay().core().take_child(&stack.as_view());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::animation;
    use crate::event::MouseButton;
    use crate::test_input::TestInput;
    use crate::view::Container;

    fn window() -> Window {
        let window = Window::new();
        window.resize(SizeF::new(400.0, 300.0));
        window.set_content_view(Container::new().as_view());
        TestInput::configure(&window, 0, 0, TestInput::active_states());
        TestInput::layout(&window);
        window
    }

    fn event_loop() -> EventLoop {
        EventLoop::current().unwrap_or_else(|| EventLoop::new().unwrap())
    }

    // WindowTest.ToastShowsOverTheContent: the message slides up and fades
    // in over the content, at the bottom centre.
    #[test]
    fn shows_over_the_content() {
        let _event_loop = event_loop();
        animation::set_manual_frames(true);
        let window = window();
        let toast = Toast::new(&window);
        toast.show("Copied", Toast::NORMAL, "", None);
        assert_eq!(toast.messages(), ["Copied"]);
        let stack = toast.stack.borrow().clone().unwrap();
        let bubble = stack.bubbles()[0].clone();
        assert_eq!(bubble.core().opacity(), 0.0);
        let start = 1_000_000_000;
        animation::run_frame(&window, start);
        animation::run_frame(&window, start + 200_000_000);
        TestInput::layout(&window);
        let midway = bubble.core().opacity();
        assert!(midway > 0.0 && midway < 1.0);
        animation::run_frame(&window, start + 450_000_000);
        TestInput::layout(&window);
        assert_eq!(bubble.core().opacity(), 1.0);
        let geometry = bubble.core().geometry();
        let theme = Theme::current();
        // Centred, a large and a small spacing above the window's bottom.
        assert!((geometry.x + geometry.width / 2.0 - 200.0).abs() <= 1.0);
        assert_eq!(geometry.bottom(), 300.0 - theme.large_spacing - theme.large_spacing);
        // Over the content: the pointer reaches it there.
        let centre = PointF::new(geometry.x + geometry.width / 2.0, geometry.y + geometry.height / 2.0);
        assert!(window.view_at(centre, true).is_some_and(|view| Rc::ptr_eq(&view, &bubble.as_view())));
        animation::set_manual_frames(false);
    }

    // A click closes a message; past three earlier ones, the oldest close.
    #[test]
    fn clicks_close_and_old_messages_go() {
        let event_loop = event_loop();
        animation::set_manual_frames(true);
        let window = window();
        let toast = Toast::new(&window);
        for message in ["One", "Two", "Three", "Four"] {
            toast.show(message, Toast::LONG, "", None);
        }
        assert_eq!(toast.open_messages(), ["One", "Two", "Three", "Four"]);
        toast.show("Five", Toast::LONG, "", None);
        assert_eq!(toast.open_messages(), ["Two", "Three", "Four", "Five"]);
        let start = 1_000_000_000;
        animation::run_frame(&window, start);
        animation::run_frame(&window, start + 500_000_000);
        event_loop.turn(Some(Duration::from_millis(1)));
        assert_eq!(toast.messages(), ["Two", "Three", "Four", "Five"]);
        TestInput::layout(&window);
        let newest = toast.stack.borrow().clone().unwrap().bubbles()[3].clone();
        let geometry = newest.core().geometry();
        TestInput::click(&window, PointF::new(geometry.x + 20.0, geometry.y + geometry.height / 2.0), MouseButton::Left);
        assert_eq!(toast.open_messages(), ["Two", "Three", "Four"]);
        animation::set_manual_frames(false);
    }

    // The action's button closes the message and calls the action.
    #[test]
    fn the_action_button_acts() {
        let _event_loop = event_loop();
        animation::set_manual_frames(true);
        let window = window();
        let toast = Toast::new(&window);
        let acted = Rc::new(Cell::new(0));
        let count = acted.clone();
        toast.show("Moved to Trash", Toast::SHORT, "Undo", Some(Rc::new(move || count.set(count.get() + 1))));
        TestInput::layout(&window);
        let bubble = toast.stack.borrow().clone().unwrap().bubbles()[0].clone();
        let button = bubble.button.clone().unwrap();
        // Slid in.
        animation::run_frame(&window, 1_000_000_000);
        animation::run_frame(&window, 1_500_000_000);
        TestInput::layout(&window);
        let centre = button.core().map_to_window(button.core().local_rect().center());
        TestInput::click(&window, centre, MouseButton::Left);
        assert_eq!(acted.get(), 1);
        assert!(toast.open_messages().is_empty());
        animation::set_manual_frames(false);
    }
}
