// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The window's left column: its title, a search field, and the pages in
//! groups. Typing lists matching pages, sub pages included, in place of the
//! groups; Up and Down move through them, Return opens one, Escape clears
//! the search.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use danphe_base::i18n::tr;
use danphe_ui::colors::{ColorId, ColorRecipe, color};
use danphe_ui::event::{FocusReason, KeyEvent, MouseButton, PointerEvent};
use danphe_ui::painter::{Painter, RoundedShape, theme_corners};
use danphe_ui::text::Elide;
use danphe_ui::view::{downcast, new_view_cyclic};
use danphe_ui::{Color, Label, PointF, RectF, ScrollView, SearchField, SizeF, Theme, View, ViewCore, keys, new_view};

use super::settings_window::SettingsWindow;
use crate::metrics;
use crate::pagelist::{PageInfo, pages};
use crate::widgets::colors::{SIDEBAR_BACKGROUND, SIDEBAR_ITEM_CURRENT, SIDEBAR_SEARCH};
use crate::widgets::row_icon::RowIcon;
use crate::widgets::search_field;

const SEARCH_HEIGHT: f64 = 28.0;
const TITLE_POINT_SIZE: f64 = 12.0;
const ITEM_POINT_SIZE: f64 = 8.0;
const ICON_TILE: f64 = 24.0;

fn window_active(core: &ViewCore) -> bool {
    core.window().is_none_or(|window| window.is_active())
}

/// One entry: its tile and title, with the press and current backgrounds.
struct SidebarItem {
    core: ViewCore,
    icon: Rc<RowIcon>,
    title: Rc<Label>,
    current: Cell<bool>,
    pressed: Cell<bool>,
    on_clicked: RefCell<Option<Rc<dyn Fn()>>>,
}

impl SidebarItem {
    fn new(page: &'static PageInfo) -> Rc<SidebarItem> {
        let icon = RowIcon::new(page.icon, Color::rgb(page.icon_color));
        let title = Label::new(&tr(page.title));
        title.set_font_size(metrics::points(ITEM_POINT_SIZE));
        title.set_vertically_centered(true);
        let item = new_view(|core| SidebarItem {
            core,
            icon: icon.clone(),
            title: title.clone(),
            current: Cell::new(false),
            pressed: Cell::new(false),
            on_clicked: RefCell::new(None),
        });
        item.core.add_child(icon);
        item.core.add_child(title);
        item
    }

    fn set_current(&self, current: bool) {
        if current == self.current.get() {
            return;
        }
        self.current.set(current);
        self.core.request_paint();
    }

    fn set_on_clicked(&self, handler: impl Fn() + 'static) {
        *self.on_clicked.borrow_mut() = Some(Rc::new(handler));
    }
}

impl View for SidebarItem {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    fn accepts_pointer(&self) -> bool {
        true
    }

    fn layout(&self) {
        let (text, grey) = Theme::with(|theme| (theme.text, theme.disabled_text));
        let geometry = self.core.geometry();
        let height = geometry.height;
        self.icon.core().set_geometry(RectF::new(
            metrics::SIDEBAR_ITEM_PADDING,
            (height - ICON_TILE) / 2.0,
            ICON_TILE,
            ICON_TILE,
        ));
        let x = metrics::SIDEBAR_ITEM_PADDING + ICON_TILE + metrics::S;
        self.title.core().set_geometry(RectF::new(x, 0.0, (geometry.width - x).max(0.0), height));
        // 8pt text reads lighter than its colour, so the inactive grey leans
        // towards the text colour.
        let weight = 0.35 * text.a as f64 / 255.0;
        let tint = |from: u8, to: u8| (from as f64 + (to as f64 - from as f64) * weight).round() as u8;
        let active_color = if window_active(&self.core) {
            text
        } else {
            Color { r: tint(grey.r, text.r), g: tint(grey.g, text.g), b: tint(grey.b, text.b), a: grey.a }
        };
        self.title.set_color(Some(ColorRecipe::from(active_color)));
    }

