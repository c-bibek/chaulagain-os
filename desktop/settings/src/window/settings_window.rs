// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The settings window: sidebar, floating header with back/forward and page
//! title, draggable divider, page host with frosted header backdrop,
//! navigation history, page availability watches and the 500 ms reveal timer.

use std::any::Any;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::{Rc, Weak};
use std::time::Duration;

use danphe_base::event_loop::EventLoop;
use danphe_base::i18n::tr;
use danphe_base::paths;
use danphe_base::settings_file::SettingsFile;
use danphe_base::signal::{Signal, Subscription};
use danphe_base::timer::Timer;
use danphe_ui::colors::{ColorId, ColorRecipe, with_alpha};
use danphe_ui::event::{ALT, CONTROL, NO_MODIFIER, ScrollEvent};
use danphe_ui::header_backdrop::{Edge, HeaderBackdrop};
use danphe_ui::view::{Alignment, Container, LayoutHints};
use danphe_ui::{
    Application, CellLayout, Color, HeaderButton, Label, Margins, NavigationButtons, RectF, SidebarDivider, SizeF,
    Theme, View, ViewCore, Window, WindowHeader, keys, new_view, window_controls,
};

use super::page::Page;
use super::sidebar::Sidebar;
use crate::history::History;
use crate::metrics;
use crate::pagelist::{PageInfo, find_by_name, find_page, pages};

const BACK_KEY: u32 = 0x1008ff26;
const FORWARD_KEY: u32 = 0x1008ff27;
const SIDEBAR_WIDTH_KEY: &str = "Sidebar/width";

/// Keeps telling whether a page's hardware or service is there, from the
/// first answer on; dropping it stops.
pub type AvailabilityWatch = Box<dyn Any>;
pub type PageFactory = Rc<dyn Fn(&SettingsWindow) -> Rc<Page>>;
pub type AvailabilityFactory = Rc<dyn Fn(&SettingsWindow, Box<dyn Fn(bool)>) -> AvailabilityWatch>;

#[derive(Clone)]
struct PageRegistration {
    create: Option<PageFactory>,
    watch_availability: Option<AvailabilityFactory>,
}

thread_local! {
    static CONFIG_PATH: RefCell<String> = RefCell::new(paths::danphe_config("settings"));
    static REGISTRATIONS: RefCell<HashMap<String, PageRegistration>> = RefCell::new(HashMap::new());
}

/// Plugs a page into its entry in [`crate::pagelist::pages`].
pub fn register_page(id: &str, create: Option<PageFactory>, watch_availability: Option<AvailabilityFactory>) {
    REGISTRATIONS.with(|map| {
        map.borrow_mut().insert(id.to_owned(), PageRegistration { create, watch_availability });
    });
}

/// Removes a page registration (primarily for tests).
pub fn unregister_page(id: &str) {
    REGISTRATIONS.with(|map| {
        map.borrow_mut().remove(id);
    });
}

fn registration_for(id: &str) -> Option<PageRegistration> {
    REGISTRATIONS.with(|map| map.borrow().get(id).cloned())
}

fn current_config_path() -> String {
    CONFIG_PATH.with(|path| path.borrow().clone())
}

/// The sidebar's width on whole device pixels, so its edge and the page's
/// clip share one.
fn snapped_sidebar_width(width: f64, scale: f64) -> f64 {
    (width * scale).round() / scale
}

/// The header's own part before the window buttons: a row of back, forward
/// and the page title, anchored from the sidebar's edge. The buttons line up
/// with the window buttons, the title's capitals with the buttons.
struct HeaderBar {
    core: ViewCore,
    sidebar: Rc<Sidebar>,
    header: Weak<WindowHeader>,
    row: Rc<CellLayout>,
    navigation: NavigationButtons,
    title: Rc<Label>,
}

