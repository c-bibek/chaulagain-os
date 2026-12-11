// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! One tab's folder, its model and its grid or list view, which runs up under
//! the window's bars.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use danphe_base::event_loop::post;
use danphe_base::i18n::{format, tr};
use danphe_base::thread_pool::{Job, run_in_thread};
use danphe_base::{Signal, Subscription, url};
use danphe_filemanager_core::folder_model::{FolderModel, FolderModelHost, Status};
use danphe_filemanager_core::mounts::MountsClient;
use danphe_filemanager_core::path_bar_model::path_crumbs;
use danphe_filemanager_core::preferences::{Preferences, view_method};
use danphe_ui::event::{ALT, CONTROL, KeyEvent, NO_MODIFIER, SHIFT};
use danphe_ui::header_backdrop::{Edge, HeaderBackdrop};
use danphe_ui::shortcut_convention::command_keys;
use danphe_ui::{Label, Painter, PointF, RectF, Theme, View, ViewCore, keys, new_view};

use super::folder_view::FolderView;
use super::grid_view::{ArrangedFolder, FolderGridView};
use super::icon_grid::centered_start;
use super::list_view::FolderListView;
use super::path_bar::Breadcrumbs;
use super::preview_client::PreviewClient;
use crate::style;

const SMALL_SPACING: f64 = 6.0;
const LARGE_SPACING: f64 = 12.0;

/// Where a page opens: its folder, what to select once it is listed, the
/// history of its tab and what to extract into it.
#[derive(Clone, Default)]
pub struct Start {
    pub url: String,
    pub selection: Vec<String>,
    pub back: Vec<String>,
    pub forward: Vec<String>,
    /// A local archive to extract into the folder once the page opens.
    pub extract: String,
    /// The folder's arrangement, when it was read already.
    pub arrangement: Option<Rc<ArrangedFolder>>,
}

impl Start {
    pub fn at(url: &str) -> Start {
        Start { url: url.to_owned(), ..Start::default() }
    }
}

/// The grid or the list of a page.
#[derive(Clone)]
pub enum PageView {
    Grid(Rc<FolderGridView>),
    List(Rc<FolderListView>),
}

impl PageView {
    pub fn folder_view(&self) -> &Rc<FolderView> {
        match self {
            PageView::Grid(grid) => grid.view(),
            PageView::List(list) => list.view(),
        }
    }
}

// Under search results, where the selected result is. A crumb opens its
// folder; the result's own crumb opens its folder with it selected. Presses
// on it do not reach the rows scrolling beneath.
struct SearchPathStrip {
    core: ViewCore,
    page: Weak<FolderPage>,
    crumbs: Rc<Breadcrumbs>,
    backdrop: RefCell<Option<Rc<HeaderBackdrop>>>,
    path: RefCell<String>,
}

impl SearchPathStrip {
    fn new(page: Weak<FolderPage>) -> Rc<SearchPathStrip> {
        let crumbs = Breadcrumbs::new(false);
        let strip = new_view(|core| SearchPathStrip {
            core,
            page,
            crumbs: crumbs.clone(),
            backdrop: RefCell::new(None),
            path: RefCell::new(String::new()),
        });
        strip.core.add_child(crumbs.clone());
        let weak = Rc::downgrade(&strip);
        crumbs.set_on_item_clicked(move |path| {
            let Some(strip) = weak.upgrade() else { return };
            let Some(page) = strip.page.upgrade() else { return };
            if path == *strip.path.borrow() {
                page.model.show_in_folder();
            } else {
                page.open_url(path);
            }
        });
        strip
    }

    fn set_backdrop(&self, view: &Rc<FolderView>) {
        let old = self.backdrop.borrow_mut().take();
        if let Some(old) = old {
            let as_view: Rc<dyn View> = old.clone();
            self.core.take_child(&as_view);
            post(move || drop(old));
        }
        let backdrop = HeaderBackdrop::new(view.scroll_view(), Edge::Bottom);
        backdrop.set_separator_visible(false);
        self.core.add_child(backdrop.clone());
        *self.backdrop.borrow_mut() = Some(backdrop);
        let crumbs: Rc<dyn View> = self.crumbs.clone();
        self.core.raise_child(&crumbs);
    }