    fn paint(&self, painter: &mut Painter) {
        let (radius, text) = Theme::with(|theme| (theme.medium_radius, theme.text));
        let rect = self.core.local_rect();
        let shape = RoundedShape::new(radius, 0.0, theme_corners());
        // The current entry carries the list's highlight under its own fill.
        if self.current.get() {
            painter.draw_rounded_rect(rect, shape, text.with_alpha(0.05), 0.0, Color::TRANSPARENT);
        }
        if self.pressed.get() || self.current.get() {
            let fill = if self.pressed.get() { color(ColorId::ITEM_PRESSED) } else { color(SIDEBAR_ITEM_CURRENT) };
            painter.draw_rounded_rect(rect, shape, fill, 0.0, Color::TRANSPARENT);
        }
    }

    fn pointer_press(&self, event: &PointerEvent) {
        if event.button != MouseButton::Left {
            return;
        }
        self.pressed.set(true);
        self.core.request_paint();
    }

    fn pointer_release(&self, event: &PointerEvent) {
        if !self.pressed.replace(false) {
            return;
        }
        self.core.request_paint();
        if self.core.local_rect().contains(event.position) {
            let handler = self.on_clicked.borrow().clone();
            if let Some(handler) = handler {
                handler();
            }
        }
    }
}

/// The space that sets a group's entries apart from the previous ones.
struct SidebarGap {
    core: ViewCore,
    height: f64,
}

impl SidebarGap {
    fn new(height: f64) -> Rc<SidebarGap> {
        new_view(|core| SidebarGap { core, height })
    }
}

impl View for SidebarGap {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    fn size_hint(&self) -> SizeF {
        SizeF::new(0.0, self.height)
    }
}

#[derive(Clone, Copy)]
struct ListEntry {
    page: &'static PageInfo,
    root_page: &'static PageInfo,
}

/// The entries of the sidebar or of a search, by group: a gap sets each
/// group apart, and the spacing runs between entries.
struct SidebarList {
    core: ViewCore,
    this: Weak<SidebarList>,
    name_prefix: RefCell<String>,
    reveal_in: RefCell<Option<Weak<ScrollView>>>,
    entries: RefCell<Vec<ListEntry>>,
    items: RefCell<Vec<Rc<SidebarItem>>>,
    current: Cell<i32>,
    on_clicked: RefCell<Option<Rc<dyn Fn(usize)>>>,
}

impl SidebarList {
    fn new(prefix: &str) -> Rc<SidebarList> {
        new_view_cyclic(|core, this| SidebarList {
            core,
            this: this.clone(),
            name_prefix: RefCell::new(prefix.to_owned()),
            reveal_in: RefCell::new(None),
            entries: RefCell::new(Vec::new()),
            items: RefCell::new(Vec::new()),
            current: Cell::new(-1),
            on_clicked: RefCell::new(None),
        })
    }

    fn set_on_clicked(&self, handler: impl Fn(usize) + 'static) {
        *self.on_clicked.borrow_mut() = Some(Rc::new(handler));
    }

    fn set_entries(&self, entries: Vec<ListEntry>) {
        for child in self.core.children() {
            self.core.take_child(&child);
        }
        let mut items = Vec::with_capacity(entries.len());
        let prefix = self.name_prefix.borrow().clone();
        let mut group = 0;
        for (i, entry) in entries.iter().enumerate() {
            if i == 0 || entry.root_page.group != group {
                group = entry.root_page.group;
                let height = if i == 0 { metrics::SIDEBAR_MARGIN } else { metrics::SIDEBAR_GROUP_SPACING };
                self.core.add_child(SidebarGap::new(height));
            }
            let item = SidebarItem::new(entry.page);
            item.core().set_name(&format!("{prefix}{}", entry.page.id));
            let weak = self.this.clone();
            item.set_on_clicked(move || {
                let Some(list) = weak.upgrade() else { return };
                let handler = list.on_clicked.borrow().clone();
                if let Some(handler) = handler {
                    handler(i);
                }
            });
            self.core.add_child(item.clone());
            items.push(item);
        }
        *self.entries.borrow_mut() = entries;
        *self.items.borrow_mut() = items;
        self.set_current_index(self.current.get());
        self.core.request_layout();
    }

    /// Scrolls the current entry into view at the next layout, with the
    /// list's bottom margin below it.
    fn reveal_current(&self, scroll: &Rc<ScrollView>) {
        *self.reveal_in.borrow_mut() = Some(Rc::downgrade(scroll));
        self.core.request_layout();
    }