impl HeaderBar {
    fn new(sidebar: Rc<Sidebar>, header: &Rc<WindowHeader>) -> Rc<HeaderBar> {
        let row = CellLayout::row();
        let navigation = NavigationButtons::new();
        navigation.back().core().set_name("window:back");
        navigation.forward().core().set_name("window:forward");
        let title = Label::new("");
        title.core().set_name("window:title");
        title.set_font_size(metrics::points(metrics::HEADER_TITLE_POINT_SIZE));
        title.set_weight(600);
        row.core().add_child(navigation.group().clone());
        row.core().add_child(title.clone());
        let bar = new_view(|core| HeaderBar {
            core,
            sidebar,
            header: Rc::downgrade(header),
            row: row.clone(),
            navigation,
            title,
        });
        bar.core.add_child(row);
        bar
    }
}

impl View for HeaderBar {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    fn layout(&self) {
        let (small_spacing, disabled_text) = Theme::with(|theme| (theme.small_spacing, theme.disabled_text));
        let window = self.core.window();
        let scale = window.as_ref().map_or(1.0, |w| w.scale());
        let snap = |value: f64| (value * scale).round() / scale;
        let plate = self.navigation.group().size_hint();
        let buttons_top = self.header.upgrade().map_or(0.0, |header| header.buttons_top());
        let mut buttons = LayoutHints {
            preferred_width: plate.width,
            preferred_height: plate.height,
            vertical_alignment: Alignment::Start,
            ..LayoutHints::default()
        };
        // The plate is centred on the window buttons' line.
        let top_margin = buttons_top - (plate.height - window_controls::BUTTON) / 2.0;
        buttons.margins.top = top_margin;
        if self.navigation.group().core().layout_hints().margins != buttons.margins {
            self.navigation.group().core().set_layout_hints(buttons);
        }
        let mut text = LayoutHints { fill_width: true, vertical_alignment: Alignment::Start, ..LayoutHints::default() };
        // The title's capitals are centred on the plate.
        let cap_center = top_margin + plate.height / 2.0;
        let title_size = self.title.core().geometry().size();
        let (cap_height, baseline_offset) = self.title.with(|block| (block.cap_height(), block.baseline_offset(title_size)));
        let text_baseline = snap(cap_center + cap_height / 2.0);
        text.margins = Margins::new(small_spacing, snap(text_baseline - baseline_offset), 0.0, 0.0);
        if self.title.core().layout_hints().margins != text.margins {
            self.title.core().set_layout_hints(text);
        }

        let active = window.as_ref().is_none_or(|w| w.is_active());
        self.title.set_color(Some(if active {
            with_alpha(ColorId::TEXT, 0.85)
        } else {
            ColorRecipe::from(disabled_text)
        }));
        // The plate keeps its top margin from the sidebar's edge too.
        let left = snap(self.sidebar.core().geometry().width + top_margin);
        let geometry = self.core.geometry();
        self.row.core().set_geometry(RectF::new(
            left,
            0.0,
            (geometry.width - left - small_spacing).max(0.0),
            geometry.height,
        ));
    }
}

/// The window header over the pages: it moves the window, and passes wheels
/// and touchpad scrolls on to the page beneath.
struct SettingsHeader {
    core: ViewCore,
    inner: Rc<WindowHeader>,
    owner: RefCell<Weak<Inner>>,
}

impl SettingsHeader {
    fn new(sidebar: Rc<Sidebar>) -> (Rc<SettingsHeader>, Rc<HeaderBar>) {
        let inner = WindowHeader::new(SettingsWindow::HEADER_HEIGHT);
        let bar = HeaderBar::new(sidebar, &inner);
        inner.set_content_view(bar.clone());
        inner.set_content_under_buttons(true);
        let header = new_view(|core| SettingsHeader {
            core,
            inner: inner.clone(),
            owner: RefCell::new(Weak::new()),
        });
        header.core.add_child(inner);
        (header, bar)
    }
}

impl View for SettingsHeader {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    fn layout(&self) {
        self.inner.core().set_geometry(self.core.local_rect());
    }

    fn scroll(&self, event: &ScrollEvent) -> bool {
        let Some(owner) = self.owner.borrow().upgrade() else {
            return false;
        };
        let page = owner.page.borrow().clone();
        page.is_some_and(|page| page.scroll_from_header(event))
    }
}

