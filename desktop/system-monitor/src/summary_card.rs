// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The sidebar's selectable plates: the Processes row, and a card per
//! resource with its value now and a minute of history. They draw their
//! selection and focus, and clicks or Space select them.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use danphe_base::i18n::tr;
use danphe_ui::event::{KeyEvent, MouseButton, NO_MODIFIER, PointerEvent};
use danphe_ui::geometry::RectF;
use danphe_ui::painter::{RoundedShape, theme_corners};
use danphe_ui::view::ViewRc;
use danphe_ui::{Color, Icon, Label, Painter, SizeF, Theme, View, ViewCore, keys, new_view};

use crate::components::{make_label, snap_to_device, text_metrics};
use crate::history_graph::HistoryGraph;

const PADDING: f64 = 12.0;
const ICON: f64 = 16.0;

/// What a sidebar button keeps of its state, and does with input.
#[derive(Default)]
pub struct SidebarState {
    selected: Cell<bool>,
    pressed: Cell<bool>,
    space_pressed: Cell<bool>,
    on_clicked: RefCell<Option<Rc<dyn Fn()>>>,
}

impl SidebarState {
    fn click(&self) {
        let handler = self.on_clicked.borrow().clone();
        if let Some(handler) = handler {
            handler();
        }
    }

    fn set_selected(&self, core: &ViewCore, selected: bool) {
        if self.selected.replace(selected) == selected {
            return;
        }
        core.request_layout();
        core.request_paint();
    }

    fn paint(&self, core: &ViewCore, painter: &mut Painter, accent: Color) {
        let theme = Theme::current();
        // The border is one device pixel.
        let selected = self.selected.get();
        let bordered = selected || core.has_visible_focus();
        painter.draw_rounded_rect(
            core.local_rect(),
            RoundedShape::new(theme.medium_radius, 0.0, theme_corners()),
            if selected { accent.with_alpha(if theme.dark_mode { 0.15 } else { 0.09 }) } else { theme.second_background },
            if bordered { 1.0 / painter.scale() } else { 0.0 },
            accent.with_alpha(0.5),
        );
    }

    fn pointer_press(&self, event: &PointerEvent) {
        self.pressed.set(event.button == MouseButton::Left);
    }

    fn pointer_release(&self, core: &ViewCore, event: &PointerEvent) {
        let pressed = self.pressed.replace(false);
        if pressed && core.local_rect().contains(event.position) {
            self.click();
        }
    }

    fn key_press(&self, event: &KeyEvent) -> bool {
        if event.modifiers != NO_MODIFIER || event.key != keys::SPACE {
            return false;
        }
        self.space_pressed.set(true);
        true
    }

    fn key_release(&self, event: &KeyEvent) -> bool {
        if event.key != keys::SPACE || !self.space_pressed.get() {
            return false;
        }
        self.space_pressed.set(false);
        self.click();
        true
    }
}

/// The sidebar's first row, which shows the process list.
pub struct ProcessesButton {
    core: ViewCore,
    state: SidebarState,
    icon: Rc<Icon>,
    title: Rc<Label>,
    count: Rc<Label>,
}

impl ProcessesButton {
    pub fn new() -> Rc<ProcessesButton> {
        let icon = Icon::new("processes", ICON);
        let title = make_label(&tr("Processes"), 0.0, 500);
        let count = make_label("", 9.0, 400);
        let button = new_view(|core| ProcessesButton {
            core,
            state: SidebarState::default(),
            icon: icon.clone(),
            title: title.clone(),
            count: count.clone(),
        });
        for view in [icon.as_view(), title.as_view(), count.as_view()] {
            button.core.add_child(view);
        }
        button
    }

    pub fn set_on_clicked(&self, handler: impl Fn() + 'static) {
        *self.state.on_clicked.borrow_mut() = Some(Rc::new(handler));
    }

