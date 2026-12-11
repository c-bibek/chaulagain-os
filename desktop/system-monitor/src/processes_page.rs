// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The Processes page: scope segmented control, search field, quit button,
//! sortable column headers, virtualized process/application list, and empty state.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use danphe_base::Subscription;
use danphe_base::i18n::{tr, tr_noop};
use danphe_system_monitor_engine::{Monitor, ProcessList, ProcessRecord};
use danphe_ui::cell_layout::rounding;
use danphe_ui::colors::color;
use danphe_ui::event::{FocusReason, KeyEvent, MouseButton, NO_MODIFIER, PointerEvent};
use danphe_ui::geometry::{PointF, RectF};
use danphe_ui::icon::ThemeIcon;
use danphe_ui::layout::BoxLayout;
use danphe_ui::painter::{Corners, theme_corners};
use danphe_ui::text::TextAlignment;
use danphe_ui::view::{ViewCore, ViewRc, downcast};
use danphe_ui::{Icon, Label, ListView, Painter, SearchField, SegmentedControl, Theme, View, keys, new_view};

use crate::colors::MUTED_PLATE;
use crate::components::{Plate, add_label, fill_width, points, tint};

const MARGIN: f64 = 12.0;
const TOP: f64 = 22.0;
const SPACING: f64 = 16.0;
const SCOPE_WIDTH: f64 = 357.0;
const ROW_HEIGHT: f64 = 36.0;
const FIELD_HEIGHT: f64 = 30.0;
const HEADER_HEIGHT: f64 = 30.0;
const CPU_WIDTH: f64 = 72.0;
const MEMORY_WIDTH: f64 = 88.0;
const IO_WIDTH: f64 = 88.0;
const PID_WIDTH: f64 = 64.0;
const NUMBERS_WIDTH: f64 = CPU_WIDTH + MEMORY_WIDTH + 2.0 * IO_WIDTH + PID_WIDTH;

struct TableColumn {
    key: &'static str,
    title: &'static str,
    width: f64,
}

// The name column takes what the others leave.
const COLUMNS: [TableColumn; 6] = [
    TableColumn { key: "name", title: tr_noop("Name"), width: 0.0 },
    TableColumn { key: "cpu", title: tr_noop("CPU"), width: CPU_WIDTH },
    TableColumn { key: "memory", title: tr_noop("Memory"), width: MEMORY_WIDTH },
    TableColumn { key: "read", title: tr_noop("Read"), width: IO_WIDTH },
    TableColumn { key: "write", title: tr_noop("Write"), width: IO_WIDTH },
    TableColumn { key: "pid", title: tr_noop("PID"), width: PID_WIDTH },
];

/// The process the window acts on: its PID and start time, as the list it was
/// picked from names it.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Selection {
    pub pid: i32,
    pub start_ticks: u64,
    pub application: bool,
}

impl Default for Selection {
    fn default() -> Self {
        Selection { pid: 0, start_ticks: 0, application: true }
    }
}

/// The process list's rows; Up and Down move the selection, Return opens it
/// and Delete asks to quit it.
pub struct ProcessListView {
    core: ViewCore,
    list: Rc<ListView>,
    on_step: RefCell<Option<Rc<dyn Fn(i32)>>>,
    on_open: RefCell<Option<Rc<dyn Fn()>>>,
    on_quit: RefCell<Option<Rc<dyn Fn()>>>,
}

impl ProcessListView {
    fn new() -> Rc<ProcessListView> {
        let list = ListView::new();
        let view = new_view(|core| ProcessListView {
            core,
            list: list.clone(),
            on_step: RefCell::new(None),
            on_open: RefCell::new(None),
            on_quit: RefCell::new(None),
        });
        view.core.set_click_focus_only(true);
        view.core.add_child(list.view());
        view
    }

    pub fn list(&self) -> &Rc<ListView> {
        &self.list
    }
}

impl View for ProcessListView {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    fn accepts_focus(&self) -> bool {
        true
    }

    fn layout(&self) {
        self.list.view().core().set_geometry(self.core.local_rect());
    }

