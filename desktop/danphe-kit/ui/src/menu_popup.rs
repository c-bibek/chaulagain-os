// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! A menu as a popup: rows over the compositor's blur (its glass where the
//! compositor draws one), driven by the pointer or the keyboard. Choosing a
//! row, Escape or a press elsewhere closes it. Submenus open beside their
//! rows in popups of their own; only the root menu grabs, and keys go to the
//! innermost open menu. A drop-down scrolls with a bar, opens on its checked
//! row and finds rows by the start typed.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::time::Duration;

use danphe_base::EventLoop;
use danphe_base::event_loop::TimerId;

use crate::bubble_shape::{BubbleShape, Edge};
use crate::colors::{ColorId, ColorProvider, ColorRecipe};
use crate::event::{ALT, CONTROL, FocusReason, KeyEvent, PointerEvent, SUPER};
use crate::geometry::{Color, PointF, RectF, SizeF};
use crate::icon::{Icon, ThemeIcon};
use crate::keys;
use crate::label::Label;
use crate::menu::{Menu, MenuInner};
use crate::painter::{Corners, Painter, RoundedShape, theme_corners};
use crate::popup_glass::PopupGlass;
use crate::scroll_bar::ScrollBar;
use crate::scroll_view::{BarPolicy, ScrollView};
use crate::text::{FontFamily, TextBlock};
use crate::theme::Theme;
use crate::view::{View, ViewCore, ViewRc, new_view};
use crate::window::{PopupAnchor, PopupPlacement, Window};

// Row, separator and surface metrics.
const ROW_HEIGHT: f64 = 26.0;
const SEPARATOR_HEIGHT: f64 = 12.0;
const MINIMUM_ROW_WIDTH: f64 = 158.0;
const CONTENT_MARGIN: f64 = 5.0;
const VERTICAL_CONTENT_MARGIN: f64 = 5.0;
const ROW_PADDING: f64 = 8.0;
const LABEL_PADDING: f64 = 4.0;
const ITEM_SPACING: f64 = 10.0;
const SHORTCUT_SPACING: f64 = 26.0;
const CHECK_SIZE: f64 = 12.0;
const CHECK_SPACING: f64 = 7.0;
const ICON_SIZE: f64 = 22.0;
const GLYPH_SIZE: f64 = 16.0;
// A row's chevron slot, and how far a submenu overlaps its menu's frame.
const ARROW_SIZE: f64 = 20.0;
const SUBMENU_OVERLAP: f64 = 2.0;
// The backstop for the pointer leaving towards nowhere.
const SUBMENU_DISMISS_DELAY: Duration = Duration::from_millis(50);
// A menu keeps this far from the screen's edges.
const SCREEN_MARGIN: f64 = 6.0;
const DROP_DOWN_HEIGHT: f64 = 240.0;
// A desktop menu's scroll indicator.
const INDICATOR_WIDTH: f64 = 3.0;
const INDICATOR_MINIMUM_LENGTH: f64 = 24.0;
// Letters typed within this long of each other make up one search.
const SEARCH_TIMEOUT: Duration = Duration::from_millis(1000);

fn folded(text: &str) -> String {
    text.to_uppercase()
}

fn color(id: ColorId) -> Color {
    ColorProvider::current().get(id)
}

struct Row {
    index: usize,
    label: Option<Rc<Label>>,
    shortcut: Option<Rc<Label>>,
    check: Option<Rc<Icon>>,
    glyph: Option<Rc<Icon>>,
    icon: Option<Rc<ThemeIcon>>,
    arrow: Option<Rc<Icon>>,
    rect: RectF,
}

/// The rows, in the scroll view of the surface.
pub(crate) struct Rows {
    core: ViewCore,
    this: RefCell<Weak<Rows>>,
    menu: Weak<MenuInner>,
    scroll_view: RefCell<Weak<ScrollView>>,
    trailing_inset: Cell<f64>,
    rows: RefCell<Vec<Row>>,
    check_column: bool,
    current: Cell<i32>,
    // The highlight follows the keyboard until the pointer moves over a row.
    keyboard: Cell<bool>,
    pointer_inside: Cell<bool>,
    pointer: Cell<PointF>,
    centre_row: Cell<i32>,
    search: RefCell<String>,
    search_timer: Cell<Option<TimerId>>,
}

impl Rows {
    fn new(menu: &Menu, from_keyboard: bool) -> Rc<Rows> {
        let items = menu.0.items.borrow().clone();
        let check_column = items.iter().any(|item| item.visible && item.checked());
        let rows = new_view(|core| Rows {
            core,
            this: RefCell::new(Weak::new()),
            menu: Rc::downgrade(&menu.0),
            scroll_view: RefCell::new(Weak::new()),
            trailing_inset: Cell::new(0.0),
            rows: RefCell::new(Vec::new()),
            check_column,
            current: Cell::new(-1),
            keyboard: Cell::new(from_keyboard),
            pointer_inside: Cell::new(false),
            pointer: Cell::new(PointF::default()),
            centre_row: Cell::new(-1),
            search: RefCell::new(String::new()),
            search_timer: Cell::new(None),
        });
        *rows.this.borrow_mut() = Rc::downgrade(&rows);
        let mut list = Vec::new();
        for (index, item) in items.iter().enumerate() {
            if !item.visible {
                continue;
            }
            let mut row = Row {
                index,
                label: None,
                shortcut: None,
                check: None,
                glyph: None,
                icon: None,
                arrow: None,
                rect: RectF::default(),
            };
            if !item.separator {
                let label = Label::new(&item.text);
                label.set_vertically_centered(true);
                label.set_font_family(if item.font_family.is_empty() {
                    FontFamily::System
                } else {
                    FontFamily::Named(item.font_family.clone())
                });
                rows.core.add_child(label.as_view());
                row.label = Some(label);
                if item.checked() {
                    let check = Icon::new("check", CHECK_SIZE);
                    rows.core.add_child(check.as_view());
                    row.check = Some(check);
                }
                if !item.glyph.is_empty() {
                    let glyph = Icon::new(&item.glyph, GLYPH_SIZE);
                    rows.core.add_child(glyph.as_view());
                    row.glyph = Some(glyph);
                } else if !item.icon.is_empty() {
                    let icon = ThemeIcon::new(&item.icon, ICON_SIZE);
                    rows.core.add_child(icon.as_view());
                    row.icon = Some(icon);
                }
                if !item.shortcut.is_empty() {
                    let shortcut = Label::new(&item.shortcut);
                    shortcut.set_vertically_centered(true);
                    rows.core.add_child(shortcut.as_view());
                    row.shortcut = Some(shortcut);
                }
                if item.submenu.is_some() {
                    let arrow = Icon::new("angle-right", ARROW_SIZE);
                    rows.core.add_child(arrow.as_view());
                    row.arrow = Some(arrow);
                }
            }
            list.push(row);
        }
        *rows.rows.borrow_mut() = list;
        // Opened from the keyboard a drop-down lights its chosen row, so
        // Return keeps it and the arrows move on from it.
        if from_keyboard && menu.0.popup.borrow().drop_down {
            rows.current.set(rows.checked_row());
        }
        rows.update_colors();
        rows
    }

