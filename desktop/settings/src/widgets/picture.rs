// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! One of the program's own pictures, drawn to fill the view, optionally
//! tinted and clipped to rounded corners.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use danphe_ui::colors::ColorRecipe;
use danphe_ui::painter::{Painter, theme_corners};
use danphe_ui::{RectF, View, ViewCore, new_view};

thread_local! {
    static DATA_DIRECTORY: RefCell<String> = RefCell::new("/usr/share/danphe-settings".to_owned());
}

/// The path of one of the program's installed files, such as "images/logo.svg".
pub fn data_path(name: &str) -> String {
    DATA_DIRECTORY.with(|directory| format!("{}/{name}", directory.borrow()))
}

/// Where [`data_path`] looks; tests point it at the source tree.
pub fn set_data_directory(directory: &str) {
    DATA_DIRECTORY.with(|current| *current.borrow_mut() = directory.to_owned());
}

pub struct Picture {
    core: ViewCore,
    path: RefCell<String>,
    tint: Cell<Option<ColorRecipe>>,
    radius: Cell<f64>,
}

impl Picture {
    pub fn new(path: &str) -> Rc<Picture> {
        new_view(|core| Picture {
            core,
            path: RefCell::new(path.to_owned()),
            tint: Cell::new(None),
            radius: Cell::new(0.0),
        })
    }

    pub fn set_path(&self, path: &str) {
        *self.path.borrow_mut() = path.to_owned();
        self.core.request_paint();
    }

    pub fn path(&self) -> String {
        self.path.borrow().clone()
    }

    pub fn set_tint(&self, tint: Option<ColorRecipe>) {
        self.tint.set(tint);
        self.core.request_paint();
    }

    pub fn set_corner_radius(&self, radius: f64) {
        self.radius.set(radius);
        self.core.request_paint();
    }
}

impl View for Picture {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    // The picture is centred with its shape kept.
    fn paint(&self, painter: &mut Painter) {
        let path = self.path.borrow().clone();
        if path.is_empty() {
            return;
        }
        let bounds = self.core.local_rect();
        // On the pixels a rounded fill or clip of the same rect snaps to, so a
        // glyph stays centred on its tile at fractional scales.
        let device = painter.snapped_rect(bounds);
        let scale = painter.scale();
        let offset = painter.offset();
        painter.save();
        let radius = self.radius.get();
        if radius > 0.0 {
            painter.clip_rounded_rect(bounds, radius, theme_corners());
        }
        painter.draw_svg(
            &path,
            RectF::new(
                device.x as f64 / scale - offset.x,
                device.y as f64 / scale - offset.y,
                device.width as f64 / scale,
                device.height as f64 / scale,
            ),
            self.tint.get().map(ColorRecipe::resolve),
        );
        painter.restore();
    }
}