    fn set_current_index(&self, index: i32) {
        self.current.set(index);
        for (i, item) in self.items.borrow().iter().enumerate() {
            item.set_current(i as i32 == index);
        }
    }

    fn current_index(&self) -> i32 {
        self.current.get()
    }

    fn item_rect(&self, index: i32) -> RectF {
        if index < 0 {
            return RectF::default();
        }
        self.items.borrow().get(index as usize).map_or_else(RectF::default, |item| item.core().geometry())
    }

    // The content height; places the children when `place` is true.
    fn measure(&self, place: bool) -> f64 {
        let width = self.core.geometry().width - 2.0 * metrics::SIDEBAR_MARGIN;
        let mut y = 0.0;
        let mut first = true;
        for child in self.core.children() {
            let gap = downcast::<SidebarGap>(&child).is_some();
            if !gap && !first {
                y += metrics::SIDEBAR_ITEM_SPACING;
            }
            let height = if gap { child.size_hint().height } else { metrics::SIDEBAR_ITEM_HEIGHT };
            if place {
                child.core().set_geometry(RectF::new(metrics::SIDEBAR_MARGIN, y, width, height));
            }
            y += height;
            if !gap {
                first = false;
            }
        }
        y + metrics::SIDEBAR_MARGIN
    }
}

impl View for SidebarList {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    fn size_hint(&self) -> SizeF {
        SizeF::new(0.0, self.measure(false))
    }

    fn height_for_width(&self, _width: f64) -> f64 {
        self.measure(false)
    }

    fn layout(&self) {
        self.measure(true);
        if let Some(scroll) = self.reveal_in.borrow_mut().take().and_then(|weak| weak.upgrade()) {
            let current = self.current.get();
            if current >= 0 {
                if let Some(item) = self.items.borrow().get(current as usize) {
                    let rect = item.core().geometry();
                    scroll.ensure_visible(RectF::new(rect.x, rect.y, rect.width, rect.height + metrics::SIDEBAR_MARGIN));
                }
            }
        }
    }
}

fn trimmed(text: &str) -> &str {
    text.trim_matches([' ', '\t', '\n'])
}

/// Case-folds Unicode text for search (including Kelvin sign and sharp s).
fn fold_case(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            'ß' | 'ẞ' => out.push_str("ss"),
            _ => {
                for lower in ch.to_lowercase() {
                    out.push(lower);
                }
            }
        }
    }
    out
}

fn without_hyphens(text: &str) -> String {
    text.chars().filter(|&c| c != '-').collect()
}

/// Chinese, Japanese and Korean put no spaces between words, so their words
/// match anywhere.
fn is_cjk(word: &str) -> bool {
    word.chars().any(|ch| {
        let code = ch as u32;
        (0x3040..=0x30ff).contains(&code)
            || (0x3400..=0x9fff).contains(&code)
            || (0xac00..=0xd7af).contains(&code)
    })
}

/// Each word of the query must match the title or a keyword.
/// Latin words match from their start, so "fo" finds Fonts but not Performance.
fn matches(words: &[String], fields: &[String]) -> bool {
    let joined = fields.iter().filter(|f| !f.is_empty()).cloned().collect::<Vec<_>>().join(" ");
    let lowered: String = fold_case(&joined)
        .chars()
        .map(|c| if matches!(c, ',' | '&' | '(' | ')') { ' ' } else { c })
        .collect();
    let spaced = lowered.replace('-', " ");
    let haystack = format!(" {spaced} {}", without_hyphens(&lowered));
    words.iter().all(|word| {
        if is_cjk(word) {
            haystack.contains(word.as_str())
        } else {
            haystack.contains(&format!(" {word}"))
        }
    })
}

fn query_words(query: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut word = String::new();
    for c in without_hyphens(&fold_case(query)).chars() {
        if matches!(c, ' ' | '\t' | '\n' | ',' | '&' | '(' | ')') {
            if !word.is_empty() {
                words.push(std::mem::take(&mut word));
            }
        } else {
            word.push(c);
        }
    }
    if !word.is_empty() {
        words.push(word);
    }
    words
}

