// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! A label with a raised or sunken style: the text drawn first in the
//! style colour one logical pixel down (raised) or up (sunken), then the
//! text over it. Layout and size are a label's; it is a [`Label`] with a
//! style, and such text is greyscale.

use std::rc::Rc;

use crate::geometry::Color;
use crate::label::Label;
use crate::text::TextRelief;

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum LabelStyle {
    #[default]
    Normal,
    Raised,
    Sunken,
}

/// A label that may take a style; see [`Label::set_style`].
pub type StyledLabel = Label;

/// A label with the text, to be given a style.
pub fn styled_label(text: &str) -> Rc<Label> {
    Label::new(text)
}

impl Label {
    /// The style and its colour; [`LabelStyle::Normal`] ignores the colour.
    pub fn set_style(&self, style: LabelStyle, color: Color) {
        let relief = match style {
            LabelStyle::Normal => TextRelief::Flat,
            LabelStyle::Raised => TextRelief::Raised(color),
            LabelStyle::Sunken => TextRelief::Sunken(color),
        };
        self.edit(|block| block.set_relief(relief));
    }

    pub fn style(&self) -> LabelStyle {
        match self.with(|block| block.relief()) {
            TextRelief::Flat => LabelStyle::Normal,
            TextRelief::Raised(_) => LabelStyle::Raised,
            TextRelief::Sunken(_) => LabelStyle::Sunken,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geometry::{RectF, SizeF};
    use crate::test_input::TestInput;
    use crate::view::{View, ViewRc};
    use crate::window::Window;

    // The style draws the text again a pixel down in its colour.
    #[test]
    fn a_raised_style_draws_under_the_text() {
        let label = styled_label("Raised");
        let window = Window::new();
        window.resize(SizeF::new(80.0, 24.0));
        window.set_background_color(Some(Color::WHITE.into()));
        window.set_content_view(label.as_view());
        TestInput::configure(&window, 0, 0, TestInput::active_states());
        TestInput::layout(&window);
        let plain = TestInput::grab(&window, 1.0);
        label.set_style(LabelStyle::Raised, Color::rgb(0xFF0000));
        assert_eq!(label.style(), LabelStyle::Raised);
        let raised = TestInput::grab(&window, 1.0);
        let red = |image: &skia_safe::Image| {
            let pixmap = image.peek_pixels().unwrap();
            let mut count = 0;
            for y in 0..24 {
                for x in 0..80 {
                    let c = pixmap.get_color((x, y));
                    if c.r() > 200 && c.g() < 120 {
                        count += 1;
                    }
                }
            }
            count
        };
        assert_eq!(red(&plain), 0);
        assert!(red(&raised) > 0);
        label.set_style(LabelStyle::Normal, Color::TRANSPARENT);
        assert_eq!(label.style(), LabelStyle::Normal);
        assert_eq!(label.core().geometry(), RectF::new(0.0, 0.0, 80.0, 24.0));
    }
}