    fn key_press(&self, event: &KeyEvent) -> bool {
        if event.modifiers != NO_MODIFIER {
            return false;
        }
        match event.key {
            keys::UP | keys::DOWN => {
                if let Some(handler) = self.on_step.borrow().clone() {
                    handler(if event.key == keys::UP { -1 } else { 1 });
                }
                true
            }
            keys::RETURN => {
                if let Some(handler) = self.on_open.borrow().clone() {
                    handler();
                }
                true
            }
            keys::DELETE => {
                if let Some(handler) = self.on_quit.borrow().clone() {
                    handler();
                }
                true
            }
            _ => false,
        }
    }
}

// A round button with the quit glyph; disabled, it sinks into the page.
struct QuitButton {
    core: ViewCore,
    icon: Rc<Icon>,
    hovered: Cell<bool>,
    pressed: Cell<bool>,
    on_clicked: RefCell<Option<Rc<dyn Fn()>>>,
}

impl QuitButton {
    fn new() -> Rc<QuitButton> {
        let icon = Icon::new("quit", 16.0);
        icon.core().set_name("endProcessIcon");
        let button = new_view(|core| QuitButton {
            core,
            icon: icon.clone(),
            hovered: Cell::new(false),
            pressed: Cell::new(false),
            on_clicked: RefCell::new(None),
        });
        button.core.add_child(icon.as_view());
        button
    }
}

impl View for QuitButton {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    fn accepts_pointer(&self) -> bool {
        true
    }

    fn layout(&self) {
        let size = self.core.geometry();
        self.icon.core().set_geometry(RectF::new(
            rounding::centered_start(size.width, 16.0),
            rounding::centered_start(size.height, 16.0),
            16.0,
            16.0,
        ));
        self.icon.set_color(Some(Theme::with(|theme| theme.text).into()));
        self.icon.core().set_opacity(if self.core.is_enabled() { 1.0 } else { 0.35 });
    }

    fn paint(&self, painter: &mut Painter) {
        let theme = Theme::current();
        let fill = if !self.core.is_enabled() {
            color(MUTED_PLATE)
        } else if self.pressed.get() {
            tint(theme.second_background, theme.text.with_alpha(0.06))
        } else if self.hovered.get() {
            tint(theme.second_background, theme.text.with_alpha(0.025))
        } else {
            theme.second_background
        };
        painter.fill_rounded_rect(self.core.local_rect(), self.core.geometry().height / 2.0, fill, Corners::Circular);
    }

    fn pointer_enter(&self) {
        self.hovered.set(true);
        self.core.request_paint();
    }

    fn pointer_leave(&self) {
        self.hovered.set(false);
        self.core.request_paint();
    }

    fn pointer_press(&self, event: &PointerEvent) {
        if event.button == MouseButton::Left {
            self.pressed.set(true);
            self.core.request_paint();
        }
    }

    fn pointer_release(&self, event: &PointerEvent) {
        if !self.pressed.replace(false) {
            return;
        }
        self.core.request_paint();
        if self.core.local_rect().contains(event.position) {
            if let Some(handler) = self.on_clicked.borrow().clone() {
                handler();
            }
        }
    }
}

// A column's title, which sorts the list by the column.
struct ColumnHeader {
    core: ViewCore,
    column: String,
    numeric: bool,
    label: Rc<Label>,
    indicator: Rc<Icon>,
    pressed: Cell<bool>,
    space_pressed: Cell<bool>,
    on_clicked: RefCell<Option<Rc<dyn Fn()>>>,
}

impl ColumnHeader {
    fn new(column: &str, title: &str, numeric: bool) -> Rc<ColumnHeader> {
        let indicator = Icon::new("chevron-down", 10.0);
        let header = new_view(|core| {
            let label = add_label(&core, title, 8.0, 500, None);
            ColumnHeader {
                core,
                column: column.to_owned(),
                numeric,
                label,
                indicator: indicator.clone(),
                pressed: Cell::new(false),
                space_pressed: Cell::new(false),
                on_clicked: RefCell::new(None),
            }
        });
        header.core.set_name(&format!("columnHeader:{column}"));
        header.core.add_child(indicator.as_view());
        header
    }