pub struct Sidebar {
    core: ViewCore,
    this: Weak<Sidebar>,
    entries: RefCell<Vec<&'static PageInfo>>,
    unavailable_sub_pages: RefCell<Vec<String>>,
    results: RefCell<Vec<ListEntry>>,
    current_result: Cell<i32>,
    current_page: RefCell<String>,
    current_root_page: RefCell<String>,
    title: Rc<Label>,
    search: Rc<SearchField>,
    list_scroll: Rc<ScrollView>,
    list: Rc<SidebarList>,
    results_scroll: Rc<ScrollView>,
    results_list: Rc<SidebarList>,
    no_results: Rc<Label>,
    on_activated: RefCell<Option<Rc<dyn Fn(&str, &str)>>>,
}

impl Sidebar {
    pub fn new() -> Rc<Sidebar> {
        let title = Label::new(&tr("Settings"));
        title.set_font_size(metrics::points(TITLE_POINT_SIZE));
        title.set_vertically_centered(true);
        // Never shown: the window buttons take its line, and the header's title
        // follows its baseline.
        title.core().set_visible(false);

        let search = search_field::new();
        search.core().set_name("sidebar:search");
        search.set_fill(Some(ColorRecipe::from(SIDEBAR_SEARCH)));

        let list_scroll = ScrollView::new();
        list_scroll.core().set_name("sidebar:list");
        let list = list_scroll.set_content(SidebarList::new("sidebar:"));

        let results_scroll = ScrollView::new();
        results_scroll.core().set_visible(false);
        let results_list = results_scroll.set_content(SidebarList::new("result:"));

        let no_results = Label::new(&tr("No results"));
        no_results.set_elide(Elide::None);
        no_results.core().set_visible(false);

        let sidebar = new_view_cyclic(|core, this| Sidebar {
            core,
            this: this.clone(),
            entries: RefCell::new(Vec::new()),
            unavailable_sub_pages: RefCell::new(Vec::new()),
            results: RefCell::new(Vec::new()),
            current_result: Cell::new(-1),
            current_page: RefCell::new(String::new()),
            current_root_page: RefCell::new(String::new()),
            title: title.clone(),
            search: search.clone(),
            list_scroll: list_scroll.clone(),
            list: list.clone(),
            results_scroll: results_scroll.clone(),
            results_list: results_list.clone(),
            no_results: no_results.clone(),
            on_activated: RefCell::new(None),
        });
        sidebar.core.add_child(title);
        sidebar.core.add_child(search.clone());
        sidebar.core.add_child(list_scroll);
        sidebar.core.add_child(results_scroll);
        sidebar.core.add_child(no_results);

        let weak = sidebar.this.clone();
        search.field().set_on_text_changed(move || {
            if let Some(sidebar) = weak.upgrade() {
                sidebar.update_results();
            }
        });
        let weak = sidebar.this.clone();
        search.field().set_on_accepted(move || {
            if let Some(sidebar) = weak.upgrade() {
                if sidebar.is_searching() && sidebar.current_result.get() >= 0 {
                    sidebar.open_result(sidebar.current_result.get());
                }
            }
        });
        let weak = sidebar.this.clone();
        list.set_on_clicked(move |index| {
            let Some(sidebar) = weak.upgrade() else { return };
            let entry = sidebar.list.entries.borrow().get(index).copied();
            if let Some(entry) = entry {
                let handler = sidebar.on_activated.borrow().clone();
                if let Some(handler) = handler {
                    handler(entry.page.id, entry.root_page.id);
                }
            }
        });
        let weak = sidebar.this.clone();
        results_list.set_on_clicked(move |index| {
            if let Some(sidebar) = weak.upgrade() {
                sidebar.open_result(index as i32);
            }
        });
        sidebar
    }

    pub fn set_on_activated(&self, handler: impl Fn(&str, &str) + 'static) {
        *self.on_activated.borrow_mut() = Some(Rc::new(handler));
    }

    /// The sidebar pages shown, in order.
    pub fn set_entries(&self, entries: Vec<&'static PageInfo>) {
        let list: Vec<ListEntry> = entries.iter().map(|&page| ListEntry { page, root_page: page }).collect();
        *self.entries.borrow_mut() = entries;
        self.list.set_entries(list);
        let page = self.current_page.borrow().clone();
        let root = self.current_root_page.borrow().clone();
        self.set_current(&page, &root);
        if self.is_searching() {
            self.update_results();
        }
    }