struct SettingsRoot {
    core: ViewCore,
    sidebar: Rc<Sidebar>,
    pages: Rc<Container>,
    backdrop: RefCell<Option<Rc<HeaderBackdrop>>>,
    backdrop_base: Cell<Color>,
    header: Rc<SettingsHeader>,
    bar: Rc<HeaderBar>,
    divider: Rc<SidebarDivider>,
    sidebar_width: Cell<f64>,
    on_layout: RefCell<Option<Rc<dyn Fn()>>>,
}

impl SettingsRoot {
    fn new() -> Rc<SettingsRoot> {
        let sidebar = Sidebar::new();
        let pages = Container::new();
        pages.core().set_clips_children(true);
        let (header, bar) = SettingsHeader::new(sidebar.clone());
        let divider = SidebarDivider::new(
            metrics::SIDEBAR_MINIMUM_WIDTH,
            metrics::SIDEBAR_WIDTH,
            metrics::SIDEBAR_WIDTH,
        );
        divider.core().set_name("sidebarDivider");
        let settings = SettingsFile::new(current_config_path());
        let sidebar_width = settings
            .double_value(SIDEBAR_WIDTH_KEY, metrics::SIDEBAR_WIDTH)
            .clamp(metrics::SIDEBAR_MINIMUM_WIDTH, metrics::SIDEBAR_WIDTH);

        let root = new_view(|core| SettingsRoot {
            core,
            sidebar: sidebar.clone(),
            pages: pages.clone(),
            backdrop: RefCell::new(None),
            backdrop_base: Cell::new(Theme::with(|theme| theme.background)),
            header: header.clone(),
            bar,
            divider: divider.clone(),
            sidebar_width: Cell::new(sidebar_width),
            on_layout: RefCell::new(None),
        });
        root.core.add_child(sidebar);
        root.core.add_child(pages);
        root.core.add_child(header);
        root.core.add_child(divider.clone());

        let weak = Rc::downgrade(&root);
        divider.set_on_resized(move |width| {
            let Some(root) = weak.upgrade() else { return };
            root.sidebar_width.set(width);
            root.core.request_layout();
        });
        let weak = Rc::downgrade(&root);
        divider.set_on_finished(move |width| {
            let Some(root) = weak.upgrade() else { return };
            root.sidebar_width.set(width);
            root.core.request_layout();
            let mut settings = SettingsFile::new(current_config_path());
            settings.set_double(SIDEBAR_WIDTH_KEY, width);
            settings.sync();
        });
        root
    }

    fn set_page(&self, page: Rc<Page>) {
        // The old page may be the one whose click got here; it goes once the
        // event is done with it.
        for old in self.pages.core().children() {
            self.pages.core().take_child(&old);
            if let Some(loop_) = EventLoop::current() {
                loop_.post(move || drop(old));
            }
        }
        let scroll_view = page.scroll_view().clone();
        self.pages.core().add_child(page);
        if let Some(old) = self.backdrop.borrow_mut().take() {
            let old_view: Rc<dyn View> = old;
            self.core.take_child(&old_view);
            if let Some(loop_) = EventLoop::current() {
                loop_.post(move || drop(old_view));
            }
        }
        let backdrop = HeaderBackdrop::new(&scroll_view, Edge::Top);
        backdrop.set_base_color(Some(ColorRecipe::from(self.backdrop_base.get())));
        self.core.add_child(backdrop.clone());
        *self.backdrop.borrow_mut() = Some(backdrop);
        let header: Rc<dyn View> = self.header.clone();
        let divider: Rc<dyn View> = self.divider.clone();
        self.core.raise_child(&header);
        self.core.raise_child(&divider);
        self.core.request_layout();
    }
}