    fn update(&self) {
        let Some(page) = self.page.upgrade() else { return };
        let path = page.model.selected_path();
        *self.path.borrow_mut() = path.clone();
        self.crumbs.set_crumbs(if path.is_empty() { Vec::new() } else { path_crumbs(&url::from_local_file(&path)).0 });
        self.crumbs.core().set_visible(!path.is_empty());
        self.core.request_layout();
    }
}

impl View for SearchPathStrip {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    fn accepts_pointer(&self) -> bool {
        true
    }

    fn layout(&self) {
        let rect = self.core.local_rect();
        if let Some(backdrop) = self.backdrop.borrow().as_ref() {
            backdrop.set_base_color(Some(Theme::current().second_background.into()));
            backdrop.core().set_geometry(rect);
        }
        // Crumb text then starts where the scope bar's label does.
        self.crumbs.core().set_geometry(RectF::new(
            SMALL_SPACING / 2.0,
            0.0,
            (rect.width - SMALL_SPACING / 2.0 - LARGE_SPACING).max(0.0),
            rect.height,
        ));
    }
}

pub struct FolderPage {
    core: ViewCore,
    this: Weak<FolderPage>,
    model: Rc<FolderModel>,
    preview: Rc<PreviewClient>,
    view: RefCell<Option<PageView>>,
    backdrop: RefCell<Option<Rc<HeaderBackdrop>>>,
    no_results: Rc<Label>,
    path_strip: RefCell<Option<Rc<SearchPathStrip>>>,
    header_height: Cell<f64>,
    view_method: Cell<i32>,
    pending_view_position: Cell<f64>,
    arrangement: RefCell<Option<Rc<ArrangedFolder>>>,
    // The folder whose arrangement was looked for.
    arrangement_url: RefCell<String>,
    arrangement_job: RefCell<Job>,
    subscriptions: RefCell<Vec<Subscription>>,
    on_open_in_new_tab: RefCell<Option<Rc<dyn Fn(&str)>>>,
    on_close_requested: RefCell<Option<Rc<dyn Fn()>>>,
    on_request_path_editor: RefCell<Option<Rc<dyn Fn()>>>,
    on_context_menu: RefCell<Option<Rc<dyn Fn(PointF)>>>,
    pub current_url_changed: Signal<()>,
    /// A disk image's folder as its .DS_Store arranges it, once read.
    pub arrangement_changed: Signal<()>,
}

