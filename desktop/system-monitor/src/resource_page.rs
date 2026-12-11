// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! A resource's chart and details, scrolled: CPU (1), memory (2), network
//! (3), disks (4) or one GPU (5 and on, in the order of Metrics::gpus).

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use danphe_base::Subscription;
use danphe_base::i18n::{format, tr, tr_noop, trn};
use danphe_system_monitor_engine::{Gpu, Monitor};
use danphe_ui::cell_layout::CellLayout;
use danphe_ui::geometry::{Margins, RectF};
use danphe_ui::layout::BoxLayout;
use danphe_ui::text::Elide;
use danphe_ui::theme::accent;
use danphe_ui::view::{LayoutHints, ViewRc};
use danphe_ui::{Color, Label, Painter, ProgressBar, ScrollView, SizeF, Theme, View, ViewCore, new_view};

use crate::chart_card::ChartCard;
use crate::components::{InfoRow, ListCard, PlateStyle, SectionLabel, add_label, fill_width, make_label};

const TILE_WIDTH: f64 = 150.0;
const TILE_SPACING: f64 = 12.0;

/// A logical processor's share of time, in the grid under the chart.
pub struct Tile {
    core: ViewCore,
    style: PlateStyle,
    name: Rc<Label>,
    value: Rc<Label>,
    bar: Rc<ProgressBar>,
}

impl Tile {
    fn new() -> Rc<Tile> {
        let name = make_label("", 8.0, 400);
        let value = make_label("", 8.0, 400);
        let bar = ProgressBar::new();
        let radius = Theme::with(|theme| theme.small_radius);
        let tile = new_view(|core| Tile {
            core,
            style: PlateStyle::new(radius),
            name: name.clone(),
            value: value.clone(),
            bar: bar.clone(),
        });
        for view in [name.as_view(), value.as_view(), bar.as_view()] {
            tile.core.add_child(view);
        }
        tile.core.set_layout_hints(LayoutHints { fill_width: true, preferred_height: 66.0, ..LayoutHints::default() });
        tile
    }
}

impl View for Tile {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    fn size_hint(&self) -> SizeF {
        SizeF::new(TILE_WIDTH, 66.0)
    }

    fn layout(&self) {
        let geometry = self.core.geometry();
        let value_size = self.value.size_hint();
        self.name.core().set_geometry(RectF::new(
            12.0,
            12.0,
            (geometry.width - 24.0 - value_size.width).max(0.0),
            self.name.size_hint().height,
        ));
        self.value.core().set_geometry(RectF::new(
            geometry.width - 12.0 - value_size.width,
            12.0,
            value_size.width,
            value_size.height,
        ));
        self.bar.core().set_geometry(RectF::new(12.0, geometry.height - 12.0 - 6.0, (geometry.width - 24.0).max(0.0), 6.0));
    }

    fn paint(&self, painter: &mut Painter) {
        self.style.paint(painter, self.core.local_rect());
    }
}

#[derive(Clone)]
struct Section {
    title: Rc<SectionLabel>,
    card: Rc<ListCard>,
    usage: Option<Rc<ProgressBar>>,
    rows: Vec<Rc<InfoRow>>,
}

pub struct ResourcePage {
    core: ViewCore,
    monitor: Monitor,
    page: Cell<i32>,
    scroll: Rc<ScrollView>,
    // Inside the scrolled margins.
    layout: Rc<CellLayout>,
    chart: RefCell<Option<Rc<ChartCard>>>,
    cores: RefCell<Option<Rc<CellLayout>>>,
    tiles: RefCell<Vec<Rc<Tile>>>,
    card_rows: RefCell<Vec<Rc<InfoRow>>>,
    sections: RefCell<Vec<Section>>,
    volumes: RefCell<Vec<Section>>,
    built: Cell<[usize; 2]>,
    updated: RefCell<Option<Subscription>>,
}