impl View for SettingsRoot {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    fn layout(&self) {
        let scale = self.core.window().map_or(1.0, |w| w.scale());
        let geometry = self.core.geometry();
        let width = geometry.width;
        let height = geometry.height;
        let left = snapped_sidebar_width(self.sidebar_width.get(), scale);
        self.sidebar.core().set_geometry(RectF::new(0.0, 0.0, left, height));
        self.divider.set_sidebar_width(left);
        self.divider.core().set_geometry(RectF::new(
            left - SidebarDivider::WIDTH / 2.0,
            0.0,
            SidebarDivider::WIDTH,
            height,
        ));
        self.bar.core().request_layout();
        let page_width = (width - left).max(0.0);
        self.pages.core().set_geometry(RectF::new(left, 0.0, page_width, height));
        for page in self.pages.core().children() {
            page.core().set_geometry(RectF::new(0.0, 0.0, page_width, height));
        }
        if let Some(backdrop) = self.backdrop.borrow().as_ref() {
            backdrop.core().set_geometry(RectF::new(left, 0.0, page_width, SettingsWindow::HEADER_HEIGHT));
        }
        self.header.core().set_geometry(RectF::new(0.0, 0.0, width, SettingsWindow::HEADER_HEIGHT));
        let handler = self.on_layout.borrow().clone();
        if let Some(handler) = handler {
            handler();
        }
    }
}

struct Inner {
    window: Window,
    root: Rc<SettingsRoot>,
    sidebar: Rc<Sidebar>,
    back: Rc<HeaderButton>,
    forward: Rc<HeaderButton>,
    title: Rc<Label>,
    page: RefCell<Option<Rc<Page>>>,
    available: RefCell<Vec<&'static str>>,
    unanswered: RefCell<Vec<&'static str>>,
    watches: RefCell<Vec<AvailabilityWatch>>,
    reveal_timer: Timer,
    revealed: Cell<bool>,
    history: RefCell<History>,
    pending_page: RefCell<String>,
    pending_wifi_join: RefCell<String>,
    active_changed: Signal<()>,
    revealed_changed: Signal<()>,
    sub_page_availability_changed: Signal<()>,
    wifi_join_requested: Signal<()>,
    _subscriptions: RefCell<Vec<Subscription>>,
}

/// The settings window. Cheap to clone.
#[derive(Clone)]
pub struct SettingsWindow(Rc<Inner>);

impl SettingsWindow {
    pub const HEADER_HEIGHT: f64 = 40.0;

