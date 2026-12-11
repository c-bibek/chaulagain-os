// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The sidebar's tile: a coloured rounded square with a white glyph, for
//! the sidebar and a list row's leading slot. The glyph is one of the
//! sidebar pictures, or a toolkit glyph when the name has no ".svg".

use std::cell::Cell;
use std::rc::Rc;

use danphe_ui::colors::ColorRecipe;
use danphe_ui::painter::{Painter, theme_corners};
use danphe_ui::{Color, Icon, LinearGradient, RectF, SizeF, View, ViewCore, new_view};

use super::picture::{Picture, data_path};

const GLYPH: f64 = 16.0;

pub struct RowIcon {
    core: ViewCore,
    tint: Cell<Color>,
    picture: Rc<Picture>,
    glyph: Rc<Icon>,
}

impl RowIcon {
    pub fn new(glyph: &str, tint: Color) -> Rc<RowIcon> {
        let picture = Picture::new("");
        let icon = Icon::new("", GLYPH);
        let row_icon = new_view(|core| RowIcon { core, tint: Cell::new(tint), picture: picture.clone(), glyph: icon.clone() });
        row_icon.core.add_child(picture);
        row_icon.core.add_child(icon);
        row_icon.set(glyph, tint);
        row_icon
    }

    pub fn set(&self, glyph: &str, tint: Color) {
        self.tint.set(tint);
        let picture = glyph.ends_with(".svg");
        self.picture.core().set_visible(picture);
        self.glyph.core().set_visible(!picture);
        // The sidebar's own glyphs are white already; the toolkit's need tinting.
        if picture {
            self.picture.set_path(&data_path(&format!("images/sidebar/dark/{glyph}")));
            self.picture.set_tint(Some(ColorRecipe::from(Color::rgb(0xFFFFFF))));
        } else {
            self.glyph.set_icon_name(glyph);
            self.glyph.set_color(Some(ColorRecipe::from(Color::rgb(0xFFFFFF))));
        }
        self.core.request_paint();
    }
}

impl View for RowIcon {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    fn size_hint(&self) -> SizeF {
        SizeF::new(24.0, 24.0)
    }

    fn layout(&self) {
        let geometry = self.core.geometry();
        let glyph = RectF::new((geometry.width - GLYPH) / 2.0, (geometry.height - GLYPH) / 2.0, GLYPH, GLYPH);
        self.picture.core().set_geometry(glyph);
        self.glyph.core().set_geometry(glyph);
    }

    fn paint(&self, painter: &mut Painter) {
        let rect = self.core.local_rect();
        let tint = self.tint.get();
        let gradient = LinearGradient::vertical(rect, tint.lighter(1.15), tint);
        painter.fill_rounded_rect_with_gradient(rect, 6.0, &gradient, theme_corners());
    }
}