    fn menu(&self) -> Option<Menu> {
        self.menu.upgrade().map(Menu::from_inner)
    }

    fn item_enabled(&self, row: usize) -> bool {
        let Some(menu) = self.menu() else { return false };
        let index = self.rows.borrow()[row].index;
        menu.is_item_enabled(index)
    }

    fn item_has_submenu(&self, row: usize) -> bool {
        let Some(menu) = self.menu() else { return false };
        let index = self.rows.borrow()[row].index;
        menu.submenu(index).is_some()
    }

    fn row_count(&self) -> i32 {
        self.rows.borrow().len() as i32
    }

    fn is_separator(&self, row: usize) -> bool {
        self.rows.borrow()[row].label.is_none()
    }

    pub fn checked_row(&self) -> i32 {
        let Some(menu) = self.menu() else { return -1 };
        let items = menu.0.items.borrow();
        for (i, row) in self.rows.borrow().iter().enumerate() {
            if row.label.is_some() && items[row.index].checked() {
                return i as i32;
            }
        }
        -1
    }

    // The row scrolled to the middle of the view, once laid out.
    fn centre_on_open(&self, row: i32) {
        self.centre_row.set(row);
    }

    pub fn current(&self) -> i32 {
        self.current.get()
    }

    pub fn is_keyboard_driven(&self) -> bool {
        self.keyboard.get()
    }

    pub fn pointer_inside(&self) -> bool {
        self.pointer_inside.get()
    }

    // The lit row's item, or -1.
    pub fn current_item(&self) -> i32 {
        let current = self.current.get();
        if current >= 0 { self.rows.borrow()[current as usize].index as i32 } else { -1 }
    }

    fn set_current_item(&self, item: usize, keyboard: bool) {
        let found = self.rows.borrow().iter().position(|row| row.index == item && row.label.is_some());
        if let Some(row) = found {
            self.keyboard.set(keyboard);
            self.set_current(row as i32);
            self.update_colors();
        }
    }

    // The row the open submenu hangs off, or -1.
    pub fn submenu_row(&self) -> i32 {
        let Some(menu) = self.menu() else { return -1 };
        let Some(open) = menu.0.popup.borrow().open_submenu.clone() else { return -1 };
        let items = menu.0.items.borrow();
        for (i, row) in self.rows.borrow().iter().enumerate() {
            if items[row.index].submenu.as_ref().is_some_and(|submenu| submenu.same(&open)) {
                return i as i32;
            }
        }
        -1
    }

    fn has_open_submenu(&self) -> bool {
        self.menu().is_some_and(|menu| menu.0.popup.borrow().open_submenu.is_some())
    }

    pub fn pointer_moved(&self, window_point: PointF) {
        let Some(menu) = self.menu() else { return };
        self.pointer.set(window_point);
        self.pointer_inside.set(true);
        let row = self.row_at(self.core.map_from_window(window_point));
        // After a key, motion elsewhere leaves the highlight alone until the
        // pointer comes back over the list.
        if self.keyboard.get() && row < 0 && menu.0.popup.borrow().drop_down {
            return;
        }
        self.keyboard.set(false);
        // Over the menu's own margin with a submenu open: the row stays lit
        // and the hover check decides, as when the pointer leaves the menu.
        if row < 0 && self.has_open_submenu() {
            self.set_current(self.submenu_row());
            menu.schedule_submenu_check();
            return;
        }
        self.set_current(row);
        // Another row takes the submenu down; a row with one opens it.
        if self.has_open_submenu() && row != self.submenu_row() {
            menu.close_submenu();
        }
        if row >= 0 && self.item_has_submenu(row as usize) {
            self.open_submenu(row, false);
        }
    }

    pub fn pointer_left(&self) {
        let Some(menu) = self.menu() else { return };
        self.pointer_inside.set(false);
        // A row whose submenu is open stays lit while the pointer goes over.
        if self.has_open_submenu() {
            self.set_current(self.submenu_row());
            menu.schedule_submenu_check();
        } else if !self.keyboard.get() {
            self.set_current(-1);
        }
        if let Some(parent) = menu.parent_menu() {
            parent.schedule_submenu_check();
        }
    }

    // Against the menu's frame, two pixels over it, its first row level
    // with the row; mirrored to the other side when it does not fit, slid
    // to stay on screen.
    fn open_submenu(&self, row: i32, from_keyboard: bool) {
        let Some(menu) = self.menu() else { return };
        let (index, row_y) = {
            let rows = self.rows.borrow();
            (rows[row as usize].index, rows[row as usize].rect.y)
        };
        let Some(submenu) = menu.submenu(index) else { return };
        let open = menu.0.popup.borrow().open_submenu.clone();
        if !menu.is_item_enabled(index) || (open.as_ref().is_some_and(|open| open.same(&submenu)) && submenu.is_open()) {
            return;
        }
        let Some(window) = self.core.window() else { return };
        menu.close_submenu();
        let top = self.core.map_to_window(PointF::new(0.0, row_y)).y;
        let placement = PopupPlacement {
            anchor_rect: RectF::new(
                SUBMENU_OVERLAP,
                top - VERTICAL_CONTENT_MARGIN,
                (window.size().width - 2.0 * SUBMENU_OVERLAP).max(1.0),
                ROW_HEIGHT,
            ),
            anchor: PopupAnchor::TopRight,
            gravity: PopupAnchor::BottomRight,
            flip_x: true,
            flip_y: false,
            slide: true,
            ..PopupPlacement::default()
        };
        submenu.open(&window, placement, from_keyboard, false);
        if !submenu.is_open() {
            return;
        }
        {
            let mut popup = menu.0.popup.borrow_mut();
            popup.open_submenu = Some(submenu.clone());
            popup.submenu_from_keyboard = from_keyboard;
        }
        if from_keyboard {
            self.keyboard.set(true);
            if let Some(rows) = submenu.rows() {
                rows.step(1);
            }
        }
        self.set_current(row);
        self.update_colors();
        self.core.request_paint();
    }

    pub fn submenu_closed(&self) {
        if !self.pointer_inside.get() && !self.keyboard.get() {
            self.set_current(-1);
        }
        self.update_colors();
        self.core.request_paint();
    }

    // The view moved under a still pointer.
    fn scrolled(&self) {
        if self.pointer_inside.get() && !self.keyboard.get() {
            self.set_current(self.row_at(self.core.map_from_window(self.pointer.get())));
        }
    }

    pub fn key(&self, event: &KeyEvent) -> bool {
        let Some(menu) = self.menu() else { return false };
        // The innermost open menu takes the keys.
        let open = menu.0.popup.borrow().open_submenu.clone();
        if let Some(open) = open {
            if let Some(rows) = open.rows() {
                return rows.key(event);
            }
        }
        if menu.0.popup.borrow().drop_down { self.drop_down_key(event) } else { self.desktop_key(event) }
    }

    fn choose(&self, row: i32, from_keyboard: bool) {
        let Some(menu) = self.menu() else { return };
        if self.item_has_submenu(row as usize) {
            self.open_submenu(row, from_keyboard);
        } else {
            let index = self.rows.borrow()[row as usize].index;
            menu.activate(index);
        }
    }

