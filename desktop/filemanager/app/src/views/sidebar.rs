// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The window's title over the places, favourites first, which take drops and
//! reorder by dragging.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use danphe_base::Subscription;
use danphe_base::i18n::tr;
use danphe_base::url;
use danphe_filemanager_core::places::PlacesModel;
use danphe_ui::clipboard::MimeData;
use danphe_ui::colors::{ColorId, ColorRecipe, color};
use danphe_ui::drag::{DragEvent, DropOffer, MOVE_ACTION, NO_ACTION, COPY_ACTION, taken_drop_action};
use danphe_ui::event::{MouseButton, PointerEvent};
use danphe_ui::painter::{Corners, RoundedShape};
use danphe_ui::text::Elide;
use danphe_ui::view::new_view_cyclic;
use danphe_ui::{Color, Label, Menu, Painter, PointF, RectF, ScrollView, SizeF, Theme, ThemeIcon, View, ViewCore, Window, new_view};

use crate::style;

const SMALL_SPACING: f64 = 6.0;

/// The dialogs the sidebar's places ask for: connecting to a server, its
/// password, a volume's passphrase and the questions about a server's key or
/// a device that failed. The file manager's dialogs provide them.
pub trait SidebarDialogs {
    fn connect_to_server(&self, parent: Option<Window>, places: &Rc<PlacesModel>);
    #[allow(clippy::too_many_arguments)]
    fn ask_password(
        &self,
        parent: Option<Window>,
        places: &Rc<PlacesModel>,
        address: &str,
        user: &str,
        domain: &str,
        needs_domain: bool,
        anonymous_allowed: bool,
        retry: bool,
    );
    fn ask_passphrase(&self, parent: Option<Window>, places: &Rc<PlacesModel>, udi: &str, name: &str);
    fn ask_host_key(&self, parent: Option<Window>, places: &Rc<PlacesModel>, address: &str, fingerprint: &str, changed: bool);
    fn show_device_error(&self, parent: Option<Window>, message: &str);
    /// The open dialogs in the language of now.
    fn retranslate(&self);
}

// Where a place is now: disks come and go, and favourites change in other
// windows, while a menu opened on one stays up.
fn favorite_row(places: &PlacesModel, url: &str) -> i32 {
    for row in 0..places.favorite_count() {
        if places.at(row).url == url {
            return row;
        }
    }
    -1
}

fn device_row(places: &PlacesModel, udi: &str) -> i32 {
    for row in 0..places.count() {
        if places.at(row).udi == udi {
            return row;
        }
    }
    -1
}

struct Row {
    icon: Rc<ThemeIcon>,
    label: Rc<Label>,
    eject: Rc<ThemeIcon>,
    section: Rc<Label>,
    rect: Cell<RectF>,
    eject_rect: Cell<RectF>,
    eject_visible: Cell<bool>,
}

/// The places: every length on the device grid, so no row lands on half a
/// pixel at a fractional scale.
struct SidebarList {
    core: ViewCore,
    this: RefCell<Weak<SidebarList>>,
    sidebar: Weak<SideBar>,
    favorites: Rc<Label>,
    rows: RefCell<Vec<Row>>,
    selected: Cell<i32>,
    pressed_row: Cell<i32>,
    pressed_button: Cell<MouseButton>,
    press: Cell<Option<PointF>>,
    eject_hovered: Cell<i32>,
    menu_row: Cell<i32>,
    drag_row: Cell<i32>,
    drop_index: Cell<i32>,
    drop_target_row: Cell<i32>,
    drop_rejected_row: Cell<i32>,
    drop_y: Cell<f64>,
    drop_source_actions: Cell<u32>,
    drop_answer: Cell<u32>,
    drop_urls: RefCell<Vec<String>>,
    menu: RefCell<Option<Menu>>,
}

