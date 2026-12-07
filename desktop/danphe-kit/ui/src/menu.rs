// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Menus: items with titles and actions, separators and submenus.
//!
//! A window's main menu shows in the menu bar, which the compositor draws.
//! A menu also opens as a popup of rows over the compositor's blur, driven
//! by the pointer or the keyboard (see [`crate::menu_popup`]): choosing a
//! row, Escape or a press elsewhere closes it. Submenus open in popups of
//! their own beside their rows; only the root menu grabs, and keys go to the
//! innermost open menu.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use danphe_base::event_loop::TimerId;

use crate::bubble_shape::{BubbleShape, Edge};
use crate::event::{ALT, CONTROL, Modifiers, SHIFT, SUPER};
use crate::geometry::{PointF, RectF};
use crate::window::Window;

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum MenuRole {
    #[default]
    None,
    /// The application's own menu, opened from its name in the menu bar.
    Application,
    /// Lists the application's windows.
    Windows,
    Help,
    Services,
}

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum MenuItemState {
    #[default]
    Off,
    On,
    Mixed,
}

#[derive(Clone)]
pub(crate) struct Item {
    pub text: String,
    pub action: Option<Rc<dyn Fn()>>,
    pub separator: bool,
    pub enabled: bool,
    pub visible: bool,
    pub state: MenuItemState,
    pub icon: String,
    /// The key that runs the item with `modifiers`, as the menu shows it.
    pub key: String,
    pub modifiers: Modifiers,
    pub submenu: Option<Menu>,
    /// The text the popup shows to the right of the row.
    pub shortcut: String,
    /// One of the toolkit's glyphs before the text, tinted like it.
    pub glyph: String,
    /// The row's text in this family, as a font list previews its fonts.
    pub font_family: String,
    /// The row at most this wide in a popup, its text elided; 0 for no limit.
    pub maximum_width: f64,
}

impl Item {
    fn new(text: String) -> Item {
        Item {
            text,
            action: None,
            separator: false,
            enabled: true,
            visible: true,
            state: MenuItemState::Off,
            icon: String::new(),
            key: String::new(),
            modifiers: 0,
            submenu: None,
            shortcut: String::new(),
            glyph: String::new(),
            font_family: String::new(),
            maximum_width: 0.0,
        }
    }

    pub fn checked(&self) -> bool {
        self.state == MenuItemState::On
    }
}

/// What an open popup of the menu is, and how it opens.
pub(crate) struct PopupState {
    pub window: Option<Window>,
    pub open_submenu: Option<Menu>,
    pub submenu_from_keyboard: bool,
    pub submenu_timer: Option<TimerId>,
    pub minimum_width: f64,
    pub drop_down: bool,
    pub arrow_edge: Edge,
    pub arrow_target: PointF,
    pub continuous_corners: bool,
    pub arrow_width: f64,
    pub arrow_length: f64,
    pub available_geometry: Option<RectF>,
    // Where the opening's top left is, for the arrow.
    pub open_at: Option<PointF>,
    // popup_at() ran the about-to-show handler already for this opening.
    pub about_to_show_done: bool,
    // The items as the open menu shows them, to tell a change.
    pub shown_items: String,
    pub rebuild_posted: bool,
}

impl Default for PopupState {
    fn default() -> Self {
        let bubble = BubbleShape::default();
        PopupState {
            window: None,
            open_submenu: None,
            submenu_from_keyboard: false,
            submenu_timer: None,
            minimum_width: 0.0,
            drop_down: false,
            arrow_edge: Edge::None,
            arrow_target: PointF::default(),
            continuous_corners: false,
            arrow_width: bubble.arrow_width,
            arrow_length: bubble.arrow_length,
            available_geometry: None,
            open_at: None,
            about_to_show_done: false,
            shown_items: String::new(),
            rebuild_posted: false,
        }
    }
}

pub(crate) struct MenuInner {
    pub items: RefCell<Vec<Item>>,
    pub role: Cell<MenuRole>,
    pub about_to_show: RefCell<Option<Rc<dyn Fn()>>>,
    pub closed: RefCell<Option<Rc<dyn Fn()>>>,
    // Told when the items change, by whatever shows the menu.
    pub changed: RefCell<Option<Rc<dyn Fn()>>>,
    // The menu this one is a submenu of.
    pub parent: RefCell<Weak<MenuInner>>,
    pub popup: RefCell<PopupState>,
    pub navigate_left: RefCell<Option<Rc<dyn Fn()>>>,
    pub navigate_right: RefCell<Option<Rc<dyn Fn()>>>,
}

/// A menu. Cheap to clone: clones are the same menu.
#[derive(Clone)]
pub struct Menu(pub(crate) Rc<MenuInner>);

impl Default for Menu {
    fn default() -> Self {
        Menu::new()
    }
}