    fn set_indicator(&self, visible: bool, ascending: bool) {
        self.indicator.core().set_visible(visible);
        self.indicator.set_icon_name(if ascending { "chevron-up" } else { "chevron-down" });
    }
}

impl View for ColumnHeader {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    fn accepts_pointer(&self) -> bool {
        true
    }

    fn accepts_focus(&self) -> bool {
        true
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
        if let Some(handler) = self.on_clicked.borrow().clone() {
            handler();
        }
        true
    }

    fn layout(&self) {
        let disabled = Theme::with(|theme| theme.disabled_text);
        let geometry = self.core.geometry();
        let size = self.label.size_hint();
        let x = if self.numeric { geometry.width - size.width - 12.0 } else { 12.0 };
        self.label.set_color(Some(disabled.into()));
        self.label
            .core()
            .set_geometry(RectF::new(x, rounding::centered_start(geometry.height, size.height), size.width, size.height));
        // Numeric titles stay flush with their values; the indicator sits in
        // the cell's 12 px margin.
        self.indicator.set_color(Some(disabled.into()));
        self.indicator
            .core()
            .set_geometry(RectF::new(x + size.width + 3.0, rounding::centered_start(geometry.height, 10.0), 10.0, 10.0));
    }

    fn pointer_press(&self, event: &PointerEvent) {
        self.pressed.set(event.button == MouseButton::Left);
    }

    fn pointer_release(&self, event: &PointerEvent) {
        if self.pressed.replace(false) && self.core.local_rect().contains(event.position) {
            if let Some(handler) = self.on_clicked.borrow().clone() {
                handler();
            }
        }
    }
}

// One process or application of the list.
struct Row {
    core: ViewCore,
    page: Weak<ProcessesPage>,
    row: Cell<usize>,
    highlighted: Cell<bool>,
    width: Cell<f64>,
    icon: Rc<ThemeIcon>,
    name: Rc<Label>,
    values: [Rc<Label>; 5],
}

impl Row {
    fn new(page: Weak<ProcessesPage>) -> Rc<Row> {
        let icon = ThemeIcon::new("application-x-executable", 22.0);
        new_view(|core| {
            core.add_child(icon.as_view());
            let name = add_label(&core, "", 9.0, 400, None);
            name.set_vertically_centered(true);
            let values = std::array::from_fn(|_| {
                let label = add_label(&core, "", 9.0, 400, None);
                label.set_vertically_centered(true);
                label.set_text_alignment(TextAlignment::Right);
                label
            });
            Row {
                core,
                page,
                row: Cell::new(0),
                highlighted: Cell::new(false),
                width: Cell::new(0.0),
                icon,
                name,
                values,
            }
        })
    }

    fn bind(&self, row: usize, process: &ProcessRecord, highlighted: bool) {
        self.row.set(row);
        self.highlighted.set(highlighted);
        self.icon.set_icon_name(if process.icon_name.is_empty() { "application-x-executable" } else { &process.icon_name });
        self.name.set_text(&process.display_name);
        self.values[0].set_text(&Monitor::format_percent(process.cpu));
        self.values[1].set_text(&Monitor::format_bytes(process.memory as f64));
        self.values[2].set_text(&if process.io_available { Monitor::format_rate(process.read_rate) } else { "—".into() });
        self.values[3].set_text(&if process.io_available { Monitor::format_rate(process.write_rate) } else { "—".into() });
        self.values[4].set_text(&process.pid.to_string());
        self.core.request_layout();
        self.core.request_paint();
    }
}

impl View for Row {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    fn accepts_pointer(&self) -> bool {
        true
    }