impl SidebarList {
    fn new(sidebar: Weak<SideBar>) -> Rc<SidebarList> {
        let favorites = Label::new(&tr("Favorites"));
        let list = new_view(|core| SidebarList {
            core,
            this: RefCell::new(Weak::new()),
            sidebar,
            favorites: favorites.clone(),
            rows: RefCell::new(Vec::new()),
            selected: Cell::new(-1),
            pressed_row: Cell::new(-1),
            pressed_button: Cell::new(MouseButton::Left),
            press: Cell::new(None),
            eject_hovered: Cell::new(-1),
            menu_row: Cell::new(-1),
            drag_row: Cell::new(-1),
            drop_index: Cell::new(-1),
            drop_target_row: Cell::new(-1),
            drop_rejected_row: Cell::new(-1),
            drop_y: Cell::new(0.0),
            drop_source_actions: Cell::new(NO_ACTION),
            drop_answer: Cell::new(NO_ACTION),
            drop_urls: RefCell::new(Vec::new()),
            menu: RefCell::new(None),
        });
        *list.this.borrow_mut() = Rc::downgrade(&list);
        list.core.set_name("places");
        list.core.add_child(favorites);
        list
    }

    fn places(&self) -> Option<Rc<PlacesModel>> {
        self.sidebar.upgrade().map(|sidebar| sidebar.places.clone())
    }

    fn snap(&self, value: f64) -> f64 {
        style::snap(value, self.core.window().map_or(1.0, |window| window.scale()))
    }

    fn side_inset(&self) -> f64 {
        self.snap(SMALL_SPACING * 1.5)
    }

    fn row_height(&self) -> f64 {
        self.snap(32.0f64.max(style::font_height() + 12.0))
    }

    fn rebuild(&self) {
        let Some(places) = self.places() else { return };
        let count = places.count() as usize;
        {
            let mut rows = self.rows.borrow_mut();
            while rows.len() > count {
                if let Some(row) = rows.pop() {
                    let views: [Rc<dyn View>; 4] = [row.icon, row.label, row.eject, row.section];
                    for view in &views {
                        self.core.take_child(view);
                    }
                }
            }
            while rows.len() < count {
                let icon = ThemeIcon::new("", 20.0);
                icon.set_theme_size(20);
                let label = Label::new("");
                label.set_elide(Elide::Right);
                let eject = ThemeIcon::new("media-eject-symbolic", 16.0);
                eject.set_theme_size(16);
                let section = Label::new("");
                self.core.add_child(icon.clone());
                self.core.add_child(label.clone());
                self.core.add_child(eject.clone());
                self.core.add_child(section.clone());
                rows.push(Row {
                    icon,
                    label,
                    eject,
                    section,
                    rect: Cell::new(RectF::default()),
                    eject_rect: Cell::new(RectF::default()),
                    eject_visible: Cell::new(false),
                });
            }
        }
        self.core.request_layout();
        self.core.request_paint();
    }

    fn retranslate(&self) {
        self.favorites.set_text(&tr("Favorites"));
        self.core.request_layout();
    }

    fn set_selected(&self, row: i32) {
        self.selected.set(row);
        self.core.request_layout();
        self.core.request_paint();
    }

    fn style_section(label: &Label) {
        label.set_font_size(9.0 * 4.0 / 3.0);
        label.set_weight(700);
        label.set_color(Some(ColorRecipe::from(Theme::current().disabled_text)));
        label.set_vertically_centered(true);
    }