impl FolderPage {
    pub fn new(host: Option<&Rc<dyn FolderModelHost>>, start: &Start) -> Rc<FolderPage> {
        let model = FolderModel::new(host, false);
        let no_results = Label::new(&tr("No Results"));
        let page = danphe_ui::view::new_view_cyclic(|core, this: &Weak<FolderPage>| FolderPage {
            core,
            this: this.clone(),
            model: model.clone(),
            preview: PreviewClient::new(None),
            view: RefCell::new(None),
            backdrop: RefCell::new(None),
            no_results: no_results.clone(),
            path_strip: RefCell::new(None),
            header_height: Cell::new(0.0),
            view_method: Cell::new(-1),
            pending_view_position: Cell::new(f64::NAN),
            arrangement: RefCell::new(None),
            arrangement_url: RefCell::new(String::new()),
            arrangement_job: RefCell::new(Job::default()),
            subscriptions: RefCell::new(Vec::new()),
            on_open_in_new_tab: RefCell::new(None),
            on_close_requested: RefCell::new(None),
            on_request_path_editor: RefCell::new(None),
            on_context_menu: RefCell::new(None),
            current_url_changed: Signal::new(),
            arrangement_changed: Signal::new(),
        });
        page.core.set_name("folderPage");
        page.core.set_clips_children(true);
        no_results.set_font_size(15.0 * 4.0 / 3.0);
        no_results.core().set_visible(false);
        page.core.add_child(no_results);

        let weak = page.this.clone();
        let apply_sort = {
            let weak = weak.clone();
            move || {
                let Some(page) = weak.upgrade() else { return };
                let preferences = Preferences::instance();
                let trash = page.model.is_trash();
                page.model.set_sort_mode(if trash { preferences.trash_sort_mode() } else { preferences.sort_mode() });
                page.model.set_sort_desc(if trash { preferences.trash_sort_desc() } else { preferences.sort_desc() });
            }
        };
        let mut subscriptions = Vec::new();
        subscriptions.push(Preferences::instance().changed.connect({
            let (weak, apply_sort) = (weak.clone(), apply_sort.clone());
            move |_| {
                let Some(page) = weak.upgrade() else { return };
                apply_sort();
                if page.wanted_view_method() != page.view_method.get() {
                    page.create_view();
                }
            }
        }));
        subscriptions.push(MountsClient::instance().mounts_changed.connect({
            let weak = weak.clone();
            move |_| {
                let Some(page) = weak.upgrade() else { return };
                // The window may open before the mount is listed.
                if page.arrangement.borrow().is_none() {
                    page.load_arrangement();
                }
            }
        }));
        subscriptions.push(model.url_changed.connect({
            let (weak, apply_sort) = (weak.clone(), apply_sort.clone());
            move |_| {
                let Some(page) = weak.upgrade() else { return };
                apply_sort();
                page.load_arrangement();
                if let Some(view) = page.folder_view() {
                    view.reset();
                    page.pending_view_position.set(page.model.view_position());
                    page.focus_view();
                }
                page.current_url_changed.fire();
            }
        }));
        subscriptions.push(model.about_to_leave_folder.connect({
            let weak = weak.clone();
            move |_| {
                let Some(page) = weak.upgrade() else { return };
                // Left again before the offset was reached: it still stands.
                if let Some(view) = page.folder_view() {
                    let pending = page.pending_view_position.get();
                    page.model.set_view_position(if pending.is_nan() { view.content_y() } else { pending });
                }
                page.pending_view_position.set(f64::NAN);
            }
        }));
        subscriptions.push(model.listing_completed.connect({
            let weak = weak.clone();
            move |_| {
                let Some(page) = weak.upgrade() else { return };
                page.restore_view_position(true);
                page.core.request_layout();
            }
        }));
        subscriptions.push(model.count_changed.connect({
            let weak = weak.clone();
            move |_| {
                let Some(page) = weak.upgrade() else { return };
                page.restore_view_position(false);
                page.core.request_layout();
            }
        }));
        // An item asked for, such as one shown in its folder, wins over the saved offset.
        subscriptions.push(model.scroll_to_item.connect({
            let weak = weak.clone();
            move |_| {
                if let Some(page) = weak.upgrade() {
                    page.pending_view_position.set(f64::NAN);
                }
            }
        }));
        // Not a new location: the path editor keeps the keys while the scope changes.
        subscriptions.push(model.search_changed.connect({
            let weak = weak.clone();
            move |_| {
                if let Some(page) = weak.upgrade() {
                    page.core.request_layout();
                }
            }
        }));
        subscriptions.push(model.open_tab_requested.connect({
            let weak = weak.clone();
            move |url| {
                let Some(page) = weak.upgrade() else { return };
                let handler = page.on_open_in_new_tab.borrow().clone();
                if let Some(handler) = handler {
                    handler(url);
                }
            }
        }));
        *page.subscriptions.borrow_mut() = subscriptions;

        // Read before the window opened, for its size.
        if let Some(arrangement) = start.arrangement.as_ref().filter(|arrangement| arrangement.url == start.url) {
            *page.arrangement.borrow_mut() = Some(arrangement.clone());
            *page.arrangement_url.borrow_mut() = start.url.clone();
        }
        page.create_view();

        model.set_url(&if start.url.is_empty() { FolderModel::resolve("~") } else { start.url.clone() });
        if !start.back.is_empty() || !start.forward.is_empty() {
            model.restore_history(&start.back, &start.forward);
        }
        if !start.selection.is_empty() {
            model.select_urls_when_listed(&start.selection);
        }
        if !start.extract.is_empty() {
            model.extract_archive(&start.extract);
        }
        apply_sort();
        page
    }

    pub fn model(&self) -> &Rc<FolderModel> {
        &self.model
    }

    pub fn page_view(&self) -> Option<PageView> {
        self.view.borrow().clone()
    }

    /// The folder view of the grid or the list.
    pub fn folder_view(&self) -> Option<Rc<FolderView>> {
        self.view.borrow().as_ref().map(|view| view.folder_view().clone())
    }

    /// The same, as the page's `view()` of the C++.
    pub fn view(&self) -> Rc<FolderView> {
        self.folder_view().expect("a page always has a view")
    }

