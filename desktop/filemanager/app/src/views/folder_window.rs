// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The browser window. The sidebar, the header with back, forward, the path
//! bar and search, the tab bar, the search scope and trash bars over the
//! pages, which run up under them.

use std::any::Any;
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::time::Duration;

use danphe_base::event_loop::post;
use danphe_base::i18n::{format, tr};
use danphe_base::Subscription;
use danphe_filemanager_core::file_item::FileItemList;
use danphe_filemanager_core::folder_model::{FolderModel, FolderModelHost};
use danphe_filemanager_core::preferences::{Preferences, sort_column, view_method};
use danphe_ui::about_dialog::AboutDialog;
use danphe_ui::colors::{ColorId, ColorRecipe, color};
use danphe_ui::dialog_window::DialogButton;
use danphe_ui::drag::{DragEvent, DragSource, DropOffer, MOVE_ACTION, NO_ACTION};
use danphe_ui::event::{ALT, CONTROL, MouseButton, Modifiers, PointerEvent, SHIFT};
use danphe_ui::header_button::{HeaderButton, PlateAlphas};
use danphe_ui::header_button_group::{HeaderButtonGroup, NavigationButtons};
use danphe_ui::menu::{Menu, MenuRole};
use danphe_ui::shortcut_convention::command_keys;
use danphe_ui::text::Elide;
use danphe_ui::view::new_view;
use danphe_ui::window_controls;
use danphe_ui::window_header::WindowHeader;
use danphe_ui::window_tab_bar::WindowTabBar;
use danphe_ui::{
    Application, Color, Label, Margins, Painter, PointF, RectF, SidebarDivider, SizeF, Theme, Toast, View, ViewCore, Window,
    keys,
};

use super::folder_menu::{create_folder_menu, trigger_action};
use super::folder_page::{FolderPage, Start};
use super::icon_grid::centered_start;
use super::path_bar::PathBar;
use super::sidebar::{SideBar, SidebarDialogs};
use crate::busy_indicator::BusyIndicator;
use crate::colors::SEARCH_SCOPE_SELECTED;
use crate::style;

const SMALL_SPACING: f64 = 6.0;
const LARGE_SPACING: f64 = 12.0;
const BUTTON_SIZE: f64 = 32.0;
const HEADER_END_MARGIN: f64 = 19.0 / 3.0;
const BUTTONS_TOP_MARGIN: f64 = 4.0;
// From the sidebar's edge to the back and forward plate.
const NAVIGATION_START: f64 = 10.0;
const BAR_HEIGHT: f64 = 34.0;
const MINIMUM_WIDTH: f64 = 600.0;
const MINIMUM_CONTENT_WIDTH: f64 = MINIMUM_WIDTH - SideBar::DEFAULT_WIDTH;
// A disk image's window when its image keeps no arrangement.
const DISK_IMAGE_CONTENT_SIZE: SizeF = SizeF { width: 640.0, height: 400.0 };
const MINIMUM_DISK_IMAGE_SIZE: SizeF = SizeF { width: 320.0, height: 200.0 };
const NEW_TAB_BUTTON_SIZE: f64 = 28.0;
// From the track's end and from the window's edge to the button.
const NEW_TAB_START_GAP: f64 = 2.0;
const NEW_TAB_END_MARGIN: f64 = 10.0;
const TAB_MIME_TYPE: &str = "application/x-danphe-filemanager-tab";

/// What a browser window asks of the process: other windows and the dialogs.
pub trait FileManagerHost {
    /// Shown at once; with `from`, at its size rather than the one restored.
    fn open_folder_window(&self, start: &Start, from: Option<&Window>) -> Option<Rc<FolderWindow>>;
    fn open_folders(&self, paths: &[String]);
    fn show_properties(&self, items: &FileItemList, parent: Option<&Window>);
    fn show_open_with(&self, url: &str, parent: Option<&Window>);
    fn confirm_delete(&self, urls: &[String], parent: Option<&Window>);
    fn confirm_empty_trash(&self, parent: Option<&Window>);
    fn confirm_launch(&self, path: &str, parent: Option<&Window>);
    fn window_closed(&self, window: &Rc<FolderWindow>);
    /// A disk image's volume, just opened, in a window of the image's own.
    fn open_disk_image_window(&self, path: &str) {
        self.open_folders(&[path.to_owned()]);
    }
    /// The dialogs of the sidebar's places; none leaves the questions unasked.
    fn sidebar_dialogs(&self) -> Option<Rc<dyn SidebarDialogs>> {
        None
    }
    /// The asker of an archive's password for a window's tabs.
    fn archive_password_prompt(&self) -> Option<Rc<dyn ArchivePasswordPrompt>> {
        None
    }
}

/// Asks for the password of an encrypted archive a folder's model extracts.
pub trait ArchivePasswordPrompt {
    /// Follows the model of the tab shown, asking over the window.
    fn set_model(&self, model: &Rc<FolderModel>, window: &Window);
    fn retranslate(&self);
}

// Where a search looks, home or the folder it started from.
struct SearchScopeBar {
    core: ViewCore,
    model: RefCell<Option<Rc<FolderModel>>>,
    label: Rc<Label>,
    home: Rc<Label>,
    folder: Rc<Label>,
    busy: Rc<BusyIndicator>,
    home_rect: Cell<RectF>,
    folder_rect: Cell<RectF>,
    hovered: Cell<i32>,
    pressed: Cell<i32>,
}

impl SearchScopeBar {
    fn new() -> Rc<SearchScopeBar> {
        let label = Label::new(&tr("Search:"));
        let home = Label::new(&tr("Home"));
        let folder = Label::new("");
        folder.set_elide(Elide::Middle);
        let busy = BusyIndicator::new();
        let bar = new_view(|core| SearchScopeBar {
            core,
            model: RefCell::new(None),
            label: label.clone(),
            home: home.clone(),
            folder: folder.clone(),
            busy: busy.clone(),
            home_rect: Cell::new(RectF::default()),
            folder_rect: Cell::new(RectF::default()),
            hovered: Cell::new(-1),
            pressed: Cell::new(-1),
        });
        bar.core.set_name("searchScopeBar");
        bar.core.add_child(label);
        bar.core.add_child(home);
        bar.core.add_child(folder);
        bar.core.add_child(busy);
        bar
    }

    fn retranslate(&self) {
        self.label.set_text(&tr("Search:"));
        self.home.set_text(&tr("Home"));
        self.core.request_layout();
    }

    fn set_model(&self, model: &Rc<FolderModel>, folder_name: &str) {
        *self.model.borrow_mut() = Some(model.clone());
        // TRANSLATORS: the folder a search looks in, in quotation marks.
        self.folder.set_text(&format(&tr("“{name}”"), &[("name", folder_name)]));
        self.core.request_layout();
        self.core.request_paint();
    }

    fn folder_is_home(&self) -> bool {
        self.model.borrow().as_ref().is_some_and(|model| model.resolved_url() == FolderModel::resolve("~"))
    }

    fn searches_home(&self) -> bool {
        self.folder_is_home() || self.model.borrow().as_ref().is_some_and(|model| model.search_home())
    }

    fn place(&self, label: &Rc<Label>, x: f64, selected: bool, maximum: f64) -> RectF {
        let theme = Theme::current();
        let height = self.core.geometry().height;
        let hint = label.size_hint();
        let mut width = (hint.width + LARGE_SPACING * 2.0).ceil();
        if maximum > 0.0 {
            width = width.min(maximum);
        }
        label.set_color(Some(ColorRecipe::from(if selected { theme.highlight } else { theme.text })));
        let text_width = hint.width.min(width - LARGE_SPACING * 2.0);
        let rect = RectF::new(x, centered_start(height, 24.0), width, 24.0);
        label.core().set_geometry(RectF::new(
            rect.x + centered_start(width, text_width),
            rect.y + centered_start(24.0, hint.height),
            text_width,
            hint.height,
        ));
        rect
    }

    fn scope_at(&self, point: PointF) -> i32 {
        if self.home_rect.get().contains(point) {
            return 0;
        }
        if self.folder.core().is_visible() && self.folder_rect.get().contains(point) {
            return 1;
        }
        -1
    }
}

impl View for SearchScopeBar {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    fn accepts_pointer(&self) -> bool {
        true
    }

    fn layout(&self) {
        let theme = Theme::current();
        let height = self.core.geometry().height;
        let mut x = SMALL_SPACING * 1.5 + SMALL_SPACING;
        self.label.set_color(Some(ColorRecipe::from(theme.disabled_text)));
        let label = self.label.size_hint();
        self.label.core().set_geometry(RectF::new(x, centered_start(height, label.height), label.width.ceil(), label.height));
        x += label.width.ceil() + SMALL_SPACING;

        let model = self.model.borrow().clone();
        let home = self.folder_is_home() || model.as_ref().is_some_and(|model| model.search_home());
        let folder = model.as_ref().is_some_and(|model| !model.search_home());
        let home_rect = self.place(&self.home, x, home, 0.0);
        self.home_rect.set(home_rect);
        x = home_rect.x + home_rect.width + SMALL_SPACING;
        self.folder.core().set_visible(!self.folder_is_home());
        if self.folder.core().is_visible() {
            self.folder_rect.set(self.place(&self.folder, x, folder, 240.0));
        } else {
            self.folder_rect.set(RectF::default());
        }

        self.busy.core().set_visible(model.as_ref().is_some_and(|model| model.search_busy()));
        self.busy.core().set_geometry(RectF::new(
            self.core.geometry().width - LARGE_SPACING - 16.0,
            centered_start(height, 16.0),
            16.0,
            16.0,
        ));
    }