// The shortcut text a key equivalent shows.
fn key_equivalent_text(key: &str, modifiers: Modifiers) -> String {
    if key.is_empty() {
        return String::new();
    }
    let mut text = String::new();
    if modifiers & CONTROL != 0 {
        text += "Ctrl+";
    }
    if modifiers & ALT != 0 {
        text += "Alt+";
    }
    if modifiers & SHIFT != 0 {
        text += "Shift+";
    }
    if modifiers & SUPER != 0 {
        text += "Super+";
    }
    let bytes = key.as_bytes();
    if bytes.len() == 1 && bytes[0].is_ascii_lowercase() {
        text.push(bytes[0].to_ascii_uppercase() as char);
    } else {
        text += key;
    }
    text
}

impl Menu {
    pub fn new() -> Menu {
        Menu(Rc::new(MenuInner {
            items: RefCell::new(Vec::new()),
            role: Cell::new(MenuRole::None),
            about_to_show: RefCell::new(None),
            closed: RefCell::new(None),
            changed: RefCell::new(None),
            parent: RefCell::new(Weak::new()),
            popup: RefCell::new(PopupState::default()),
            navigate_left: RefCell::new(None),
            navigate_right: RefCell::new(None),
        }))
    }

    pub(crate) fn from_inner(inner: Rc<MenuInner>) -> Menu {
        Menu(inner)
    }

    fn changed(&self) {
        let changed = self.0.changed.borrow().clone();
        if let Some(changed) = changed {
            changed();
        }
    }

    fn edit(&self, index: usize, change: impl FnOnce(&mut Item)) {
        if let Some(item) = self.0.items.borrow_mut().get_mut(index) {
            change(item);
        }
        self.changed();
    }

    /// Adds an item; returns its index.
    pub fn add_item(&self, text: &str, action: impl Fn() + 'static) -> usize {
        self.add_item_with_shortcut(text, action, "")
    }

    /// Adds an item whose popup row shows `shortcut` to the right; the
    /// shortcut is only shown. Returns its index.
    pub fn add_item_with_shortcut(&self, text: &str, action: impl Fn() + 'static, shortcut: &str) -> usize {
        let mut item = Item::new(text.to_owned());
        item.action = Some(Rc::new(action));
        item.shortcut = shortcut.to_owned();
        let index = {
            let mut items = self.0.items.borrow_mut();
            items.push(item);
            items.len() - 1
        };
        self.changed();
        index
    }

    pub fn add_separator(&self) {
        let mut item = Item::new(String::new());
        item.separator = true;
        self.0.items.borrow_mut().push(item);
        self.changed();
    }

    /// Adds an item opening a new, empty submenu, and returns it.
    pub fn add_submenu(&self, text: &str) -> Menu {
        let submenu = Menu::new();
        *submenu.0.parent.borrow_mut() = Rc::downgrade(&self.0);
        let mut item = Item::new(text.to_owned());
        item.submenu = Some(submenu.clone());
        self.0.items.borrow_mut().push(item);
        self.changed();
        submenu
    }

    pub fn submenu(&self, index: usize) -> Option<Menu> {
        self.0.items.borrow().get(index).and_then(|item| item.submenu.clone())
    }