    fn layout(&self) {
        let Some(page) = self.page.upgrade() else { return };
        let theme = Theme::current();
        let height = self.core.geometry().height;
        let name_width = page.name_width();
        let width = page.table.core().geometry().width;
        self.width.set(width);
        let highlighted = self.highlighted.get();
        self.icon.core().set_geometry(RectF::new(12.0, rounding::centered_start(height, 22.0), 22.0, 22.0));
        self.name.set_color(Some(if highlighted { theme.highlighted_text } else { theme.text }.into()));
        self.name.core().set_geometry(RectF::new(44.0, 0.0, (name_width - 44.0 - 12.0).max(0.0), height));
        let mut x = name_width;
        for (i, label) in self.values.iter().enumerate() {
            let col_width = COLUMNS[i + 1].width;
            // Rates and PIDs are secondary.
            let normal = if i >= 2 { theme.disabled_text } else { theme.text };
            label.set_color(Some(if highlighted { theme.highlighted_text } else { normal }.into()));
            label.core().set_geometry(RectF::new(x, 0.0, col_width - 12.0, height));
            x += col_width;
        }
    }

    fn paint(&self, painter: &mut Painter) {
        let Some(page) = self.page.upgrade() else { return };
        let theme = Theme::current();
        let rect = RectF::new(0.0, 0.0, self.width.get(), self.core.geometry().height);
        // Masked to the table's rounded body, as the rows reach its bottom
        // corners.
        let table = page.table.core();
        let table_origin = table.map_to_window(PointF::default()) - self.core.map_to_window(PointF::default());
        painter.clip_rounded_rect(
            RectF::new(table_origin.x, table_origin.y, table.geometry().width, table.geometry().height),
            theme.big_radius,
            theme_corners(),
        );
        if self.highlighted.get() {
            painter.fill_rect(rect, theme.highlight);
        } else if self.row.get() % 2 == 1 {
            painter.fill_rect(rect, theme.text.with_alpha(0.018));
        }
    }

    fn pointer_press(&self, event: &PointerEvent) {
        // The list reaches past the table to the window's edge for its scroll
        // bar.
        if event.position.x >= self.width.get() {
            return;
        }
        let Some(page) = self.page.upgrade() else { return };
        if event.button == MouseButton::Right {
            page.select(self.row.get());
            if let Some(handler) = page.on_context_menu.borrow().clone() {
                handler(self.core.map_to_window(event.position));
            }
            return;
        }
        if event.button != MouseButton::Left {
            return;
        }
        page.select(self.row.get());
        page.list.core().set_focus(FocusReason::Mouse);
        if event.click_count == 2 {
            if let Some(handler) = page.on_open_details.borrow().clone() {
                handler();
            }
        }
    }
}

// A hairline the width of the table, one device pixel at any scale.
struct Hairline {
    core: ViewCore,
}

impl View for Hairline {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    fn paint(&self, painter: &mut Painter) {
        let color = Theme::with(|theme| theme.text.with_alpha(0.07));
        painter.draw_horizontal_line(0.0, 0.0, self.core.geometry().width, color, 1);
    }
}

pub struct ProcessesPage {
    core: ViewCore,
    this: RefCell<Weak<ProcessesPage>>,
    monitor: Monitor,
    selection: Rc<Cell<Selection>>,
    scope: Rc<SegmentedControl>,
    search: Rc<SearchField>,
    quit: Rc<QuitButton>,
    table: Rc<Plate>,
    headers: Vec<Rc<ColumnHeader>>,
    hairline: Rc<Hairline>,
    list: Rc<ProcessListView>,
    empty: Rc<BoxLayout>,
    empty_title: Rc<Label>,
    empty_text: Rc<Label>,
    _subscriptions: RefCell<Vec<Subscription>>,
    on_selection_changed: RefCell<Option<Rc<dyn Fn()>>>,
    on_open_details: RefCell<Option<Rc<dyn Fn()>>>,
    on_confirm_end: RefCell<Option<Rc<dyn Fn(bool)>>>,
    on_context_menu: RefCell<Option<Rc<dyn Fn(PointF)>>>,
}