    pub fn current_url(&self) -> String {
        self.model.url()
    }

    pub fn folder_name(&self) -> String {
        self.model.folder_name()
    }

    /// "Searching “…”" while searching, else the folder's name.
    pub fn tab_title(&self) -> String {
        let text = self.model.search_text();
        if !text.is_empty() {
            return format(&tr("Searching “{text}”"), &[("text", &text)]);
        }
        self.folder_name()
    }

    pub fn arrangement(&self) -> Option<Rc<ArrangedFolder>> {
        self.arrangement.borrow().clone()
    }

    pub fn set_on_open_in_new_tab(&self, handler: impl Fn(&str) + 'static) {
        *self.on_open_in_new_tab.borrow_mut() = Some(Rc::new(handler));
    }

    pub fn set_on_close_requested(&self, handler: impl Fn() + 'static) {
        *self.on_close_requested.borrow_mut() = Some(Rc::new(handler));
    }

    pub fn set_on_request_path_editor(&self, handler: impl Fn() + 'static) {
        *self.on_request_path_editor.borrow_mut() = Some(Rc::new(handler));
    }

    pub fn set_on_context_menu(&self, handler: impl Fn(PointF) + 'static) {
        *self.on_context_menu.borrow_mut() = Some(Rc::new(handler));
    }

    /// The preview follows this page while it is the window's current one.
    pub fn activate_preview(&self) {
        self.preview.activate();
    }

    /// The text in the language of now; the view, its scroll position and an
    /// open rename stay.
    pub fn retranslate(&self) {
        self.no_results.set_text(&tr("No Results"));
        self.model.retranslate();
        if let Some(view) = self.folder_view() {
            view.retranslate();
        }
        if let Some(strip) = self.path_strip.borrow().as_ref() {
            strip.update();
        }
        self.core.request_layout();
    }

    fn wanted_view_method(&self) -> i32 {
        if self.arrangement.borrow().is_some() { view_method::GRID } else { Preferences::instance().view_method() }
    }

    fn load_arrangement(&self) {
        let url = self.model.url();
        if url == *self.arrangement_url.borrow()
            && (self.arrangement.borrow().is_some() || self.arrangement_job.borrow().is_pending())
        {
            return;
        }
        *self.arrangement_url.borrow_mut() = url.clone();
        *self.arrangement_job.borrow_mut() = Job::default();
        let had = self.arrangement.borrow_mut().take().is_some();
        if had {
            if self.wanted_view_method() != self.view_method.get() {
                self.create_view();
            } else if let Some(PageView::Grid(grid)) = self.page_view() {
                grid.set_arrangement(None);
            }
            self.arrangement_changed.fire();
        }

        // Only the root of a mounted disk image keeps the arrangement it was
        // made with; reading it may wait on the image, so it is read on the pool.
        // Local folders go by their path, others by their URL.
        let local = if url.starts_with('/') {
            Some(url.clone())
        } else {
            url::to_local_file(&url).map(|path| path.to_string_lossy().into_owned())
        };
        let Some(local) = local else { return };
        fn trimmed(mut path: String) -> String {
            while path.len() > 1 && path.ends_with('/') {
                path.pop();
            }
            path
        }
        let folder = trimmed(local);
        let mount = MountsClient::instance().mount_at(&folder);
        if !mount.id.starts_with("file:") || trimmed(mount.path.clone()) != folder {
            return;
        }
        let weak = self.this.clone();
        let work_url = url.clone();
        // The job goes with the page, and its answer with it.
        *self.arrangement_job.borrow_mut() = run_in_thread(
            move || ArrangedFolder::read(&work_url, &folder),
            move |arranged| {
                let Some(page) = weak.upgrade() else { return };
                let Some(arranged) = arranged.filter(|arranged| arranged.url == page.model.url()) else { return };
                let arranged = Rc::new(arranged);
                *page.arrangement.borrow_mut() = Some(arranged.clone());
                if page.wanted_view_method() != page.view_method.get() {
                    page.create_view();
                } else if let Some(PageView::Grid(grid)) = page.page_view() {
                    grid.set_arrangement(Some(arranged));
                }
                page.arrangement_changed.fire();
            },
        );
    }

