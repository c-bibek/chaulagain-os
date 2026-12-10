// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Header buttons on one plate in the window controls' style, a square each
//! with a divider between neighbours; a hidden button gives up its square.
//! [`NavigationButtons`] is the back and forward pair.

use std::cell::RefCell;
use std::ops::Deref;
use std::rc::Rc;

use crate::geometry::{Color, RectF, SizeF};
use crate::header_button::HeaderButton;
use crate::painter::Painter;
use crate::theme::Theme;
use crate::view::{View, ViewCore, ViewRc, new_view};
use crate::window_controls;

/// The divider stops short of the plate's top and bottom by this much.
const DIVIDER_INSET: f64 = 6.0;

pub struct HeaderButtonGroup {
    core: ViewCore,
    buttons: RefCell<Vec<Rc<HeaderButton>>>,
}

impl HeaderButtonGroup {
    /// A button's square.
    pub const SEGMENT: f64 = 26.0;

    pub fn new() -> Rc<HeaderButtonGroup> {
        new_view(|core| {
            core.set_moves_window(true);
            HeaderButtonGroup { core, buttons: RefCell::new(Vec::new()) }
        })
    }

    /// One of the toolkit's glyphs, such as "search" or "sidebar", 16 as a
    /// rule.
    pub fn add_button(&self, glyph: &str, glyph_size: f64) -> Rc<HeaderButton> {
        let button = HeaderButton::new("", Self::SEGMENT);
        button.set_glyph(glyph, glyph_size);
        button.set_segment(true);
        self.core.add_child(button.as_view());
        self.buttons.borrow_mut().push(button.clone());
        button
    }

    pub fn buttons(&self) -> Vec<Rc<HeaderButton>> {
        self.buttons.borrow().clone()
    }
}

impl View for HeaderButtonGroup {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    fn size_hint(&self) -> SizeF {
        let visible = self.buttons.borrow().iter().filter(|button| button.core().is_visible()).count();
        SizeF::new(visible as f64 * Self::SEGMENT, Self::SEGMENT)
    }

    fn visual_rect(&self) -> RectF {
        window_controls::visual_rect(self.core.local_rect(), &window_controls::State::default())
    }

    fn layout(&self) {
        let bounds = self.core.local_rect();
        let hint = self.size_hint();
        let width = if hint.width > 0.0 { bounds.width * Self::SEGMENT / hint.width } else { 0.0 };
        let mut x = 0.0;
        for button in self.buttons.borrow().iter() {
            if !button.core().is_visible() {
                continue;
            }
            button.core().set_geometry(RectF::new(x, 0.0, width, bounds.height));
            x += width;
        }
    }

    fn paint(&self, painter: &mut Painter) {
        let dark = match self.core.window() {
            Some(window) => window.header_dark_mode(),
            None => Theme::with(|theme| theme.dark_mode),
        };
        let bounds = self.core.local_rect();
        window_controls::paint_group_plate(painter, bounds, dark);
        let edge = (if dark { Color::WHITE } else { Color::BLACK }).with_alpha(if dark { 0.14 } else { 0.12 });
        let mut first = true;
        for button in self.buttons.borrow().iter() {
            if !button.core().is_visible() {
                continue;
            }
            if !first {
                painter.draw_vertical_line(
                    button.core().geometry().x,
                    bounds.y + DIVIDER_INSET,
                    bounds.height - 2.0 * DIVIDER_INSET,
                    edge,
                    1,
                );
            }
            first = false;
        }
    }
}

/// Back and forward for a header, one square each of a single plate.
pub struct NavigationButtons {
    group: Rc<HeaderButtonGroup>,
    back: Rc<HeaderButton>,
    forward: Rc<HeaderButton>,
}

impl NavigationButtons {
    pub fn new() -> NavigationButtons {
        let group = HeaderButtonGroup::new();
        let back = group.add_button("chevron-left", 16.0);
        let forward = group.add_button("chevron-right", 16.0);
        NavigationButtons { group, back, forward }
    }

    /// The group, to place in a header.
    pub fn group(&self) -> &Rc<HeaderButtonGroup> {
        &self.group
    }

    pub fn back(&self) -> &Rc<HeaderButton> {
        &self.back
    }

    pub fn forward(&self) -> &Rc<HeaderButton> {
        &self.forward
    }
}

impl Default for NavigationButtons {
    fn default() -> Self {
        NavigationButtons::new()
    }
}

impl Deref for NavigationButtons {
    type Target = Rc<HeaderButtonGroup>;

    fn deref(&self) -> &Self::Target {
        &self.group
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hidden_buttons_give_up_their_square() {
        let navigation = NavigationButtons::new();
        assert_eq!(navigation.size_hint(), SizeF::new(52.0, 26.0));
        navigation.core().set_geometry(RectF::new(0.0, 0.0, 52.0, 26.0));
        navigation.layout();
        assert_eq!(navigation.forward().core().geometry(), RectF::new(26.0, 0.0, 26.0, 26.0));
        navigation.back().core().set_visible(false);
        assert_eq!(navigation.size_hint(), SizeF::new(26.0, 26.0));
        navigation.core().set_geometry(RectF::new(0.0, 0.0, 26.0, 26.0));
        navigation.layout();
        assert_eq!(navigation.forward().core().geometry(), RectF::new(0.0, 0.0, 26.0, 26.0));
        assert_eq!(navigation.buttons().len(), 2);
        assert_eq!(navigation.back().glyph(), "chevron-left");
    }
}