    fn label_padding(&self) -> f64 {
        if self.check_column { CHECK_SIZE + CHECK_SPACING } else { LABEL_PADDING }
    }

    fn glyph_padding(row: &Row) -> f64 {
        if row.glyph.is_some() {
            GLYPH_SIZE + ITEM_SPACING
        } else if row.icon.is_some() {
            ICON_SIZE + ITEM_SPACING
        } else {
            0.0
        }
    }

    // A row's own width; a drop-down measures its rows in the menu's font.
    fn row_width(&self, row: &Row) -> f64 {
        let Some(menu) = self.menu() else { return 0.0 };
        let maximum = menu.0.items.borrow()[row.index].maximum_width;
        let width = self.natural_row_width(&menu, row);
        if maximum > 0.0 { width.min(maximum) } else { width }
    }

    fn natural_row_width(&self, menu: &Menu, row: &Row) -> f64 {
        let Some(label) = &row.label else { return 0.0 };
        let mut text = label.size_hint().width;
        let (family, item_text) = {
            let items = menu.0.items.borrow();
            (items[row.index].font_family.clone(), items[row.index].text.clone())
        };
        if !family.is_empty() {
            let mut probe = TextBlock::new(item_text);
            probe.set_layout_mode(label.core().text_layout_mode());
            text = probe.size_hint().width;
        }
        let mut width = self.label_padding() + Self::glyph_padding(row) + text;
        if let Some(shortcut) = &row.shortcut {
            width += shortcut.size_hint().width + SHORTCUT_SPACING;
        }
        if row.arrow.is_some() {
            width += ARROW_SIZE + ITEM_SPACING;
        }
        MINIMUM_ROW_WIDTH.max(width.ceil() + 2.0 * ROW_PADDING)
    }

    fn selectable(&self, row: i32) -> bool {
        row >= 0 && row < self.row_count() && !self.is_separator(row as usize) && self.item_enabled(row as usize)
    }

    fn row_at(&self, point: PointF) -> i32 {
        if !self.core.local_rect().contains(point) {
            return -1;
        }
        for (i, row) in self.rows.borrow().iter().enumerate() {
            if row.rect.contains(point) {
                return if row.label.is_some() { i as i32 } else { -1 };
            }
        }
        -1
    }

    // A desktop menu's keys: the arrows wrap round the enabled rows.
    fn desktop_key(&self, event: &KeyEvent) -> bool {
        let Some(menu) = self.menu() else { return false };
        match event.key {
            keys::UP => self.step(-1),
            keys::DOWN => self.step(1),
            keys::HOME => {
                self.current.set(-1);
                self.step(1);
            }
            keys::END => {
                self.current.set(-1);
                self.step(-1);
            }
            keys::RETURN | keys::KEYPAD_ENTER => {
                let current = self.current.get();
                if self.selectable(current) {
                    self.choose(current, true);
                } else if current < 0 {
                    menu.root_menu().close();
                }
            }
            keys::SPACE => {
                let current = self.current.get();
                if self.selectable(current) {
                    self.choose(current, true);
                }
            }
            keys::RIGHT => {
                let current = self.current.get();
                if self.selectable(current) && self.item_has_submenu(current as usize) {
                    self.open_submenu(current, true);
                } else if menu.parent_menu().is_none() {
                    let handler = menu.0.navigate_right.borrow().clone();
                    if let Some(handler) = handler {
                        handler();
                    }
                }
            }
            keys::LEFT => {
                if menu.parent_menu().is_some() {
                    menu.close();
                } else {
                    let handler = menu.0.navigate_left.borrow().clone();
                    if let Some(handler) = handler {
                        handler();
                    }
                }
            }
            keys::ESCAPE => menu.close(),
            _ => {}
        }
        true
    }

    // A drop-down's keys: the arrows stop at the ends, and typing finds rows.
    fn drop_down_key(&self, event: &KeyEvent) -> bool {
        let Some(menu) = self.menu() else { return false };
        match event.key {
            keys::DOWN => self.move_highlight(1),
            keys::UP => self.move_highlight(-1),
            keys::PAGE_DOWN => self.move_highlight(self.page_step()),
            keys::PAGE_UP => self.move_highlight(-self.page_step()),
            keys::HOME => self.set_highlight(self.selectable_from(0, 1)),
            keys::END => self.set_highlight(self.selectable_from(self.row_count() - 1, -1)),
            keys::RETURN | keys::KEYPAD_ENTER => self.activate_highlighted(),
            keys::SPACE => {
                // Part of a name being typed, such as "Noto Sans".
                if !self.search.borrow().is_empty() {
                    self.search(" ");
                } else {
                    self.activate_highlighted();
                }
            }
            keys::ESCAPE | keys::TAB => menu.close(),
            _ => {
                if event.text.as_bytes().first().is_some_and(|byte| *byte >= 0x20)
                    && event.modifiers & (CONTROL | ALT | SUPER) == 0
                {
                    self.search(&event.text);
                }
            }
        }
        true
    }

    fn step(&self, direction: i32) {
        self.keyboard.set(true);
        let count = self.row_count();
        let mut row = self.current.get();
        if row < 0 {
            row = if direction > 0 { -1 } else { count };
        }
        for _ in 0..count {
            row = (row + direction + count * 2) % count;
            if self.selectable(row) {
                self.set_current(row);
                self.ensure_visible(row);
                return;
            }
        }
    }

    // The first enabled row from a row on in a direction, or -1.
    fn selectable_from(&self, mut row: i32, direction: i32) -> i32 {
        while row >= 0 && row < self.row_count() {
            if self.selectable(row) {
                return row;
            }
            row += direction;
        }
        -1
    }

    fn set_highlight(&self, row: i32) {
        if row < 0 {
            return;
        }
        self.keyboard.set(true);
        self.set_current(row);
        self.ensure_visible(row);
    }

    // Keys move on from the lit row, or from the chosen one while the
    // pointer has lit none, past separators and disabled rows.
    fn move_highlight(&self, step: i32) {
        let count = self.row_count();
        if count == 0 {
            return;
        }
        let direction = if step > 0 { 1 } else { -1 };
        let from = if self.current.get() >= 0 { self.current.get() } else { self.checked_row() };
        if from < 0 {
            self.set_highlight(self.selectable_from(if step > 0 { 0 } else { count - 1 }, direction));
            return;
        }
        let target = (from + step).clamp(0, count - 1);
        let row = self.selectable_from(target, direction);
        self.set_highlight(if row >= 0 { row } else { self.selectable_from(target, -direction) });
    }

    fn page_step(&self) -> i32 {
        let viewport = self.scroll_view.borrow().upgrade().map_or(0.0, |view| view.core().geometry().height);
        1.max((viewport / ROW_HEIGHT).floor() as i32 - 1)
    }

    fn activate_highlighted(&self) {
        let Some(menu) = self.menu() else { return };
        let current = self.current.get();
        if self.selectable(current) {
            let index = self.rows.borrow()[current as usize].index;
            menu.activate(index);
        } else {
            menu.close();
        }
    }

