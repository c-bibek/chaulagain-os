// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! A busy indicator: the refresh glyph turning once a second.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::time::Duration;

use danphe_ui::animation::{Animation, Easing, Loops};
use danphe_ui::icon::IconLoader;
use danphe_ui::view::new_view;
use danphe_ui::{Color, Painter, SizeF, Theme, View, ViewCore};
use skia_safe as sk;

pub struct BusyIndicator {
    core: ViewCore,
    this: RefCell<Weak<BusyIndicator>>,
    running: Cell<bool>,
    angle: Cell<f64>,
    duration: Cell<Duration>,
    color: Cell<Option<Color>>,
    animation: RefCell<Option<Animation>>,
}

impl BusyIndicator {
    pub fn new() -> Rc<BusyIndicator> {
        let indicator = new_view(|core| BusyIndicator {
            core,
            this: RefCell::new(Weak::new()),
            running: Cell::new(true),
            angle: Cell::new(0.0),
            duration: Cell::new(Duration::from_millis(1000)),
            color: Cell::new(None),
            animation: RefCell::new(None),
        });
        *indicator.this.borrow_mut() = Rc::downgrade(&indicator);
        indicator
    }

    pub fn set_running(&self, running: bool) {
        self.running.set(running);
        if let Some(animation) = self.animation.borrow().as_ref() {
            if running {
                animation.start();
            } else {
                animation.stop();
            }
        }
        self.core.request_paint();
    }

    pub fn is_running(&self) -> bool {
        self.running.get()
    }

    /// The current turn, in degrees clockwise.
    pub fn angle(&self) -> f64 {
        self.angle.get()
    }
}

impl View for BusyIndicator {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    fn size_hint(&self) -> SizeF {
        SizeF::new(22.0, 22.0)
    }

    fn paint(&self, painter: &mut Painter) {
        if !self.running.get() {
            return;
        }
        let window = self.core.window();
        if self.animation.borrow().is_none() {
            if let Some(window) = &window {
                let animation = Animation::new(Some(window));
                animation.set_duration(self.duration.get());
                animation.set_easing(Easing::Linear);
                animation.set_loops(Loops::Forever);
                let weak = self.this.borrow().clone();
                animation.set_on_update(move |value| {
                    let Some(indicator) = weak.upgrade() else { return };
                    // Hidden, it stops ticking; the next paint starts it again.
                    let mut view: Option<Rc<dyn View>> = indicator.core.view();
                    while let Some(current) = view {
                        if !current.core().is_visible() {
                            if let Some(animation) = indicator.animation.borrow().as_ref() {
                                animation.stop();
                            }
                            return;
                        }
                        view = current.core().parent();
                    }
                    indicator.angle.set(value * 360.0);
                    indicator.core.request_paint();
                });
                animation.start();
                *self.animation.borrow_mut() = Some(animation);
            }
        } else if let Some(animation) = self.animation.borrow().as_ref() {
            if !animation.is_running() {
                animation.start();
            }
        }

        let boxed = painter.device_rect(self.core.local_rect());
        let side = boxed.width.min(boxed.height);
        let color = self.color.get().unwrap_or_else(|| Theme::current().text);
        let scale = window.map_or(1.0, |window| window.scale());
        let glyph = IconLoader::with(|loader| loader.glyph("refresh", side, color, scale));
        let Some(glyph) = glyph else { return };
        // Turned, so sampled smoothly rather than snapped like still icons.
        let canvas = painter.canvas();
        canvas.save();
        canvas.translate((boxed.x as f32 + boxed.width as f32 / 2.0, boxed.y as f32 + boxed.height as f32 / 2.0));
        canvas.rotate(self.angle.get() as f32, None);
        let mut paint = sk::Paint::default();
        paint.set_alpha_f(painter.opacity() as f32);
        canvas.draw_image_with_sampling_options(
            &glyph,
            (-(side as f32) / 2.0, -(side as f32) / 2.0),
            sk::SamplingOptions::new(sk::FilterMode::Linear, sk::MipmapMode::None),
            Some(&paint),
        );
        canvas.restore();
    }
}