impl ResourcePage {
    pub fn new(monitor: &Monitor, page: i32) -> Rc<ResourcePage> {
        let scroll = ScrollView::new();
        let content = scroll.set_content(BoxLayout::column());
        content.set_margins(Margins::new(12.0, 8.0, 12.0, 24.0));
        scroll.set_bottom_corner_radius(Theme::with(|theme| theme.window_radius));
        let layout = CellLayout::column();
        layout.core().set_layout_hints(fill_width());
        layout.set_spacing(20.0);
        content.core().add_child(layout.as_view());
        let page = new_view(|core| ResourcePage {
            core,
            monitor: monitor.clone(),
            page: Cell::new(page),
            scroll: scroll.clone(),
            layout,
            chart: RefCell::new(None),
            cores: RefCell::new(None),
            tiles: RefCell::new(Vec::new()),
            card_rows: RefCell::new(Vec::new()),
            sections: RefCell::new(Vec::new()),
            volumes: RefCell::new(Vec::new()),
            built: Cell::new([0, 0]),
            updated: RefCell::new(None),
        });
        page.core.set_name("resourcePage");
        page.core.add_child(scroll.as_view());
        let weak: Weak<ResourcePage> = Rc::downgrade(&page);
        *page.updated.borrow_mut() = Some(monitor.updated().connect(move |_| {
            if let Some(page) = weak.upgrade() {
                page.update();
            }
        }));
        page.rebuild();
        page
    }

    pub fn scroll_view(&self) -> &Rc<ScrollView> {
        &self.scroll
    }

    pub fn page(&self) -> i32 {
        self.page.get()
    }

    pub fn set_page(&self, page: i32) {
        if self.page.replace(page) == page {
            return;
        }
        self.rebuild();
    }

    fn add_heading(&self, text: &str) -> Rc<Label> {
        // The text starts at the cards' text edge.
        let row = BoxLayout::row();
        row.set_margins(Margins::new(16.0, 0.0, 0.0, 0.0));
        row.core().set_layout_hints(fill_width());
        self.layout.core().add_child(row.as_view());
        add_label(row.core(), text, 9.0, 500, None)
    }

    fn add_section(&self, rows: usize) -> Section {
        let column = CellLayout::column();
        column.set_spacing(8.0);
        column.core().set_layout_hints(fill_width());
        self.layout.core().add_child(column.as_view());
        let title = SectionLabel::new("");
        title.core().set_layout_hints(fill_width());
        column.core().add_child(title.as_view());
        let card = ListCard::new();
        card.core().set_layout_hints(fill_width());
        column.core().add_child(card.as_view());
        let rows = (0..rows).map(|_| card.add_row("", "")).collect();
        Section { title, card, usage: None, rows }
    }

