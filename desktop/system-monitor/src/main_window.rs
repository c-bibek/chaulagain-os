// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The main window: sidebar of resource cards on the left, Processes or a
//! resource detail page on the right, main menu, context menu, dialogs, and toasts.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use danphe_base::Subscription;
use danphe_base::i18n::{format, tr, trn};
use danphe_system_monitor_engine::{Monitor, ProcessRecord};
use danphe_ui::about_dialog::AboutDialog;
use danphe_ui::clipboard::Clipboard;
use danphe_ui::colors::{ColorId, ColorProvider};
use danphe_ui::event::{CONTROL, KeyEvent, NO_MODIFIER};
use danphe_ui::geometry::{Color, Margins, PointF, RectF, SizeF};
use danphe_ui::label::Label;
use danphe_ui::layout::BoxLayout;
use danphe_ui::menu::{Menu, MenuRole};
use danphe_ui::painter::Painter;
use danphe_ui::scroll_view::ScrollView;
use danphe_ui::text::Elide;
use danphe_ui::theme::{Theme, accent};
use danphe_ui::toast::Toast;
use danphe_ui::view::{LayoutHints, View, ViewCore, ViewRc, new_view};
use danphe_ui::window::Window;
use danphe_ui::window_header::WindowHeader;
use danphe_ui::{Application, keys};

use crate::components::{add_label, fill_width, snap_to_device};
use crate::confirm_dialog::ConfirmDialog;
use crate::process_details::ProcessDetails;
use crate::processes_page::{ProcessesPage, Selection};
use crate::resource_page::ResourcePage;
use crate::summary_card::{ProcessesButton, SummaryCard};

pub const HEADER_HEIGHT: f64 = 48.0;
pub const SIDEBAR_WIDTH: f64 = 240.0;
const PROCESSES_TOP: f64 = 28.0;
const SIDEBAR_SPACING: f64 = 12.0;
const NETWORK_SCALE_FLOOR: f64 = 64.0 * 1024.0;
const DISK_SCALE_FLOOR: f64 = 1024.0 * 1024.0;

fn color(id: ColorId) -> Color {
    ColorProvider::current().get(id)
}

fn target_display_name(record: &ProcessRecord) -> String {
    if !record.display_name.is_empty() {
        record.display_name.clone()
    } else if !record.name.is_empty() {
        record.name.clone()
    } else {
        format!("PID {}", record.pid)
    }
}

struct HeaderContent {
    core: ViewCore,
    title: Rc<Label>,
}

impl HeaderContent {
    fn new() -> Rc<HeaderContent> {
        new_view(|core| {
            let title = add_label(&core, "", 13.5, 600, None);
            title.set_elide(Elide::Right);
            title.core().set_name("pageTitle");
            HeaderContent { core, title }
        })
    }

    fn set_title(&self, text: &str) {
        self.title.set_text(text);
        self.core.request_layout();
    }

    fn apply_theme(&self) {
        self.core.request_paint();
    }
}

impl View for HeaderContent {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    fn layout(&self) {
        let geometry = self.core.geometry();
        let right = geometry.width;
        let header_left = geometry.x;
        let content_x = (SIDEBAR_WIDTH - header_left + 12.0).max(16.0);
        let available = (right - content_x - 12.0).max(0.0);
        let hint = self.title.size_hint();
        let height = hint.height.ceil();
        let y = ((geometry.height - height) / 2.0).floor().max(0.0);
        self.title.core().set_geometry(RectF::new(content_x, y, available, height));
    }
}

struct Root {
    core: ViewCore,
    header: Rc<WindowHeader>,
    sidebar_scroll: Rc<ScrollView>,
    processes_page: Rc<ProcessesPage>,
    resource_page: Rc<ResourcePage>,
    owner: RefCell<Weak<Inner>>,
}

impl View for Root {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    fn accepts_focus(&self) -> bool {
        true
    }

    fn key_press(&self, event: &KeyEvent) -> bool {
        let Some(inner) = self.owner.borrow().upgrade() else {
            return false;
        };
        if event.key == keys::ESCAPE
            && event.modifiers == NO_MODIFIER
            && inner.current_page.get() == 0
            && inner.processes_page.is_editing_search()
        {
            inner.processes_page.clear_search();
            return true;
        }
        false
    }