    fn paint(&self, painter: &mut Painter) {
        let model = self.model.borrow().clone();
        let plate = |painter: &mut Painter, rect: RectF, selected: bool, index: i32| {
            let mut fill = Color { r: 0, g: 0, b: 0, a: 0 };
            if selected {
                fill = color(SEARCH_SCOPE_SELECTED);
            } else if self.pressed.get() == index {
                fill = style::text_alpha(0.1);
            } else if self.hovered.get() == index {
                fill = style::text_alpha(0.05);
            }
            if fill.a != 0 {
                painter.draw_smooth_rectangle(rect, rect.height / 2.0, fill, 0.0, Color::TRANSPARENT);
            }
        };
        plate(
            painter,
            self.home_rect.get(),
            self.folder_is_home() || model.as_ref().is_some_and(|model| model.search_home()),
            0,
        );
        if self.folder.core().is_visible() {
            plate(painter, self.folder_rect.get(), model.as_ref().is_some_and(|model| !model.search_home()), 1);
        }
    }

    fn hover_move(&self, event: &PointerEvent) {
        let hovered = self.scope_at(event.position);
        if hovered != self.hovered.get() {
            self.hovered.set(hovered);
            self.core.request_paint();
        }
    }

    fn pointer_move(&self, event: &PointerEvent) {
        self.hover_move(event);
    }

    fn pointer_leave(&self) {
        self.hovered.set(-1);
        self.core.request_paint();
    }

    fn pointer_press(&self, event: &PointerEvent) {
        self.pressed.set(self.scope_at(event.position));
        self.core.request_paint();
    }

    fn pointer_release(&self, event: &PointerEvent) {
        let pressed = self.pressed.replace(-1);
        self.core.request_paint();
        let model = self.model.borrow().clone();
        let Some(model) = model else { return };
        if pressed < 0 || pressed != self.scope_at(event.position) {
            return;
        }
        model.set_search_home(pressed == 0);
        self.core.request_layout();
    }
}

/// "Trash" and its Empty button.
struct TrashBar {
    core: ViewCore,
    model: RefCell<Option<Rc<FolderModel>>>,
    title: Rc<Label>,
    empty: Rc<DialogButton>,
}

impl TrashBar {
    fn new() -> Rc<TrashBar> {
        let title = Label::new(&tr("Trash"));
        title.set_weight(600);
        // TRANSLATORS: a button that empties the Trash.
        let empty = DialogButton::new(&tr("Empty"), false);
        empty.core().set_name("emptyTrashButton");
        let bar = new_view(|core| TrashBar { core, model: RefCell::new(None), title: title.clone(), empty: empty.clone() });
        bar.core.set_name("trashBar");
        bar.core.add_child(title);
        bar.core.add_child(empty.clone());
        let weak = Rc::downgrade(&bar);
        empty.set_on_clicked(move || {
            let Some(bar) = weak.upgrade() else { return };
            let model = bar.model.borrow().clone();
            if let Some(model) = model {
                model.empty_trash();
            }
        });
        bar
    }

    fn retranslate(&self) {
        self.title.set_text(&tr("Trash"));
        self.empty.set_text(&tr("Empty"));
        self.core.request_layout();
    }

    fn set_model(&self, model: &Rc<FolderModel>) {
        *self.model.borrow_mut() = Some(model.clone());
        self.core.request_layout();
    }
}

impl View for TrashBar {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    fn accepts_pointer(&self) -> bool {
        true
    }

    fn layout(&self) {
        let height = self.core.geometry().height;
        let title = self.title.size_hint();
        self.title.core().set_geometry(RectF::new(
            SMALL_SPACING * 1.5 + SMALL_SPACING,
            centered_start(height, title.height),
            title.width.ceil(),
            title.height,
        ));
        let button = self.empty.size_hint();
        let width = button.width.ceil();
        self.empty.core().set_geometry(RectF::new(
            self.core.geometry().width - LARGE_SPACING - width,
            centered_start(height, 24.0),
            width,
            24.0,
        ));
        let has_items = self.model.borrow().as_ref().is_some_and(|model| model.count() > 0);
        self.empty.core().set_enabled(has_items);
    }
}

/// The header's own part: back, forward, the path bar and search, from the
/// sidebar's edge; in a disk image's window, the volume's name alone.
struct HeaderRow {
    core: ViewCore,
    header: Rc<WindowHeader>,
    navigation: NavigationButtons,
    back: Rc<HeaderButton>,
    forward: Rc<HeaderButton>,
    path_bar: Rc<PathBar>,
    search_plate: Rc<HeaderButtonGroup>,
    search: Rc<HeaderButton>,
    title: Rc<Label>,
    sidebar_width: Cell<f64>,
    title_only: Cell<bool>,
}

impl HeaderRow {
    fn new(header: &Rc<WindowHeader>) -> Rc<HeaderRow> {
        let navigation = NavigationButtons::new();
        let back = navigation.back().clone();
        back.core().set_name("backButton");
        let forward = navigation.forward().clone();
        forward.core().set_name("forwardButton");
        let path_bar = PathBar::new();
        let search_plate = HeaderButtonGroup::new();
        let search = search_plate.add_button("search", 16.0);
        search.core().set_name("searchButton");
        let title = Label::new("");
        title.core().set_name("windowTitle");
        title.set_weight(700);
        title.set_elide(Elide::Middle);
        title.core().set_visible(false);
        let row = new_view(|core| HeaderRow {
            core,
            header: header.clone(),
            navigation,
            back,
            forward,
            path_bar: path_bar.clone(),
            search_plate: search_plate.clone(),
            search,
            title: title.clone(),
            sidebar_width: Cell::new(SideBar::DEFAULT_WIDTH),
            title_only: Cell::new(false),
        });
        row.core.add_child(row.navigation.group().clone());
        row.core.add_child(path_bar);
        row.core.add_child(search_plate);
        row.core.add_child(title);
        row
    }

    fn set_title_only(&self, title_only: bool) {
        self.title_only.set(title_only);
        self.navigation.group().core().set_visible(!title_only);
        self.path_bar.core().set_visible(!title_only);
        self.search_plate.core().set_visible(!title_only);
        self.title.core().set_visible(title_only);
        self.core.request_layout();
    }

    // Centred on the window, clear of the controls by as much at the end as
    // they take at the start; the capitals centred on the controls' line.
    fn layout_title(&self) {
        let width = self.core.geometry().width;
        let height = self.core.geometry().height;
        let scale = self.core.window().map_or(1.0, |window| window.scale());
        let inset = self.header.leading_inset() + SMALL_SPACING;
        let available = (width - 2.0 * inset).max(0.0);
        let hint = self.title.size_hint();
        let text_width = available.min(hint.width.ceil());
        self.title.set_color(Some(ColorRecipe::from(ColorId::TEXT)));
        let x = (centered_start(width, text_width) * scale).round() / scale;
        let cap_center = self.title.with(|block| block.cap_center(self.title.core().geometry().size()));
        let y = ((height / 2.0 - cap_center) * scale).round() / scale;
        self.title.core().set_geometry(RectF::new(x, y, text_width, hint.height));
    }
}

impl View for HeaderRow {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    fn layout(&self) {
        if self.title_only.get() {
            self.layout_title();
            return;
        }
        let mut x = self.sidebar_width.get() + NAVIGATION_START;
        let right = self.core.geometry().width;
        // The plate is centred on the window controls' line.
        let plate = self.navigation.group().size_hint();
        self.navigation.group().core().set_geometry(RectF::new(
            x,
            BUTTONS_TOP_MARGIN + (BUTTON_SIZE - plate.height) / 2.0,
            plate.width,
            plate.height,
        ));
        x += plate.width + window_controls::SPACING;
        // The end margin lines the search glyph up with the tab bar's "+" below.
        let end = right - HEADER_END_MARGIN;
        let search_plate_size = self.search_plate.size_hint();
        let search_x = end - (BUTTON_SIZE + search_plate_size.width) / 2.0;
        self.search_plate.core().set_geometry(RectF::new(
            search_x,
            BUTTONS_TOP_MARGIN + (BUTTON_SIZE - search_plate_size.height) / 2.0,
            search_plate_size.width,
            search_plate_size.height,
        ));
        let path_end = search_x - window_controls::SPACING;
        self.path_bar.core().set_geometry(RectF::new(x, BUTTONS_TOP_MARGIN, (path_end - x).max(0.0), BUTTON_SIZE));
    }
}

/// What the window's tab pulled out of another carries.
struct TabSource {
    window: Weak<FolderWindow>,
}

struct FolderWindowRoot {
    core: ViewCore,
    window: Weak<FolderWindow>,
    // A disk image's window: the pages and the header, no sidebar.
    standalone: bool,
    sidebar: Rc<SideBar>,
    divider: Rc<SidebarDivider>,
    sidebar_width: Cell<f64>,
    pages: Rc<danphe_ui::view::Container>,
    tab_bar: Rc<WindowTabBar>,
    new_tab: Rc<HeaderButton>,
    scope_bar: Rc<SearchScopeBar>,
    trash_bar: Rc<TrashBar>,
    header: Rc<WindowHeader>,
    row: Rc<HeaderRow>,
    tabs_shown: Cell<bool>,
    scope_shown: Cell<bool>,
    trash_shown: Cell<bool>,
}