    fn create_view(&self) {
        self.view_method.set(self.wanted_view_method());
        let old = self.view.borrow_mut().take();
        if let Some(old) = old {
            let as_view: Rc<dyn View> = old.folder_view().clone();
            self.core.take_child(&as_view);
            post(move || drop(old));
        }

        let view = if self.view_method.get() == view_method::LIST {
            PageView::List(FolderListView::new(&self.model))
        } else {
            PageView::Grid(FolderGridView::new(&self.model))
        };
        let folder_view = view.folder_view().clone();
        self.core.add_child(folder_view.clone());
        if let PageView::Grid(grid) = &view {
            grid.set_arrangement(self.arrangement.borrow().clone());
        }
        folder_view.set_bottom_corner_radius(Theme::current().window_radius);
        *self.view.borrow_mut() = Some(view);
        self.preview.attach(Some(&self.model), Some(&folder_view));
        let weak = self.this.clone();
        folder_view.set_on_context_menu(move |position| {
            let Some(page) = weak.upgrade() else { return };
            let handler = page.on_context_menu.borrow().clone();
            if let Some(handler) = handler {
                handler(position);
            }
        });
        let weak = self.this.clone();
        folder_view.set_on_key_pressed(move |event| weak.upgrade().is_some_and(|page| page.handle_key(event)));

        // Inside the view, so the list's column header stays above the blur.
        let backdrop = HeaderBackdrop::new(folder_view.scroll_view(), Edge::Top);
        backdrop.set_base_color(Some(Theme::current().second_background.into()));
        backdrop.set_separator_visible(self.view_method.get() != view_method::LIST);
        folder_view.core().add_child(backdrop.clone());
        *self.backdrop.borrow_mut() = Some(backdrop);
        let strip = self.path_strip.borrow().clone();
        let strip = match strip {
            Some(strip) => strip,
            None => {
                let strip = SearchPathStrip::new(self.this.clone());
                self.core.add_child(strip.clone());
                *self.path_strip.borrow_mut() = Some(strip.clone());
                let weak = self.this.clone();
                let subscription = self.model.selection_changed.connect(move |_| {
                    if let Some(page) = weak.upgrade() {
                        if let Some(strip) = page.path_strip.borrow().as_ref() {
                            strip.update();
                        }
                    }
                });
                self.subscriptions.borrow_mut().push(subscription);
                strip
            }
        };
        strip.set_backdrop(&folder_view);
        let strip_view: Rc<dyn View> = strip;
        self.core.raise_child(&strip_view);
        let no_results: Rc<dyn View> = self.no_results.clone();
        self.core.raise_child(&no_results);
        self.core.request_layout();
        self.focus_view();
    }

    /// The bars over the page's top: the view starts its items under them.
    pub fn set_header_height(&self, height: f64) {
        if self.header_height.get() == height {
            return;
        }
        self.header_height.set(height);
        self.core.request_layout();
    }

    pub fn open_url(&self, url: &str) {
        self.model.set_url(url);
        self.focus_view();
    }

    pub fn focus_view(&self) {
        if let Some(view) = self.folder_view() {
            view.content_view().core().set_focus(danphe_ui::event::FocusReason::Other);
        }
    }

    pub fn go_back(&self) {
        self.model.go_back();
    }

    pub fn go_forward(&self) {
        self.model.go_forward();
    }

    // Rows arrive in batches: the saved offset is applied as soon as it is in
    // reach, so the folder does not first show its top, and the nearest one
    // once the listing is complete.
    fn restore_view_position(&self, complete: bool) {
        let pending = self.pending_view_position.get();
        let Some(view) = self.folder_view().filter(|_| !pending.is_nan()) else { return };

        view.force_layout();
        let maximum = view.maximum_content_y();
        if !complete && pending > maximum {
            return;
        }
        view.set_content_y(pending.clamp(0.0, maximum));
        self.pending_view_position.set(f64::NAN);
    }

