// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The expression being typed, large, against the right margin. Longer
//! than the width, it runs off at the left: its end never moves.

use std::rc::Rc;

use danphe_ui::label::Label;
use danphe_ui::text::TextAlignment;
use danphe_ui::view::Container;
use danphe_ui::{RectF, Theme, View, ViewCore, new_view};

pub const FONT_SIZE: f64 = 20.0;

pub struct ExpressionField {
    core: ViewCore,
    clip: Rc<Container>,
    label: Rc<Label>,
}

impl ExpressionField {
    pub fn new() -> Rc<ExpressionField> {
        let clip = Container::new();
        clip.core().set_clips_children(true);
        let label = Label::new("");
        label.core().set_name("expression");
        label.set_font_size(FONT_SIZE);
        label.set_text_alignment(TextAlignment::Right);
        label.set_vertically_centered(true);
        clip.core().add_child(label.clone());
        let field = new_view(|core| ExpressionField { core, clip: clip.clone(), label });
        field.core.set_name("expressionRow");
        field.core.add_child(clip);
        field
    }

    pub fn text(&self) -> String {
        self.label.text()
    }

    pub fn set_text(&self, text: &str) {
        self.label.set_text(text);
        self.core.request_layout();
    }
}

impl View for ExpressionField {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    fn layout(&self) {
        // The label ends at the right margin and grows past the left one.
        let margin = Theme::with(|theme| theme.large_spacing);
        let geometry = self.core.geometry();
        let available = (geometry.width - 2.0 * margin).max(0.0);
        let width = available.max(self.label.size_hint().width);
        self.clip.core().set_geometry(RectF::new(margin, 0.0, available, geometry.height));
        self.label.core().set_geometry(RectF::new(available - width, 0.0, width, geometry.height));
    }
}