impl FolderWindowRoot {
    fn new(window: Weak<FolderWindow>, standalone: bool, sidebar: Rc<SideBar>) -> Rc<FolderWindowRoot> {
        let pages = danphe_ui::view::Container::new();
        pages.core().set_name("pages");
        let tab_bar = WindowTabBar::new();
        tab_bar.core().set_name("folderTabBar");
        tab_bar.set_tab_width_range(140.0, 0.0);
        tab_bar.set_track_insets(Margins::new(
            SMALL_SPACING,
            4.0,
            NEW_TAB_START_GAP + NEW_TAB_BUTTON_SIZE + NEW_TAB_END_MARGIN,
            4.0,
        ));
        tab_bar.set_pressed_feedback(true);
        let new_tab = HeaderButton::new("add", NEW_TAB_BUTTON_SIZE);
        new_tab.core().set_name("newTab");
        new_tab.set_plate_alphas(PlateAlphas { hovered: 0.05, pressed: 0.10 }, PlateAlphas { hovered: 0.05, pressed: 0.10 });
        let scope_bar = SearchScopeBar::new();
        let trash_bar = TrashBar::new();
        let header = WindowHeader::new(FolderWindow::HEADER_INSET);
        let row = HeaderRow::new(&header);
        header.set_content_view(row.clone());
        header.set_content_under_buttons(true);
        row.set_title_only(standalone);
        let divider = SidebarDivider::new(SideBar::MINIMUM_WIDTH, SideBar::MAXIMUM_WIDTH, SideBar::DEFAULT_WIDTH);
        divider.core().set_name("sidebarDivider");
        sidebar.core().set_visible(!standalone);
        divider.core().set_visible(!standalone);
        let sidebar_width = Preferences::instance().sidebar_width().clamp(SideBar::MINIMUM_WIDTH, SideBar::MAXIMUM_WIDTH);

        let root = new_view(|core| FolderWindowRoot {
            core,
            window,
            standalone,
            sidebar: sidebar.clone(),
            divider: divider.clone(),
            sidebar_width: Cell::new(sidebar_width),
            pages: pages.clone(),
            tab_bar: tab_bar.clone(),
            new_tab: new_tab.clone(),
            scope_bar: scope_bar.clone(),
            trash_bar: trash_bar.clone(),
            header: header.clone(),
            row: row.clone(),
            tabs_shown: Cell::new(false),
            scope_shown: Cell::new(false),
            trash_shown: Cell::new(false),
        });
        root.core.add_child(sidebar);
        root.core.add_child(pages);
        root.core.add_child(tab_bar);
        root.core.add_child(new_tab);
        root.core.add_child(scope_bar);
        root.core.add_child(trash_bar);
        root.core.add_child(header);
        root.core.add_child(divider.clone());
        let weak = Rc::downgrade(&root);
        divider.set_on_resized({
            let weak = weak.clone();
            move |width| {
                if let Some(root) = weak.upgrade() {
                    root.sidebar_width.set(width);
                    root.core.request_layout();
                }
            }
        });
        divider.set_on_finished(move |width| {
            if let Some(root) = weak.upgrade() {
                root.sidebar_width.set(width);
                root.core.request_layout();
                Preferences::instance().set_sidebar_width(width);
            }
        });
        root
    }

    fn bars_height(&self) -> f64 {
        FolderWindow::HEADER_INSET
            + if self.tabs_shown.get() { FolderWindow::TAB_BAR_HEIGHT } else { 0.0 }
            + if self.scope_shown.get() { BAR_HEIGHT } else { 0.0 }
            + if self.trash_shown.get() { BAR_HEIGHT } else { 0.0 }
    }

    fn source_of(&self, offer: &dyn DropOffer) -> Option<Rc<FolderWindow>> {
        let source = offer.local_source()?;
        if !offer.has_mime_type(TAB_MIME_TYPE) {
            return None;
        }
        let context = source.context.as_ref()?;
        let tab_source = context.clone().downcast::<TabSource>().ok()?;
        let window = tab_source.window.upgrade()?;
        if Weak::ptr_eq(&tab_source.window, &self.window) {
            return None;
        }
        Some(window)
    }
}

impl View for FolderWindowRoot {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    fn layout(&self) {
        let width = self.core.geometry().width;
        let height = self.core.geometry().height;
        // The folder view keeps the width it has at the window's minimum size.
        let widest = SideBar::MINIMUM_WIDTH.max(SideBar::MAXIMUM_WIDTH.min(width - MINIMUM_CONTENT_WIDTH));
        let left = if self.standalone { 0.0 } else { self.sidebar_width.get().min(widest) };
        self.sidebar.core().set_geometry(RectF::new(0.0, 0.0, left, height));
        self.row.sidebar_width.set(left);
        self.row.core.request_layout();
        self.divider.set_sidebar_width(left);
        self.divider.core().set_geometry(RectF::new(left - SidebarDivider::WIDTH / 2.0, 0.0, SidebarDivider::WIDTH, height));
        let content = RectF::new(left, 0.0, (width - left).max(0.0), height);
        self.pages.core().set_geometry(content);
        for page in self.pages.core().children() {
            page.core().set_geometry(RectF::new(0.0, 0.0, content.width, content.height));
        }

        let mut y = FolderWindow::HEADER_INSET;
        let tab_bar_height = if self.tabs_shown.get() { FolderWindow::TAB_BAR_HEIGHT } else { 0.0 };
        self.tab_bar.core().set_visible(self.tabs_shown.get());
        self.tab_bar.core().set_geometry(RectF::new(left, y, content.width, tab_bar_height));
        self.new_tab.core().set_visible(self.tabs_shown.get());
        self.new_tab.core().set_geometry(RectF::new(
            left + content.width - NEW_TAB_END_MARGIN - NEW_TAB_BUTTON_SIZE,
            y + centered_start(tab_bar_height, NEW_TAB_BUTTON_SIZE),
            NEW_TAB_BUTTON_SIZE,
            NEW_TAB_BUTTON_SIZE,
        ));
        y += tab_bar_height;
        self.scope_bar.core().set_visible(self.scope_shown.get());
        self.scope_bar.core().set_geometry(RectF::new(left, y, content.width, if self.scope_shown.get() { BAR_HEIGHT } else { 0.0 }));
        y += if self.scope_shown.get() { BAR_HEIGHT } else { 0.0 };
        self.trash_bar.core().set_visible(self.trash_shown.get());
        self.trash_bar.core().set_geometry(RectF::new(left, y, content.width, if self.trash_shown.get() { BAR_HEIGHT } else { 0.0 }));

        self.header.core().set_geometry(RectF::new(0.0, 0.0, width, FolderWindow::HEADER_INSET));
        if let Some(window) = self.window.upgrade() {
            window.update_blur();
        }
    }

    // Takes a tab pulled out of a window of this process over the header or
    // the tabs; while it is there the tab bar shows it where it would drop.
    fn can_drop(&self, offer: &dyn DropOffer) -> bool {
        !self.standalone && self.source_of(offer).is_some()
    }

    fn drag_enter(&self, event: &DragEvent) {
        self.drag_update(event);
    }

    fn drag_update(&self, event: &DragEvent) -> u32 {
        let Some(window) = self.window.upgrade() else { return NO_ACTION };
        let bottom = FolderWindow::HEADER_INSET + if self.tabs_shown.get() { FolderWindow::TAB_BAR_HEIGHT } else { 0.0 };
        let over = event.position.y < bottom;
        let x = event.position.x - self.tab_bar.core().geometry().x;
        if over && !window.incoming.get() {
            let source = event.offer.as_ref().and_then(|offer| self.source_of(&**offer));
            let page = source.and_then(|source| source.current_page());
            window.set_incoming(true);
            self.tab_bar.begin_incoming(&page.map(|page| page.tab_title()).unwrap_or_default(), x);
        } else if over {
            self.tab_bar.set_incoming_x(x);
        } else if window.incoming.get() {
            self.drag_leave();
        }
        if over { MOVE_ACTION } else { NO_ACTION }
    }

    fn drag_leave(&self) {
        let Some(window) = self.window.upgrade() else { return };
        if !window.incoming.get() {
            return;
        }
        self.tab_bar.end_incoming(false);
        window.set_incoming(false);
    }

    fn drop(&self, event: &DragEvent) -> u32 {
        let Some(window) = self.window.upgrade() else { return NO_ACTION };
        let source = event.offer.as_ref().and_then(|offer| self.source_of(&**offer));
        let Some(source) = source.filter(|_| window.incoming.get()) else {
            self.drag_leave();
            return NO_ACTION;
        };
        let index = self.tab_bar.incoming_index();
        self.tab_bar.end_incoming(true);
        window.incoming.set(false);
        window.adopt_tab(&source, index);
        MOVE_ACTION
    }
}

struct Tab {
    page: Rc<FolderPage>,
    #[allow(dead_code)]
    subscriptions: Vec<Subscription>,
}