    fn layout(&self) {
        let geometry = self.core.geometry();
        let width = geometry.width;
        let height = geometry.height;
        let sidebar_width = SIDEBAR_WIDTH.min(width);
        let content_x = sidebar_width;
        let content_width = (width - content_x).max(0.0);
        let content_y = HEADER_HEIGHT.min(height);
        let content_height = (height - content_y).max(0.0);
        let processes_y = PROCESSES_TOP.min(height);
        let processes_height = (height - processes_y).max(0.0);

        self.sidebar_scroll.core().set_geometry(RectF::new(0.0, content_y, sidebar_width, content_height));
        self.resource_page.scroll_view().core().set_geometry(RectF::new(content_x, content_y, content_width, content_height));
        self.processes_page.core().set_geometry(RectF::new(content_x, processes_y, content_width, processes_height));
        self.header.core().set_geometry(RectF::new(0.0, 0.0, width, content_y));
    }

    fn paint(&self, painter: &mut Painter) {
        let rect = self.core.local_rect();
        let theme = Theme::current();
        let sidebar_width = SIDEBAR_WIDTH.min(rect.width);
        let content_x = sidebar_width;
        let content_width = (rect.width - content_x).max(0.0);
        let line = snap_to_device(&self.core, 1.0);

        let sidebar_bg = if theme.dark_mode {
            Color::rgb(0x232325)
        } else {
            Color::rgb(0xECEDF0)
        };
        painter.fill_rect(RectF::new(0.0, 0.0, sidebar_width, rect.height), sidebar_bg);
        painter.fill_rect(
            RectF::new(content_x, 0.0, content_width, rect.height),
            color(ColorId::BACKGROUND),
        );

        let separator = color(ColorId::HEADER_SEPARATOR);
        painter.fill_rect(
            RectF::new((sidebar_width - line).max(0.0), 0.0, line, rect.height),
            separator,
        );
        painter.fill_rect(
            RectF::new(content_x, (HEADER_HEIGHT - line).max(0.0), content_width, line),
            separator,
        );
    }
}

struct Inner {
    self_weak: RefCell<Weak<Inner>>,
    monitor: Monitor,
    window: Window,
    root: Rc<Root>,
    header_content: Rc<HeaderContent>,
    sidebar_column: Rc<BoxLayout>,
    processes_card: Rc<ProcessesButton>,
    cpu_card: Rc<SummaryCard>,
    memory_card: Rc<SummaryCard>,
    network_card: Rc<SummaryCard>,
    disk_card: Rc<SummaryCard>,
    gpu_cards: RefCell<Vec<Rc<SummaryCard>>>,
    processes_page: Rc<ProcessesPage>,
    resource_page: Rc<ResourcePage>,
    selection: Rc<Cell<Selection>>,
    current_page: Cell<i32>,
    details: RefCell<Option<ProcessDetails>>,
    confirm: RefCell<Option<ConfirmDialog>>,
    about: RefCell<Option<AboutDialog>>,
    toast: Toast,
    main_menu: RefCell<Option<Menu>>,
    view_menu: RefCell<Option<Menu>>,
    context_menu: Menu,
    last_error: RefCell<String>,
    _subscriptions: RefCell<Vec<Subscription>>,
}

/// The main window of System Monitor. Cheap to clone.
#[derive(Clone)]
pub struct MainWindow(Rc<Inner>);