    fn place(&self, width: f64) {
        let Some(places) = self.places() else { return };
        let theme = Theme::current();
        let active = self.core.window().is_none_or(|window| window.is_active());
        let inset = self.side_inset();
        let row_height = self.row_height();
        let spacing = self.snap(3.0);

        Self::style_section(&self.favorites);
        let header_height = self.snap(32.0);
        self.favorites.core().set_geometry(RectF::new(
            inset + SMALL_SPACING,
            0.0,
            (width - inset - SMALL_SPACING).max(0.0),
            header_height,
        ));

        let mut y = header_height;
        let mut category = "Favorites".to_owned();
        let rows = self.rows.borrow();
        let mut i = 0;
        while i < places.count() && (i as usize) < rows.len() {
            let place = places.at(i);
            let row = &rows[i as usize];
            if place.category != category && !place.category.is_empty() {
                category = place.category.clone();
                Self::style_section(&row.section);
                row.section.set_text(&tr(&category));
                row.section.core().set_visible(true);
                let height = self.snap(36.0);
                let left = self.snap(inset + SMALL_SPACING);
                row.section.core().set_geometry(RectF::new(left, y, (width - left - SMALL_SPACING).max(0.0), height));
                y += height;
            } else {
                category = place.category.clone();
                row.section.core().set_visible(false);
            }

            row.rect.set(RectF::new(0.0, y, width, row_height));
            let checked = i == self.selected.get();
            let color = if !active {
                theme.disabled_text
            } else if checked {
                theme.highlight
            } else {
                theme.text
            };
            row.icon.set_icon_name(&place.icon_name);
            row.icon.set_color(Some(ColorRecipe::from(color)));
            let icon_x = self.snap(inset + SMALL_SPACING);
            let icon_size = self.snap(20.0);
            row.icon.core().set_geometry(RectF::new(icon_x, y + self.snap((row_height - icon_size) / 2.0), icon_size, icon_size));

            let eject_visible = (place.is_device() && place.can_eject)
                || (place.is_device() && !place.setup_needed() && !place.path().is_empty() && place.path() != "/");
            row.eject_visible.set(eject_visible);
            let eject_size = self.snap(28.0);
            let eject_rect = RectF::new(
                self.snap(width - inset - SMALL_SPACING - eject_size),
                y + self.snap((row_height - eject_size) / 2.0),
                eject_size,
                eject_size,
            );
            row.eject_rect.set(eject_rect);
            row.eject.core().set_visible(eject_visible);
            let glyph = self.snap(14.0);
            row.eject.core().set_geometry(RectF::new(
                eject_rect.x + self.snap((eject_size - glyph) / 2.0),
                eject_rect.y + self.snap((eject_size - glyph) / 2.0),
                glyph,
                glyph,
            ));
            row.eject.set_color(Some(ColorRecipe::from(color)));
            row.eject.core().set_opacity(if self.eject_hovered.get() == i { 0.85 } else { 0.45 });

            row.label.set_text(&place.display_name());
            row.label.set_color(Some(ColorRecipe::from(color)));
            let label_x = self.snap(icon_x + icon_size + SMALL_SPACING);
            let label_right = (if eject_visible { eject_rect.x } else { width - inset }) - self.snap(SMALL_SPACING);
            let label_height = row.label.size_hint().height;
            row.label.core().set_geometry(RectF::new(
                label_x,
                y + self.snap((row_height - label_height) / 2.0),
                (label_right - label_x).max(0.0),
                label_height,
            ));
            row.label.core().set_opacity(1.0);
            let dragged = if self.drag_row.get() == i { 0.45 } else { 1.0 };
            row.icon.core().set_opacity(dragged);
            row.label.core().set_opacity(dragged);

            y += row_height + spacing;
            i += 1;
        }
    }

    fn row_at(&self, point: PointF) -> i32 {
        for (i, row) in self.rows.borrow().iter().enumerate() {
            let rect = row.rect.get();
            if point.y >= rect.y && point.y < rect.y + rect.height {
                return i as i32;
            }
        }
        -1
    }