    pub fn set_selected(&self, selected: bool) {
        self.state.set_selected(&self.core, selected);
    }

    pub fn is_selected(&self) -> bool {
        self.state.selected.get()
    }

    pub fn set_count(&self, count: &str) {
        if count == self.count.text() {
            return;
        }
        self.count.set_text(count);
        self.core.request_layout();
    }

    pub fn count(&self) -> String {
        self.count.text()
    }
}

impl View for ProcessesButton {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    fn size_hint(&self) -> SizeF {
        SizeF::new(0.0, 36.0)
    }

    fn accepts_pointer(&self) -> bool {
        true
    }

    // Not a Tab stop, unlike the cards.
    fn accepts_focus(&self) -> bool {
        false
    }

    fn layout(&self) {
        let theme = Theme::current();
        let geometry = self.core.geometry();
        let right = geometry.width - PADDING;
        // Capitals centred in the row, not the line box.
        let title = text_metrics(&self.title);
        let baseline = (geometry.height + title.cap_height) / 2.0;
        let cap_center = snap_to_device(&self.core, snap_to_device(&self.core, baseline) - title.cap_height / 2.0);
        self.icon.set_color(Some(if self.is_selected() { theme.highlight } else { theme.text }.into()));
        self.icon.core().set_geometry(RectF::new(PADDING, cap_center - ICON / 2.0, ICON, ICON));
        let count = text_metrics(&self.count);
        let count_width = self.count.size_hint().width;
        self.count.set_color(Some(theme.disabled_text.into()));
        self.count.core().set_geometry(RectF::new(
            right - count_width,
            snap_to_device(&self.core, baseline - count.ascent),
            count_width,
            count.line_height,
        ));
        let x = PADDING + ICON + 8.0;
        self.title.core().set_geometry(RectF::new(
            x,
            snap_to_device(&self.core, baseline - title.ascent),
            (right - count_width - 8.0 - x).max(0.0),
            title.line_height,
        ));
    }

    fn paint(&self, painter: &mut Painter) {
        self.state.paint(&self.core, painter, Theme::with(|theme| theme.highlight));
    }

    fn pointer_press(&self, event: &PointerEvent) {
        self.state.pointer_press(event);
    }

    fn pointer_release(&self, event: &PointerEvent) {
        self.state.pointer_release(&self.core, event);
    }

    fn key_press(&self, event: &KeyEvent) -> bool {
        self.state.key_press(event)
    }

    fn key_release(&self, event: &KeyEvent) -> bool {
        self.state.key_release(event)
    }
}

/// A resource's card in the sidebar: its value now and a minute of history.
pub struct SummaryCard {
    core: ViewCore,
    state: SidebarState,
    color: Color,
    icon: Rc<Icon>,
    title: Rc<Label>,
    value: Rc<Label>,
    subtitle: Rc<Label>,
    graph: Rc<HistoryGraph>,
}

impl SummaryCard {
    pub fn new(title: &str, icon: &str, color: Color) -> Rc<SummaryCard> {
        let icon = Icon::new(icon, ICON);
        let title = make_label(title, 9.0, 500);
        let value = make_label("—", 9.0, 500);
        let subtitle = make_label(&tr("Collecting data…"), 8.0, 400);
        let graph = HistoryGraph::new();
        let card = new_view(|core| SummaryCard {
            core,
            state: SidebarState::default(),
            color,
            icon: icon.clone(),
            title: title.clone(),
            value: value.clone(),
            subtitle: subtitle.clone(),
            graph: graph.clone(),
        });
        for view in [icon.as_view(), title.as_view(), value.as_view(), subtitle.as_view(), graph.as_view()] {
            card.core.add_child(view);
        }
        card.icon.set_color(Some(color.into()));
        card.graph.set_color(color);
        card.graph.set_curved(true);
        card.graph.set_line_width(1.25);
        card
    }

