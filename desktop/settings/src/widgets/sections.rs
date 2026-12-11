// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Text lined up with a card's text, and titled groups on a page.

use std::ops::Deref;
use std::rc::Rc;

use danphe_ui::colors::{ColorId, ColorRecipe, with_alpha};
use danphe_ui::view::LayoutHints;
use danphe_ui::{BoxLayout, CellLayout, Label, Margins, View};

use crate::metrics;

fn fill_width() -> LayoutHints {
    LayoutHints { fill_width: true, ..LayoutHints::default() }
}

/// Text lined up with a card's text: a section's title above its card, or a
/// footnote below it.
pub struct SectionLabel {
    column: Rc<BoxLayout>,
    label: Rc<Label>,
}

impl SectionLabel {
    pub fn new(text: &str) -> SectionLabel {
        let column = BoxLayout::column();
        column.set_margins(Margins::new(metrics::CARD_HORIZONTAL_PADDING, 0.0, metrics::CARD_HORIZONTAL_PADDING, 0.0));
        column.core().set_layout_hints(fill_width());
        let label = Label::new(text);
        label.set_weight(500);
        label.set_color(Some(with_alpha(ColorId::TEXT, 0.85)));
        label.core().set_layout_hints(fill_width());
        column.core().add_child(label.clone());
        SectionLabel { column, label }
    }

    pub fn label(&self) -> &Rc<Label> {
        &self.label
    }

    pub fn set_text(&self, text: &str) {
        self.label.set_text(text);
    }

    /// The view to add to a layout.
    pub fn view(&self) -> Rc<dyn View> {
        self.column.clone()
    }
}

impl Deref for SectionLabel {
    type Target = BoxLayout;

    fn deref(&self) -> &BoxLayout {
        &self.column
    }
}

/// Secondary text that wraps, inset as a card's text is.
pub struct Footnote(SectionLabel);

impl Footnote {
    pub fn new(text: &str) -> Footnote {
        let label = SectionLabel::new(text);
        label.label().set_wrap(true);
        label.label().set_weight(400);
        label.label().set_color(Some(ColorRecipe::from(ColorId::DISABLED_TEXT)));
        Footnote(label)
    }

    /// Unset: the theme's disabled text colour.
    pub fn set_color(&self, color: Option<ColorRecipe>) {
        self.0.label().set_color(Some(color.unwrap_or(ColorRecipe::from(ColorId::DISABLED_TEXT))));
    }
}

impl Deref for Footnote {
    type Target = SectionLabel;

    fn deref(&self) -> &SectionLabel {
        &self.0
    }
}

/// A titled group on a page: a section label over its content, set tightly
/// so the text reads as belonging to that content.
pub struct Section {
    column: Rc<CellLayout>,
    title: SectionLabel,
}

impl Section {
    pub fn new(title: &str) -> Section {
        let column = CellLayout::column();
        column.set_spacing(metrics::SECTION_LABEL_SPACING);
        let title = SectionLabel::new(title);
        column.core().add_child(title.view());
        Section { column, title }
    }

    pub fn title(&self) -> &SectionLabel {
        &self.title
    }

    pub fn view(&self) -> Rc<dyn View> {
        self.column.clone()
    }
}

impl Deref for Section {
    type Target = CellLayout;

    fn deref(&self) -> &CellLayout {
        &self.column
    }
}