/// The browser window.
pub struct FolderWindow {
    this: Weak<FolderWindow>,
    host: Weak<dyn FileManagerHost>,
    kind: Kind,
    // The window shows it until the window goes, so it outlives the window.
    main_menu: RefCell<Option<Menu>>,
    window: Window,
    root: Rc<FolderWindowRoot>,
    sidebar: Rc<SideBar>,
    path_bar: Rc<PathBar>,
    tab_bar: Rc<WindowTabBar>,
    back: Rc<HeaderButton>,
    forward: Rc<HeaderButton>,
    tabs: RefCell<Vec<Tab>>,
    current_tab: Cell<i32>,
    // A tab pulled out into the window it is carried in, kept until the drag
    // ends so that Escape or a drop back here puts it back as it was.
    detached_tab: RefCell<Option<Tab>>,
    detached_index: Cell<i32>,
    detached_window: RefCell<Weak<FolderWindow>>,
    detaching: Cell<bool>,
    incoming: Cell<bool>,
    closed: Cell<bool>,
    fitted: Cell<bool>,
    // Asked for before the window was first active.
    fitted_size: Cell<SizeF>,
    menu: RefCell<Option<Menu>>,
    toast: Toast,
    about_dialog: RefCell<Option<AboutDialog>>,
    archive_password: RefCell<Option<Rc<dyn ArchivePasswordPrompt>>>,
    subscriptions: RefCell<Vec<Subscription>>,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Kind {
    Browser,
    /// A disk image's volume as the image arranges it: the window controls
    /// and the volume's name over its one folder, no sidebar, tools or
    /// tabs. Folders opened from it open in browser windows.
    DiskImage,
}

impl FolderWindow {
    /// The header's height: buttons 32 with 4 above and below.
    pub const HEADER_INSET: f64 = 40.0;
    pub const TAB_BAR_HEIGHT: f64 = 38.0;

    /// An empty size restores the last window's.
    pub fn new(host: &Rc<dyn FileManagerHost>, start: &Start, size: SizeF, kind: Kind) -> Rc<FolderWindow> {
        let window = Window::new();
        window.set_title(&tr("Files"));
        let sidebar = SideBar::new(Self::HEADER_INSET);
        let window_rc = Rc::new_cyclic(|this: &Weak<FolderWindow>| {
            let root = FolderWindowRoot::new(this.clone(), kind == Kind::DiskImage, sidebar.clone());
            FolderWindow {
                this: this.clone(),
                host: Rc::downgrade(host),
                kind,
                main_menu: RefCell::new(None),
                window: window.clone(),
                sidebar: sidebar.clone(),
                path_bar: root.row.path_bar.clone(),
                tab_bar: root.tab_bar.clone(),
                back: root.row.back.clone(),
                forward: root.row.forward.clone(),
                root,
                tabs: RefCell::new(Vec::new()),
                current_tab: Cell::new(0),
                detached_tab: RefCell::new(None),
                detached_index: Cell::new(-1),
                detached_window: RefCell::new(Weak::new()),
                detaching: Cell::new(false),
                incoming: Cell::new(false),
                closed: Cell::new(false),
                fitted: Cell::new(false),
                fitted_size: Cell::new(SizeF::default()),
                menu: RefCell::new(None),
                toast: Toast::new(&window),
                about_dialog: RefCell::new(None),
                archive_password: RefCell::new(None),
                subscriptions: RefCell::new(Vec::new()),
            }
        });
        window_rc.build(start, size);
        window_rc
    }

    fn build(&self, start: &Start, size: SizeF) {
        let window = &self.window;
        if self.kind == Kind::DiskImage {
            // At the size the image was made for when it says, never smaller,
            // so no stored place falls outside.
            let content = start.arrangement.as_ref().map_or(SizeF::default(), |arranged| arranged.content_size());
            if content.width > 0.0 && content.height > 0.0 {
                self.fitted.set(true);
                window.set_minimum_size(self.fitted_size_for(content));
                window.resize(self.fitted_size_for(content));
            } else {
                window.set_minimum_size(MINIMUM_DISK_IMAGE_SIZE);
                window.resize(self.fitted_size_for(DISK_IMAGE_CONTENT_SIZE));
            }
        } else {
            window.set_minimum_size(SizeF::new(MINIMUM_WIDTH, 500.0));
            if size.width > 0.0 && size.height > 0.0 {
                window.resize(size);
            } else {
                window.resize(SizeF::new(828.0, 500.0));
                window.set_restores_size("main");
            }
        }

        window.set_content_view(self.root.clone());
        // The platform's zoom fits such a window to its content, which it is already.
        if self.fitted.get() {
            self.root.header.set_maximize_enabled(false);
        }
        self.sidebar.set_title(&tr("Files"));
        if let Some(host) = self.host.upgrade() {
            self.sidebar.set_dialogs(host.sidebar_dialogs());
        }

        let weak = self.this.clone();
        let on_page = |weak: &Weak<FolderWindow>, action: fn(&FolderPage)| {
            let weak = weak.clone();
            move || {
                if let Some(window) = weak.upgrade() {
                    if let Some(page) = window.current_page() {
                        action(&page);
                    }
                }
            }
        };
        self.back.set_on_clicked(on_page(&weak, |page| page.go_back()));
        self.forward.set_on_clicked(on_page(&weak, |page| page.go_forward()));
        self.root.row.search.set_on_clicked({
            let weak = weak.clone();
            move || {
                if let Some(window) = weak.upgrade() {
                    window.path_bar.open_search();
                }
            }
        });

        self.path_bar.set_on_item_clicked({
            let weak = weak.clone();
            move |path| {
                if let Some(page) = weak.upgrade().and_then(|window| window.current_page()) {
                    page.open_url(path);
                }
            }
        });
        self.path_bar.set_on_editor_accepted({
            let weak = weak.clone();
            move |path| {
                if let Some(page) = weak.upgrade().and_then(|window| window.current_page()) {
                    page.open_url(path);
                }
            }
        });
        self.path_bar.set_on_open_in_new_tab({
            let weak = weak.clone();
            move |path| {
                if let Some(window) = weak.upgrade() {
                    window.open_tab(path);
                }
            }
        });
        self.path_bar.set_on_open_in_new_window({
            let weak = weak.clone();
            move |path| {
                if let Some(page) = weak.upgrade().and_then(|window| window.current_page()) {
                    page.model().open_in_new_window(path);
                }
            }
        });
        self.path_bar.set_on_finished({
            let weak = weak.clone();
            move || {
                if let Some(page) = weak.upgrade().and_then(|window| window.current_page()) {
                    page.focus_view();
                }
            }
        });

        self.sidebar.set_on_clicked({
            let weak = weak.clone();
            move |path| {
                if let Some(page) = weak.upgrade().and_then(|window| window.current_page()) {
                    page.open_url(path);
                }
            }
        });
        self.sidebar.set_on_open_in_new_tab({
            let weak = weak.clone();
            move |path| {
                if let Some(window) = weak.upgrade() {
                    window.open_tab(path);
                }
            }
        });
        self.sidebar.set_on_open_in_new_window({
            let weak = weak.clone();
            move |path| {
                if let Some(page) = weak.upgrade().and_then(|window| window.current_page()) {
                    page.model().open_in_new_window(path);
                }
            }
        });

        self.root.new_tab.set_on_clicked({
            let weak = weak.clone();
            move || {
                if let Some(window) = weak.upgrade() {
                    if let Some(page) = window.current_page() {
                        window.open_tab(&page.current_url());
                    }
                }
            }
        });
        self.tab_bar.set_on_current_changed({
            let weak = weak.clone();
            move |index| {
                if let Some(window) = weak.upgrade() {
                    window.set_current_tab(index);
                }
            }
        });
        self.tab_bar.set_on_close_requested({
            let weak = weak.clone();
            move |index| {
                if let Some(window) = weak.upgrade() {
                    window.close_tab(index);
                }
            }
        });
        self.tab_bar.set_on_move_requested({
            let weak = weak.clone();
            move |from, to| {
                if let Some(window) = weak.upgrade() {
                    window.move_tab(from, to);
                }
            }
        });
        self.tab_bar.set_on_context_menu_requested({
            let weak = weak.clone();
            move |index, position| {
                if let Some(window) = weak.upgrade() {
                    window.show_tab_menu(index, position);
                }
            }
        });
        self.tab_bar.set_on_detach_requested({
            let weak = weak.clone();
            move |index, position| {
                // Later, not from inside the tab bar's own handler: taking the tab out
                // changes the tabs it is running over.
                let weak = weak.clone();
                post(move || {
                    if let Some(window) = weak.upgrade() {
                        window.detach_tab(index, position);
                    }
                });
            }
        });

        let mut subscriptions = Vec::new();
        subscriptions.push(window.active_changed().connect({
            let weak = weak.clone();
            move |_| {
                let Some(window) = weak.upgrade() else { return };
                window.update_background();
                if window.window.is_active() {
                    window.apply_fitted_size();
                    if let Some(page) = window.current_page() {
                        page.activate_preview();
                    }
                }
            }
        }));
        subscriptions.push(window.states_changed().connect({
            let weak = weak.clone();
            move |_| {
                if let Some(window) = weak.upgrade() {
                    window.update_background();
                }
            }
        }));
        window.set_on_close_requested({
            let weak = weak.clone();
            move || {
                if let Some(window) = weak.upgrade() {
                    window.close();
                }
            }
        });
        subscriptions.push(Preferences::instance().changed.connect({
            let weak = weak.clone();
            move |_| {
                if let Some(window) = weak.upgrade() {
                    window.update_header();
                }
            }
        }));
        if let Some(application) = Application::instance() {
            subscriptions.push(application.language_changed().connect({
                let weak = weak.clone();
                move |_| {
                    if let Some(window) = weak.upgrade() {
                        window.retranslate();
                    }
                }
            }));
        }
        *self.subscriptions.borrow_mut() = subscriptions;

        self.add_shortcuts();
        self.build_main_menu();
        self.open_tab_selecting(start, -1);
        self.update_title();
        self.update_background();
    }