    pub fn new() -> SettingsWindow {
        let window = Window::new();
        window.set_title(&tr("Settings"));
        window.resize(SizeF::new(882.0, 600.0));
        // Half of a 1280-wide screen, so the window can be split beside another.
        window.set_minimum_size(SizeF::new(640.0, 500.0));
        window.set_restores_size("main");

        let root = SettingsRoot::new();
        let sidebar = root.sidebar.clone();
        let back = root.bar.navigation.back().clone();
        let forward = root.bar.navigation.forward().clone();
        let title = root.bar.title.clone();
        window.set_content_view(root.clone());

        let reveal_timer = Timer::new();
        reveal_timer.set_single_shot(true);

        let inner = Rc::new(Inner {
            window: window.clone(),
            root: root.clone(),
            sidebar: sidebar.clone(),
            back: back.clone(),
            forward: forward.clone(),
            title,
            page: RefCell::new(None),
            available: RefCell::new(Vec::new()),
            unanswered: RefCell::new(Vec::new()),
            watches: RefCell::new(Vec::new()),
            reveal_timer,
            revealed: Cell::new(false),
            history: RefCell::new(History::new()),
            pending_page: RefCell::new(String::new()),
            pending_wifi_join: RefCell::new(String::new()),
            active_changed: Signal::new(),
            revealed_changed: Signal::new(),
            sub_page_availability_changed: Signal::new(),
            wifi_join_requested: Signal::new(),
            _subscriptions: RefCell::new(Vec::new()),
        });
        *root.header.owner.borrow_mut() = Rc::downgrade(&inner);
        let this = SettingsWindow(inner.clone());

        let weak = Rc::downgrade(&inner);
        *root.on_layout.borrow_mut() = Some(Rc::new(move || {
            if let Some(inner) = weak.upgrade() {
                SettingsWindow(inner).update_background();
            }
        }));

        let weak = Rc::downgrade(&inner);
        back.set_on_clicked(move || {
            if let Some(inner) = weak.upgrade() {
                SettingsWindow(inner).go_back();
            }
        });
        let weak = Rc::downgrade(&inner);
        forward.set_on_clicked(move || {
            if let Some(inner) = weak.upgrade() {
                SettingsWindow(inner).go_forward();
            }
        });
        let weak = Rc::downgrade(&inner);
        sidebar.set_on_activated(move |page, root_page| {
            if let Some(inner) = weak.upgrade() {
                let win = SettingsWindow(inner);
                win.0.pending_page.borrow_mut().clear();
                win.navigate(page, root_page);
            }
        });

        let weak = Rc::downgrade(&inner);
        window.add_shortcut(ALT, keys::LEFT, move || {
            if let Some(inner) = weak.upgrade() {
                SettingsWindow(inner).go_back();
            }
        });
        let weak = Rc::downgrade(&inner);
        window.add_shortcut(ALT, keys::RIGHT, move || {
            if let Some(inner) = weak.upgrade() {
                SettingsWindow(inner).go_forward();
            }
        });
        let weak = Rc::downgrade(&inner);
        window.add_shortcut(NO_MODIFIER, BACK_KEY, move || {
            if let Some(inner) = weak.upgrade() {
                SettingsWindow(inner).go_back();
            }
        });
        let weak = Rc::downgrade(&inner);
        window.add_shortcut(NO_MODIFIER, FORWARD_KEY, move || {
            if let Some(inner) = weak.upgrade() {
                SettingsWindow(inner).go_forward();
            }
        });
        let weak = Rc::downgrade(&inner);
        window.add_shortcut(CONTROL, keys::letter('f'), move || {
            if let Some(inner) = weak.upgrade() {
                inner.sidebar.focus_search();
            }
        });

        let mut subscriptions = Vec::new();
        let weak = Rc::downgrade(&inner);
        subscriptions.push(window.states_changed().connect(move |_| {
            if let Some(inner) = weak.upgrade() {
                SettingsWindow(inner.clone()).update_background();
                inner.root.core().request_layout();
                inner.root.core().request_paint();
            }
        }));
        let weak = Rc::downgrade(&inner);
        subscriptions.push(window.active_changed().connect(move |_| {
            if let Some(inner) = weak.upgrade() {
                SettingsWindow(inner.clone()).update_background();
                // Views colour their text by it as they lay out.
                inner.window.request_layout();
                inner.root.core().request_paint();
                inner.active_changed.emit(&());
            }
        }));
        // A press anywhere outside the search field takes the focus off it.
        let weak = Rc::downgrade(&inner);
        window.set_on_pointer_pressed(move |position, _| {
            if let Some(inner) = weak.upgrade() {
                inner.sidebar.release_search(position);
            }
        });
        if let Some(app) = Application::instance() {
            let weak = Rc::downgrade(&inner);
            subscriptions.push(app.language_changed().connect(move |_| {
                if let Some(inner) = weak.upgrade() {
                    SettingsWindow(inner).retranslate();
                }
            }));
        }
        *inner._subscriptions.borrow_mut() = subscriptions;

        for page in pages() {
            let sidebar_page = page.group != 0;
            if sidebar_page && page.initially_available {
                inner.available.borrow_mut().push(page.id);
            }
            let Some(watch_factory) = registration_for(page.id).and_then(|reg| reg.watch_availability) else {
                continue;
            };
            inner.unanswered.borrow_mut().push(page.id);
            let id = page.id;
            let weak = Rc::downgrade(&inner);
            let watch = watch_factory(
                &this,
                Box::new(move |available| {
                    let Some(inner) = weak.upgrade() else { return };
                    let win = SettingsWindow(inner);
                    if let Some(info) = find_page(id) {
                        win.0.unanswered.borrow_mut().retain(|item| *item != id);
                        win.set_available(info, available);
                        if !win.0.revealed.get() && win.is_ready() {
                            win.reveal();
                        }
                    }
                }),
            );
            inner.watches.borrow_mut().push(watch);
        }

        this.update_sidebar();
        this.switch_to_index(0);

        // A service that never answers holds the window no longer than this.
        let weak = Rc::downgrade(&inner);
        inner.reveal_timer.set_on_timeout(move || {
            if let Some(inner) = weak.upgrade() {
                SettingsWindow(inner).reveal();
            }
        });
        inner.reveal_timer.start_with(Duration::from_millis(500));

        this
    }