    fn open_menu(&self, row: i32, position: PointF) {
        let (Some(places), Some(window)) = (self.places(), self.core.window()) else { return };
        let sidebar = self.sidebar.clone();
        let place = places.at(row);
        let target = if !place.path().is_empty() { place.path() } else { place.url.clone() };
        let favorite = row < places.favorite_count();
        let eject = place.is_device() && place.can_eject;
        let unmount = place.is_device() && !place.setup_needed() && !place.path().is_empty() && place.path() != "/";

        let menu = Menu::new();
        let new_tab = menu.add_item(&tr("Open In New Tab"), {
            let (sidebar, target) = (sidebar.clone(), target.clone());
            move || {
                if let Some(sidebar) = sidebar.upgrade() {
                    let handler = sidebar.on_open_in_new_tab.borrow().clone();
                    if let Some(handler) = handler {
                        handler(&target);
                    }
                }
            }
        });
        menu.set_item_enabled(new_tab, !place.is_device() || !place.setup_needed());
        menu.add_item(&tr("Open In New Window"), {
            let (sidebar, target) = (sidebar.clone(), target.clone());
            move || {
                if let Some(sidebar) = sidebar.upgrade() {
                    let handler = sidebar.on_open_in_new_window.borrow().clone();
                    if let Some(handler) = handler {
                        handler(&target);
                    }
                }
            }
        });
        if favorite {
            menu.add_separator();
            menu.add_item(&tr("Remove from Favorites"), {
                let (sidebar, url) = (sidebar.clone(), place.url.clone());
                move || {
                    let Some(sidebar) = sidebar.upgrade() else { return };
                    let current = favorite_row(&sidebar.places, &url);
                    if current >= 0 {
                        sidebar.places.remove_favorite(current);
                    }
                }
            });
        }
        if eject || unmount {
            menu.add_separator();
        }
        if eject {
            menu.add_item(&tr("Eject"), {
                let (sidebar, udi) = (sidebar.clone(), place.udi.clone());
                move || {
                    let Some(sidebar) = sidebar.upgrade() else { return };
                    let current = device_row(&sidebar.places, &udi);
                    if current >= 0 {
                        sidebar.places.request_eject(current);
                    }
                }
            });
        }
        if unmount {
            menu.add_item(&tr("Unmount"), {
                let (sidebar, udi) = (sidebar.clone(), place.udi.clone());
                move || {
                    let Some(sidebar) = sidebar.upgrade() else { return };
                    let current = device_row(&sidebar.places, &udi);
                    if current >= 0 {
                        sidebar.places.request_teardown(current);
                    }
                }
            });
        }
        self.menu_row.set(row);
        let weak = self.this.borrow().clone();
        menu.set_on_closed(move || {
            if let Some(list) = weak.upgrade() {
                list.menu_row.set(-1);
                list.core.request_paint();
            }
        });
        self.core.request_paint();
        menu.popup(&window, self.core.map_to_window(position));
        *self.menu.borrow_mut() = Some(menu);
    }

    fn clear_drop(&self) {
        self.drop_index.set(-1);
        self.drop_target_row.set(-1);
        self.drop_rejected_row.set(-1);
    }

    fn position_drop(&self, y: f64, internal: bool, urls: &[String]) {
        let Some(places) = self.places() else { return };
        let count = places.favorite_count();
        let can_pin = !urls.is_empty() && places.can_add_favorites(urls);
        self.drop_target_row.set(-1);
        self.drop_rejected_row.set(-1);

        if !internal {
            let row = self.row_at(PointF::new(self.core.geometry().width / 2.0, y));
            if row >= 0 {
                let rect = self.rows.borrow()[row as usize].rect.get();
                // Favourite rows keep their edges for pinning between rows.
                let edge = if can_pin && row < count { rect.height / 4.0 } else { 0.0 };
                if y >= rect.y + edge && y <= rect.y + rect.height - edge {
                    self.drop_index.set(-1);
                    self.drop_answer.set(places.drop_actions(urls, row, self.drop_source_actions.get()));
                    if self.drop_answer.get() != NO_ACTION {
                        self.drop_target_row.set(row);
                    } else {
                        self.drop_rejected_row.set(row);
                    }
                    return;
                }
            }
            if !can_pin || row >= count {
                self.drop_index.set(-1);
                return;
            }
        }

        let favorites = self.favorites.core().geometry();
        let mut boundary = favorites.y + favorites.height;
        self.drop_index.set(count);
        let rows = self.rows.borrow();
        for i in 0..count {
            let rect = rows[i as usize].rect.get();
            if y < rect.y + rect.height / 2.0 {
                self.drop_index.set(i);
                boundary = rect.y;
                break;
            }
            boundary = rect.y + rect.height;
        }
        self.drop_y.set(boundary);
        if y > boundary + 24.0 {
            self.drop_index.set(-1);
        }
    }
}

impl View for SidebarList {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    fn accepts_pointer(&self) -> bool {
        true
    }

    fn size_hint(&self) -> SizeF {
        SizeF::new(0.0, self.height_for_width(0.0))
    }

    fn height_for_width(&self, _width: f64) -> f64 {
        let Some(places) = self.places() else { return 0.0 };
        let row_height = self.row_height();
        let spacing = self.snap(3.0);
        let mut y = self.snap(32.0);
        let mut category = "Favorites".to_owned();
        for i in 0..places.count() {
            let place = places.at(i);
            if place.category != category {
                category = place.category.clone();
                // An unnamed section takes no room.
                if !category.is_empty() {
                    y += self.snap(36.0);
                }
            }
            y += row_height + spacing;
        }
        if places.count() > 0 {
            y -= spacing;
        }
        y + self.snap(SMALL_SPACING)
    }