    // Typing lights the next row that starts with what was typed; the same
    // letter again steps through the rows starting with it.
    fn search(&self, typed: &str) {
        let Some(menu) = self.menu() else { return };
        self.search.borrow_mut().push_str(&folded(typed));
        if let Some(event_loop) = EventLoop::current() {
            if let Some(timer) = self.search_timer.take() {
                event_loop.stop_timer(timer);
            }
            let weak = self.this.borrow().clone();
            let timer = event_loop.start_timer(SEARCH_TIMEOUT, false, move || {
                if let Some(rows) = weak.upgrade() {
                    rows.search_timer.set(None);
                    rows.search.borrow_mut().clear();
                }
            });
            self.search_timer.set(Some(timer));
        }
        let search = self.search.borrow().clone();
        let first_char = search.chars().next();
        let repeated = search.chars().all(|c| Some(c) == first_char);
        let prefix: String = if repeated { first_char.map(String::from).unwrap_or_default() } else { search };
        let start = if self.current.get() >= 0 { self.current.get() } else { self.checked_row() };
        let first = if start < 0 { 0 } else { start + if repeated { 1 } else { 0 } };
        let count = self.row_count();
        for i in 0..count {
            let row = (first + i) % count;
            if !self.selectable(row) {
                continue;
            }
            let index = self.rows.borrow()[row as usize].index;
            if folded(&menu.item_text(index)).starts_with(&prefix) {
                self.set_highlight(row);
                return;
            }
        }
    }

    fn ensure_visible(&self, row: i32) {
        let view = self.scroll_view.borrow().upgrade();
        if let (Some(view), true) = (view, row >= 0) {
            let rect = self.rows.borrow()[row as usize].rect;
            view.ensure_visible(rect);
        }
    }

    fn set_current(&self, row: i32) {
        if self.current.replace(row) == row {
            return;
        }
        self.update_colors();
        self.core.request_paint();
    }

    fn update_colors(&self) {
        let Some(menu) = self.menu() else { return };
        let open = menu.0.popup.borrow().open_submenu.clone();
        let items = menu.0.items.borrow();
        let current = self.current.get();
        for (i, row) in self.rows.borrow().iter().enumerate() {
            let Some(label) = &row.label else { continue };
            let item = &items[row.index];
            let enabled = item.enabled;
            let opened = match (&open, &item.submenu) {
                (Some(open), Some(submenu)) => open.same(submenu),
                _ => false,
            };
            let active = enabled && (i as i32 == current || opened);
            let text: Option<ColorRecipe> = if !enabled {
                Some(ColorId::MENU_DISABLED_TEXT.into())
            } else if active {
                Some(ColorId::HIGHLIGHTED_TEXT.into())
            } else {
                None
            };
            label.set_color(text);
            if let Some(check) = &row.check {
                check.set_color(text);
            }
            if let Some(glyph) = &row.glyph {
                glyph.set_color(text);
            }
            if let Some(shortcut) = &row.shortcut {
                shortcut.set_color(Some(
                    if !enabled {
                        ColorId::MENU_DISABLED_TEXT
                    } else if active {
                        ColorId::HIGHLIGHTED_TEXT
                    } else {
                        ColorId::MENU_SHORTCUT_TEXT
                    }
                    .into(),
                ));
            }
            if let Some(arrow) = &row.arrow {
                arrow.set_color(Some(
                    if active {
                        ColorId::HIGHLIGHTED_TEXT
                    } else if enabled {
                        ColorId::MENU_ARROW
                    } else {
                        ColorId::MENU_ARROW_DISABLED
                    }
                    .into(),
                ));
            }
        }
    }
}

impl Drop for Rows {
    fn drop(&mut self) {
        if let (Some(timer), Some(event_loop)) = (self.search_timer.take(), EventLoop::current()) {
            event_loop.stop_timer(timer);
        }
    }
}

impl View for Rows {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    fn size_hint(&self) -> SizeF {
        let mut width: f64 = 0.0;
        let mut height = 0.0;
        for row in self.rows.borrow().iter() {
            height += if row.label.is_some() { ROW_HEIGHT } else { SEPARATOR_HEIGHT };
            if row.label.is_some() {
                width = width.max(self.row_width(row));
            }
        }
        SizeF::new(width, height)
    }

    fn accepts_pointer(&self) -> bool {
        true
    }

    fn layout(&self) {
        let mut y = 0.0;
        let width = self.core.geometry().width - self.trailing_inset.get();
        let lead = self.label_padding();
        for row in self.rows.borrow_mut().iter_mut() {
            let Some(label) = &row.label else {
                row.rect = RectF::new(0.0, y, width, SEPARATOR_HEIGHT);
                y += SEPARATOR_HEIGHT;
                continue;
            };
            row.rect = RectF::new(0.0, y, width, ROW_HEIGHT);
            if let Some(check) = &row.check {
                check.core().set_geometry(RectF::new(
                    row.rect.x + ROW_PADDING,
                    y + ((ROW_HEIGHT - CHECK_SIZE) / 2.0).round(),
                    CHECK_SIZE,
                    CHECK_SIZE,
                ));
            }
            if let Some(glyph) = &row.glyph {
                glyph.core().set_geometry(RectF::new(
                    row.rect.x + ROW_PADDING + lead,
                    y + ((ROW_HEIGHT - GLYPH_SIZE) / 2.0).round(),
                    GLYPH_SIZE,
                    GLYPH_SIZE,
                ));
            }
            if let Some(icon) = &row.icon {
                icon.core().set_geometry(RectF::new(
                    row.rect.x + ROW_PADDING + lead,
                    y + ((ROW_HEIGHT - ICON_SIZE) / 2.0).round(),
                    ICON_SIZE,
                    ICON_SIZE,
                ));
            }
            let mut right = row.rect.right() - ROW_PADDING;
            if let Some(arrow) = &row.arrow {
                arrow.core().set_geometry(RectF::new(
                    right - ARROW_SIZE,
                    y + ((ROW_HEIGHT - ARROW_SIZE) / 2.0).round(),
                    ARROW_SIZE,
                    ARROW_SIZE,
                ));
                right -= ARROW_SIZE + ITEM_SPACING;
            }
            if let Some(shortcut) = &row.shortcut {
                let shortcut_width = shortcut.size_hint().width;
                shortcut.core().set_geometry(RectF::new(right - shortcut_width, y, shortcut_width, ROW_HEIGHT));
                right -= shortcut_width + SHORTCUT_SPACING;
            }
            let left = row.rect.x + ROW_PADDING + lead + Self::glyph_padding(row);
            label.core().set_geometry(RectF::new(left, y, (right - left).max(0.0), ROW_HEIGHT));
            y += ROW_HEIGHT;
        }

        let centre = self.centre_row.get();
        let view = self.scroll_view.borrow().upgrade();
        if let (true, Some(view)) = (centre >= 0, view) {
            let rect = self.rows.borrow()[centre as usize].rect;
            self.centre_row.set(-1);
            let viewport = view.core().geometry().height;
            view.set_scroll_position(PointF::new(0.0, rect.y + rect.height / 2.0 - viewport / 2.0));
        }
    }