    /// Where the window reads and writes `Sidebar/width`; tests point it at
    /// a temporary file.
    pub fn set_config_path(path: &str) {
        CONFIG_PATH.with(|current| *current.borrow_mut() = path.to_owned());
    }

    pub fn window(&self) -> &Window {
        &self.0.window
    }

    pub fn is_active(&self) -> bool {
        self.0.window.is_active()
    }

    pub fn is_ready(&self) -> bool {
        self.0.unanswered.borrow().is_empty()
    }

    pub fn reveal(&self) {
        if self.0.revealed.replace(true) {
            return;
        }
        self.0.reveal_timer.stop();
        self.0.window.show();
        self.0.revealed_changed.emit(&());
    }

    pub fn is_revealed(&self) -> bool {
        self.0.revealed.get()
    }

    pub fn current_page(&self) -> Option<Rc<Page>> {
        self.0.page.borrow().clone()
    }

    pub fn active_changed(&self) -> &Signal<()> {
        &self.0.active_changed
    }

    pub fn revealed_changed(&self) -> &Signal<()> {
        &self.0.revealed_changed
    }

    pub fn sub_page_availability_changed(&self) -> &Signal<()> {
        &self.0.sub_page_availability_changed
    }

    pub fn wifi_join_requested(&self) -> &Signal<()> {
        &self.0.wifi_join_requested
    }

    pub fn switch_to_index(&self, index: usize) {
        let entries = self.0.sidebar.entries();
        let Some(entry) = entries.get(index) else { return };
        self.0.pending_page.borrow_mut().clear();
        self.navigate(entry.id, entry.id);
    }

    pub fn switch_to_page(&self, name: &str, activation_token: &str) {
        if let Some(page) = find_by_name(name) {
            // Entries that come with hardware may join the sidebar after the request.
            let pending = if !page.initially_available && !self.is_in_sidebar(page.id) {
                page.id.to_owned()
            } else {
                String::new()
            };
            *self.0.pending_page.borrow_mut() = pending;
            if page.group == 0 {
                // A sub page opens under its sidebar page, as if reached from there.
                if self.is_in_sidebar(page.parent_id) {
                    self.0.pending_page.borrow_mut().clear();
                    self.navigate(page.id, page.parent_id);
                }
            } else if self.is_in_sidebar(page.id) {
                self.0.pending_page.borrow_mut().clear();
                self.navigate(page.id, page.id);
            }
        }
        // A minimized window is shown again.
        if self.0.revealed.get() {
            if activation_token.is_empty() {
                self.0.window.activate();
            } else {
                self.0.window.activate_with_token(activation_token);
            }
        }
    }

    pub fn join_wifi(&self, access_point: &str, activation_token: &str) {
        *self.0.pending_wifi_join.borrow_mut() = access_point.to_owned();
        self.switch_to_page("wlan", activation_token);
        self.0.wifi_join_requested.emit(&());
    }

    pub fn take_pending_wifi_join(&self) -> String {
        std::mem::take(&mut *self.0.pending_wifi_join.borrow_mut())
    }

    pub fn is_sub_page_available(&self, id: &str) -> bool {
        self.0.sidebar.is_sub_page_available(id)
    }

    pub fn push_page(&self, id: &str) {
        let root = self.0.history.borrow().current_root().map(str::to_owned);
        if let Some(root) = root {
            self.navigate(id, &root);
        }
    }

    pub fn can_go_back(&self) -> bool {
        self.0.history.borrow().can_go_back(|id| self.is_in_sidebar(id))
    }

    pub fn can_go_forward(&self) -> bool {
        self.0.history.borrow().can_go_forward(|id| self.is_in_sidebar(id))
    }

    pub fn go_back(&self) {
        let index = self.0.history.borrow().step(-1, |id| self.is_in_sidebar(id));
        if let Some(index) = index {
            self.show_history_entry(index);
        }
    }

    pub fn go_forward(&self) {
        let index = self.0.history.borrow().step(1, |id| self.is_in_sidebar(id));
        if let Some(index) = index {
            self.show_history_entry(index);
        }
    }