    fn rebuild(&self) {
        for child in self.layout.core().children().iter().rev() {
            self.layout.core().take_child(child);
        }
        *self.cores.borrow_mut() = None;
        self.tiles.borrow_mut().clear();
        self.card_rows.borrow_mut().clear();
        self.sections.borrow_mut().clear();
        self.volumes.borrow_mut().clear();

        let chart = ChartCard::new();
        chart.core().set_name("resourceChart");
        chart.core().set_layout_hints(LayoutHints { fill_width: true, preferred_height: 276.0, ..LayoutHints::default() });
        self.layout.core().add_child(chart.as_view());
        *self.chart.borrow_mut() = Some(chart);

        let (cores, interfaces, disks, volumes, gpus) = {
            let metrics = self.monitor.metrics();
            (metrics.cores.len(), metrics.interfaces.len(), metrics.disks.len(), metrics.volumes.len(), metrics.gpus.len())
        };
        match self.page.get() {
            1 => {
                self.add_heading(&tr("Logical processors"));
                let grid = CellLayout::grid(2);
                grid.set_column_spacing(TILE_SPACING);
                grid.set_row_spacing(TILE_SPACING);
                grid.core().set_layout_hints(fill_width());
                self.layout.core().add_child(grid.as_view());
                let tiles: Vec<Rc<Tile>> = (0..cores)
                    .map(|_| {
                        let tile = Tile::new();
                        grid.core().add_child(tile.as_view());
                        tile
                    })
                    .collect();
                *self.tiles.borrow_mut() = tiles;
                *self.cores.borrow_mut() = Some(grid);
                self.built.set([cores, 0]);
            }
            2 => {
                let card = ListCard::new();
                card.core().set_layout_hints(fill_width());
                self.layout.core().add_child(card.as_view());
                let texts = [tr_noop("In use"), tr_noop("Available"), tr_noop("Cached"), tr_noop("Total memory"), tr_noop("Swap")];
                *self.card_rows.borrow_mut() = texts.iter().map(|text| card.add_row(&tr(text), "")).collect();
            }
            3 => {
                let card = ListCard::new();
                card.core().set_layout_hints(fill_width());
                self.layout.core().add_child(card.as_view());
                let texts = [tr_noop("Download"), tr_noop("Upload"), tr_noop("Total received"), tr_noop("Total sent")];
                *self.card_rows.borrow_mut() = texts.iter().map(|text| card.add_row(&tr(text), "")).collect();
                self.add_heading(&tr("Network interfaces"));
                for _ in 0..interfaces {
                    let section = self.add_section(4);
                    section.rows[0].set_text(&tr("State"));
                    section.rows[1].set_text(&tr("Download"));
                    section.rows[2].set_text(&tr("Upload"));
                    section.rows[3].set_text(&tr("Hardware address"));
                    self.sections.borrow_mut().push(section);
                }
                self.built.set([interfaces, 0]);
            }
            4 => {
                for _ in 0..disks {
                    let section = self.add_section(4);
                    section.rows[0].set_text(&tr("Device"));
                    section.rows[1].set_text(&tr("Capacity"));
                    section.rows[2].set_text(&tr("Read"));
                    section.rows[3].set_text(&tr("Write"));
                    self.sections.borrow_mut().push(section);
                }
                self.add_heading(&tr("Storage"));
                for _ in 0..volumes {
                    let column = CellLayout::column();
                    column.set_spacing(8.0);
                    column.core().set_layout_hints(fill_width());
                    self.layout.core().add_child(column.as_view());
                    let title = SectionLabel::new("");
                    title.core().set_layout_hints(fill_width());
                    title.set_elide(Elide::Middle);
                    column.core().add_child(title.as_view());
                    let card = ListCard::new();
                    card.core().set_layout_hints(fill_width());
                    column.core().add_child(card.as_view());
                    // The usage bar sits 16 below the card's top, inset as
                    // the rows' text.
                    let bar = BoxLayout::row();
                    bar.set_margins(Margins::new(16.0, 16.0, 16.0, 0.0));
                    bar.core().set_layout_hints(LayoutHints { preferred_height: 22.0, ..LayoutHints::default() });
                    card.core().add_child(bar.as_view());
                    let usage = ProgressBar::new();
                    usage.core().set_layout_hints(fill_width());
                    bar.core().add_child(usage.as_view());
                    let rows = [tr_noop("Used"), tr_noop("Available"), tr_noop("File system")]
                        .iter()
                        .map(|text| card.add_row(&tr(text), ""))
                        .collect();
                    self.volumes.borrow_mut().push(Section { title, card, usage: Some(usage), rows });
                }
                self.built.set([disks, volumes]);
            }
            _ => {
                if self.gpu().is_some() {
                    let texts = [
                        tr_noop("Driver"),
                        tr_noop("State"),
                        tr_noop("Activity"),
                        tr_noop("Video encoder"),
                        tr_noop("Video decoder"),
                        tr_noop("Temperature"),
                        tr_noop("Clock speed"),
                        tr_noop("Memory clock"),
                        tr_noop("Video memory"),
                        tr_noop("Power"),
                    ];
                    let section = self.add_section(texts.len());
                    for (row, text) in section.rows.iter().zip(texts) {
                        row.set_text(&tr(text));
                    }
                    self.sections.borrow_mut().push(section);
                }
                self.built.set([gpus, 0]);
            }
        }
        self.update();
    }

    // The page's GPU, while it is listed.
    fn gpu(&self) -> Option<Gpu> {
        let page = self.page.get();
        if page < 5 {
            return None;
        }
        self.monitor.metrics().gpus.get((page - 5) as usize).cloned()
    }