    fn layout(&self) {
        self.place(self.core.geometry().width);
    }

    fn paint(&self, painter: &mut Painter) {
        let Some(places) = self.places() else { return };
        let theme = Theme::current();
        let inset = self.side_inset();
        let rows = self.rows.borrow();
        let mut i = 0;
        while i < places.count() && (i as usize) < rows.len() {
            let row = &rows[i as usize];
            let checked = i == self.selected.get();
            let drop_target = i == self.drop_target_row.get();
            let rejected = i == self.drop_rejected_row.get();
            let menu = i == self.menu_row.get();
            let pressed = i == self.pressed_row.get();
            let mut fill = Color { r: 0, g: 0, b: 0, a: 0 };
            if rejected {
                fill = style::with_alpha(style::DANGER, 0.16);
            } else if pressed || drop_target || menu {
                fill = color(ColorId::ITEM_PRESSED);
            } else if checked {
                fill = style::text_alpha(0.05);
            }
            let border = if drop_target || rejected || menu { 2.0 } else { 0.0 };
            i += 1;
            if fill.a == 0 && border == 0.0 {
                continue;
            }
            let rect = row.rect.get();
            painter.draw_rounded_rect(
                RectF::new(inset, rect.y, rect.width - inset * 2.0, rect.height),
                RoundedShape::new(theme.medium_radius, 0.0, Corners::Circular),
                fill,
                border,
                if rejected { style::DANGER } else { theme.highlight },
            );
        }

        // Where a dragged folder would be pinned among the favourites.
        if self.drop_index.get() >= 0 {
            let x = inset + SMALL_SPACING;
            let width = self.core.geometry().width - x - inset;
            let drop_y = self.drop_y.get();
            painter.draw_rounded_rect(
                RectF::new(x, drop_y - 1.0, width, 2.0),
                RoundedShape::new(1.0, 0.0, Corners::Circular),
                theme.highlight,
                0.0,
                Color::TRANSPARENT,
            );
            painter.draw_rounded_rect(
                RectF::new(x - 3.0, drop_y - 3.0, 6.0, 6.0),
                RoundedShape::new(3.0, 0.0, Corners::Circular),
                theme.highlight,
                0.0,
                Color::TRANSPARENT,
            );
        }
    }

    fn pointer_move(&self, event: &PointerEvent) {
        let Some(places) = self.places() else { return };
        let row = self.row_at(event.position);
        let eject = if row >= 0 && {
            let rows = self.rows.borrow();
            rows[row as usize].eject_visible.get() && rows[row as usize].eject_rect.get().contains(event.position)
        } {
            row
        } else {
            -1
        };
        if eject != self.eject_hovered.get() {
            self.eject_hovered.set(eject);
            self.core.request_layout();
        }

        // A favourite dragged up or down the list is pinned elsewhere.
        if let Some(press) = self.press.get() {
            if self.pressed_row.get() >= 0
                && self.pressed_row.get() < places.favorite_count()
                && (event.position.y - press.y).abs() > 10.0
            {
                self.drag_row.set(self.pressed_row.get());
            }
        }
        if self.drag_row.get() >= 0 {
            self.position_drop(event.position.y, true, &[]);
            self.core.request_layout();
        }
    }

    fn hover_move(&self, event: &PointerEvent) {
        self.pointer_move(event);
    }

    fn pointer_leave(&self) {
        if self.eject_hovered.get() >= 0 {
            self.eject_hovered.set(-1);
            self.core.request_layout();
        }
    }

    fn pointer_press(&self, event: &PointerEvent) {
        self.pressed_row.set(self.row_at(event.position));
        self.press.set(Some(event.position));
        self.pressed_button.set(event.button);
        self.core.request_paint();
    }