    fn paint(&self, painter: &mut Painter) {
        let Some(menu) = self.menu() else { return };
        let theme = Theme::current();
        let items = menu.0.items.borrow();
        for (i, row) in self.rows.borrow().iter().enumerate() {
            if row.label.is_none() {
                // One device pixel, centred, kept on the pixel grid.
                let line = color(ColorId::MENU_SEPARATOR);
                let height = 1.0 / painter.scale();
                painter.draw_rounded_rect(
                    RectF::new(
                        row.rect.x + theme.large_spacing,
                        row.rect.y + (SEPARATOR_HEIGHT - height) / 2.0,
                        row.rect.width - 2.0 * theme.large_spacing,
                        height,
                    ),
                    RoundedShape::new(0.0, 0.0, Corners::Circular),
                    line,
                    0.0,
                    Color::TRANSPARENT,
                );
                continue;
            }
            if i as i32 == self.current.get() && items[row.index].enabled {
                painter.draw_rounded_rect(
                    row.rect,
                    RoundedShape::new(theme.window_radius - CONTENT_MARGIN, 0.0, theme_corners()),
                    color(ColorId::MENU_HIGHLIGHT),
                    0.0,
                    Color::TRANSPARENT,
                );
            }
        }
    }

    fn pointer_move(&self, event: &PointerEvent) {
        self.pointer_moved(self.core.map_to_window(event.position));
    }

    fn pointer_press(&self, event: &PointerEvent) {
        self.pointer_moved(self.core.map_to_window(event.position));
    }

    fn pointer_release(&self, event: &PointerEvent) {
        // Choosing is on release, over the row the pointer is on then; a row
        // with a submenu only opens it.
        let row = self.row_at(event.position);
        if row >= 0 {
            self.choose(row, false);
        }
    }
}

// A desktop menu's scroll indicator, drawn over the rows of a menu that
// scrolls.
struct ScrollIndicator {
    core: ViewCore,
    view: Weak<ScrollView>,
}

impl View for ScrollIndicator {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    fn paint(&self, painter: &mut Painter) {
        let Some(view) = self.view.upgrade() else { return };
        let viewport = view.core().geometry().height;
        let content = view.content_size().height;
        if content <= viewport {
            return;
        }
        let track = self.core.geometry().height;
        let length = INDICATOR_MINIMUM_LENGTH.max(track * viewport / content);
        let travel = (track - length) * view.scroll_position().y / (content - viewport);
        let bar = RectF::new(0.0, travel, INDICATOR_WIDTH, length);
        painter.draw_smooth_rectangle(bar, INDICATOR_WIDTH / 2.0, color(ColorId::MENU_SCROLL_INDICATOR), 0.0, Color::TRANSPARENT);
    }
}

/// The popup's content: the background and the scrolling rows, with a
/// drop-down's scroll bar or a desktop menu's indicator.
pub(crate) struct Surface {
    core: ViewCore,
    menu: Weak<MenuInner>,
    scroll: Rc<ScrollView>,
    rows: Rc<Rows>,
    indicator: Option<Rc<ScrollIndicator>>,
    arrow_position: Cell<f64>,
    glass: PopupGlass,
}

impl Surface {
    fn new(menu: &Menu, from_keyboard: bool) -> Rc<Surface> {
        let drop_down = menu.0.popup.borrow().drop_down;
        let scroll = ScrollView::new();
        let rows = scroll.set_content(Rows::new(menu, from_keyboard));
        *rows.scroll_view.borrow_mut() = Rc::downgrade(&scroll);
        rows.trailing_inset.set(CONTENT_MARGIN);
        scroll.set_elastic(false);
        scroll.set_vertical_bar_policy(if drop_down { BarPolicy::AlwaysOn } else { BarPolicy::AlwaysOff });
        let indicator =
            (!drop_down).then(|| new_view(|core| ScrollIndicator { core, view: Rc::downgrade(&scroll) }));
        let surface = new_view(|core| Surface {
            core,
            menu: Rc::downgrade(&menu.0),
            scroll: scroll.clone(),
            rows: rows.clone(),
            indicator: indicator.clone(),
            arrow_position: Cell::new(0.0),
            glass: PopupGlass::default(),
        });
        surface.core.add_child(scroll.as_view());
        if let Some(indicator) = &indicator {
            surface.core.add_child(indicator.as_view());
        }
        let (weak_rows, weak_indicator) = (Rc::downgrade(&rows), indicator.as_ref().map(Rc::downgrade));
        scroll.set_on_scrolled(move || {
            if let Some(rows) = weak_rows.upgrade() {
                rows.scrolled();
            }
            if let Some(indicator) = weak_indicator.as_ref().and_then(Weak::upgrade) {
                indicator.core.request_paint();
            }
        });
        // The row under the pointer is lit whether or not a button is held.
        surface.core.set_tracks_hover(true);
        surface
    }


    fn menu(&self) -> Option<Menu> {
        self.menu.upgrade().map(Menu::from_inner)
    }

    fn shape(&self) -> BubbleShape {
        self.menu().map(|menu| menu.bubble(self.core.geometry().size(), self.arrow_position.get())).unwrap_or_default()
    }

    // Painted as a path rather than a rounded rect.
    fn is_shaped(&self) -> bool {
        self.menu().is_some_and(|menu| {
            let popup = menu.0.popup.borrow();
            popup.arrow_edge != Edge::None || popup.continuous_corners
        })
    }
}

impl View for Surface {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    // The arrow's length added across its edge, and the edge it stands on
    // at least long enough to show it.
    fn size_hint(&self) -> SizeF {
        let Some(menu) = self.menu() else { return SizeF::default() };
        let rows = self.rows.size_hint();
        let shape = menu.bubble(SizeF::default(), 0.0);
        let across = matches!(shape.arrow_edge, Edge::Left | Edge::Right);
        let along = matches!(shape.arrow_edge, Edge::Top | Edge::Bottom);
        let minimum_width = menu.0.popup.borrow().minimum_width;
        SizeF::new(
            minimum_width
                .max(rows.width + 2.0 * CONTENT_MARGIN + if across { shape.arrow_length } else { 0.0 })
                .max(if along { shape.minimum_edge_length() } else { 0.0 }),
            (rows.height + 2.0 * VERTICAL_CONTENT_MARGIN + if along { shape.arrow_length } else { 0.0 })
                .max(if across { shape.minimum_edge_length() } else { 0.0 }),
        )
    }

    fn accepts_pointer(&self) -> bool {
        true
    }

    fn accepts_focus(&self) -> bool {
        true
    }

    fn layout(&self) {
        let body = self.shape().body_rect();
        // The scroll view reaches the right edge, so its bar runs along it.
        self.scroll.core().set_geometry(body.adjusted(CONTENT_MARGIN, VERTICAL_CONTENT_MARGIN, 0.0, -VERTICAL_CONTENT_MARGIN));
        let corner = ScrollBar::corner_padding(Theme::with(|theme| theme.window_radius));
        self.scroll.set_vertical_bar_padding(corner - VERTICAL_CONTENT_MARGIN, corner - VERTICAL_CONTENT_MARGIN);
        // Only as wide as its bar, so the pointer over the rows finds the
        // scroll view.
        if let Some(indicator) = &self.indicator {
            indicator.core.set_geometry(RectF::new(
                body.right() - ScrollBar::INSET - INDICATOR_WIDTH,
                body.y + corner,
                INDICATOR_WIDTH,
                body.height - 2.0 * corner,
            ));
        }
    }

