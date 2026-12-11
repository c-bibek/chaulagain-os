// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! A view as drawn, into a bitmap, for the picture that follows a drag.

use std::rc::Rc;

use danphe_ui::bitmap::Bitmap;
use danphe_ui::painter::Corners;
use danphe_ui::{Painter, View};
use skia_safe as sk;

fn paint_child(view: &Rc<dyn View>, painter: &mut Painter) {
    let core = view.core();
    if !core.is_visible() || core.opacity() <= 0.0 {
        return;
    }
    let geometry = core.geometry();
    painter.save();
    painter.translate(geometry.top_left());
    painter.multiply_opacity(core.opacity());
    if core.clips_children() {
        let radius = core.child_clip_radius();
        if radius > 0.0 {
            painter.clip_rounded_rect(core.local_rect(), radius, Corners::Circular);
        } else {
            painter.clip(core.local_rect());
        }
    }
    view.paint(painter);
    for child in core.children() {
        paint_child(&child, painter);
    }
    painter.restore();
}

/// The view and its children drawn at the scale, on a transparent ground;
/// a null bitmap when it has no size.
pub fn grab(view: &Rc<dyn View>, scale: f64) -> Bitmap {
    let size = view.core().geometry();
    let width = (size.width * scale).ceil() as i32;
    let height = (size.height * scale).ceil() as i32;
    if width <= 0 || height <= 0 {
        return Bitmap::default();
    }
    let info = sk::ImageInfo::new((width, height), sk::ColorType::BGRA8888, sk::AlphaType::Premul, None);
    let Some(mut surface) = sk::surfaces::raster(&info, None, None) else {
        return Bitmap::default();
    };
    surface.canvas().clear(sk::Color::TRANSPARENT);
    {
        let mut painter = Painter::new(surface.canvas(), scale);
        view.paint(&mut painter);
        for child in view.core().children() {
            paint_child(&child, &mut painter);
        }
    }
    Bitmap::from_sk_image(&surface.image_snapshot())
}