impl MainWindow {
    pub fn new(monitor: &Monitor) -> MainWindow {
        let window = Window::new();
        window.resize(SizeF::new(980.0, 640.0));
        window.set_minimum_size(SizeF::new(760.0, 480.0));
        window.set_restores_size("Main");
        window.set_background_color(Some(ColorId::BACKGROUND.into()));

        let header = WindowHeader::new(HEADER_HEIGHT);
        header.set_content_under_buttons(true);
        header.set_button_margin(12.0);
        header.set_buttons_centered(true);
        let header_content = HeaderContent::new();
        header.set_content_view(header_content.clone());

        let sidebar_column = BoxLayout::column();
        sidebar_column.set_spacing(SIDEBAR_SPACING);
        sidebar_column.set_margins(Margins::new(12.0, 4.0, 12.0, 12.0));
        sidebar_column.core().set_layout_hints(LayoutHints {
            fill_width: true,
            ..LayoutHints::default()
        });

        let processes_card = ProcessesButton::new();
        let cpu_card = SummaryCard::new(&tr("CPU"), "cpu", accent::BLUE);
        let memory_card = SummaryCard::new(&tr("Memory"), "memory", accent::PURPLE);
        let network_card = SummaryCard::new(&tr("Network"), "network", accent::GREEN);
        network_card.set_scale_floor(NETWORK_SCALE_FLOOR);
        let disk_card = SummaryCard::new(&tr("Disk"), "disk", accent::ORANGE);
        disk_card.set_scale_floor(DISK_SCALE_FLOOR);

        for card in [
            processes_card.as_view(),
            cpu_card.as_view(),
            memory_card.as_view(),
            network_card.as_view(),
            disk_card.as_view(),
        ] {
            card.core().set_layout_hints(fill_width());
            sidebar_column.core().add_child(card);
        }

        let sidebar_scroll = ScrollView::new();
        sidebar_scroll.set_content_view(sidebar_column.clone());

        let selection = Rc::new(Cell::new(Selection::default()));
        let processes_page = ProcessesPage::new(monitor, selection.clone());
        let resource_page = ResourcePage::new(monitor, 1);

        let root = new_view(|core| Root {
            core,
            header: header.clone(),
            sidebar_scroll: sidebar_scroll.clone(),
            processes_page: processes_page.clone(),
            resource_page: resource_page.clone(),
            owner: RefCell::new(Weak::new()),
        });
        root.core.add_child(sidebar_scroll);
        root.core.add_child(resource_page.scroll_view().clone());
        root.core.add_child(processes_page.clone());
        root.core.add_child(header);
        window.set_content_view(root.clone());

        let toast = Toast::new(&window);
        let inner = Rc::new(Inner {
            self_weak: RefCell::new(Weak::new()),
            monitor: monitor.clone(),
            window: window.clone(),
            root: root.clone(),
            header_content,
            sidebar_column,
            processes_card: processes_card.clone(),
            cpu_card: cpu_card.clone(),
            memory_card: memory_card.clone(),
            network_card: network_card.clone(),
            disk_card: disk_card.clone(),
            gpu_cards: RefCell::new(Vec::new()),
            processes_page: processes_page.clone(),
            resource_page: resource_page.clone(),
            selection,
            current_page: Cell::new(0),
            details: RefCell::new(None),
            confirm: RefCell::new(None),
            about: RefCell::new(None),
            toast,
            main_menu: RefCell::new(None),
            view_menu: RefCell::new(None),
            context_menu: Menu::new(),
            last_error: RefCell::new(String::new()),
            _subscriptions: RefCell::new(Vec::new()),
        });
        *inner.self_weak.borrow_mut() = Rc::downgrade(&inner);
        *root.owner.borrow_mut() = Rc::downgrade(&inner);

        // Sidebar clicks switch pages.
        let bind_page = |register: &dyn Fn(Box<dyn Fn()>), page: i32| {
            let weak = Rc::downgrade(&inner);
            register(Box::new(move || {
                if let Some(inner) = weak.upgrade() {
                    inner.set_current_page(page);
                }
            }));
        };
        bind_page(&|cb| processes_card.set_on_clicked(move || cb()), 0);
        bind_page(&|cb| cpu_card.set_on_clicked(move || cb()), 1);
        bind_page(&|cb| memory_card.set_on_clicked(move || cb()), 2);
        bind_page(&|cb| network_card.set_on_clicked(move || cb()), 3);
        bind_page(&|cb| disk_card.set_on_clicked(move || cb()), 4);

        // Processes page callbacks.
        let weak = Rc::downgrade(&inner);
        processes_page.set_on_open_details(move || {
            if let Some(inner) = weak.upgrade() {
                inner.open_details(inner.selection.get());
            }
        });
        let weak = Rc::downgrade(&inner);
        processes_page.set_on_confirm_end(move |force| {
            if let Some(inner) = weak.upgrade() {
                inner.confirm_end(inner.selection.get(), force);
            }
        });
        let weak = Rc::downgrade(&inner);
        processes_page.set_on_context_menu(move |window_point| {
            if let Some(inner) = weak.upgrade() {
                inner.show_context_menu(inner.selection.get(), window_point);
            }
        });

        // Keyboard shortcuts.
        window.add_shortcut(CONTROL, keys::letter('q'), || {
            if let Some(app) = Application::instance() {
                app.quit(0);
            }
        });
        let weak = Rc::downgrade(&inner);
        window.add_shortcut(CONTROL, keys::letter('f'), move || {
            if let Some(inner) = weak.upgrade() {
                inner.find();
            }
        });
        let weak = Rc::downgrade(&inner);
        window.add_shortcut(CONTROL, keys::letter('c'), move || {
            if let Some(inner) = weak.upgrade() {
                inner.copy_selected_pid();
            }
        });

        // Subscriptions.
        let mut subscriptions = Vec::new();
        let weak = Rc::downgrade(&inner);
        subscriptions.push(monitor.updated().connect(move |_| {
            if let Some(inner) = weak.upgrade() {
                inner.update();
            }
        }));
        let weak = Rc::downgrade(&inner);
        subscriptions.push(Theme::changed().connect(move |_| {
            if let Some(inner) = weak.upgrade() {
                inner.header_content.apply_theme();
                inner.root.core.request_paint();
            }
        }));
        if let Some(app) = Application::instance() {
            let weak = Rc::downgrade(&inner);
            subscriptions.push(app.language_changed().connect(move |_| {
                if let Some(inner) = weak.upgrade() {
                    inner.retranslate();
                }
            }));
        }
        *inner._subscriptions.borrow_mut() = subscriptions;

        inner.set_current_page(0);
        inner.retranslate();
        inner.update();
        MainWindow(inner)
    }