    fn pointer_release(&self, event: &PointerEvent) {
        let row = self.pressed_row.replace(-1);
        self.core.request_paint();
        let (Some(places), Some(sidebar)) = (self.places(), self.sidebar.upgrade()) else { return };

        if self.drag_row.get() >= 0 {
            if self.drop_index.get() >= 0 {
                places.move_favorite(self.drag_row.get(), self.drop_index.get());
            }
            self.drag_row.set(-1);
            self.clear_drop();
            self.core.request_layout();
            return;
        }

        if row < 0 || row != self.row_at(event.position) || row >= places.count() {
            return;
        }
        let place = places.at(row);

        if self.pressed_button.get() == MouseButton::Right {
            self.open_menu(row, event.position);
            return;
        }
        if self.pressed_button.get() != MouseButton::Left {
            return;
        }

        let hit_eject = {
            let rows = self.rows.borrow();
            rows[row as usize].eject_visible.get() && rows[row as usize].eject_rect.get().contains(event.position)
        };
        if hit_eject {
            if place.can_eject {
                places.request_eject(row);
            } else {
                places.request_teardown(row);
            }
            return;
        }

        if place.is_device() && place.setup_needed() {
            places.request_setup(row);
        } else {
            let handler = sidebar.on_clicked.borrow().clone();
            if let Some(handler) = handler {
                handler(&if !place.path().is_empty() { place.path() } else { place.url.clone() });
            }
        }
    }

    // Drops: files go into a place, folders may also be pinned between favourites.
    fn can_drop(&self, offer: &dyn DropOffer) -> bool {
        offer.has_mime_type("text/uri-list")
    }

    fn drag_enter(&self, event: &DragEvent) {
        self.drop_urls.borrow_mut().clear();
        let Some(offer) = &event.offer else { return };
        self.drop_source_actions.set(offer.source_actions());
        let weak = self.this.borrow().clone();
        offer.read(
            "text/uri-list",
            Box::new(move |data| {
                let Some(list) = weak.upgrade() else { return };
                let mut mime = MimeData::new();
                mime.set_data("text/uri-list", data);
                *list.drop_urls.borrow_mut() = mime.urls();
            }),
        );
    }

    fn drag_update(&self, event: &DragEvent) -> u32 {
        let urls = self.drop_urls.borrow().clone();
        self.position_drop(event.position.y, false, &urls);
        self.core.request_paint();
        if self.drop_target_row.get() >= 0 {
            return self.drop_answer.get();
        }
        if self.drop_index.get() >= 0 { MOVE_ACTION } else { NO_ACTION }
    }

    fn drag_leave(&self) {
        self.clear_drop();
        self.core.request_paint();
    }

    fn drop(&self, event: &DragEvent) -> u32 {
        let Some(places) = self.places() else { return NO_ACTION };
        let picked = event.offer.as_ref().map_or(NO_ACTION, |offer| offer.action());
        let action = taken_drop_action(self.drop_answer.get(), picked);
        let urls = self.drop_urls.borrow().clone();
        let mut accepted = false;
        if self.drop_target_row.get() >= 0 {
            accepted = places.drop_into(&urls, self.drop_target_row.get(), action);
        } else if self.drop_index.get() >= 0 {
            accepted = places.add_favorites(&urls, self.drop_index.get());
        }
        let target = self.drop_target_row.get();
        self.clear_drop();
        self.core.request_paint();
        if !accepted {
            return NO_ACTION;
        }
        if target >= 0 { action } else { COPY_ACTION }
    }
}

pub struct SideBar {
    core: ViewCore,
    this: Weak<SideBar>,
    places: Rc<PlacesModel>,
    header_height: f64,
    title: Rc<Label>,
    scroll: Rc<ScrollView>,
    list: Rc<SidebarList>,
    selected_path: RefCell<String>,
    dialogs: RefCell<Option<Rc<dyn SidebarDialogs>>>,
    subscriptions: RefCell<Vec<Subscription>>,
    on_clicked: RefCell<Option<Rc<dyn Fn(&str)>>>,
    on_open_in_new_tab: RefCell<Option<Rc<dyn Fn(&str)>>>,
    on_open_in_new_window: RefCell<Option<Rc<dyn Fn(&str)>>>,
}

impl SideBar {
    /// Dragging its edge resizes it in this range.
    pub const DEFAULT_WIDTH: f64 = 190.0;
    pub const MINIMUM_WIDTH: f64 = 140.0;
    pub const MAXIMUM_WIDTH: f64 = 400.0;

    /// The header's height, which the title fills.
    pub fn new(header_height: f64) -> Rc<SideBar> {
        Self::with_places(header_height, PlacesModel::new(true, "", None))
    }