    pub fn window(&self) -> &Window {
        &self.window
    }

    pub fn kind(&self) -> Kind {
        self.kind
    }

    pub fn is_closed(&self) -> bool {
        self.closed.get()
    }

    pub fn sidebar(&self) -> &Rc<SideBar> {
        &self.sidebar
    }

    pub fn path_bar(&self) -> &Rc<PathBar> {
        &self.path_bar
    }

    pub fn root_view(&self) -> Rc<dyn View> {
        self.root.clone()
    }

    pub fn current_page(&self) -> Option<Rc<FolderPage>> {
        let tabs = self.tabs.borrow();
        if tabs.is_empty() {
            return None;
        }
        let index = self.current_tab.get().clamp(0, tabs.len() as i32 - 1);
        Some(tabs[index as usize].page.clone())
    }

    pub fn tab_count(&self) -> i32 {
        self.tabs.borrow().len() as i32
    }

    pub fn current_tab(&self) -> i32 {
        self.current_tab.get()
    }

    pub fn page_at(&self, index: i32) -> Option<Rc<FolderPage>> {
        self.tabs.borrow().get(index as usize).map(|tab| tab.page.clone())
    }

    // Every tab keeps its folder, history, view, selection, scroll position and
    // search, and an open rename or path editor its text.
    fn retranslate(&self) {
        self.update_title();
        self.sidebar.set_title(&tr("Files"));
        self.sidebar.retranslate();
        self.path_bar.retranslate();
        self.root.scope_bar.retranslate();
        self.root.trash_bar.retranslate();
        let pages: Vec<Rc<FolderPage>> = self.tabs.borrow().iter().map(|tab| tab.page.clone()).collect();
        for page in pages {
            page.retranslate();
        }
        if let Some(tab) = self.detached_tab.borrow().as_ref() {
            tab.page.retranslate();
        }
        if let Some(page) = self.current_page() {
            self.path_bar.update_url(&page.current_url());
        }
        let prompt = self.archive_password.borrow().clone();
        if let Some(prompt) = prompt {
            prompt.retranslate();
        }
        if self.about_dialog.borrow_mut().take().is_some() {
            self.show_about();
        }
        self.build_main_menu();
        self.update_tab_bar();
        self.update_header();
    }

    fn update_title(&self) {
        let page = self.current_page();
        let Some(page) = page.filter(|_| self.kind == Kind::DiskImage) else {
            self.window.set_title(&tr("Files"));
            return;
        };
        let name = page.folder_name();
        self.window.set_title(&name);
        if self.root.row.title.text() != name {
            self.root.row.title.set_text(&name);
            self.root.row.core.request_layout();
        }
    }

    pub fn show(&self) {
        self.window.show();
    }

    pub fn close(&self) {
        // The window goes on the next turn, not from inside its own handlers.
        self.closed.set(true);
        self.window.hide();
        let weak = self.this.clone();
        post(move || {
            let Some(window) = weak.upgrade() else { return };
            if let Some(host) = window.host.upgrade() {
                host.window_closed(&window);
            }
        });
    }

    fn add_shortcuts(&self) {
        let window = &self.window;
        let weak = self.this.clone();
        window.add_shortcut(CONTROL, 'w' as u32, {
            let weak = weak.clone();
            move || {
                if let Some(window) = weak.upgrade() {
                    window.close_tab(window.current_tab.get());
                }
            }
        });
        window.add_shortcut(CONTROL, 'k' as u32, {
            let weak = weak.clone();
            move || {
                if let Some(window) = weak.upgrade() {
                    window.sidebar.connect_to_server();
                }
            }
        });
        // A disk image's window has no tabs and no search field.
        if self.kind == Kind::DiskImage {
            return;
        }
        window.add_shortcut(CONTROL, 't' as u32, {
            let weak = weak.clone();
            move || {
                if let Some(window) = weak.upgrade() {
                    if let Some(page) = window.current_page() {
                        window.open_tab(&page.current_url());
                    }
                }
            }
        });
        window.add_shortcut(CONTROL, keys::TAB, {
            let weak = weak.clone();
            move || {
                if let Some(window) = weak.upgrade() {
                    let count = 1.max(window.tab_count());
                    window.set_current_tab((window.current_tab.get() + 1) % count);
                }
            }
        });
        window.add_shortcut(CONTROL | SHIFT, keys::TAB, {
            let weak = weak.clone();
            move || {
                if let Some(window) = weak.upgrade() {
                    let count = 1.max(window.tab_count());
                    window.set_current_tab((window.current_tab.get() + window.tab_count() - 1) % count);
                }
            }
        });
        window.add_shortcut(CONTROL, 'f' as u32, move || {
            if let Some(window) = weak.upgrade() {
                window.path_bar.open_search();
            }
        });
    }

    pub fn open_tab(&self, url: &str) {
        self.open_tab_selecting(&Start::at(url), -1);
    }

    pub fn open_tab_selecting(&self, start: &Start, index: i32) {
        let host: Option<Rc<dyn FolderModelHost>> = self.this.upgrade().map(|window| window as Rc<dyn FolderModelHost>);
        let page = FolderPage::new(host.as_ref(), start);
        self.root.pages.core().add_child(page.clone());
        if self.kind == Kind::DiskImage {
            page.model().set_opens_folders_in_windows(true);
        }

        let weak = self.this.clone();
        let page_weak = Rc::downgrade(&page);
        let is_current = move |weak: &Weak<FolderWindow>, page: &Weak<FolderPage>| -> Option<Rc<FolderWindow>> {
            let window = weak.upgrade()?;
            let page = page.upgrade()?;
            window.current_page().filter(|current| Rc::ptr_eq(current, &page)).map(|_| window)
        };
        let mut subscriptions = Vec::new();
        subscriptions.push(page.current_url_changed.connect({
            let (weak, page_weak) = (weak.clone(), page_weak.clone());
            move |_| {
                let Some(window) = weak.upgrade() else { return };
                if is_current(&weak, &page_weak).is_some() {
                    window.sync_navigation();
                }
                window.update_tab_bar();
                if window.kind == Kind::DiskImage {
                    window.update_title();
                }
            }
        }));
        subscriptions.push(page.model().history_changed.connect({
            let (weak, page_weak) = (weak.clone(), page_weak.clone());
            move |_| {
                if let Some(window) = is_current(&weak, &page_weak) {
                    window.update_header();
                }
            }
        }));
        subscriptions.push(page.model().notification.connect({
            let weak = weak.clone();
            move |message| {
                if let Some(window) = weak.upgrade() {
                    window.notify_message(message);
                }
            }
        }));
        subscriptions.push(page.model().count_changed.connect({
            let (weak, page_weak) = (weak.clone(), page_weak.clone());
            move |_| {
                if let Some(window) = is_current(&weak, &page_weak) {
                    window.root.trash_bar.core().request_layout();
                }
            }
        }));
        subscriptions.push(page.model().search_changed.connect({
            let (weak, page_weak) = (weak.clone(), page_weak.clone());
            move |_| {
                let Some(window) = weak.upgrade() else { return };
                if is_current(&weak, &page_weak).is_some() {
                    window.update_header();
                }
                window.update_tab_bar();
            }
        }));
        subscriptions.push(page.arrangement_changed.connect({
            let (weak, page_weak) = (weak.clone(), page_weak.clone());
            move |_| {
                let (Some(window), Some(page)) = (weak.upgrade(), page_weak.upgrade()) else { return };
                window.fit_to_arrangement(&page);
            }
        }));
        page.set_on_open_in_new_tab({
            let weak = weak.clone();
            move |url| {
                let Some(window) = weak.upgrade() else { return };
                if window.kind == Kind::DiskImage {
                    window.open_folders(&[url.to_owned()]);
                } else {
                    window.open_tab(url);
                }
            }
        });
        page.set_on_close_requested({
            let weak = weak.clone();
            move || {
                if let Some(window) = weak.upgrade() {
                    window.close_tab(window.current_tab.get());
                }
            }
        });
        page.set_on_request_path_editor({
            let weak = weak.clone();
            move || {
                if let Some(window) = weak.upgrade() {
                    if window.kind != Kind::DiskImage {
                        window.path_bar.open_editor();
                    }
                }
            }
        });
        page.set_on_context_menu({
            let weak = weak.clone();
            move |position| {
                if let Some(window) = weak.upgrade() {
                    window.show_context_menu(position);
                }
            }
        });

        let count = self.tabs.borrow().len() as i32;
        self.insert_tab(Tab { page, subscriptions }, if index < 0 || index > count { count } else { index });
    }