    pub fn window(&self) -> &Window {
        &self.0.window
    }

    pub fn activate(&self) {
        self.0.window.show();
        self.0.window.activate();
    }

    pub fn current_page(&self) -> i32 {
        self.0.current_page.get()
    }

    pub fn set_current_page(&self, page: i32) {
        self.0.set_current_page(page);
    }

    pub fn processes_card(&self) -> &Rc<ProcessesButton> {
        &self.0.processes_card
    }

    pub fn cpu_card(&self) -> &Rc<SummaryCard> {
        &self.0.cpu_card
    }

    pub fn memory_card(&self) -> &Rc<SummaryCard> {
        &self.0.memory_card
    }

    pub fn network_card(&self) -> &Rc<SummaryCard> {
        &self.0.network_card
    }

    pub fn disk_card(&self) -> &Rc<SummaryCard> {
        &self.0.disk_card
    }

    pub fn gpu_cards(&self) -> Vec<Rc<SummaryCard>> {
        self.0.gpu_cards.borrow().clone()
    }

    pub fn processes_page(&self) -> &Rc<ProcessesPage> {
        &self.0.processes_page
    }

    pub fn resource_page(&self) -> &Rc<ResourcePage> {
        &self.0.resource_page
    }

    pub fn details_window(&self) -> Option<ProcessDetails> {
        self.0.details.borrow().clone()
    }

    pub fn confirm_dialog(&self) -> Option<ConfirmDialog> {
        self.0.confirm.borrow().clone()
    }

    pub fn about_dialog(&self) -> Option<AboutDialog> {
        self.0.about.borrow().clone()
    }

    pub fn context_menu(&self) -> &Menu {
        &self.0.context_menu
    }

    pub fn header(&self) -> &Rc<WindowHeader> {
        &self.0.root.header
    }

    pub fn sidebar_scroll(&self) -> &Rc<ScrollView> {
        &self.0.root.sidebar_scroll
    }

    pub fn open_about(&self) {
        self.0.open_about();
    }
}

impl Inner {
    fn weak(&self) -> Weak<Inner> {
        self.self_weak.borrow().clone()
    }

    fn page_title(&self, page: i32) -> String {
        let gpu_count = self.gpu_cards.borrow().len();
        match page {
            0 => tr("Processes"),
            1 => tr("CPU"),
            2 => tr("Memory"),
            3 => tr("Network"),
            4 => tr("Disk"),
            p if p >= 5 => {
                let index = (p - 5) as usize;
                if gpu_count <= 1 {
                    tr("GPU")
                } else {
                    format(&tr("GPU {number}"), &[("number", &(index + 1).to_string())])
                }
            }
            _ => tr("Processes"),
        }
    }