    pub fn with_places(header_height: f64, places: Rc<PlacesModel>) -> Rc<SideBar> {
        let title = Label::new("");
        let scroll = ScrollView::new();
        let sidebar = new_view_cyclic(|core, this: &Weak<SideBar>| {
            let list = SidebarList::new(this.clone());
            scroll.set_content_view(list.clone());
            SideBar {
                core,
                this: this.clone(),
                places,
                header_height,
                title: title.clone(),
                scroll: scroll.clone(),
                list,
                selected_path: RefCell::new(String::new()),
                dialogs: RefCell::new(None),
                subscriptions: RefCell::new(Vec::new()),
                on_clicked: RefCell::new(None),
                on_open_in_new_tab: RefCell::new(None),
                on_open_in_new_window: RefCell::new(None),
            }
        });
        sidebar.core.set_name("sideBar");
        title.set_font_size(12.0 * 4.0 / 3.0);
        // Never shown: the window buttons take its line.
        title.core().set_visible(false);
        title.set_elide(Elide::Right);
        sidebar.core.add_child(title);
        sidebar.core.add_child(scroll);

        let weak = sidebar.this.clone();
        let mut subscriptions = Vec::new();
        subscriptions.push(sidebar.places.changed.connect({
            let weak = weak.clone();
            move |_| {
                let Some(sidebar) = weak.upgrade() else { return };
                sidebar.list.rebuild();
                let path = sidebar.selected_path.borrow().clone();
                sidebar.update_selection(&path);
                sidebar.scroll.core().request_layout();
            }
        }));
        subscriptions.push(sidebar.places.favorites_changed.connect({
            let weak = weak.clone();
            move |_| {
                let Some(sidebar) = weak.upgrade() else { return };
                let path = sidebar.selected_path.borrow().clone();
                sidebar.update_selection(&path);
            }
        }));
        subscriptions.push(sidebar.places.device_setup_done.connect({
            let weak = weak.clone();
            move |path| {
                let Some(sidebar) = weak.upgrade() else { return };
                // Once the device is mounted, as if it had been clicked.
                let handler = sidebar.on_clicked.borrow().clone();
                if let Some(handler) = handler {
                    handler(path);
                }
            }
        }));
        subscriptions.push(sidebar.places.password_requested.connect({
            let weak = weak.clone();
            move |(address, user, domain, needs_domain, anonymous_allowed, retry)| {
                let Some(sidebar) = weak.upgrade() else { return };
                let dialogs = sidebar.dialogs.borrow().clone();
                if let Some(dialogs) = dialogs {
                    dialogs.ask_password(
                        sidebar.core.window(),
                        &sidebar.places,
                        address,
                        user,
                        domain,
                        *needs_domain,
                        *anonymous_allowed,
                        *retry,
                    );
                }
            }
        }));
        subscriptions.push(sidebar.places.host_key_requested.connect({
            let weak = weak.clone();
            move |(address, fingerprint, changed)| {
                let Some(sidebar) = weak.upgrade() else { return };
                let dialogs = sidebar.dialogs.borrow().clone();
                if let Some(dialogs) = dialogs {
                    dialogs.ask_host_key(sidebar.core.window(), &sidebar.places, address, fingerprint, *changed);
                }
            }
        }));
        subscriptions.push(sidebar.places.passphrase_requested.connect({
            let weak = weak.clone();
            move |(udi, name)| {
                let Some(sidebar) = weak.upgrade() else { return };
                let dialogs = sidebar.dialogs.borrow().clone();
                if let Some(dialogs) = dialogs {
                    dialogs.ask_passphrase(sidebar.core.window(), &sidebar.places, udi, name);
                }
            }
        }));
        subscriptions.push(sidebar.places.device_operation_failed.connect({
            let weak = weak.clone();
            move |message| {
                let Some(sidebar) = weak.upgrade() else { return };
                let dialogs = sidebar.dialogs.borrow().clone();
                if let Some(dialogs) = dialogs {
                    dialogs.show_device_error(sidebar.core.window(), message);
                }
            }
        }));
        *sidebar.subscriptions.borrow_mut() = subscriptions;
        sidebar.list.rebuild();
        sidebar
    }

    pub fn places(&self) -> &Rc<PlacesModel> {
        &self.places
    }