    fn set_available(&self, page: &'static PageInfo, available: bool) {
        if page.group == 0 {
            self.0.sidebar.set_sub_page_available(page.id, available);
            self.0.sub_page_availability_changed.emit(&());
            return;
        }
        {
            let mut list = self.0.available.borrow_mut();
            let present = list.contains(&page.id);
            if present == available {
                return;
            }
            if available {
                list.push(page.id);
            } else {
                list.retain(|item| *item != page.id);
            }
        }
        let current_removed = !available && self.0.history.borrow().current_root() == Some(page.id);
        self.update_sidebar();
        if current_removed {
            self.switch_to_index(0);
        } else if available && *self.0.pending_page.borrow() == page.id {
            self.switch_to_page(page.id, "");
        }
        self.update_header();
    }

    fn update_sidebar(&self) {
        let available = self.0.available.borrow();
        let entries: Vec<&'static PageInfo> =
            pages().iter().filter(|page| page.group != 0 && available.contains(&page.id)).collect();
        drop(available);
        self.0.sidebar.set_entries(entries);
    }

    fn is_in_sidebar(&self, id: &str) -> bool {
        self.0.sidebar.entries().iter().any(|page| page.id == id)
    }

    fn navigate(&self, page: &str, root_page: &str) {
        let moved = self.0.history.borrow_mut().navigate(page, root_page);
        if !moved {
            return;
        }
        let index = self.0.history.borrow().len() - 1;
        self.show_history_entry(index);
    }

    fn show_history_entry(&self, index: usize) {
        let entry = self.0.history.borrow_mut().show(index).clone();
        let info = find_page(&entry.page);
        let page = info
            .and_then(|info| registration_for(info.id))
            .and_then(|reg| reg.create)
            .map(|create| create(self))
            .unwrap_or_else(|| {
                let title = info.map_or_else(|| entry.page.clone(), |info| tr(info.title));
                Page::pending(self.clone(), &title)
            });
        page.core().set_name(&format!("page:{}", entry.page));
        *self.0.page.borrow_mut() = Some(page.clone());
        self.0.root.set_page(page);
        self.0.sidebar.set_current(&entry.page, &entry.root_page);
        self.update_header();
    }

    fn retranslate(&self) {
        self.0.window.set_title(&tr("Settings"));
        self.0.sidebar.retranslate();
        let current_index = self.0.history.borrow().current().and_then(|_| {
            // Re-show the current history entry so the page is rebuilt in the new language.
            let history = self.0.history.borrow();
            let back = history.step(-1, |_| true).map_or(0, |i| i + 1);
            Some(back)
        });
        if let Some(index) = current_index {
            self.show_history_entry(index);
        } else {
            self.update_header();
        }
    }

    fn update_header(&self) {
        self.0.back.core().set_enabled(self.can_go_back());
        self.0.forward.core().set_enabled(self.can_go_forward());
        let title = self.0.page.borrow().as_ref().map_or_else(String::new, |p| p.title().to_owned());
        self.0.title.set_text(&title);
    }

    fn update_background(&self) {
        let (background, radius) = Theme::with(|theme| (theme.background, theme.window_radius));
        let active = self.0.window.is_active();
        self.0.window.set_background_color(Some(ColorRecipe::from(if active {
            ColorId::TRANSLUCENT_WINDOW_BACKGROUND
        } else {
            ColorId::TRANSLUCENT_WINDOW_BACKGROUND_INACTIVE
        })));
        self.0.root.backdrop_base.set(background);
        if let Some(backdrop) = self.0.root.backdrop.borrow().as_ref() {
            backdrop.set_base_color(Some(ColorRecipe::from(background)));
        }
        let size = self.0.window.size();
        let sidebar_width = self.0.sidebar.core().geometry().width;
        let left = if sidebar_width > 0.0 { sidebar_width } else { self.0.root.sidebar_width.get() };
        // Extend past the sidebar divider by the corner radius so the opaque
        // content pane hides the right rounded corners cleanly.
        self.0.window.set_background_blur(RectF::new(0.0, 0.0, size.width.min(left + radius), size.height), radius);
    }
}