    fn sync_sidebar_selection(&self, page: i32) {
        self.processes_card.set_selected(page == 0);
        self.cpu_card.set_selected(page == 1);
        self.memory_card.set_selected(page == 2);
        self.network_card.set_selected(page == 3);
        self.disk_card.set_selected(page == 4);
        for (i, card) in self.gpu_cards.borrow().iter().enumerate() {
            card.set_selected(page == 5 + i as i32);
        }
    }

    fn set_current_page(&self, page: i32) {
        let max_page = 4 + self.gpu_cards.borrow().len() as i32;
        let page = page.clamp(0, max_page);
        self.current_page.set(page);
        let is_processes = page == 0;
        self.processes_page.core().set_visible(is_processes);
        self.resource_page.scroll_view().core().set_visible(!is_processes);
        if !is_processes {
            self.resource_page.set_page(page);
        }
        self.sync_sidebar_selection(page);
        self.header_content.set_title(&self.page_title(page));
        self.fill_view_menu();
    }

    fn update_gpu_cards(&self, gpu_count: usize) {
        let mut cards = self.gpu_cards.borrow_mut();
        if cards.len() == gpu_count {
            return;
        }
        for card in cards.drain(..) {
            self.sidebar_column.core().take_child(&card.as_view());
        }
        for i in 0..gpu_count {
            let title = if gpu_count == 1 {
                tr("GPU")
            } else {
                format(&tr("GPU {number}"), &[("number", &(i + 1).to_string())])
            };
            let card = SummaryCard::new(&title, "gpu", accent::RED);
            card.core().set_layout_hints(fill_width());
            let page = 5 + i as i32;
            let weak = self.weak();
            card.set_on_clicked(move || {
                if let Some(inner) = weak.upgrade() {
                    inner.set_current_page(page);
                }
            });
            self.sidebar_column.core().add_child(card.clone());
            cards.push(card);
        }
        drop(cards);
        let current = self.current_page.get();
        let max_page = 4 + gpu_count as i32;
        if current > max_page {
            self.set_current_page(0);
        } else {
            self.sync_sidebar_selection(current);
            self.header_content.set_title(&self.page_title(current));
        }
        self.fill_view_menu();
    }