    pub fn set_on_clicked(&self, handler: impl Fn() + 'static) {
        *self.state.on_clicked.borrow_mut() = Some(Rc::new(handler));
    }

    pub fn set_selected(&self, selected: bool) {
        self.state.set_selected(&self.core, selected);
    }

    pub fn is_selected(&self) -> bool {
        self.state.selected.get()
    }

    pub fn set_value(&self, value: &str) {
        if value == self.value.text() {
            return;
        }
        self.value.set_text(value);
        self.core.request_layout();
    }

    pub fn set_subtitle(&self, subtitle: &str) {
        if subtitle == self.subtitle.text() {
            return;
        }
        self.subtitle.set_text(subtitle);
    }

    pub fn set_history(&self, values: Vec<f64>, timestamps: Vec<i64>, duration: i64) {
        self.graph.set_values(values);
        self.graph.set_timestamps(timestamps);
        self.graph.set_duration(duration);
    }

    pub fn set_maximum(&self, maximum: f64) {
        self.graph.set_maximum(maximum);
    }

    pub fn set_scale_floor(&self, floor: f64) {
        self.graph.set_scale_floor(floor);
    }
}

impl View for SummaryCard {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    fn size_hint(&self) -> SizeF {
        SizeF::new(0.0, 96.0)
    }

    fn accepts_pointer(&self) -> bool {
        true
    }

    // A Tab stop, as the kit's buttons are; Space clicks it.
    fn accepts_focus(&self) -> bool {
        true
    }

    fn layout(&self) {
        let content = self.core.local_rect().adjusted(PADDING, PADDING, -PADDING, -PADDING);
        // The capitals' top, not the line box, sits on the card's padding.
        let title = text_metrics(&self.title);
        let value = text_metrics(&self.value);
        let baseline = title.cap_height;
        let cap_center = snap_to_device(&self.core, snap_to_device(&self.core, baseline) - title.cap_height / 2.0);
        let icon_top = cap_center - ICON / 2.0;
        let title_top = snap_to_device(&self.core, baseline - title.ascent);
        let value_top = snap_to_device(&self.core, baseline - value.ascent);
        // The row is as tall as what reaches lowest in it.
        let row = (icon_top + ICON).max(title_top + title.line_height).max(value_top + value.line_height);
        self.icon.core().set_geometry(RectF::new(content.x, content.y + icon_top, ICON, ICON));
        let value_width = self.value.size_hint().width;
        self.value.core().set_geometry(RectF::new(
            content.right() - value_width,
            content.y + value_top,
            value_width,
            value.line_height,
        ));
        let title_x = ICON + 8.0;
        self.title.core().set_geometry(RectF::new(
            content.x + title_x,
            content.y + title_top,
            (content.width - title_x - value_width - 8.0).max(0.0),
            title.line_height,
        ));

        let subtitle_top = row + 5.0;
        let subtitle_height = self.subtitle.size_hint().height;
        self.subtitle.set_color(Some(Theme::with(|theme| theme.disabled_text).into()));
        self.subtitle.core().set_geometry(RectF::new(
            content.x + title_x,
            content.y + subtitle_top,
            content.width - title_x,
            subtitle_height,
        ));
        let graph_top = subtitle_top + subtitle_height + 5.0;
        self.graph.core().set_geometry(RectF::new(
            content.x,
            content.y + graph_top,
            content.width,
            (content.height - graph_top).max(0.0),
        ));
    }

    fn paint(&self, painter: &mut Painter) {
        self.state.paint(&self.core, painter, self.color);
    }

    fn pointer_press(&self, event: &PointerEvent) {
        self.state.pointer_press(event);
    }

    fn pointer_release(&self, event: &PointerEvent) {
        self.state.pointer_release(&self.core, event);
    }

    fn key_press(&self, event: &KeyEvent) -> bool {
        self.state.key_press(event)
    }

    fn key_release(&self, event: &KeyEvent) -> bool {
        self.state.key_release(event)
    }
}