    fn update_chart(&self) {
        let Some(chart) = self.chart.borrow().clone() else { return };
        let page = self.page.get();
        let gpu = self.gpu();
        let temperature = gpu.as_ref().is_some_and(|gpu| !gpu.has_busy);
        let kind = page.min(5) as usize;
        const TITLES: [&str; 6] = [
            "",
            tr_noop("Processor activity"),
            tr_noop("Memory usage"),
            tr_noop("Network activity"),
            tr_noop("Disk activity"),
            tr_noop("Graphics activity"),
        ];
        chart.set_title(&if temperature { tr("Graphics temperature") } else { tr(TITLES[kind]) });
        let mut value = String::new();
        let mut subtitle = String::new();
        let mut primary = Vec::new();
        let mut secondary = Vec::new();
        let timestamps;
        {
            let metrics = self.monitor.metrics();
            let history = self.monitor.history();
            timestamps = history.timestamps.clone();
            match page {
                1 => {
                    value = Monitor::format_percent(metrics.cpu_percent);
                    subtitle = metrics.cpu_name.clone();
                    primary = history.cpu_percent.clone();
                }
                2 => {
                    value = Monitor::format_percent(metrics.memory.percent);
                    subtitle = format(
                        &tr("{used} of {total} in use"),
                        &[
                            ("used", &Monitor::format_bytes(metrics.memory.used as f64)),
                            ("total", &Monitor::format_bytes(metrics.memory.total as f64)),
                        ],
                    );
                    primary = history.memory_percent.clone();
                }
                3 => {
                    value = Monitor::format_rate(metrics.download);
                    subtitle = tr("Physical network interfaces");
                    primary = history.download.clone();
                    secondary = history.upload.clone();
                }
                4 => {
                    value = Monitor::format_rate(metrics.disk_read);
                    subtitle = tr("Physical disks");
                    primary = history.disk_read.clone();
                    secondary = history.disk_write.clone();
                }
                _ => {
                    if let Some(gpu) = &gpu {
                        value = if temperature {
                            Monitor::format_temperature(gpu.temperature.max(0.0))
                        } else {
                            Monitor::format_percent(f64::from(gpu.busy))
                        };
                        subtitle = gpu.name.clone();
                        // The history lists the GPUs in the same order.
                        if let Some(series) = history.gpus.get((page - 5) as usize) {
                            primary = if temperature { series.temperature.clone() } else { series.percent.clone() };
                        }
                    }
                }
            }
        }
        const COLORS: [Color; 6] = [accent::BLUE, accent::BLUE, accent::PURPLE, accent::GREEN, accent::ORANGE, accent::PINK];
        chart.set_colors(COLORS[kind], if page == 3 { accent::BLUE } else { accent::PURPLE });
        chart.set_value(&value);
        chart.set_subtitle(&subtitle);
        chart.set_maximum(if page <= 2 || page >= 5 { 100.0 } else { 0.0 });
        chart.set_scale_label(&if temperature { Monitor::format_temperature(100.0) } else { String::new() });
        let (primary_legend, secondary_legend) = match page {
            3 => (tr("Download"), tr("Upload")),
            4 => (tr("Read"), tr("Write")),
            _ => (String::new(), String::new()),
        };
        chart.set_legends(&primary_legend, &secondary_legend);
        let duration = self.monitor.history_duration();
        chart.set_duration_text(&trn("{n} second", "{n} seconds", duration as u64));
        chart.set_series(primary, secondary, timestamps, i64::from(duration) * 1000);
    }

