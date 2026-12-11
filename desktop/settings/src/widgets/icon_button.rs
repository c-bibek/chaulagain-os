// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! A glyph that is a button, such as a row's info button: it fills its box
//! and whitens by half while pressed. A name ending in ".svg" is a path to
//! one of the program's pictures instead of a toolkit glyph. At the end of a
//! row its drawing, not its box, ends where a switch does.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use danphe_ui::colors::ColorRecipe;
use danphe_ui::event::{MouseButton, PointerEvent};
use danphe_ui::{Color, Icon, SizeF, View, ViewCore, new_view};

use super::picture::Picture;
use crate::metrics;

const WHITE: Color = Color::rgb(0xFFFFFF);

pub struct IconButton {
    core: ViewCore,
    glyph: String,
    size: f64,
    icon: Option<Rc<Icon>>,
    overlay: Option<Rc<Icon>>,
    picture: Option<Rc<Picture>>,
    picture_overlay: Option<Rc<Picture>>,
    pressed: Cell<bool>,
    on_clicked: RefCell<Option<Rc<dyn Fn()>>>,
}

impl IconButton {
    pub fn new(glyph: &str, size: f64) -> Rc<IconButton> {
        let mut icon = None;
        let mut overlay = None;
        let mut picture = None;
        let mut picture_overlay = None;
        if glyph.ends_with(".svg") {
            picture = Some(Picture::new(glyph));
            let top = Picture::new(glyph);
            top.set_tint(Some(ColorRecipe::from(WHITE)));
            top.core().set_opacity(0.5);
            top.core().set_visible(false);
            picture_overlay = Some(top);
        } else {
            icon = Some(Icon::new(glyph, size));
            let top = Icon::new(glyph, size);
            top.set_color(Some(ColorRecipe::from(WHITE)));
            top.core().set_opacity(0.5);
            top.core().set_visible(false);
            overlay = Some(top);
        }
        let button = new_view(|core| IconButton {
            core,
            glyph: glyph.to_owned(),
            size,
            icon: icon.clone(),
            overlay: overlay.clone(),
            picture: picture.clone(),
            picture_overlay: picture_overlay.clone(),
            pressed: Cell::new(false),
            on_clicked: RefCell::new(None),
        });
        if let Some(view) = icon {
            button.core.add_child(view);
        }
        if let Some(view) = overlay {
            button.core.add_child(view);
        }
        if let Some(view) = picture {
            button.core.add_child(view);
        }
        if let Some(view) = picture_overlay {
            button.core.add_child(view);
        }
        button
    }

    /// Unset: the theme's text colour.
    pub fn set_color(&self, color: Option<ColorRecipe>) {
        if let Some(icon) = &self.icon {
            icon.set_color(color);
        } else if let Some(picture) = &self.picture {
            picture.set_tint(color);
        }
    }

    pub fn set_on_clicked(&self, handler: impl Fn() + 'static) {
        *self.on_clicked.borrow_mut() = Some(Rc::new(handler));
    }

    /// How far the box reaches past the content edge at the end of a row;
    /// for `ListRow::add_content_with_overhang`.
    pub fn trailing_overhang(&self) -> f64 {
        -metrics::trailing_glyph_margin(&self.glyph, self.size, 0.0)
    }

    pub fn is_pressed(&self) -> bool {
        self.pressed.get()
    }

    fn set_pressed_inside(&self, inside: bool) {
        if let Some(overlay) = &self.overlay {
            overlay.core().set_visible(inside);
        }
        if let Some(overlay) = &self.picture_overlay {
            overlay.core().set_visible(inside);
        }
    }
}

impl View for IconButton {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    fn size_hint(&self) -> SizeF {
        SizeF::new(self.size, self.size)
    }

    fn accepts_pointer(&self) -> bool {
        true
    }

    fn layout(&self) {
        let rect = self.core.local_rect();
        for child in self.core.children() {
            child.core().set_geometry(rect);
        }
    }

    fn pointer_press(&self, event: &PointerEvent) {
        if event.button != MouseButton::Left {
            return;
        }
        self.pressed.set(true);
        self.set_pressed_inside(true);
    }

    fn pointer_move(&self, event: &PointerEvent) {
        if self.pressed.get() {
            self.set_pressed_inside(self.core.local_rect().contains(event.position));
        }
    }

    fn pointer_release(&self, event: &PointerEvent) {
        if !self.pressed.replace(false) {
            return;
        }
        self.set_pressed_inside(false);
        if self.core.local_rect().contains(event.position) {
            let handler = self.on_clicked.borrow().clone();
            if let Some(handler) = handler {
                handler();
            }
        }
    }
}