impl ProcessesPage {
    pub fn new(monitor: &Monitor, selection: Rc<Cell<Selection>>) -> Rc<ProcessesPage> {
        let scope = SegmentedControl::new(&[tr("Applications"), tr("My Processes"), tr("All Processes")]);
        let search = SearchField::new(&tr("Search processes"));
        let quit = QuitButton::new();
        let table = Plate::new(Theme::with(|theme| theme.big_radius));
        let hairline = new_view(|core| Hairline { core });
        let list = ProcessListView::new();
        let empty = BoxLayout::column();
        empty.set_spacing(8.0);
        let empty_title = add_label(empty.core(), "", 0.0, 500, None);
        empty_title.set_text_alignment(TextAlignment::Center);
        empty_title.core().set_layout_hints(fill_width());
        let empty_text = add_label(empty.core(), "", 9.0, 400, None);
        empty_text.set_text_alignment(TextAlignment::Center);
        empty_text.core().set_layout_hints(fill_width());

        table.core().set_clips_children(true);
        table.core().add_child(hairline.as_view());
        let mut headers = Vec::with_capacity(COLUMNS.len());
        for column in &COLUMNS {
            let header = ColumnHeader::new(column.key, &tr(column.title), column.width > 0.0);
            table.core().add_child(header.as_view());
            headers.push(header);
        }
        table.core().add_child(empty.as_view());

        scope.core().set_name("processScope");
        search.core().set_name("processSearch");
        quit.core().set_name("endProcessButton");
        table.core().set_name("processTable");
        list.core().set_name("processList");
        scope.set_font_size(points(9.0));
        scope.set_current_index(monitor.scope(), false);
        search.set_font_size(points(9.0));
        search.set_text(&monitor.processes().search());

        let page = new_view(|core| ProcessesPage {
            core,
            this: RefCell::new(Weak::new()),
            monitor: monitor.clone(),
            selection,
            scope: scope.clone(),
            search: search.clone(),
            quit: quit.clone(),
            table: table.clone(),
            headers: headers.clone(),
            hairline,
            list: list.clone(),
            empty,
            empty_title,
            empty_text,
            _subscriptions: RefCell::new(Vec::new()),
            on_selection_changed: RefCell::new(None),
            on_open_details: RefCell::new(None),
            on_confirm_end: RefCell::new(None),
            on_context_menu: RefCell::new(None),
        });
        *page.this.borrow_mut() = Rc::downgrade(&page);

        for view in [scope.as_view(), search.as_view(), quit.as_view(), table.as_view(), list.as_view()] {
            page.core.add_child(view);
        }

        let weak = Rc::downgrade(&page);
        scope.set_on_current_changed(move |index| {
            if let Some(page) = weak.upgrade() {
                page.monitor.set_scope(index);
                page.clear_selection();
                page.reload();
            }
        });

        let weak = Rc::downgrade(&page);
        search.set_on_text_changed(move || {
            if let Some(page) = weak.upgrade() {
                let text = page.search.text();
                page.monitor.processes().set_search(&text);
                page.monitor.applications().set_search(&text);
                page.clear_selection();
            }
        });

        let weak = Rc::downgrade(&page);
        quit.on_clicked.borrow_mut().replace(Rc::new(move || {
            if let Some(page) = weak.upgrade() {
                if let Some(handler) = page.on_confirm_end.borrow().clone() {
                    handler(false);
                }
            }
        }));

        for header in &headers {
            let monitor = monitor.clone();
            let key = header.column.clone();
            *header.on_clicked.borrow_mut() = Some(Rc::new(move || monitor.sort_by(&key)));
        }

        let lv = list.list();
        lv.set_row_height(ROW_HEIGHT);
        let weak = Rc::downgrade(&page);
        lv.set_create_item(move || Row::new(weak.clone()).as_view());
        let weak = Rc::downgrade(&page);
        lv.set_bind_item(move |item, row| {
            let Some(page) = weak.upgrade() else { return };
            let Some(process) = page.list().at(row) else { return };
            let sel = page.selection.get();
            let highlighted =
                sel.pid == process.pid && sel.start_ticks == process.start_ticks && sel.application == page.applications_mode();
            if let Some(row_view) = downcast::<Row>(item) {
                row_view.bind(row, &process, highlighted);
            }
        });

        let weak = Rc::downgrade(&page);
        *list.on_step.borrow_mut() = Some(Rc::new(move |step| {
            let Some(page) = weak.upgrade() else { return };
            let count = page.list().count();
            if count == 0 {
                return;
            }
            let current = page.list().index_of(page.selection.get().pid).map(|i| i as i32).unwrap_or(-1);
            let row = (current + step).clamp(0, count as i32 - 1) as usize;
            page.select(row);
            page.list.list().scroll_to_row(row);
        }));
        let weak = Rc::downgrade(&page);
        *list.on_open.borrow_mut() = Some(Rc::new(move || {
            if let Some(page) = weak.upgrade() {
                if let Some(handler) = page.on_open_details.borrow().clone() {
                    handler();
                }
            }
        }));
        let weak = Rc::downgrade(&page);
        *list.on_quit.borrow_mut() = Some(Rc::new(move || {
            if let Some(page) = weak.upgrade() {
                if let Some(handler) = page.on_confirm_end.borrow().clone() {
                    handler(false);
                }
            }
        }));

        let mut subs = Vec::new();
        for (is_app, list_model) in [(false, monitor.processes()), (true, monitor.applications())] {
            let weak = Rc::downgrade(&page);
            subs.push(list_model.changed.connect(move |_| {
                if let Some(page) = weak.upgrade() {
                    if is_app == page.applications_mode() {
                        page.reload();
                    }
                }
            }));
            let weak = Rc::downgrade(&page);
            subs.push(list_model.sorting_changed.connect(move |_| {
                if let Some(page) = weak.upgrade() {
                    page.update_sorting();
                }
            }));
        }
        let weak = Rc::downgrade(&page);
        subs.push(monitor.updated().connect(move |_| {
            if let Some(page) = weak.upgrade() {
                page.reload();
            }
        }));
        *page._subscriptions.borrow_mut() = subs;

        page.update_sorting();
        page.reload();
        page
    }