    /// Takes its text again after the session language changed.
    pub fn retranslate(&self) {
        self.title.set_text(&tr("Settings"));
        self.search.field().set_placeholder(&tr("Search"));
        self.no_results.set_text(&tr("No results"));
        let entries = self.entries.borrow().clone();
        self.set_entries(entries);
    }

    pub fn entries(&self) -> Vec<&'static PageInfo> {
        self.entries.borrow().clone()
    }

    /// Sub pages whose entry is unavailable stay out of search results.
    pub fn set_sub_page_available(&self, id: &str, available: bool) {
        let mut unavailable = self.unavailable_sub_pages.borrow_mut();
        if available {
            unavailable.retain(|item| item != id);
        } else if !unavailable.iter().any(|item| item == id) {
            unavailable.push(id.to_owned());
        }
        drop(unavailable);
        if self.is_searching() {
            self.update_results();
        }
    }

    pub fn is_sub_page_available(&self, id: &str) -> bool {
        !self.unavailable_sub_pages.borrow().iter().any(|item| item == id)
    }

    /// The page shown, and the sidebar page it belongs to.
    pub fn set_current(&self, page: &str, root_page: &str) {
        *self.current_page.borrow_mut() = page.to_owned();
        *self.current_root_page.borrow_mut() = root_page.to_owned();
        let index = self
            .entries
            .borrow()
            .iter()
            .position(|entry| entry.id == root_page)
            .map_or(-1, |i| i as i32);
        if index != self.list.current_index() {
            self.list.reveal_current(&self.list_scroll);
        }
        self.list.set_current_index(index);
        if self.is_searching() {
            // Back, Forward and hardware changes move the page without a click in the results.
            let found = self
                .results
                .borrow()
                .iter()
                .position(|result| result.page.id == page)
                .map_or(-1, |i| i as i32);
            self.current_result.set(found);
            self.results_list.set_current_index(found);
        }
    }

    pub fn focus_search(&self) {
        self.search.field().core().set_focus(FocusReason::Keyboard);
        self.search.field().select_all();
    }

    pub fn is_searching(&self) -> bool {
        !trimmed(&self.search.field().text()).is_empty()
    }

    /// A press at this point of the window, outside the search field, takes
    /// the focus off it.
    pub fn release_search(&self, window_position: PointF) {
        if self.search.has_focus()
            && !self.search.core().local_rect().contains(self.search.core().map_from_window(window_position))
        {
            if let Some(content) = self.search.core().window().and_then(|w| w.content_view()) {
                content.core().set_focus(FocusReason::Other);
            }
        }
    }

    pub fn title_label(&self) -> &Rc<Label> {
        &self.title
    }

    fn update_results(&self) {
        let searching = self.is_searching();
        self.list_scroll.core().set_visible(!searching);
        self.results_scroll.core().set_visible(searching);
        let mut results = Vec::new();
        if searching {
            let words = query_words(&self.search.field().text());
            let entries = self.entries.borrow().clone();
            let unavailable = self.unavailable_sub_pages.borrow().clone();
            for entry in entries {
                if matches(&words, &[tr(entry.title), tr(entry.keywords)]) {
                    results.push(ListEntry { page: entry, root_page: entry });
                }
                for sub in pages() {
                    if sub.parent_id != entry.id
                        || unavailable.iter().any(|id| id == sub.id)
                        || !matches(&words, &[tr(sub.title), tr(entry.title), tr(sub.keywords)])
                    {
                        continue;
                    }
                    results.push(ListEntry { page: sub, root_page: entry });
                }
            }
        }
        let current_page = self.current_page.borrow().clone();
        let mut current = if results.is_empty() { -1 } else { 0 };
        for (i, result) in results.iter().enumerate() {
            if result.page.id == current_page {
                current = i as i32;
            }
        }
        let empty = results.is_empty();
        self.results_list.set_entries(results.clone());
        *self.results.borrow_mut() = results;
        self.current_result.set(current);
        self.results_list.set_current_index(current);
        self.no_results.core().set_visible(searching && empty);
        self.core.request_layout();
    }

    fn open_result(&self, index: i32) {
        let entry = if index >= 0 { self.results.borrow().get(index as usize).copied() } else { None };
        let Some(entry) = entry else { return };
        self.current_result.set(index);
        self.results_list.set_current_index(index);
        let handler = self.on_activated.borrow().clone();
        if let Some(handler) = handler {
            handler(entry.page.id, entry.root_page.id);
        }
    }
}