    fn paint(&self, painter: &mut Painter) {
        let Some(window) = self.core.window() else { return };
        if self.glass.update(&window) {
            return;
        }
        // Without the compositor's blur: opaque, in the window radius.
        let theme = Theme::current();
        if self.is_shaped() {
            painter.fill_path(&self.shape().path(), theme.second_background);
        } else {
            painter.fill_rounded_rect(self.core.local_rect(), theme.window_radius, theme.second_background, Corners::Circular);
        }
    }

    fn pointer_move(&self, event: &PointerEvent) {
        self.rows.pointer_moved(self.core.map_to_window(event.position));
    }

    fn hover_move(&self, event: &PointerEvent) {
        self.rows.pointer_moved(self.core.map_to_window(event.position));
    }

    fn hover_changed(&self) {
        if !self.core.is_hovered() {
            self.rows.pointer_left();
        }
    }

    fn key_press(&self, event: &KeyEvent) -> bool {
        self.rows.key(event)
    }
}

impl Menu {
    // The bubble as it is drawn at a size, its arrow at the position.
    pub(crate) fn bubble(&self, size: SizeF, arrow_position: f64) -> BubbleShape {
        let popup = self.0.popup.borrow();
        BubbleShape {
            width: size.width,
            height: size.height,
            radius: Theme::with(|theme| theme.window_radius),
            continuous_corners: popup.continuous_corners,
            arrow_edge: popup.arrow_edge,
            arrow_position,
            arrow_width: popup.arrow_width,
            arrow_length: popup.arrow_length,
            ..BubbleShape::default()
        }
    }

    /// The shortest arrow edge that still shows the arrow.
    pub fn minimum_edge_length(&self) -> f64 {
        self.bubble(SizeF::default(), 0.0).minimum_edge_length()
    }

    // The popup's size, capped to the room the window's screen leaves.
    fn popup_size(&self, parent: &Window, content: SizeF) -> SizeF {
        let mut size = SizeF::new(content.width.ceil(), content.height.ceil());
        // A drop-down is at most half the screen tall, and a desktop menu the
        // screen, so long lists scroll.
        let (available_geometry, drop_down) = {
            let popup = self.0.popup.borrow();
            (popup.available_geometry, popup.drop_down)
        };
        let height = match available_geometry {
            Some(geometry) => geometry.height,
            None => parent.screen_size().height,
        };
        if height > 0.0 {
            let available = height - 2.0 * SCREEN_MARGIN;
            let maximum =
                if drop_down { available.min(DROP_DOWN_HEIGHT).max((available * 0.5).round()) } else { available };
            size.height = size.height.min(maximum);
        }
        size
    }

    /// The size it opens at in the window, arrow included. Runs no
    /// about-to-show handler.
    pub fn implicit_size(&self, window: &Window) -> SizeF {
        let probe = Surface::new(self, false);
        probe.core().set_text_layout_mode(crate::text::TextLayoutMode {
            scale: window.scale(),
            hinted: window.hinted_text_layout(),
        });
        self.popup_size(window, probe.size_hint())
    }

    /// With its top left at a point of the window, kept six pixels inside
    /// the available geometry.
    pub fn popup_at(&self, window: &Window, top_left: PointF) {
        // Once per opening, before measuring, so rows it adds count.
        self.close();
        self.run_about_to_show();
        self.0.popup.borrow_mut().about_to_show_done = true;
        let size = self.implicit_size(window);
        let mut x = top_left.x.round();
        let mut y = top_left.y.round();
        let screen = window.screen_size();
        let available_geometry = self.0.popup.borrow().available_geometry;
        let area = available_geometry.unwrap_or(RectF::new(0.0, 0.0, screen.width, screen.height));
        if area.width > 0.0 && area.height > 0.0 {
            let right = area.x + area.width - 1.0;
            let bottom = area.y + area.height - 1.0;
            if x + size.width > right - SCREEN_MARGIN {
                x = right - size.width - SCREEN_MARGIN;
            }
            if y + size.height > bottom - SCREEN_MARGIN {
                y = bottom - SCREEN_MARGIN - size.height;
            }
            x = (area.x + SCREEN_MARGIN).max(x.min(right - SCREEN_MARGIN - size.width));
            y = (area.y + SCREEN_MARGIN).max(y);
        }
        let placement = PopupPlacement {
            anchor_rect: RectF::new(x, y, 1.0, 1.0),
            anchor: PopupAnchor::TopLeft,
            gravity: PopupAnchor::BottomRight,
            flip_x: false,
            flip_y: false,
            // The area given was kept to above; the compositor's work area
            // must not move it again.
            slide: available_geometry.is_none(),
            ..PopupPlacement::default()
        };
        self.0.popup.borrow_mut().open_at = Some(PointF::new(x, y));
        self.open(window, placement, false, true);
        let mut popup = self.0.popup.borrow_mut();
        popup.open_at = None;
        popup.about_to_show_done = false;
    }

    /// At a point of the window, usually where the pointer is.
    pub fn popup(&self, window: &Window, position: PointF) {
        let placement = PopupPlacement {
            anchor_rect: RectF::new(position.x, position.y, 1.0, 1.0),
            anchor: PopupAnchor::TopLeft,
            gravity: PopupAnchor::BottomRight,
            ..PopupPlacement::default()
        };
        self.open(window, placement, false, true);
    }

    /// `gap` pixels under the view, or under a rect of it in its
    /// coordinates, from its left edge; above it when there is more room
    /// there. Opened from the keyboard, a drop-down lights its checked row.
    pub fn popup_for(&self, view: &dyn View, gap: f64, rect: Option<RectF>, from_keyboard: bool) {
        let Some(window) = view.core().window() else { return };
        let local = rect.unwrap_or_else(|| view.core().local_rect());
        let top_left = view.core().map_to_window(PointF::new(local.x, local.y));
        let x = top_left.x.round();
        let y = top_left.y.round();
        let placement = PopupPlacement {
            anchor_rect: RectF::new(x, y - gap, local.width.ceil(), local.height.ceil() + 2.0 * gap),
            anchor: PopupAnchor::BottomLeft,
            gravity: PopupAnchor::BottomRight,
            flip_x: false,
            ..PopupPlacement::default()
        };
        self.open(&window, placement, from_keyboard, true);
    }

    /// Runs the handler that fills the menu before it opens, as opening does.
    pub fn about_to_show(&self) {
        self.run_about_to_show();
    }

    pub(crate) fn run_about_to_show(&self) {
        let handler = self.0.about_to_show.borrow().clone();
        if let Some(handler) = handler {
            handler();
        }
    }

