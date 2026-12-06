// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The calculations so far, over the expression: each row its text with
//! the large spacing above and below, together at the bottom. The view
//! scrolls, and goes to the end when a row is added.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use danphe_ui::colors::ColorId;
use danphe_ui::label::Label;
use danphe_ui::scroll_view::ScrollView;
use danphe_ui::text::{Elide, TextAlignment};
use danphe_ui::view::LayoutHints;
use danphe_ui::{PointF, RectF, Theme, View, ViewCore, new_view};

/// How many rows show without scrolling.
pub const VISIBLE_ROWS: usize = 2;

struct Rows {
    core: ViewCore,
    labels: RefCell<Vec<Rc<Label>>>,
}

fn row_height(label: &Label) -> f64 {
    label.size_hint().height + 2.0 * Theme::with(|theme| theme.large_spacing)
}

impl Rows {
    fn set_entries(&self, entries: &[String]) {
        let mut labels = self.labels.borrow_mut();
        while labels.len() > entries.len() {
            if let Some(label) = labels.pop() {
                self.core.take_child(&(label as Rc<dyn View>));
            }
        }
        for (index, entry) in entries.iter().enumerate() {
            if let Some(label) = labels.get(index) {
                label.set_text(entry);
                continue;
            }
            let label = Label::new(entry);
            label.core().set_name("history:entry");
            label.set_text_alignment(TextAlignment::Right);
            label.set_elide(Elide::Middle);
            label.set_color(Some(ColorId::DISABLED_TEXT.into()));
            self.core.add_child(label.clone());
            labels.push(label);
        }
        drop(labels);
        self.core.request_layout();
    }
}

impl View for Rows {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    fn height_for_width(&self, _width: f64) -> f64 {
        self.labels.borrow().iter().map(|label| row_height(label)).sum()
    }

    fn layout(&self) {
        let padding = Theme::with(|theme| theme.large_spacing);
        let geometry = self.core.geometry();
        let width = (geometry.width - 2.0 * padding).max(0.0);
        let mut y = (geometry.height - self.height_for_width(geometry.width)).max(0.0);
        for label in self.labels.borrow().iter() {
            label.core().set_geometry(RectF::new(padding, y + padding, width, label.size_hint().height));
            y += row_height(label);
        }
    }
}

pub struct HistoryView {
    view: Rc<ScrollView>,
    rows: Rc<Rows>,
    scroll_to_end: Rc<Cell<bool>>,
}

impl HistoryView {
    pub fn new() -> HistoryView {
        let view = ScrollView::new();
        view.core().set_name("history");
        let rows = view.set_content(new_view(|core| Rows { core, labels: RefCell::new(Vec::new()) }));
        rows.core().set_layout_hints(LayoutHints { fill_height: true, ..LayoutHints::default() });
        let scroll_to_end = Rc::new(Cell::new(false));
        let (weak, to_end) = (Rc::downgrade(&view), scroll_to_end.clone());
        view.set_on_laid_out(move || {
            if let (true, Some(view)) = (to_end.replace(false), weak.upgrade()) {
                let end = view.content_size().height - view.core().geometry().height;
                view.set_scroll_position(PointF::new(0.0, end));
            }
        });
        HistoryView { view, rows, scroll_to_end }
    }

    /// The height of one row of text.
    pub fn row_height() -> f64 {
        row_height(&Label::new("0"))
    }

    pub fn view(&self) -> Rc<ScrollView> {
        self.view.clone()
    }

    pub fn set_entries(&self, entries: &[String]) {
        self.scroll_to_end.set(entries.len() > self.count());
        self.rows.set_entries(entries);
        self.view.core().request_layout();
    }

    pub fn count(&self) -> usize {
        self.rows.labels.borrow().len()
    }
}