    fn fit_to_arrangement(&self, page: &Rc<FolderPage>) {
        // A disk image's window opens at the size it was made for: only the
        // window's first folder, once.
        let arranged = page.arrangement();
        let Some(arranged) = arranged else { return };
        if self.fitted.get() || self.tab_count() != 1 || page.model().can_go_back() {
            return;
        }
        let content = arranged.content_size();
        if content.width <= 0.0 || content.height <= 0.0 {
            return;
        }
        self.fitted.set(true);
        self.fitted_size.set(self.fitted_size_for(content));
        if self.kind == Kind::DiskImage {
            self.root.header.set_maximize_enabled(false);
        }
        // The configure that activates a new window still carries the size it
        // opened at, and would undo one asked for before it.
        if self.window.is_active() {
            self.apply_fitted_size();
        }
    }

    // The window's size for an arranged folder's content.
    fn fitted_size_for(&self, content: SizeF) -> SizeF {
        if self.kind == Kind::DiskImage {
            return SizeF::new(content.width, content.height + Self::HEADER_INSET);
        }
        SizeF::new(MINIMUM_WIDTH.max(content.width + self.root.sidebar_width.get()), content.height + self.header_height())
    }

    fn apply_fitted_size(&self) {
        let size = self.fitted_size.get();
        if size.width <= 0.0 {
            return;
        }
        if self.kind == Kind::DiskImage {
            self.window.set_minimum_size(size);
        } else {
            self.window.set_minimum_size(SizeF::new(MINIMUM_WIDTH, 500.0f64.min(size.height)));
        }
        self.window.resize(size);
        self.fitted_size.set(SizeF::default());
    }

    fn insert_tab(&self, tab: Tab, index: i32) {
        let count = self.tabs.borrow().len() as i32;
        let at = index.clamp(0, count);
        let title = tab.page.tab_title();
        self.tabs.borrow_mut().insert(at as usize, tab);
        self.tab_bar.insert_tab(at, &title);
        self.current_tab.set(at);
        self.sync_navigation();
    }

    // Opens the tab in a window of its own, which follows the pointer until it is
    // dropped; Escape puts the tab back. `position` is the pointer in this window.
    fn detach_tab(&self, index: i32, position: PointF) {
        if index < 0 || index >= self.tab_count() || self.tab_count() < 2 || self.detached_tab.borrow().is_some() {
            self.tab_bar.cancel_detach();
            return;
        }

        self.detaching.set(true);
        self.detached_index.set(index);
        let tab = self.tabs.borrow_mut().remove(index as usize);
        let page = tab.page.clone();
        *self.detached_tab.borrow_mut() = Some(tab);
        self.tab_bar.remove_tab(index);
        self.current_tab.set(0.max(self.current_tab.get() - if index <= self.current_tab.get() { 1 } else { 0 }));
        page.core().set_visible(false);
        self.sync_navigation();

        let state = page.model().tab_state();
        let start = Start {
            url: page.current_url(),
            selection: state.selection,
            back: state.back,
            forward: state.forward,
            ..Start::default()
        };
        let detached = self.host.upgrade().and_then(|host| host.open_folder_window(&start, Some(&self.window)));
        let weak = self.this.clone();
        let put_back = {
            let weak = weak.clone();
            move || {
                let Some(window) = weak.upgrade() else { return };
                let tab = window.detached_tab.borrow_mut().take();
                *window.detached_window.borrow_mut() = Weak::new();
                window.detaching.set(false);
                if let Some(tab) = tab {
                    let index = window.detached_index.get();
                    window.insert_tab(tab, index);
                }
            }
        };
        let Some(detached) = detached else {
            put_back();
            return;
        };
        *self.detached_window.borrow_mut() = Rc::downgrade(&detached);

        // The pointer stays over the new window's header, as far across as it
        // is over this one.
        let mut source = DragSource::default();
        source.mime_types = vec![TAB_MIME_TYPE.to_owned()];
        source.data = Some(Box::new(|_| Vec::new()));
        source.actions = MOVE_ACTION;
        source.attached_window = Some(detached.window.clone());
        source.attached_offset = PointF::new(position.x.min(detached.window.size().width - 1.0), Self::HEADER_INSET / 2.0);
        let context: Rc<dyn Any> = Rc::new(TabSource { window: Rc::downgrade(&detached) });
        source.context = Some(context);

        // Escape puts the tab back; let go anywhere, it stays in its window.
        let detached_weak = Rc::downgrade(&detached);
        let end_put_back = put_back.clone();
        source.on_ended = Some(Box::new(move |_action, dropped| {
            let Some(window) = weak.upgrade() else { return };
            window.detaching.set(false);
            let detached = detached_weak.upgrade();
            let open = detached.as_ref().is_some_and(|detached| !detached.closed.get());
            if window.detached_tab.borrow().is_some() && !dropped && open {
                if let Some(detached) = &detached {
                    detached.close();
                }
                end_put_back();
                return;
            }
            let tab = window.detached_tab.borrow_mut().take();
            if let Some(tab) = tab {
                let as_view: Rc<dyn View> = tab.page.clone();
                window.root.pages.core().take_child(&as_view);
                post(move || drop(tab));
            }
            *window.detached_window.borrow_mut() = Weak::new();
            window.update_header();
            if let (true, Some(detached)) = (open, detached) {
                detached.window.activate();
            }
        }));

        if !self.tab_bar.core().start_drag(source) {
            detached.close();
            put_back();
            return;
        }
        self.update_header();
    }

    // Takes the tab of a window pulled out of another, which closes; the window
    // it came from gets its own tab back as it was.
    fn adopt_tab(&self, source: &Rc<FolderWindow>, index: i32) {
        let index = if index < 0 { self.tab_count() } else { index };
        let is_source = self.detached_window.borrow().upgrade().is_some_and(|window| Rc::ptr_eq(&window, source));
        if self.detached_tab.borrow().is_some() && is_source {
            let tab = self.detached_tab.borrow_mut().take();
            *self.detached_window.borrow_mut() = Weak::new();
            if let Some(tab) = tab {
                self.insert_tab(tab, index);
            }
        } else if let Some(page) = source.current_page() {
            let state = page.model().tab_state();
            self.open_tab_selecting(
                &Start {
                    url: page.current_url(),
                    selection: state.selection,
                    back: state.back,
                    forward: state.forward,
                    ..Start::default()
                },
                index,
            );
        }
        source.close();
        self.update_header();
        self.window.activate();
    }

    fn set_incoming(&self, incoming: bool) {
        self.incoming.set(incoming);
        self.update_header();
    }

    fn show_tab_menu(&self, index: i32, position: PointF) {
        if index < 0 || index >= self.tab_count() {
            return;
        }
        let menu = Menu::new();
        let weak = self.this.clone();
        menu.add_item(&tr("Open In New Tab"), {
            let weak = weak.clone();
            move || {
                let Some(window) = weak.upgrade() else { return };
                if index < window.tab_count() {
                    if let Some(page) = window.page_at(index) {
                        window.open_tab(&page.current_url());
                    }
                }
            }
        });
        menu.add_item(&tr("Close Tab"), move || {
            if let Some(window) = weak.upgrade() {
                window.close_tab(index);
            }
        });
        menu.popup(&self.window, position);
        *self.menu.borrow_mut() = Some(menu);
    }

    pub fn close_tab(&self, index: i32) {
        let count = self.tab_count();
        if index < 0 || index >= count {
            return;
        }
        if count == 1 {
            self.close();
            return;
        }
        let tab = self.tabs.borrow_mut().remove(index as usize);
        self.tab_bar.remove_tab(index);
        self.current_tab.set(0.max(self.current_tab.get() - if index <= self.current_tab.get() { 1 } else { 0 }));
        let as_view: Rc<dyn View> = tab.page.clone();
        self.root.pages.core().take_child(&as_view);
        post(move || drop(tab));
        self.sync_navigation();
    }

    pub fn set_current_tab(&self, index: i32) {
        if index < 0 || index >= self.tab_count() || index == self.current_tab.get() {
            return;
        }
        self.current_tab.set(index);
        self.sync_navigation();
        if let Some(page) = self.current_page() {
            page.activate_preview();
        }
    }

    pub fn move_tab(&self, from: i32, to: i32) {
        let count = self.tab_count();
        if from == to || from < 0 || to < 0 || from >= count || to >= count {
            return;
        }
        let active = self.current_page();
        {
            let mut tabs = self.tabs.borrow_mut();
            let tab = tabs.remove(from as usize);
            tabs.insert(to as usize, tab);
        }
        self.tab_bar.move_tab(from, to);
        if let Some(active) = active {
            for (i, tab) in self.tabs.borrow().iter().enumerate() {
                if Rc::ptr_eq(&tab.page, &active) {
                    self.current_tab.set(i as i32);
                }
            }
        }
        self.sync_navigation();
    }

    fn sync_navigation(&self) {
        let Some(page) = self.current_page() else { return };
        let pages: Vec<Rc<FolderPage>> = self.tabs.borrow().iter().map(|tab| tab.page.clone()).collect();
        for tab_page in &pages {
            tab_page.core().set_visible(Rc::ptr_eq(tab_page, &page));
        }
        self.path_bar.set_folder_model(Some(page.model()));
        if self.archive_password.borrow().is_none() {
            let prompt = self.host.upgrade().and_then(|host| host.archive_password_prompt());
            *self.archive_password.borrow_mut() = prompt;
        }
        let prompt = self.archive_password.borrow().clone();
        if let Some(prompt) = prompt {
            prompt.set_model(page.model(), &self.window);
        }
        self.path_bar.close_editor();
        self.sidebar.update_selection(&page.current_url());
        self.path_bar.update_url(&page.current_url());
        self.update_tab_bar();
        self.update_header();
        page.focus_view();
    }