    fn update(&self) {
        let metrics = self.monitor.metrics().clone();
        let history = self.monitor.history().clone();
        let ready = self.monitor.ready();

        let error = self.monitor.error();
        if !error.is_empty() && error != *self.last_error.borrow() {
            *self.last_error.borrow_mut() = error.clone();
            self.toast.show(&error, Toast::NORMAL, "", None);
        } else if error.is_empty() {
            self.last_error.borrow_mut().clear();
        }

        self.update_gpu_cards(metrics.gpus.len());
        self.processes_card.set_count(&metrics.process_count.to_string());

        if !ready {
            let waiting = tr("Collecting data…");
            for card in [&self.cpu_card, &self.memory_card, &self.network_card, &self.disk_card] {
                card.set_value("--");
                card.set_subtitle(&waiting);
            }
            for card in self.gpu_cards.borrow().iter() {
                card.set_value("--");
                card.set_subtitle(&waiting);
            }
            return;
        }

        let timestamps = history.timestamps;
        let duration = i64::from(self.monitor.history_duration());
        self.cpu_card.set_value(&Monitor::format_percent(metrics.cpu_percent));
        let core_count = metrics.cores.len() as u64;
        self.cpu_card.set_subtitle(&trn("{n} logical processor", "{n} logical processors", core_count));
        self.cpu_card.set_history(history.cpu_percent, timestamps.clone(), duration);
        self.cpu_card.set_maximum(100.0);

        self.memory_card.set_value(&Monitor::format_percent(metrics.memory.percent));
        self.memory_card.set_subtitle(&format!(
            "{} / {}",
            Monitor::format_bytes(metrics.memory.used as f64),
            Monitor::format_bytes(metrics.memory.total as f64),
        ));
        self.memory_card.set_history(history.memory_percent, timestamps.clone(), duration);
        self.memory_card.set_maximum(100.0);

        self.network_card.set_value(&Monitor::format_rate(metrics.download));
        self.network_card.set_subtitle(&format!("{} ↑", Monitor::format_rate(metrics.upload)));
        let network_peak = history
            .download
            .iter()
            .copied()
            .chain(history.upload.iter().copied())
            .fold(0.0_f64, f64::max);
        self.network_card.set_history(history.download, timestamps.clone(), duration);
        self.network_card.set_maximum(network_peak);

        self.disk_card.set_value(&Monitor::format_rate(metrics.disk_read));
        self.disk_card.set_subtitle(&format(
            &tr("Write {rate}"),
            &[("rate", &Monitor::format_rate(metrics.disk_write))],
        ));
        let disk_peak = history
            .disk_read
            .iter()
            .copied()
            .chain(history.disk_write.iter().copied())
            .fold(0.0_f64, f64::max);
        self.disk_card.set_history(history.disk_read, timestamps.clone(), duration);
        self.disk_card.set_maximum(disk_peak);

        let gpu_cards = self.gpu_cards.borrow();
        for (i, card) in gpu_cards.iter().enumerate() {
            let Some(gpu) = metrics.gpus.get(i) else { continue };
            if !gpu.active && !gpu.has_busy {
                card.set_value(&tr("Powered off"));
                card.set_subtitle(&gpu.name);
                card.set_history(Vec::new(), Vec::new(), duration);
                card.set_maximum(100.0);
                continue;
            }
            if gpu.has_busy {
                card.set_value(&Monitor::format_percent(f64::from(gpu.busy)));
            } else if gpu.has_temperature {
                card.set_value(&Monitor::format_temperature(gpu.temperature));
            } else {
                card.set_value("--");
            }

            if gpu.has_busy && gpu.has_temperature {
                card.set_subtitle(&Monitor::format_temperature(gpu.temperature));
            } else if gpu.has_vram && gpu.vram_total > 0 {
                card.set_subtitle(&format!(
                    "{} / {}",
                    Monitor::format_bytes(gpu.vram_used as f64),
                    Monitor::format_bytes(gpu.vram_total as f64),
                ));
            } else {
                card.set_subtitle(&gpu.name);
            }

            if let Some(gpu_history) = history.gpus.get(i) {
                if gpu.has_busy {
                    card.set_history(gpu_history.percent.clone(), timestamps.clone(), duration);
                    card.set_maximum(100.0);
                } else {
                    card.set_history(gpu_history.temperature.clone(), timestamps.clone(), duration);
                    card.set_maximum(100.0);
                }
            }
        }
    }

    fn resolve_target(&self, target: Selection) -> Option<ProcessRecord> {
        if target.pid <= 0 {
            return None;
        }
        if target.application {
            self.monitor.application(target.pid, target.start_ticks).map(|r| (*r).clone())
        } else {
            self.monitor.process(target.pid, target.start_ticks).map(|r| (*r).clone())
        }
    }

    fn can_manage_target(&self, target: Selection) -> bool {
        let Some(record) = self.resolve_target(target) else {
            return false;
        };
        if target.application {
            record.members.iter().all(Monitor::can_manage)
        } else {
            Monitor::can_manage(&record)
        }
    }

    fn find(&self) {
        if self.current_page.get() != 0 {
            self.set_current_page(0);
        }
        self.processes_page.focus_search();
    }

    fn copy_selected_pid(&self) {
        if self.current_page.get() != 0 {
            return;
        }
        let target = self.selection.get();
        if target.pid > 0 && self.resolve_target(target).is_some() {
            Clipboard::set_text(&target.pid.to_string());
        }
    }

    fn open_details(&self, target: Selection) {
        if target.pid <= 0 {
            return;
        }
        if let Some(existing) = self.details.borrow().clone() {
            if existing.target() == target {
                existing.show();
                if let Some(window) = existing.window() {
                    window.activate();
                }
                return;
            }
            if let Some(window) = existing.window() {
                window.hide();
            }
        }
        let details = ProcessDetails::new(Some(&self.window), &self.monitor, target);
        let weak = self.weak();
        details.set_on_closed(move || {
            if let Some(inner) = weak.upgrade() {
                *inner.details.borrow_mut() = None;
            }
        });
        *self.details.borrow_mut() = Some(details.clone());
        details.show();
    }

