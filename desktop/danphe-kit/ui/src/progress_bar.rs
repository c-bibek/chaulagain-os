// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! A progress bar: a pill track filled in the accent colour. An
//! indeterminate bar sends a third of its length across, back and forth.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::time::Duration;

use crate::animation::{Animation, Easing, Loops};
use crate::geometry::{RectF, SizeF};
use crate::painter::{Corners, Painter};
use crate::theme::Theme;
use crate::view::{View, ViewCore, new_view};

pub struct ProgressBar {
    core: ViewCore,
    this: RefCell<Weak<ProgressBar>>,
    value: Cell<f64>,
    indeterminate: Cell<bool>,
    phase: Cell<f64>,
    animation: RefCell<Option<Animation>>,
}

impl ProgressBar {
    pub fn new() -> Rc<ProgressBar> {
        let bar = new_view(|core| ProgressBar {
            core,
            this: RefCell::new(Weak::new()),
            value: Cell::new(0.0),
            indeterminate: Cell::new(false),
            phase: Cell::new(0.0),
            animation: RefCell::new(None),
        });
        *bar.this.borrow_mut() = Rc::downgrade(&bar);
        bar
    }

    /// From 0 to 1.
    pub fn set_value(&self, value: f64) {
        let value = value.clamp(0.0, 1.0);
        if self.value.replace(value) == value {
            return;
        }
        self.core.request_paint();
    }

    pub fn value(&self) -> f64 {
        self.value.get()
    }

    pub fn is_indeterminate(&self) -> bool {
        self.indeterminate.get()
    }

    /// Where the moving part of an indeterminate bar is, from 0 to 1.
    pub fn phase(&self) -> f64 {
        self.phase.get()
    }

    /// The moving part runs only when the bar is in a window as this is
    /// set; a bar made indeterminate before it is placed stands still at
    /// the start until set again.
    pub fn set_indeterminate(&self, indeterminate: bool) {
        if self.indeterminate.replace(indeterminate) == indeterminate {
            return;
        }
        let window = self.core.window();
        if let (true, Some(window)) = (indeterminate, window) {
            let mut animation = self.animation.borrow_mut();
            let animation = animation.get_or_insert_with(|| {
                let animation = Animation::new(Some(&window));
                animation.set_duration(Duration::from_millis(1000));
                animation.set_easing(Easing::InOutCubic);
                animation.set_loops(Loops::Forever);
                animation.set_alternating(true);
                let weak = self.this.borrow().clone();
                animation.set_on_update(move |value| {
                    if let Some(bar) = weak.upgrade() {
                        bar.phase.set(value);
                        bar.core.request_paint();
                    }
                });
                animation
            });
            animation.start();
        } else if let Some(animation) = self.animation.borrow().as_ref() {
            animation.stop();
        }
        self.core.request_paint();
    }

    /// Whether the moving part is running.
    pub fn is_animating(&self) -> bool {
        self.animation.borrow().as_ref().is_some_and(Animation::is_running)
    }
}

impl View for ProgressBar {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    fn size_hint(&self) -> SizeF {
        SizeF::new(200.0, 6.0)
    }

    fn paint(&self, painter: &mut Painter) {
        let (track, fill) = Theme::with(|theme| (theme.alternate_background, theme.highlight));
        let bounds = self.core.local_rect();
        let radius = bounds.width.min(bounds.height) / 2.0;
        painter.fill_rounded_rect(bounds, radius, track, Corners::Circular);
        if self.indeterminate.get() {
            let width = bounds.height.max(bounds.width / 3.0);
            let x = (bounds.width - width) * self.phase.get();
            painter.fill_rounded_rect(RectF::new(x, 0.0, width, bounds.height), radius, fill, Corners::Circular);
        } else if self.value.get() > 0.0 {
            // Never shorter than a dot, so a little progress still shows.
            let width = bounds.height.max(bounds.width * self.value.get());
            painter.fill_rounded_rect(RectF::new(0.0, 0.0, width, bounds.height), radius, fill, Corners::Circular);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_input::TestInput;
    use crate::view::ViewRc;
    use crate::window::Window;

    #[test]
    fn values_stay_between_zero_and_one() {
        let bar = ProgressBar::new();
        bar.set_value(1.5);
        assert_eq!(bar.value(), 1.0);
        bar.set_value(-1.0);
        assert_eq!(bar.value(), 0.0);
        assert_eq!(bar.size_hint(), SizeF::new(200.0, 6.0));
    }

    #[test]
    fn only_a_placed_bar_moves() {
        // Made indeterminate before it is in a window: it stands still.
        let bar = ProgressBar::new();
        bar.set_indeterminate(true);
        assert!(bar.is_indeterminate() && !bar.is_animating());
        let window = Window::new();
        window.set_content_view(bar.as_view());
        bar.set_indeterminate(true);
        assert!(!bar.is_animating());
        // Set again once placed, it runs.
        bar.set_indeterminate(false);
        bar.set_indeterminate(true);
        assert!(bar.is_animating());
        bar.set_indeterminate(false);
        assert!(!bar.is_animating());
    }

    #[test]
    fn a_little_progress_still_shows_a_dot() {
        let window = Window::new();
        let bar = ProgressBar::new();
        window.set_content_view(bar.as_view());
        window.resize(SizeF::new(100.0, 6.0));
        bar.set_value(0.01);
        let image = TestInput::grab(&window, 1.0);
        let pixmap = image.peek_pixels().expect("pixels");
        let highlight = Theme::with(|theme| theme.highlight);
        // The dot reaches 6 pixels in; the track after it.
        let at = |x: i32| pixmap.get_color((x, 3));
        assert_eq!(at(3), skia_safe::Color::from_argb(255, highlight.r, highlight.g, highlight.b));
        assert_ne!(at(8), at(3));
    }
}