    pub(crate) fn open(&self, parent: &Window, placement: PopupPlacement, from_keyboard: bool, grab: bool) {
        self.close();
        if !self.0.popup.borrow().about_to_show_done {
            self.run_about_to_show();
        }
        // A submenu without a visible row would map as an empty frame.
        if self.parent_menu().is_some()
            && self.0.about_to_show.borrow().is_none()
            && !self.0.items.borrow().iter().any(|item| item.visible)
        {
            return;
        }
        let window = Window::new_popup(parent, placement, grab);
        let surface = Surface::new(self, from_keyboard);
        // Measured in the popup, at its scale.
        window.set_content_view(surface.as_view());
        let size = self.popup_size(parent, surface.size_hint());
        // The arrow follows the target from where the menu opens.
        let (origin, arrow_edge, target, drop_down) = {
            let popup = self.0.popup.borrow();
            (
                popup.open_at.unwrap_or(PointF::new(placement.anchor_rect.x, placement.anchor_rect.y)),
                popup.arrow_edge,
                popup.arrow_target,
                popup.drop_down,
            )
        };
        let across = matches!(arrow_edge, Edge::Left | Edge::Right);
        surface.arrow_position.set(if across { target.y - origin.y } else { target.x - origin.x });
        if drop_down {
            surface.rows.centre_on_open(surface.rows.checked_row());
        }

        window.resize(size);
        PopupGlass::prepare(&window);
        let arrow_position = self.bubble(size, surface.arrow_position.get()).arrow_position;
        self.apply_blur(&window, size, arrow_position);
        self.0.popup.borrow_mut().shown_items = self.items_signature();
        let weak = Rc::downgrade(&self.0);
        window.set_on_close_requested(move || {
            if let Some(menu) = weak.upgrade() {
                Menu::from_inner(menu).close();
            }
        });
        surface.core.set_focus(if from_keyboard { FocusReason::Keyboard } else { FocusReason::Other });
        self.0.popup.borrow_mut().window = Some(window.clone());
        window.show();
    }

    pub fn close(&self) {
        if !self.is_open() {
            return;
        }
        self.close_submenu();
        if let Some(timer) = self.0.popup.borrow_mut().submenu_timer.take() {
            if let Some(event_loop) = EventLoop::current() {
                event_loop.stop_timer(timer);
            }
        }
        // A row closes the menu from inside the popup's own event handling;
        // the window goes once that is over, and off screen now.
        let window = self.0.popup.borrow_mut().window.take();
        if let Some(window) = window {
            window.hide();
            danphe_base::event_loop::post(move || drop(window));
        }
        if let Some(parent) = self.parent_menu() {
            let is_open_submenu = parent.0.popup.borrow().open_submenu.as_ref().is_some_and(|open| open.same(self));
            if is_open_submenu {
                parent.0.popup.borrow_mut().open_submenu = None;
                if let Some(rows) = parent.rows() {
                    rows.submenu_closed();
                }
            }
        }
        let closed = self.0.closed.borrow().clone();
        if let Some(closed) = closed {
            closed();
        }
    }

    fn apply_blur(&self, window: &Window, size: SizeF, arrow_position: f64) {
        let (arrow_edge, continuous) = {
            let popup = self.0.popup.borrow();
            (popup.arrow_edge, popup.continuous_corners)
        };
        let radius = Theme::with(|theme| theme.window_radius);
        if arrow_edge != Edge::None || continuous {
            // The glass is the body, masked by the whole outline.
            let shape = self.bubble(size, arrow_position);
            window.set_background_blur(shape.body_rect(), radius);
            window.set_background_blur_shape(&shape.path());
        } else {
            window.set_background_blur(RectF::new(0.0, 0.0, size.width, size.height), radius);
        }
    }

    fn items_signature(&self) -> String {
        let mut signature = String::new();
        for item in self.0.items.borrow().iter() {
            let submenu = item.submenu.as_ref().map_or(0, |submenu| Rc::as_ptr(&submenu.0) as usize);
            signature += &format!(
                "{}\x1f{}\x1f{}\x1f{}\x1f{}\x1f{}\x1f{}{}{}{}{}\x1e",
                item.text,
                item.shortcut,
                item.icon,
                item.glyph,
                item.font_family,
                submenu,
                item.maximum_width,
                item.separator as u8,
                item.enabled as u8,
                item.visible as u8,
                item.checked() as u8
            );
        }
        signature
    }

    /// After rows were added, removed or changed while the menu is open: on
    /// the next loop turn the rows are built again from the items and the
    /// popup resized, the lit row kept by index while it is still there.
    /// Nothing happens when nothing changed since the menu opened or was
    /// last rebuilt.
    pub fn items_changed(&self) {
        {
            let mut popup = self.0.popup.borrow_mut();
            if popup.window.is_none() || popup.rebuild_posted {
                return;
            }
            popup.rebuild_posted = true;
        }
        // Rows may be calling in from their own event handling.
        let weak = Rc::downgrade(&self.0);
        danphe_base::event_loop::post(move || {
            if let Some(menu) = weak.upgrade() {
                menu.popup.borrow_mut().rebuild_posted = false;
                Menu::from_inner(menu).rebuild();
            }
        });
    }

    fn rebuild(&self) {
        let Some(window) = self.window() else { return };
        let Some(previous) = self.surface() else { return };
        let signature = self.items_signature();
        if self.0.popup.borrow().shown_items == signature {
            return;
        }
        self.0.popup.borrow_mut().shown_items = signature;
        let current_item = previous.rows.current_item();
        let keyboard = previous.rows.is_keyboard_driven();
        let arrow_position = previous.shape().arrow_position;
        let open = self.0.popup.borrow().open_submenu.clone();
        if let Some(open) = open {
            let shown = self
                .0
                .items
                .borrow()
                .iter()
                .any(|item| item.visible && item.submenu.as_ref().is_some_and(|submenu| submenu.same(&open)));
            if !shown {
                self.close_submenu();
            }
        }
        let surface = Surface::new(self, keyboard);
        surface.arrow_position.set(arrow_position);
        let parent = window.parent_window().unwrap_or_else(|| window.clone());
        window.set_content_view(surface.as_view());
        let size = self.popup_size(&parent, surface.size_hint());
        window.resize(size);
        self.apply_blur(&window, size, arrow_position);
        surface.core.set_focus(if keyboard { FocusReason::Keyboard } else { FocusReason::Other });
        if current_item >= 0 {
            surface.rows.set_current_item(current_item as usize, keyboard);
        }
    }

    fn surface(&self) -> Option<Rc<Surface>> {
        let content = self.window()?.content_view()?;
        if std::any::Any::type_id(&*content) != std::any::TypeId::of::<Surface>() {
            return None;
        }
        // SAFETY: the content view is a Surface, as its type id says.
        let raw = Rc::into_raw(content) as *const Surface;
        Some(unsafe { Rc::from_raw(raw) })
    }

    pub(crate) fn rows(&self) -> Option<Rc<Rows>> {
        self.surface().map(|surface| surface.rows.clone())
    }

    pub(crate) fn close_submenu(&self) {
        let open = self.0.popup.borrow().open_submenu.clone();
        if let Some(open) = open {
            open.close();
        }
        self.0.popup.borrow_mut().open_submenu = None;
    }