    pub fn applications_mode(&self) -> bool {
        self.scope.current_index() == 0
    }

    pub fn list(&self) -> &ProcessList {
        if self.applications_mode() { self.monitor.applications() } else { self.monitor.processes() }
    }

    pub fn is_editing_search(&self) -> bool {
        self.search.has_focus()
    }

    pub fn focus_search(&self) {
        self.search.field().core().set_focus(FocusReason::Other);
        self.search.select_all();
    }

    pub fn clear_search(&self) {
        self.search.set_text("");
        self.monitor.processes().set_search("");
        self.monitor.applications().set_search("");
        self.clear_selection();
        self.list.core().set_focus(FocusReason::Other);
    }

    pub fn selection_changed(&self) {
        let sel = self.selection.get();
        let manageable = if sel.application {
            self.monitor
                .application(sel.pid, sel.start_ticks)
                .is_some_and(|record| record.members.iter().all(Monitor::can_manage))
        } else {
            self.monitor
                .process(sel.pid, sel.start_ticks)
                .is_some_and(|record| Monitor::can_manage(&record))
        };
        self.quit.core().set_enabled(manageable);
        self.list.list().reload();
    }

    pub fn list_view(&self) -> &Rc<ProcessListView> {
        &self.list
    }

    pub fn search_field(&self) -> &Rc<SearchField> {
        &self.search
    }

    pub fn scope_control(&self) -> &Rc<SegmentedControl> {
        &self.scope
    }

    pub fn quit_button_enabled(&self) -> bool {
        self.quit.core().is_enabled()
    }

    pub fn header_view(&self, key: &str) -> Option<Rc<dyn View>> {
        self.headers.iter().find(|h| h.column == key).map(|h| h.as_view())
    }

    pub fn set_on_selection_changed(&self, handler: impl Fn() + 'static) {
        *self.on_selection_changed.borrow_mut() = Some(Rc::new(handler));
    }

    pub fn set_on_open_details(&self, handler: impl Fn() + 'static) {
        *self.on_open_details.borrow_mut() = Some(Rc::new(handler));
    }

    pub fn set_on_confirm_end(&self, handler: impl Fn(bool) + 'static) {
        *self.on_confirm_end.borrow_mut() = Some(Rc::new(handler));
    }

    pub fn set_on_context_menu(&self, handler: impl Fn(PointF) + 'static) {
        *self.on_context_menu.borrow_mut() = Some(Rc::new(handler));
    }