    fn update(&self) {
        let page = self.page.get();
        let built = self.built.get();
        let changed = {
            let metrics = self.monitor.metrics();
            (page == 1 && metrics.cores.len() != built[0])
                || (page == 3 && metrics.interfaces.len() != built[0])
                || (page == 4 && (metrics.disks.len() != built[0] || metrics.volumes.len() != built[1]))
                || (page >= 5 && metrics.gpus.len() != built[0])
        };
        if changed {
            self.rebuild();
            return;
        }

        self.update_chart();
        let metrics = self.monitor.metrics().clone();
        let rows = self.card_rows.borrow().clone();
        match page {
            1 => {
                for (tile, core) in self.tiles.borrow().iter().zip(&metrics.cores) {
                    tile.name.set_text(&format(&tr("CPU {number}"), &[("number", &(core.number + 1).to_string())]));
                    tile.value.set_text(&Monitor::format_percent(core.usage));
                    tile.bar.set_value((core.usage / 100.0).clamp(0.0, 1.0));
                    tile.core.request_layout();
                }
            }
            2 => {
                let memory = &metrics.memory;
                rows[0].set_value(&Monitor::format_bytes(memory.used as f64));
                rows[1].set_value(&Monitor::format_bytes(memory.available as f64));
                rows[2].set_value(&Monitor::format_bytes(memory.cache as f64));
                rows[3].set_value(&Monitor::format_bytes(memory.total as f64));
                rows[4].set_value(&if memory.swap_total > 0 {
                    Monitor::format_bytes(memory.swap_used as f64) + " / " + &Monitor::format_bytes(memory.swap_total as f64)
                } else {
                    tr("Not configured")
                });
            }
            3 => {
                rows[0].set_value(&Monitor::format_rate(metrics.download));
                rows[1].set_value(&Monitor::format_rate(metrics.upload));
                rows[2].set_value(&Monitor::format_bytes(metrics.received as f64));
                rows[3].set_value(&Monitor::format_bytes(metrics.sent as f64));
                for (section, adapter) in self.sections.borrow().iter().zip(&metrics.interfaces) {
                    section.title.set_text(&adapter.name);
                    section.rows[0].set_value(&match adapter.state.as_str() {
                        "up" => tr("Connected"),
                        "down" => tr("Disconnected"),
                        _ => tr("Unknown"),
                    });
                    section.rows[1].set_value(&Monitor::format_rate(adapter.download));
                    section.rows[2].set_value(&Monitor::format_rate(adapter.upload));
                    section.rows[3].set_value(if adapter.address.is_empty() { "—" } else { &adapter.address });
                }
            }
            4 => {
                for (section, disk) in self.sections.borrow().iter().zip(&metrics.disks) {
                    section.title.set_text(if disk.model.is_empty() { &disk.name } else { &disk.model });
                    section.rows[0].set_value(&format!("/dev/{}", disk.name));
                    section.rows[1].set_value(&Monitor::format_bytes(disk.size as f64));
                    section.rows[2].set_value(&Monitor::format_rate(disk.read));
                    section.rows[3].set_value(&Monitor::format_rate(disk.write));
                }
                for (section, volume) in self.volumes.borrow().iter().zip(&metrics.volumes) {
                    section.title.set_text(&volume.mount);
                    if let Some(usage) = &section.usage {
                        usage.set_value(if volume.total > 0 { volume.used as f64 / volume.total as f64 } else { 0.0 });
                    }
                    section.rows[0].set_value(&format(
                        &tr("{used} of {total}"),
                        &[
                            ("used", &Monitor::format_bytes(volume.used as f64)),
                            ("total", &Monitor::format_bytes(volume.total as f64)),
                        ],
                    ));
                    section.rows[1].set_value(&Monitor::format_bytes(volume.available as f64));
                    section.rows[2].set_value(if volume.kind.is_empty() { "—" } else { &volume.kind });
                }
            }
            _ => {
                let sections = self.sections.borrow();
                if let (Some(gpu), Some(section)) = (self.gpu(), sections.first()) {
                    let clock = |megahertz: f64| {
                        if gpu.active { format!("{} MHz", megahertz.round() as i64) } else { "—".to_owned() }
                    };
                    let dash = |text: String| if gpu.active { text } else { "—".to_owned() };
                    let rows = &section.rows;
                    section.title.set_text(&gpu.name);
                    rows[0].set_value(if gpu.driver.is_empty() { "—" } else { &gpu.driver });
                    rows[1].set_value(&if gpu.active { tr("Active") } else { tr("Powered off") });
                    rows[2].set_value(&Monitor::format_percent(f64::from(gpu.busy)));
                    rows[2].core().set_visible(gpu.has_busy);
                    rows[3].set_value(&dash(Monitor::format_percent(f64::from(gpu.encoder))));
                    rows[3].core().set_visible(gpu.has_encoder);
                    rows[4].set_value(&dash(Monitor::format_percent(f64::from(gpu.decoder))));
                    rows[4].core().set_visible(gpu.has_decoder);
                    rows[5].set_value(&if gpu.active && gpu.temperature >= 0.0 {
                        Monitor::format_temperature(gpu.temperature)
                    } else {
                        "—".to_owned()
                    });
                    rows[5].core().set_visible(gpu.has_temperature);
                    rows[6].set_value(&clock(gpu.frequency));
                    rows[6].core().set_visible(gpu.has_frequency);
                    rows[7].set_value(&clock(gpu.memory_frequency));
                    rows[7].core().set_visible(gpu.has_memory_frequency);
                    rows[8].set_value(&dash(
                        Monitor::format_bytes(gpu.vram_used as f64) + " / " + &Monitor::format_bytes(gpu.vram_total as f64),
                    ));
                    rows[8].core().set_visible(gpu.has_vram);
                    rows[9].set_value(&dash(Monitor::format_power(gpu.power)));
                    rows[9].core().set_visible(gpu.has_power);
                    section.card.update_separators();
                }
            }
        }
    }
}

impl View for ResourcePage {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    fn layout(&self) {
        if let Some(grid) = self.cores.borrow().as_ref() {
            let width = self.core.geometry().width - 24.0;
            grid.set_columns(2.max(((width + 12.0) / 162.0).floor() as i32));
        }
        self.scroll.core().set_geometry(self.core.local_rect());
    }
}
