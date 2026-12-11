// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! A resource's minute of history at full width, with its current value.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use danphe_base::i18n::tr;
use danphe_system_monitor_engine::Monitor;
use danphe_ui::cell_layout::CellLayout;
use danphe_ui::view::{Alignment, Container, LayoutHints, ViewRc};
use danphe_ui::{Color, Label, Painter, SizeF, Theme, View, ViewCore, new_view};

use crate::components::{PlateStyle, add_label, fill_width};
use crate::history_graph::HistoryGraph;

const PADDING: f64 = 16.0;
const SPACING: f64 = 10.0;

pub struct ChartCard {
    core: ViewCore,
    style: PlateStyle,
    column: Rc<CellLayout>,
    title: Rc<Label>,
    value: Rc<Label>,
    subtitle: Rc<Label>,
    scale: Rc<Label>,
    graph: Rc<HistoryGraph>,
    duration: Rc<Label>,
    primary_legend: Rc<Label>,
    secondary_legend: Rc<Label>,
    now: Rc<Label>,
    scale_text: RefCell<String>,
    maximum: Cell<f64>,
    primary: Cell<Color>,
    secondary: Cell<Color>,
}

impl ChartCard {
    pub fn new() -> Rc<ChartCard> {
        let column = CellLayout::column();
        column.set_spacing(SPACING);
        let top = CellLayout::row();
        top.set_spacing(16.0);
        top.core().set_layout_hints(fill_width());
        column.core().add_child(top.as_view());
        let title = add_label(top.core(), "", 11.0, 500, None);
        title.core().set_layout_hints(fill_width());
        let value = add_label(top.core(), "", 18.0, 500, None);
        let subtitle = add_label(column.core(), "", 9.0, 400, None);
        subtitle.core().set_layout_hints(fill_width());
        let scale = add_label(column.core(), "", 8.0, 400, None);
        scale.core().set_name("chartScaleLabel");
        scale.core().set_layout_hints(LayoutHints { horizontal_alignment: Alignment::End, ..LayoutHints::default() });
        let graph = HistoryGraph::new();
        graph.core().set_name("historyGraph");
        graph.core().set_layout_hints(LayoutHints { fill_width: true, fill_height: true, ..LayoutHints::default() });
        column.core().add_child(graph.as_view());
        let bottom = CellLayout::row();
        bottom.set_spacing(12.0);
        bottom.core().set_layout_hints(fill_width());
        column.core().add_child(bottom.as_view());
        let duration = add_label(bottom.core(), "", 8.0, 400, None);
        let spacer = Container::new();
        spacer.core().set_layout_hints(fill_width());
        bottom.core().add_child(spacer.as_view());
        let primary_legend = add_label(bottom.core(), "", 8.0, 400, None);
        let secondary_legend = add_label(bottom.core(), "", 8.0, 400, None);
        let now = add_label(bottom.core(), &tr("Now"), 8.0, 400, None);

        let radius = Theme::with(|theme| theme.big_radius);
        let card = new_view(|core| ChartCard {
            core,
            style: PlateStyle::new(radius),
            column: column.clone(),
            title,
            value,
            subtitle,
            scale,
            graph,
            duration,
            primary_legend,
            secondary_legend,
            now,
            scale_text: RefCell::new(String::new()),
            maximum: Cell::new(100.0),
            primary: Cell::new(Color::TRANSPARENT),
            secondary: Cell::new(Color::TRANSPARENT),
        });
        card.core.add_child(column.as_view());
        card
    }

    pub fn graph(&self) -> &Rc<HistoryGraph> {
        &self.graph
    }

    pub fn set_title(&self, title: &str) {
        self.title.set_text(title);
    }

    pub fn set_value(&self, value: &str) {
        if value == self.value.text() {
            return;
        }
        self.value.set_text(value);
        self.core.request_layout();
    }

    pub fn set_subtitle(&self, subtitle: &str) {
        self.subtitle.set_text(subtitle);
    }

    pub fn set_colors(&self, primary: Color, secondary: Color) {
        self.primary.set(primary);
        self.secondary.set(secondary);
        self.graph.set_color(primary);
        self.graph.set_secondary_color(secondary);
        self.core.request_layout();
    }

    pub fn set_series(&self, values: Vec<f64>, secondary_values: Vec<f64>, timestamps: Vec<i64>, duration: i64) {
        self.graph.set_values(values);
        self.graph.set_secondary_values(secondary_values);
        self.graph.set_timestamps(timestamps);
        self.graph.set_duration(duration);
        self.update_scale();
    }

    pub fn set_maximum(&self, maximum: f64) {
        self.maximum.set(maximum);
        self.graph.set_maximum(maximum);
        self.update_scale();
    }

    /// Empty: 100 % for a fixed maximum, the scale's rate otherwise.
    pub fn set_scale_label(&self, label: &str) {
        *self.scale_text.borrow_mut() = label.to_owned();
        self.update_scale();
    }

    pub fn set_legends(&self, primary: &str, secondary: &str) {
        self.primary_legend.set_text(primary);
        self.secondary_legend.set_text(secondary);
        self.primary_legend.core().set_visible(!primary.is_empty());
        self.secondary_legend.core().set_visible(!secondary.is_empty());
        self.core.request_layout();
    }

    pub fn set_duration_text(&self, text: &str) {
        self.duration.set_text(text);
    }

    fn update_scale(&self) {
        let scale_text = self.scale_text.borrow().clone();
        let text = if !scale_text.is_empty() {
            scale_text
        } else if self.maximum.get() > 0.0 {
            "100%".to_owned()
        } else {
            Monitor::format_rate(self.graph.effective_maximum())
        };
        if text == self.scale.text() {
            return;
        }
        self.scale.set_text(&text);
        self.core.request_layout();
    }
}

impl View for ChartCard {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    fn size_hint(&self) -> SizeF {
        SizeF::new(0.0, 276.0)
    }

    fn layout(&self) {
        let (disabled, text) = Theme::with(|theme| (theme.disabled_text, theme.text));
        for label in [&self.subtitle, &self.scale, &self.duration, &self.now] {
            label.set_color(Some(disabled.into()));
        }
        self.primary_legend.set_color(Some(self.primary.get().into()));
        self.secondary_legend.set_color(Some(self.secondary.get().into()));
        self.graph.set_grid_color(Some(text.with_alpha(0.06)));
        self.column.core().set_geometry(self.core.local_rect().adjusted(PADDING, PADDING, -PADDING, -PADDING));
    }

    fn paint(&self, painter: &mut Painter) {
        self.style.paint(painter, self.core.local_rect());
    }
}
