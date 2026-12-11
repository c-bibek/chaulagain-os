// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! A stack that gives every child its whole rect, and the label that goes
//! centred over a list without scrolling with it: "Loading…", "Nothing found".

use std::rc::Rc;

use danphe_ui::cell_layout::rounding::centered_start;
use danphe_ui::colors::ColorRecipe;
use danphe_ui::{Label, RectF, Theme, View, ViewCore, new_view};

/// Gives every child its whole rect: a list, and an [`EmptyListOverlay`] over it.
pub struct StackView {
    core: ViewCore,
}

impl StackView {
    pub fn new() -> Rc<StackView> {
        new_view(|core| StackView { core })
    }
}

impl View for StackView {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    fn layout(&self) {
        let rect = self.core.local_rect();
        for child in self.core.children() {
            child.core().set_geometry(rect);
        }
    }
}

pub struct EmptyListOverlay {
    core: ViewCore,
    label: Rc<Label>,
}

impl EmptyListOverlay {
    pub fn new() -> Rc<EmptyListOverlay> {
        let label = Label::new("");
        let overlay = new_view(|core| EmptyListOverlay { core, label: label.clone() });
        overlay.core.add_child(label);
        overlay
    }

    pub fn label(&self) -> &Rc<Label> {
        &self.label
    }
}

impl View for EmptyListOverlay {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    fn layout(&self) {
        self.label.set_color(Some(ColorRecipe::from(Theme::with(|theme| theme.disabled_text))));
        let size = self.label.size_hint();
        let geometry = self.core.geometry();
        self.label.core().set_geometry(RectF::new(
            centered_start(geometry.width, size.width),
            centered_start(geometry.height, size.height),
            size.width,
            size.height,
        ));
    }
}