    fn update_tab_bar(&self) {
        let pages: Vec<Rc<FolderPage>> = self.tabs.borrow().iter().map(|tab| tab.page.clone()).collect();
        for (i, page) in pages.iter().enumerate() {
            if i as i32 >= self.tab_bar.count() {
                break;
            }
            let title = page.tab_title();
            if self.tab_bar.tab_title(i as i32) != title {
                self.tab_bar.set_tab_title(i as i32, &title);
            }
        }
        if self.tab_bar.current_index() != self.current_tab.get() {
            self.tab_bar.set_current_index(self.current_tab.get());
        }
    }

    fn header_height(&self) -> f64 {
        self.root.bars_height()
    }

    fn update_header(&self) {
        let Some(page) = self.current_page() else { return };
        let model = page.model().clone();
        self.back.core().set_enabled(model.can_go_back());
        self.forward.core().set_enabled(model.can_go_forward());

        // A tab being dragged out or in keeps the bar up even with one tab, so
        // it can be dragged back.
        self.root.tabs_shown.set(self.tabs.borrow().len() > 1 || self.incoming.get() || self.detaching.get());
        self.root.scope_shown.set(!model.search_text().is_empty());
        self.root.trash_shown.set(model.is_trash() && model.search_text().is_empty());
        self.root.scope_bar.set_model(&model, &page.folder_name());
        self.root.trash_bar.set_model(&model);
        let height = self.header_height();
        let pages: Vec<Rc<FolderPage>> = self.tabs.borrow().iter().map(|tab| tab.page.clone()).collect();
        for page in pages {
            page.set_header_height(height);
        }
        self.root.core.request_layout();
    }

    fn update_background(&self) {
        let active = self.window.is_active();
        self.window.set_background_color(Some(ColorRecipe::from(if active {
            ColorId::TRANSLUCENT_WINDOW_BACKGROUND
        } else {
            ColorId::TRANSLUCENT_WINDOW_BACKGROUND_INACTIVE
        })));
        self.update_blur();
        // Views colour their text by it as they lay out.
        self.window.request_layout();
    }

    fn update_blur(&self) {
        let size = self.window.size();
        let sidebar_width = self.root.sidebar.core().geometry().width;
        let left = if self.root.standalone {
            0.0
        } else if sidebar_width > 0.0 {
            sidebar_width
        } else {
            self.root.sidebar_width.get()
        };
        if left <= 0.0 || size.width <= 0.0 || size.height <= 0.0 {
            self.window.set_background_blur(RectF::default(), 0.0);
            return;
        }
        let radius = Theme::current().window_radius;
        // Extend past the sidebar divider by the corner radius so the opaque
        // content pane hides the right rounded corners cleanly.
        self.window.set_background_blur(RectF::new(0.0, 0.0, size.width.min(left + radius), size.height), radius);
    }

    fn show_context_menu(&self, position: PointF) {
        let Some(page) = self.current_page() else { return };
        let menu = create_folder_menu(page.model());
        menu.popup(&self.window, position);
        *self.menu.borrow_mut() = Some(menu);
    }

    fn show_about(&self) {
        if let Some(dialog) = self.about_dialog.borrow().as_ref() {
            dialog.show();
            return;
        }
        let dialog = AboutDialog::new(&self.window);
        dialog.set_name(&tr("Files"));
        dialog.set_description(&tr("Browses and organizes your files."));
        dialog.set_icon_source("system-file-manager");
        let weak = self.this.clone();
        dialog.set_on_closed(move || {
            let Some(window) = weak.upgrade() else { return };
            let doomed = window.about_dialog.borrow_mut().take();
            post(move || drop(doomed));
        });
        dialog.show();
        *self.about_dialog.borrow_mut() = Some(dialog);
    }