    // Closes a hover-opened submenu the pointer is neither in nor on the row
    // of.
    fn check_submenu_hover(&self) {
        let (open, from_keyboard) = {
            let popup = self.0.popup.borrow();
            (popup.open_submenu.clone(), popup.submenu_from_keyboard)
        };
        let Some(open) = open else { return };
        if from_keyboard {
            return;
        }
        let mut menu = Some(open);
        while let Some(current) = menu {
            if current.rows().is_some_and(|rows| rows.pointer_inside()) {
                return;
            }
            menu = current.0.popup.borrow().open_submenu.clone();
        }
        if let Some(own) = self.rows() {
            if own.pointer_inside() && own.current() == own.submenu_row() {
                return;
            }
        }
        self.close_submenu();
    }

    pub(crate) fn schedule_submenu_check(&self) {
        let Some(event_loop) = EventLoop::current() else { return };
        if let Some(timer) = self.0.popup.borrow_mut().submenu_timer.take() {
            event_loop.stop_timer(timer);
        }
        let weak = Rc::downgrade(&self.0);
        let timer = event_loop.start_timer(SUBMENU_DISMISS_DELAY, false, move || {
            if let Some(menu) = weak.upgrade() {
                menu.popup.borrow_mut().submenu_timer = None;
                Menu::from_inner(menu).check_submenu_hover();
            }
        });
        self.0.popup.borrow_mut().submenu_timer = Some(timer);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::NO_MODIFIER;
    use crate::test_input::TestInput;

    fn root_window() -> Window {
        let window = Window::new();
        let content = crate::view::Container::new();
        window.set_content_view(content.as_view());
        window.resize(SizeF::new(400.0, 300.0));
        TestInput::configure(&window, 0, 0, TestInput::active_states());
        TestInput::set_keyboard_focus(&window, true);
        window
    }

    fn text_menu(chosen: &Rc<RefCell<Vec<&'static str>>>) -> Menu {
        let menu = Menu::new();
        for (text, enabled) in [("Undo", true), ("Redo", false), ("", true), ("Cut", false), ("Copy", true), ("Paste", true)] {
            if text.is_empty() {
                menu.add_separator();
                continue;
            }
            let log = chosen.clone();
            let index = menu.add_item(text, move || log.borrow_mut().push(text));
            menu.set_item_enabled(index, enabled);
        }
        menu
    }

    #[test]
    fn rows_measure_and_lay_out_as_a_desktop_menu() {
        let _loop = EventLoop::new().unwrap();
        let chosen = Rc::new(RefCell::new(Vec::new()));
        let window = root_window();
        let menu = text_menu(&chosen);
        menu.popup(&window, PointF::new(30.0, 40.0));
        let popup = menu.window().expect("an open popup");
        assert!(popup.is_popup());
        // Five rows of 26 and a separator of 12, inside 5 above and below;
        // at least 158 wide inside 5 each side.
        assert_eq!(popup.size(), SizeF::new(168.0, 5.0 * 26.0 + 12.0 + 10.0));
        let rows = menu.rows().unwrap();
        TestInput::layout(&popup);
        let geometry = rows.rows.borrow().iter().map(|row| row.rect).collect::<Vec<_>>();
        assert_eq!(geometry[2], RectF::new(0.0, 52.0, 158.0, 12.0));
        assert_eq!(geometry[3], RectF::new(0.0, 64.0, 158.0, 26.0));
    }

    #[test]
    fn keys_skip_disabled_rows_and_return_chooses() {
        let _loop = EventLoop::new().unwrap();
        let chosen = Rc::new(RefCell::new(Vec::new()));
        let window = root_window();
        let menu = text_menu(&chosen);
        menu.popup(&window, PointF::new(30.0, 40.0));
        let rows = menu.rows().unwrap();
        // Keys come to the root window and go to the grabbing popup.
        TestInput::type_key(&window, keys::DOWN, NO_MODIFIER, "");
        assert_eq!(rows.current_item(), 0);
        TestInput::type_key(&window, keys::DOWN, NO_MODIFIER, "");
        assert_eq!(rows.current_item(), 4);
        TestInput::type_key(&window, keys::UP, NO_MODIFIER, "");
        assert_eq!(rows.current_item(), 0);
        TestInput::type_key(&window, keys::UP, NO_MODIFIER, "");
        assert_eq!(rows.current_item(), 5);
        TestInput::type_key(&window, keys::RETURN, NO_MODIFIER, "");
        assert_eq!(*chosen.borrow(), ["Paste"]);
        assert!(!menu.is_open());
    }

    #[test]
    fn escape_closes_and_the_pointer_chooses_on_release() {
        let _loop = EventLoop::new().unwrap();
        let chosen = Rc::new(RefCell::new(Vec::new()));
        let window = root_window();
        let menu = text_menu(&chosen);
        let closed = Rc::new(Cell::new(0));
        let count = closed.clone();
        menu.set_on_closed(move || count.set(count.get() + 1));
        menu.popup(&window, PointF::new(30.0, 40.0));
        TestInput::type_key(&window, keys::ESCAPE, NO_MODIFIER, "");
        assert!(!menu.is_open());
        assert_eq!(closed.get(), 1);

        menu.popup(&window, PointF::new(30.0, 40.0));
        let popup = menu.window().unwrap();
        TestInput::layout(&popup);
        // A disabled row does nothing; an enabled one is chosen.
        TestInput::click(&popup, PointF::new(40.0, 5.0 + 26.0 + 13.0), crate::event::MouseButton::Left);
        assert!(menu.is_open());
        assert!(chosen.borrow().is_empty());
        TestInput::move_pointer(&popup, PointF::new(40.0, 5.0 + 64.0 + 26.0 + 13.0));
        assert_eq!(menu.rows().unwrap().current_item(), 4);
        TestInput::click(&popup, PointF::new(40.0, 5.0 + 64.0 + 26.0 + 13.0), crate::event::MouseButton::Left);
        assert_eq!(*chosen.borrow(), ["Copy"]);
        assert!(!menu.is_open());
        // The compositor dismissing the popup closes it.
        menu.popup(&window, PointF::new(30.0, 40.0));
        TestInput::request_close(&menu.window().unwrap());
        assert!(!menu.is_open());
        assert_eq!(closed.get(), 3);
    }

    #[test]
    fn shortcuts_show_and_checks_make_a_column() {
        let _loop = EventLoop::new().unwrap();
        let window = root_window();
        let menu = Menu::new();
        let first = menu.add_item("Wide", || {});
        menu.set_item_key_equivalent(first, "a", CONTROL | crate::event::SHIFT);
        assert_eq!(menu.item_shortcut(first), "Ctrl+Shift+A");
        let second = menu.add_item("Checked", || {});
        menu.set_item_checked(second, true);
        menu.popup(&window, PointF::default());
        let rows = menu.rows().unwrap();
        assert!(rows.check_column);
        assert!(rows.rows.borrow()[0].shortcut.is_some());
        assert!(rows.rows.borrow()[1].check.is_some());
        menu.close();
    }
}