    pub fn set_dialogs(&self, dialogs: Option<Rc<dyn SidebarDialogs>>) {
        *self.dialogs.borrow_mut() = dialogs;
    }

    pub fn set_on_clicked(&self, handler: impl Fn(&str) + 'static) {
        *self.on_clicked.borrow_mut() = Some(Rc::new(handler));
    }

    pub fn set_on_open_in_new_tab(&self, handler: impl Fn(&str) + 'static) {
        *self.on_open_in_new_tab.borrow_mut() = Some(Rc::new(handler));
    }

    pub fn set_on_open_in_new_window(&self, handler: impl Fn(&str) + 'static) {
        *self.on_open_in_new_window.borrow_mut() = Some(Rc::new(handler));
    }

    /// The Connect to Server dialog, over the window.
    pub fn connect_to_server(&self) {
        let dialogs = self.dialogs.borrow().clone();
        if let Some(dialogs) = dialogs {
            dialogs.connect_to_server(self.core.window(), &self.places);
        }
    }

    pub fn set_title(&self, title: &str) {
        self.title.set_text(title);
    }

    /// The places and the open dialogs in the language of now; what the
    /// dialogs were given stays.
    pub fn retranslate(&self) {
        self.list.retranslate();
        self.places.retranslate();
        let dialogs = self.dialogs.borrow().clone();
        if let Some(dialogs) = dialogs {
            dialogs.retranslate();
        }
    }

    /// Lights the place showing the folder.
    pub fn update_selection(&self, path: &str) {
        *self.selected_path.borrow_mut() = path.to_owned();
        let mut selected = path.to_owned();
        if let Some(local) = url::to_local_file(&selected) {
            selected = local.to_string_lossy().into_owned();
        }
        if selected.starts_with("trash:/") {
            selected = "trash:/".to_owned();
        }

        let mut row = -1;
        for i in 0..self.places.count() {
            let place = self.places.at(i);
            let mut place_url = place.url.clone();
            if place_url.starts_with("trash:/") {
                place_url = "trash:/".to_owned();
            }
            if selected == place.path() || selected == place_url {
                row = i;
                break;
            }
        }
        self.list.set_selected(row);
    }
}

impl View for SideBar {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    fn size_hint(&self) -> SizeF {
        SizeF::new(Self::DEFAULT_WIDTH, 0.0)
    }

    fn layout(&self) {
        let theme = Theme::current();
        let window = self.core.window();
        let scale = window.as_ref().map_or(1.0, |window| window.scale());
        let width = self.core.geometry().width;

        self.title.set_color(Some(ColorRecipe::from(if window.as_ref().is_none_or(|window| window.is_active()) {
            theme.text
        } else {
            theme.disabled_text
        })));
        let left = (SMALL_SPACING * 1.5 * scale).round() / scale + SMALL_SPACING;
        let right = theme.large_spacing + SMALL_SPACING;
        self.title.set_vertically_centered(true);
        self.title.core().set_geometry(RectF::new(
            left,
            SMALL_SPACING,
            (width - left - right).max(0.0),
            self.header_height - SMALL_SPACING,
        ));

        let top = ((self.header_height + SMALL_SPACING) * scale).round() / scale;
        self.scroll.core().set_geometry(RectF::new(0.0, top, width, (self.core.geometry().height - top).max(0.0)));
    }

    fn paint(&self, painter: &mut Painter) {
        // A step below the folder view's colour in both modes.
        painter.fill_rect(self.core.local_rect(), style::with_alpha(Theme::current().background, 0.7));

        // The header backdrop's hairline, down the edge: 0.5 px, below 2x a
        // device pixel with its alpha scaled to the same weight.
        let scale = painter.scale();
        let device_pixels = 1.0f64.max((0.5 * scale).round());
        let line_width = device_pixels / scale;
        let separator = color(ColorId::HEADER_SEPARATOR);
        let geometry = self.core.geometry();
        painter.draw_rounded_rect(
            RectF::new(geometry.width - line_width, 0.0, line_width, geometry.height),
            RoundedShape::new(0.0, 0.0, Corners::Circular),
            separator.with_alpha(separator.a as f64 / 255.0 * 0.5 * scale / device_pixels),
            0.0,
            Color::TRANSPARENT,
        );
    }
}