    fn build_main_menu(&self) {
        // Starts reading the shortcut convention, which some rows' keys follow.
        command_keys();
        self.window.set_main_menu(None);
        let main_menu = Menu::new();
        let control: Modifiers = CONTROL;
        let shift: Modifiers = SHIFT;
        let alt: Modifiers = ALT;
        let weak = self.this.clone();
        let on_page = {
            let weak = weak.clone();
            move |action: Rc<dyn Fn(&FolderWindow, &FolderPage)>| {
                let weak = weak.clone();
                move || {
                    if let Some(window) = weak.upgrade() {
                        if let Some(page) = window.current_page() {
                            action(&window, &page);
                        }
                    }
                }
            }
        };
        let on_action = {
            let weak = weak.clone();
            move |name: &str| {
                let weak = weak.clone();
                let name = name.to_owned();
                move || {
                    if let Some(page) = weak.upgrade().and_then(|window| window.current_page()) {
                        trigger_action(page.model(), &name);
                    }
                }
            }
        };
        // A row that shows and does what the folder's action of that name does.
        struct ActionRow {
            menu: Menu,
            index: usize,
            name: String,
        }
        let action_rows: Rc<RefCell<Vec<ActionRow>>> = Rc::new(RefCell::new(Vec::new()));
        let add_action = {
            let action_rows = action_rows.clone();
            let on_action = on_action.clone();
            move |menu: &Menu, name: &str| -> usize {
                let index = menu.add_item(name, on_action(name));
                action_rows.borrow_mut().push(ActionRow { menu: menu.clone(), index, name: name.to_owned() });
                index
            }
        };
        let prepare: Rc<dyn Fn()> = {
            let weak = weak.clone();
            let action_rows = action_rows.clone();
            Rc::new(move || {
                let Some(page) = weak.upgrade().and_then(|window| window.current_page()) else { return };
                let model = page.model();
                model.prepare_context_menu();
                // Without a selection the folder's actions apply to the folder itself;
                // these act on selected items only.
                const ON_SELECTION: [&str; 8] =
                    ["open", "openWith", "showInFolder", "rename", "compress", "trash", "restore", "del"];
                for row in action_rows.borrow().iter() {
                    let action = model.action(&row.name);
                    row.menu.set_item_text(row.index, &action.text);
                    row.menu.set_item_visible(row.index, action.visible);
                    row.menu.set_item_enabled(
                        row.index,
                        action.enabled && (model.has_selection() || !ON_SELECTION.contains(&row.name.as_str())),
                    );
                }
            })
        };

        let application = main_menu.add_submenu(&tr("Files"));
        application.set_role(MenuRole::Application);
        application.add_item(&tr("About Files"), {
            let weak = weak.clone();
            move || {
                if let Some(window) = weak.upgrade() {
                    window.show_about();
                }
            }
        });
        application.add_separator();
        application.add_item(&tr("Hide Files"), {
            let weak = weak.clone();
            move || {
                if let Some(window) = weak.upgrade() {
                    window.window.hide_application();
                }
            }
        });

        // A disk image's window has no tabs, path bar or search field.
        let browser = self.kind == Kind::Browser;
        let file = main_menu.add_submenu(&tr("File"));
        file.add_item(
            &tr("New Window"),
            on_page(Rc::new(|_, page: &FolderPage| page.model().open_in_new_window(&page.current_url()))),
        );
        if browser {
            let new_tab_row = file.add_item(
                &tr("New Tab"),
                on_page(Rc::new(|window: &FolderWindow, page: &FolderPage| window.open_tab(&page.current_url()))),
            );
            file.set_item_key_equivalent(new_tab_row, "t", control);
        }
        add_action(&file, "newFolder");
        add_action(&file, "newTextFile");
        file.add_separator();
        let open = add_action(&file, "open");
        file.set_item_key_equivalent(open, "Return", 0);
        add_action(&file, "openWith");
        add_action(&file, "showInFolder");
        file.add_separator();
        let properties = add_action(&file, "properties");
        let rename = add_action(&file, "rename");
        file.set_item_key_equivalent(rename, "F2", 0);
        add_action(&file, "compress");
        file.add_separator();
        let trash = add_action(&file, "trash");
        add_action(&file, "restore");
        let delete_row = add_action(&file, "del");
        file.set_item_key_equivalent(delete_row, "Delete", 0);
        add_action(&file, "emptyTrash");
        file.add_separator();
        if browser {
            let find = file.add_item(&tr("Find"), {
                let weak = weak.clone();
                move || {
                    if let Some(window) = weak.upgrade() {
                        window.path_bar.open_search();
                    }
                }
            });
            file.set_item_key_equivalent(find, "f", control);
            file.add_separator();
        }
        let close_row = if browser {
            file.add_item(&tr("Close Tab"), {
                let weak = weak.clone();
                move || {
                    if let Some(window) = weak.upgrade() {
                        window.close_tab(window.current_tab.get());
                    }
                }
            })
        } else {
            file.add_item(&tr("Close Window"), {
                let weak = weak.clone();
                move || {
                    if let Some(window) = weak.upgrade() {
                        window.close();
                    }
                }
            })
        };
        file.set_item_key_equivalent(close_row, "w", control);
        file.set_on_about_to_show({
            let (prepare, file) = (prepare.clone(), file.clone());
            move || {
                prepare();
                // The folder's keys differ between the two shortcut conventions.
                if command_keys() {
                    file.set_item_key_equivalent(properties, "i", CONTROL);
                    file.set_item_key_equivalent(trash, "BackSpace", CONTROL);
                } else {
                    file.set_item_key_equivalent(properties, "Return", ALT);
                    file.set_item_key_equivalent(trash, "Delete", 0);
                }
            }
        });

        let edit = main_menu.add_submenu(&tr("Edit"));
        let undo = add_action(&edit, "undo");
        edit.set_item_key_equivalent(undo, "z", control);
        let redo = add_action(&edit, "redo");
        edit.set_item_key_equivalent(redo, "z", control | shift);
        edit.add_separator();
        let cut = add_action(&edit, "cut");
        edit.set_item_key_equivalent(cut, "x", control);
        let copy = add_action(&edit, "copy");
        edit.set_item_key_equivalent(copy, "c", control);
        let paste = add_action(&edit, "paste");
        edit.set_item_key_equivalent(paste, "v", control);
        let select_all = edit.add_item(&tr("Select All"), on_page(Rc::new(|_, page: &FolderPage| page.model().select_all())));
        edit.set_item_key_equivalent(select_all, "a", control);
        edit.set_on_about_to_show({
            let prepare = prepare.clone();
            move || prepare()
        });

        let view = main_menu.add_submenu(&tr("View"));
        let icons = view.add_item(&tr("as Icons"), || Preferences::instance().set_view_method(view_method::GRID));
        let list = view.add_item(&tr("as List"), || Preferences::instance().set_view_method(view_method::LIST));
        view.add_separator();
        let sort = view.add_submenu(&tr("Sort By"));
        view.add_separator();
        let hidden = add_action(&view, "showHidden");
        view.add_separator();
        let refresh = view.add_item(&tr("Refresh"), on_page(Rc::new(|_, page: &FolderPage| page.model().refresh())));
        view.set_item_key_equivalent(refresh, "F5", 0);
        view.set_on_about_to_show({
            let (prepare, view) = (prepare.clone(), view.clone());
            move || {
                prepare();
                let preferences = Preferences::instance();
                view.set_item_checked(icons, preferences.view_method() == view_method::GRID);
                view.set_item_checked(list, preferences.view_method() == view_method::LIST);
                if command_keys() {
                    view.set_item_key_equivalent(hidden, ".", CONTROL | SHIFT);
                } else {
                    view.set_item_key_equivalent(hidden, "h", CONTROL);
                }
            }
        });
        sort.set_on_about_to_show({
            let (weak, sort) = (weak.clone(), sort.clone());
            move || {
                sort.clear();
                let page = weak.upgrade().and_then(|window| window.current_page());
                let trash = page.is_some_and(|page| page.model().is_trash());
                let preferences = Preferences::instance();
                let sort_mode = if trash { preferences.trash_sort_mode() } else { preferences.sort_mode() };
                let sort_item = |text: &str, mode: i32| {
                    let index = sort.add_item(text, move || {
                        let preferences = Preferences::instance();
                        if trash {
                            preferences.set_trash_sort(mode, preferences.trash_sort_desc());
                        } else {
                            preferences.set_sort(mode, preferences.sort_desc());
                        }
                    });
                    sort.set_item_checked(index, sort_mode == mode);
                };
                sort_item(&tr("Name"), sort_column::NAME);
                if trash {
                    sort_item(&tr("Original Location"), sort_column::ORIGINAL_PATH);
                }
                sort_item(
                    &if trash { tr("Date Deleted") } else { tr("Date") },
                    if trash { sort_column::DELETION_TIME } else { sort_column::MODIFIED_TIME },
                );
                if !trash {
                    sort_item(&tr("Type"), sort_column::TYPE);
                }
                sort_item(&tr("Size"), sort_column::SIZE);
            }
        });

        let go = main_menu.add_submenu(&tr("Go"));
        let back = go.add_item(&tr("Back"), on_page(Rc::new(|_, page: &FolderPage| page.go_back())));
        let forward = go.add_item(&tr("Forward"), on_page(Rc::new(|_, page: &FolderPage| page.go_forward())));
        let enclosing = go.add_item(&tr("Enclosing Folder"), on_page(Rc::new(|_, page: &FolderPage| page.model().up())));
        go.add_separator();
        if browser {
            let location = go.add_item(&tr("Go to Location…"), {
                let weak = weak.clone();
                move || {
                    if let Some(window) = weak.upgrade() {
                        window.path_bar.open_editor();
                    }
                }
            });
            go.set_item_key_equivalent(location, "l", control);
        }
        let server = go.add_item(&tr("Connect to Server…"), {
            let weak = weak.clone();
            move || {
                if let Some(window) = weak.upgrade() {
                    window.sidebar.connect_to_server();
                }
            }
        });
        go.set_item_key_equivalent(server, "k", control);
        go.set_on_about_to_show({
            let (weak, go) = (weak.clone(), go.clone());
            move || {
                let page = weak.upgrade().and_then(|window| window.current_page());
                go.set_item_enabled(back, page.as_ref().is_some_and(|page| page.model().can_go_back()));
                go.set_item_enabled(forward, page.as_ref().is_some_and(|page| page.model().can_go_forward()));
                let command = command_keys();
                go.set_item_key_equivalent(back, if command { "[" } else { "Left" }, if command { CONTROL } else { alt });
                go.set_item_key_equivalent(forward, if command { "]" } else { "Right" }, if command { CONTROL } else { alt });
                go.set_item_key_equivalent(enclosing, "Up", if command { CONTROL } else { alt });
            }
        });

        let window_menu = main_menu.add_submenu(&tr("Window"));
        window_menu.set_role(MenuRole::Windows);
        window_menu.add_item(&tr("Minimize"), {
            let weak = weak.clone();
            move || {
                if let Some(window) = weak.upgrade() {
                    window.window.minimize();
                }
            }
        });
        let zoom = window_menu.add_item(&tr("Zoom"), {
            let weak = weak.clone();
            move || {
                if let Some(window) = weak.upgrade() {
                    window.window.set_maximized(!window.window.states().maximized);
                }
            }
        });
        if !browser {
            window_menu.set_on_about_to_show({
                let (weak, window_menu) = (weak.clone(), window_menu.clone());
                move || {
                    if let Some(window) = weak.upgrade() {
                        window_menu.set_item_enabled(zoom, !window.fitted.get());
                    }
                }
            });
            self.window.set_main_menu(Some(&main_menu));
            *self.main_menu.borrow_mut() = Some(main_menu);
            return;
        }
        window_menu.add_separator();
        let previous_tab = window_menu.add_item(&tr("Show Previous Tab"), {
            let weak = weak.clone();
            move || {
                if let Some(window) = weak.upgrade() {
                    let count = 1.max(window.tab_count());
                    window.set_current_tab((window.current_tab.get() + window.tab_count() - 1) % count);
                }
            }
        });
        window_menu.set_item_key_equivalent(previous_tab, "Tab", control | shift);
        let next_tab = window_menu.add_item(&tr("Show Next Tab"), {
            let weak = weak.clone();
            move || {
                if let Some(window) = weak.upgrade() {
                    let count = 1.max(window.tab_count());
                    window.set_current_tab((window.current_tab.get() + 1) % count);
                }
            }
        });
        window_menu.set_item_key_equivalent(next_tab, "Tab", control);
        window_menu.set_on_about_to_show({
            let (weak, window_menu) = (weak.clone(), window_menu.clone());
            move || {
                if let Some(window) = weak.upgrade() {
                    window_menu.set_item_enabled(previous_tab, window.tab_count() > 1);
                    window_menu.set_item_enabled(next_tab, window.tab_count() > 1);
                }
            }
        });

        self.window.set_main_menu(Some(&main_menu));
        *self.main_menu.borrow_mut() = Some(main_menu);
    }

    fn notify_message(&self, message: &str) {
        self.toast.show(message, Duration::from_millis(3000), "", None);
    }

    pub fn main_menu(&self) -> Option<Menu> {
        self.window.main_menu()
    }
}

impl FolderModelHost for FolderWindow {
    fn open_folders(&self, paths: &[String]) {
        if let Some(host) = self.host.upgrade() {
            host.open_folders(paths);
        }
    }

    fn show_properties(&self, items: &FileItemList) {
        if let Some(host) = self.host.upgrade() {
            host.show_properties(items, Some(&self.window));
        }
    }

    fn show_open_with(&self, url: &str) {
        if let Some(host) = self.host.upgrade() {
            host.show_open_with(url, Some(&self.window));
        }
    }

    fn confirm_delete(&self, urls: &[String]) {
        if let Some(host) = self.host.upgrade() {
            host.confirm_delete(urls, Some(&self.window));
        }
    }

    fn confirm_empty_trash(&self) {
        if let Some(host) = self.host.upgrade() {
            host.confirm_empty_trash(Some(&self.window));
        }
    }

    fn confirm_launch(&self, path: &str) {
        if let Some(host) = self.host.upgrade() {
            host.confirm_launch(path, Some(&self.window));
        }
    }

    fn notify(&self, message: &str) {
        self.notify_message(message);
    }

    fn open_disk_image_window(&self, path: &str) {
        if let Some(host) = self.host.upgrade() {
            host.open_disk_image_window(path);
        }
    }
}