    // The view's keys before the view itself.
    fn handle_key(&self, event: &KeyEvent) -> bool {
        if self.preview.filter_key(event) {
            return true;
        }

        let model = &self.model;
        let modifiers = event.modifiers;
        let key = event.key;
        let control = modifiers & CONTROL != 0;
        let letter = |c: char| key == c as u32;

        if key == keys::SPACE && modifiers == NO_MODIFIER {
            if !event.repeat {
                self.preview.toggle();
            }
            return true;
        }

        if command_keys() {
            // Command reaches us as Ctrl; outside text fields these go to the file view.
            if modifiers == CONTROL {
                match key {
                    keys::BACKSPACE => {
                        model.key_delete_press();
                        return true;
                    }
                    keys::UP => {
                        model.up();
                        return true;
                    }
                    keys::DOWN => {
                        model.open_selected();
                        return true;
                    }
                    _ if letter('[') => {
                        model.go_back();
                        return true;
                    }
                    _ if letter(']') => {
                        model.go_forward();
                        return true;
                    }
                    _ if letter('i') => {
                        model.open_properties_dialog();
                        return true;
                    }
                    _ => {}
                }
            }
            // Command+Shift+.; Shift makes the key ">" on most layouts.
            if modifiers == (CONTROL | SHIFT) && (letter('.') || letter('>')) {
                model.set_show_hidden_files(!model.show_hidden_files());
                return true;
            }
        }

        // Alt+Up, Alt+Left, Alt+Right and Alt+Enter, as in other file managers.
        if modifiers == ALT {
            match key {
                keys::UP => {
                    model.up();
                    return true;
                }
                keys::LEFT => {
                    model.go_back();
                    return true;
                }
                keys::RIGHT => {
                    model.go_forward();
                    return true;
                }
                keys::RETURN | keys::KEYPAD_ENTER => {
                    model.open_properties_dialog();
                    return true;
                }
                _ => {}
            }
        }

        if key == keys::RETURN || key == keys::KEYPAD_ENTER {
            model.open_selected();
        } else if letter('c') && control {
            model.copy();
        } else if letter('x') && control {
            model.cut();
        } else if letter('w') && control {
            let handler = self.on_close_requested.borrow().clone();
            if let Some(handler) = handler {
                handler();
            }
        } else if letter('v') && control {
            model.paste();
        } else if key == style::key::F2 {
            model.request_rename.fire();
        } else if letter('l') && control {
            let handler = self.on_request_path_editor.borrow().clone();
            if let Some(handler) = handler {
                handler();
            }
        } else if letter('a') && control {
            model.select_all();
        } else if key == keys::BACKSPACE {
            model.up();
        } else if key == keys::DELETE {
            model.key_delete_press();
        } else if key == style::key::F5 {
            model.refresh();
        } else if letter('h') && control {
            model.set_show_hidden_files(!model.show_hidden_files());
        } else if letter('z') && control {
            if modifiers & SHIFT != 0 {
                model.redo();
            } else {
                model.undo();
            }
        } else {
            if key >= 'a' as u32 && key <= 'z' as u32 && !control {
                model.keyboard_search(&event.text);
            }
            // The event still reaches the view.
            return false;
        }
        // Taken here, before the view sees the key.
        true
    }
}

impl View for FolderPage {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    fn layout(&self) {
        let rect = self.core.local_rect();
        if let Some(view) = self.folder_view() {
            view.core().set_geometry(rect);
            let list = self.view_method.get() == view_method::LIST;
            view.set_top_inset(if list { self.header_height.get() + SMALL_SPACING } else { self.header_height.get() });
            if let Some(backdrop) = self.backdrop.borrow().as_ref() {
                backdrop.set_base_color(Some(Theme::current().second_background.into()));
                backdrop.core().set_visible(view.top_inset() > 0.0);
                backdrop.core().set_geometry(RectF::new(0.0, 0.0, rect.width, view.header_height()));
            }
            let searching = !self.model.search_text().is_empty();
            if let Some(strip) = self.path_strip.borrow().as_ref() {
                strip.core.set_visible(searching);
                strip.core.set_geometry(RectF::new(0.0, rect.height - 28.0, rect.width, 28.0));
            }
            view.set_bottom_inset(if searching { 28.0 } else { 0.0 });
        }

        let model = &self.model;
        self.no_results.core().set_visible(
            !model.search_text().is_empty() && model.status() == Status::Ready && model.count() == 0 && !model.search_busy(),
        );
        let size = self.no_results.size_hint();
        self.no_results.core().set_geometry(RectF::new(
            centered_start(rect.width, size.width),
            centered_start(rect.height, size.height),
            size.width,
            size.height,
        ));
    }

    fn paint(&self, painter: &mut Painter) {
        painter.fill_rect(self.core.local_rect(), Theme::current().second_background);
    }
}