    fn confirm_end(&self, target: Selection, force: bool) {
        let Some(record) = self.resolve_target(target) else {
            return;
        };
        let manageable = if target.application {
            record.members.iter().all(Monitor::can_manage)
        } else {
            Monitor::can_manage(&record)
        };
        if !manageable {
            return;
        }
        let name = target_display_name(&record);
        let title = if force {
            format(&tr("Force quit {name}?"), &[("name", &name)])
        } else {
            format(&tr("Quit {name}?"), &[("name", &name)])
        };
        let text = match (target.application, force) {
            (true, true) => tr("All of its processes will stop immediately. Unsaved work may be lost."),
            (true, false) => tr("The application will be asked to quit. Unsaved work may be lost."),
            (false, true) => tr("The process will stop immediately. Unsaved work may be lost."),
            (false, false) => tr("The process will be asked to quit. Unsaved work may be lost."),
        };

        let dialog = ConfirmDialog::new(Some(&self.window), &title, &text);
        dialog.set_confirm_text(&if force { tr("Force Quit") } else { tr("Quit") });
        dialog.set_destructive(force);

        let weak = self.weak();
        dialog.set_on_accepted(move || {
            let Some(inner) = weak.upgrade() else { return };
            *inner.confirm.borrow_mut() = None;
            let error = if target.application {
                inner.monitor.end_application(target.pid, target.start_ticks, force)
            } else {
                inner.monitor.end_process(target.pid, target.start_ticks, force)
            };
            if !error.is_empty() {
                inner.toast.show(&error, Toast::NORMAL, "", None);
            }
        });
        let weak = self.weak();
        dialog.set_on_rejected(move || {
            if let Some(inner) = weak.upgrade() {
                *inner.confirm.borrow_mut() = None;
            }
        });
        *self.confirm.borrow_mut() = Some(dialog.clone());
        dialog.show();
    }

    fn show_context_menu(&self, target: Selection, window_point: PointF) {
        if self.resolve_target(target).is_none() {
            return;
        }
        self.context_menu.clear();
        let weak = self.weak();
        self.context_menu.add_item(&tr("Details"), move || {
            if let Some(inner) = weak.upgrade() {
                inner.open_details(target);
            }
        });
        self.context_menu.add_item(&tr("Copy Process ID"), move || {
            Clipboard::set_text(&target.pid.to_string());
        });
        self.context_menu.add_separator();

        let manageable = self.can_manage_target(target);
        let weak = self.weak();
        let quit_index = self.context_menu.add_item(&tr("Quit"), move || {
            if let Some(inner) = weak.upgrade() {
                inner.confirm_end(target, false);
            }
        });
        self.context_menu.set_item_enabled(quit_index, manageable);

        let weak = self.weak();
        let force_index = self.context_menu.add_item(&tr("Force Quit"), move || {
            if let Some(inner) = weak.upgrade() {
                inner.confirm_end(target, true);
            }
        });
        self.context_menu.set_item_enabled(force_index, manageable);

        self.context_menu.popup(&self.window, window_point);
    }

    fn open_about(&self) {
        let about = self
            .about
            .borrow_mut()
            .get_or_insert_with(|| {
                let about = AboutDialog::new(&self.window);
                about.set_name(&tr("System Monitor"));
                about.set_description(&tr("Shows what your computer is doing."));
                about.set_icon_source("utilities-system-monitor");
                about
            })
            .clone();
        about.show();
    }