    pub fn len(&self) -> usize {
        self.0.items.borrow().len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn set_item_text(&self, index: usize, text: &str) {
        if index >= self.len() {
            return;
        }
        self.0.items.borrow_mut()[index].text = text.to_owned();
        self.items_changed();
        self.changed();
    }

    pub fn item_text(&self, index: usize) -> String {
        self.0.items.borrow().get(index).map(|item| item.text.clone()).unwrap_or_default()
    }

    pub fn set_item_enabled(&self, index: usize, enabled: bool) {
        self.edit(index, |item| item.enabled = enabled);
    }

    pub fn is_item_enabled(&self, index: usize) -> bool {
        self.0.items.borrow().get(index).is_some_and(|item| item.enabled)
    }

    pub fn set_item_visible(&self, index: usize, visible: bool) {
        self.edit(index, |item| item.visible = visible);
    }

    pub fn is_item_visible(&self, index: usize) -> bool {
        self.0.items.borrow().get(index).is_some_and(|item| item.visible)
    }

    /// A checked row gives every row of a popup a leading column, so the
    /// labels line up.
    pub fn set_item_checked(&self, index: usize, checked: bool) {
        self.set_item_state(index, if checked { MenuItemState::On } else { MenuItemState::Off });
    }

    /// Mixed shows as unchecked in a popup.
    pub fn set_item_state(&self, index: usize, state: MenuItemState) {
        self.edit(index, |item| item.state = state);
    }

    pub fn set_item_icon(&self, index: usize, icon: &str) {
        self.edit(index, |item| item.icon = icon.to_owned());
    }

    /// One of the toolkit's glyphs before the text, tinted like it.
    pub fn set_item_glyph(&self, index: usize, glyph: &str) {
        if let Some(item) = self.0.items.borrow_mut().get_mut(index) {
            item.glyph = glyph.to_owned();
        }
    }

    /// The row's text in this family, as a font list previews its fonts.
    pub fn set_item_font_family(&self, index: usize, family: &str) {
        if let Some(item) = self.0.items.borrow_mut().get_mut(index) {
            item.font_family = family.to_owned();
        }
    }

    /// The popup row at most this wide, its text elided.
    pub fn set_item_maximum_width(&self, index: usize, width: f64) {
        if let Some(item) = self.0.items.borrow_mut().get_mut(index) {
            item.maximum_width = width;
        }
    }

    /// The key, as typed without modifiers ("q"), that runs the item with
    /// `modifiers`; the menu shows it beside the title.
    pub fn set_item_key_equivalent(&self, index: usize, key: &str, modifiers: Modifiers) {
        self.edit(index, |item| {
            item.shortcut = key_equivalent_text(key, modifiers);
            item.key = key.to_owned();
            item.modifiers = modifiers;
        });
    }

    /// The text a popup shows to the right, in place of what the key
    /// equivalent writes there; the key equivalent itself stays.
    pub fn set_item_shortcut(&self, index: usize, text: &str) {
        let same = self.0.items.borrow().get(index).is_none_or(|item| item.shortcut == text);
        if !same {
            self.edit(index, |item| item.shortcut = text.to_owned());
        }
    }

    pub fn item_shortcut(&self, index: usize) -> String {
        self.0.items.borrow().get(index).map(|item| item.shortcut.clone()).unwrap_or_default()
    }

    pub fn set_role(&self, role: MenuRole) {
        self.0.role.set(role);
        self.changed();
    }

    pub fn role(&self) -> MenuRole {
        self.0.role.get()
    }

    /// Runs just before the menu opens, to update its items.
    pub fn set_on_about_to_show(&self, handler: impl Fn() + 'static) {
        *self.0.about_to_show.borrow_mut() = Some(Rc::new(handler));
    }

    pub fn set_on_closed(&self, handler: impl Fn() + 'static) {
        *self.0.closed.borrow_mut() = Some(Rc::new(handler));
    }

    /// Left in a root popup: a menu bar walks to the menu before.
    pub fn set_on_navigate_left(&self, handler: impl Fn() + 'static) {
        *self.0.navigate_left.borrow_mut() = Some(Rc::new(handler));
    }

    /// Right on a row without a submenu: a menu bar walks to the menu after.
    pub fn set_on_navigate_right(&self, handler: impl Fn() + 'static) {
        *self.0.navigate_right.borrow_mut() = Some(Rc::new(handler));
    }

    pub fn clear(&self) {
        self.close_submenu();
        self.0.items.borrow_mut().clear();
        self.changed();
    }

    /// Runs the item's action, if it has one and is enabled. In an open
    /// popup, the whole chain of popups closes first.
    pub fn activate(&self, index: usize) {
        let action = self.0.items.borrow().get(index).filter(|item| item.enabled).and_then(|item| item.action.clone());
        if !self.is_item_enabled(index) {
            return;
        }
        self.root_menu().close();
        if let Some(action) = action {
            action();
        }
    }

    pub(crate) fn same(&self, other: &Menu) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }

    pub(crate) fn parent_menu(&self) -> Option<Menu> {
        self.0.parent.borrow().upgrade().map(Menu)
    }

    pub(crate) fn root_menu(&self) -> Menu {
        let mut menu = self.clone();
        while let Some(parent) = menu.parent_menu() {
            menu = parent;
        }
        menu
    }

    /// As for a drop-down: never narrower than what it hangs off.
    pub fn set_minimum_width(&self, width: f64) {
        self.0.popup.borrow_mut().minimum_width = width;
    }

    /// A drop-down rather than a desktop menu: at most half the screen tall
    /// (240 at least) with a scroll bar while it scrolls, opened on the
    /// checked row, rows found by typing their start.
    pub fn set_drop_down(&self, drop_down: bool) {
        self.0.popup.borrow_mut().drop_down = drop_down;
    }

    /// A bubble menu: an arrow on this edge pointing at the target, in the
    /// coordinates of the window it opens in. None by default.
    pub fn set_arrow(&self, edge: Edge, target: PointF) {
        let mut popup = self.0.popup.borrow_mut();
        popup.arrow_edge = edge;
        popup.arrow_target = target;
    }

    /// The arrow's width along its edge and how far it stands out of it;
    /// the bubble's own by default.
    pub fn set_arrow_size(&self, width: f64, length: f64) {
        let mut popup = self.0.popup.borrow_mut();
        popup.arrow_width = width;
        popup.arrow_length = length;
    }

    /// Continuous corners on the body; circular by default.
    pub fn set_continuous_corners(&self, continuous: bool) {
        self.0.popup.borrow_mut().continuous_corners = continuous;
    }

    /// Where the menu stays, in the window's coordinates; unset, the
    /// window's screen.
    pub fn set_available_geometry(&self, geometry: Option<RectF>) {
        self.0.popup.borrow_mut().available_geometry = geometry;
    }

    pub fn is_open(&self) -> bool {
        self.0.popup.borrow().window.is_some()
    }

    /// The popup while open.
    pub fn window(&self) -> Option<Window> {
        self.0.popup.borrow().window.clone()
    }
}