    fn select(&self, row: usize) {
        let process = self.list().at(row);
        self.selection.set(Selection {
            application: self.applications_mode(),
            pid: process.as_ref().map_or(0, |p| p.pid),
            start_ticks: process.as_ref().map_or(0, |p| p.start_ticks),
        });
        self.selection_changed();
        if let Some(handler) = self.on_selection_changed.borrow().clone() {
            handler();
        }
    }

    fn clear_selection(&self) {
        self.selection.set(Selection { pid: 0, start_ticks: 0, application: self.applications_mode() });
        self.selection_changed();
        if let Some(handler) = self.on_selection_changed.borrow().clone() {
            handler();
        }
    }

    fn reload(&self) {
        let count = self.list().count();
        self.list.list().set_row_count(count);
        self.list.list().reload();
        self.empty.core().set_visible(count == 0 && self.monitor.ready());
        self.empty_title.set_text(&if self.applications_mode() {
            tr("No applications found")
        } else {
            tr("No processes found")
        });
        self.empty_text.set_text(&tr("Try a different name, user, or process ID."));
        self.selection_changed();
        self.core.request_layout();
    }

    fn update_sorting(&self) {
        let processes = self.monitor.processes();
        let sort_col = processes.sort_column();
        let ascending = processes.ascending();
        for header in &self.headers {
            header.set_indicator(header.column == sort_col, ascending);
        }
    }

    fn name_width(&self) -> f64 {
        (self.table.core().geometry().width - NUMBERS_WIDTH).max(0.0)
    }
}

impl View for ProcessesPage {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    fn layout(&self) {
        let geometry = self.core.geometry();
        let width = geometry.width;
        let height = geometry.height;
        let right = width - MARGIN;
        self.scope.set_track_color(Some(MUTED_PLATE.into()));
        self.scope.core().set_geometry(RectF::new(MARGIN, TOP, SCOPE_WIDTH, 36.0));
        let field_top = TOP + (36.0 - FIELD_HEIGHT) / 2.0;
        self.quit.core().set_geometry(RectF::new(right - FIELD_HEIGHT, field_top, FIELD_HEIGHT, FIELD_HEIGHT));
        let search_x = MARGIN + SCOPE_WIDTH + SPACING;
        let search_width = (right - FIELD_HEIGHT - SPACING - search_x).max(0.0);
        self.search.core().set_geometry(RectF::new(search_x, field_top, search_width, FIELD_HEIGHT));

        let table_top = TOP + 36.0 + SPACING;
        self.table.core().set_geometry(RectF::new(MARGIN, table_top, width - 2.0 * MARGIN, (height - table_top - MARGIN).max(0.0)));
        let table_width = self.table.core().geometry().width;
        let mut x = 0.0;
        for (i, header) in self.headers.iter().enumerate() {
            let column_width = if COLUMNS[i].width > 0.0 { COLUMNS[i].width } else { (table_width - NUMBERS_WIDTH).max(0.0) };
            header.core().set_geometry(RectF::new(x, 0.0, column_width, HEADER_HEIGHT));
            x += column_width;
        }
        let scale = self.core.window().map_or(1.0, |window| window.scale());
        let hairline = 1.0 / scale;
        self.hairline.core().set_geometry(RectF::new(0.0, HEADER_HEIGHT, table_width, hairline));
        // Its scroll bar lives at the window's right edge, beside the table
        // rather than over its rows.
        let list_top = HEADER_HEIGHT + hairline;
        let table_height = self.table.core().geometry().height;
        self.list.core().set_geometry(RectF::new(MARGIN, table_top + list_top, width - MARGIN, (table_height - list_top).max(0.0)));
        self.empty_text.set_color(Some(Theme::with(|theme| theme.disabled_text).into()));
        let empty_width = (table_width - 64.0).max(0.0);
        let empty_height = self.empty.height_for_width(empty_width);
        self.empty.core().set_geometry(RectF::new(
            rounding::centered_start(table_width, empty_width),
            rounding::centered_start(table_height, empty_height),
            empty_width,
            empty_height,
        ));
    }
}