impl View for Sidebar {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    fn size_hint(&self) -> SizeF {
        SizeF::new(metrics::SIDEBAR_WIDTH, 0.0)
    }

    fn key_press(&self, event: &KeyEvent) -> bool {
        if !self.search.has_focus() {
            return false;
        }
        let count = self.results.borrow().len() as i32;
        match event.key {
            keys::DOWN => {
                if count > 0 {
                    let next = (self.current_result.get() + 1).min(count - 1);
                    self.current_result.set(next);
                    self.results_list.set_current_index(next);
                    self.results_scroll.ensure_visible(self.results_list.item_rect(next));
                }
                true
            }
            keys::UP => {
                if count > 0 {
                    let next = (self.current_result.get() - 1).max(0);
                    self.current_result.set(next);
                    self.results_list.set_current_index(next);
                    self.results_scroll.ensure_visible(self.results_list.item_rect(next));
                }
                true
            }
            keys::ESCAPE => {
                if !self.search.field().text().is_empty() {
                    self.search.field().set_text("");
                } else if let Some(content) = self.search.core().window().and_then(|w| w.content_view()) {
                    content.core().set_focus(FocusReason::Other);
                }
                true
            }
            _ => false,
        }
    }

    fn layout(&self) {
        let (text, disabled_text, small_spacing) =
            Theme::with(|theme| (theme.text, theme.disabled_text, theme.small_spacing));
        let geometry = self.core.geometry();
        let width = geometry.width;
        let height = geometry.height;
        let active = window_active(&self.core);
        // The title's line: centred in the header height, pushed down by smallSpacing.
        let title_height = 40.0 + metrics::M;
        let title_left = metrics::SIDEBAR_MARGIN + metrics::SIDEBAR_ITEM_PADDING;
        self.title.set_color(Some(ColorRecipe::from(if active { text } else { disabled_text })));
        self.title.core().set_geometry(RectF::new(
            title_left,
            small_spacing,
            (width - 2.0 * title_left).max(0.0),
            title_height - small_spacing - metrics::M,
        ));
        let search_top = SettingsWindow::HEADER_HEIGHT + metrics::SIDEBAR_TOP_MARGIN;
        self.search.core().set_geometry(RectF::new(
            metrics::SIDEBAR_MARGIN,
            search_top,
            width - 2.0 * metrics::SIDEBAR_MARGIN,
            SEARCH_HEIGHT,
        ));
        let list_top = search_top + SEARCH_HEIGHT;
        self.list_scroll.core().set_geometry(RectF::new(0.0, list_top, width, height - list_top));
        self.results_scroll.core().set_geometry(RectF::new(0.0, list_top, width, height - list_top));
        self.no_results.set_color(Some(ColorRecipe::from(disabled_text)));
        let no_results = self.no_results.size_hint();
        self.no_results.core().set_geometry(RectF::new(
            ((width - no_results.width) / 2.0).round(),
            list_top + metrics::SIDEBAR_GROUP_SPACING,
            no_results.width,
            no_results.height,
        ));
    }

    fn paint(&self, painter: &mut Painter) {
        painter.fill_rect(self.core.local_rect(), color(SIDEBAR_BACKGROUND));

        // The header backdrop's hairline, down the edge: 0.5 px, below 2x a
        // device pixel with its alpha scaled to the same weight.
        let scale = painter.scale();
        let device_pixels = (0.5 * scale).round().max(1.0);
        let line_width = device_pixels / scale;
        let separator = color(ColorId::HEADER_SEPARATOR);
        let geometry = self.core.geometry();
        painter.draw_rounded_rect(
            RectF::new(geometry.width - line_width, 0.0, line_width, geometry.height),
            RoundedShape::new(0.0, 0.0, theme_corners()),
            separator.with_alpha(separator.a as f64 / 255.0 * 0.5 * scale / device_pixels),
            0.0,
            Color::TRANSPARENT,
        );
    }
}