    fn build_main_menu(&self) {
        self.window.set_main_menu(None);
        let menu = Menu::new();

        // Application menu.
        let application = menu.add_submenu(&tr("System Monitor"));
        application.set_role(MenuRole::Application);
        let weak = self.weak();
        application.add_item(&tr("About System Monitor"), move || {
            if let Some(inner) = weak.upgrade() {
                inner.open_about();
            }
        });
        application.add_separator();
        let window = self.window.clone();
        application.add_item(&tr("Hide System Monitor"), move || window.hide_application());
        application.add_separator();
        let quit = application.add_item(&tr("Quit System Monitor"), || {
            if let Some(app) = Application::instance() {
                app.quit(0);
            }
        });
        application.set_item_key_equivalent(quit, "q", CONTROL);

        // Edit menu.
        let edit = menu.add_submenu(&tr("Edit"));
        let weak = self.weak();
        let find = edit.add_item(&tr("Find"), move || {
            if let Some(inner) = weak.upgrade() {
                inner.find();
            }
        });
        edit.set_item_key_equivalent(find, "f", CONTROL);
        edit.add_separator();
        let weak = self.weak();
        let copy = edit.add_item(&tr("Copy Process ID"), move || {
            if let Some(inner) = weak.upgrade() {
                inner.copy_selected_pid();
            }
        });
        edit.set_item_key_equivalent(copy, "c", CONTROL);
        edit.add_separator();
        let weak = self.weak();
        let end = edit.add_item(&tr("Quit"), move || {
            if let Some(inner) = weak.upgrade() {
                inner.confirm_end(inner.selection.get(), false);
            }
        });
        let weak = self.weak();
        let force_end = edit.add_item(&tr("Force Quit"), move || {
            if let Some(inner) = weak.upgrade() {
                inner.confirm_end(inner.selection.get(), true);
            }
        });

        let (weak, edit_menu) = (self.weak(), edit.clone());
        edit.set_on_about_to_show(move || {
            let Some(inner) = weak.upgrade() else { return };
            let on_processes = inner.current_page.get() == 0;
            let target = inner.selection.get();
            let valid = on_processes && inner.resolve_target(target).is_some();
            let manageable = on_processes && inner.can_manage_target(target);
            edit_menu.set_item_enabled(find, on_processes);
            edit_menu.set_item_enabled(copy, valid);
            edit_menu.set_item_enabled(end, manageable);
            edit_menu.set_item_enabled(force_end, manageable);
        });

        // View menu.
        let view = menu.add_submenu(&tr("View"));
        *self.view_menu.borrow_mut() = Some(view.clone());
        let weak = self.weak();
        view.set_on_about_to_show(move || {
            if let Some(inner) = weak.upgrade() {
                inner.fill_view_menu();
            }
        });

        // Window menu.
        let windows = menu.add_submenu(&tr("Window"));
        windows.set_role(MenuRole::Windows);
        let window = self.window.clone();
        windows.add_item(&tr("Minimize"), move || window.minimize());
        let window = self.window.clone();
        windows.add_item(&tr("Zoom"), move || {
            window.set_maximized(!window.states().maximized);
        });

        self.window.set_main_menu(Some(&menu));
        *self.main_menu.borrow_mut() = Some(menu);
        self.fill_view_menu();
    }

    fn fill_view_menu(&self) {
        let Some(view) = self.view_menu.borrow().clone() else {
            return;
        };
        view.clear();
        let current = self.current_page.get();
        let pages = 5 + self.gpu_cards.borrow().len() as i32;
        for page in 0..pages {
            let weak = self.weak();
            let item = view.add_item(&self.page_title(page), move || {
                if let Some(inner) = weak.upgrade() {
                    inner.set_current_page(page);
                }
            });
            view.set_item_checked(item, current == page);
        }
        view.add_separator();

        let interval = self.monitor.interval();
        for (ms, label) in [
            (1000, tr("Update Every Second")),
            (2000, tr("Update Every 2 Seconds")),
            (5000, tr("Update Every 5 Seconds")),
        ] {
            let weak = self.weak();
            let item = view.add_item(&label, move || {
                if let Some(inner) = weak.upgrade() {
                    inner.monitor.set_interval(ms);
                    inner.fill_view_menu();
                }
            });
            view.set_item_checked(item, interval == ms);
        }
    }

    fn retranslate(&self) {
        self.window.set_title(&tr("System Monitor"));
        self.header_content.set_title(&self.page_title(self.current_page.get()));
        self.build_main_menu();

        let gpu_count = self.gpu_cards.borrow().len();
        if gpu_count > 0 {
            let mut cards = self.gpu_cards.borrow_mut();
            for card in cards.drain(..) {
                self.sidebar_column.core().take_child(&card.as_view());
            }
            drop(cards);
            self.update_gpu_cards(gpu_count);
        }

        let about = self.about.borrow_mut().take();
        if let Some(about) = about {
            let shown = about.is_shown();
            about.close();
            if shown {
                self.open_about();
            }
        }
        self.update();
    }
}
