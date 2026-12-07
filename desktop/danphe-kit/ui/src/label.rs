// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Labels: text as a view. Everything about the text itself is the
//! [`TextBlock`]'s; the label sizes it to the view, lays it out at the
//! window's scale, and fades it when disabled.

use std::cell::RefCell;
use std::rc::Rc;

use crate::colors::ColorRecipe;
use crate::geometry::SizeF;
use crate::painter::Painter;
use crate::text::{Elide, FontFamily, TextAlignment, TextBlock, TextLayoutMode};
use crate::view::{View, ViewCore, new_view};

pub struct Label {
    core: ViewCore,
    block: RefCell<TextBlock>,
}

impl Label {
    pub fn new(text: &str) -> Rc<Label> {
        new_view(|core| Label { core, block: RefCell::new(TextBlock::new(text)) })
    }

    // The window's scale and hinting, before measuring or painting.
    fn follow_window(&self) {
        let mode: TextLayoutMode = self.core.text_layout_mode();
        self.block.borrow_mut().set_layout_mode(mode);
    }

    /// Changes the text block; the label lays out again.
    pub fn edit(&self, change: impl FnOnce(&mut TextBlock)) {
        change(&mut self.block.borrow_mut());
        self.core.request_layout();
        self.core.request_paint();
    }

    /// Reads the text block.
    pub fn with<R>(&self, read: impl FnOnce(&TextBlock) -> R) -> R {
        read(&self.block.borrow())
    }

    pub fn text(&self) -> String {
        self.block.borrow().text().to_owned()
    }

    pub fn set_text(&self, text: &str) {
        if self.block.borrow().text() == text {
            return;
        }
        self.edit(|block| block.set_text(text));
    }

    /// In logical pixels; 0 for the theme's size.
    pub fn set_font_size(&self, size: f64) {
        self.edit(|block| block.set_font_size(size));
    }

    pub fn set_weight(&self, weight: i32) {
        self.edit(|block| block.set_weight(weight));
    }

    pub fn set_font_family(&self, family: FontFamily) {
        self.edit(|block| block.set_font_family(family));
    }

    pub fn set_text_alignment(&self, alignment: TextAlignment) {
        self.edit(|block| block.set_text_alignment(alignment));
    }

    pub fn set_vertically_centered(&self, centered: bool) {
        self.edit(|block| block.set_vertically_centered(centered));
    }

    pub fn set_elide(&self, elide: Elide) {
        self.edit(|block| block.set_elide(elide));
    }

    pub fn set_wrap(&self, wrap: bool) {
        self.edit(|block| block.set_wrap(wrap));
    }

    pub fn set_maximum_line_count(&self, count: usize) {
        self.edit(|block| block.set_maximum_line_count(count));
    }

    /// Every line box this many logical pixels, the text at its top; 0 for
    /// the font's own.
    pub fn set_fixed_line_height(&self, height: f64) {
        self.edit(|block| block.set_fixed_line_height(height));
    }

    /// The text's colour; the theme's text colour without one.
    pub fn set_color(&self, color: Option<ColorRecipe>) {
        self.block.borrow_mut().set_color(color);
        self.core.request_paint();
    }
}

impl View for Label {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    fn size_hint(&self) -> SizeF {
        self.follow_window();
        self.block.borrow().size_hint()
    }

    fn height_for_width(&self, width: f64) -> f64 {
        self.follow_window();
        self.block.borrow().height_for_width(width)
    }

    fn enabled_changed(&self) {
        self.block.borrow_mut().set_enabled(self.core.is_enabled());
        self.core.request_paint();
    }

    fn paint(&self, painter: &mut Painter) {
        self.follow_window();
        self.block.borrow().paint(painter, self.core.local_rect());
    }
}
