// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Menus: items with titles and actions, separators and submenus. A
//! window's main menu shows in the menu bar, which the compositor draws.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use crate::event::Modifiers;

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
}

/// A menu. Cheap to clone: clones are the same menu.
#[derive(Clone)]
pub struct Menu(pub(crate) Rc<MenuInner>);

impl Default for Menu {
    fn default() -> Self {
        Menu::new()
    }
}

impl Menu {
    pub fn new() -> Menu {
        Menu(Rc::new(MenuInner {
            items: RefCell::new(Vec::new()),
            role: Cell::new(MenuRole::None),
            about_to_show: RefCell::new(None),
            closed: RefCell::new(None),
            changed: RefCell::new(None),
        }))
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
        let mut item = Item::new(text.to_owned());
        item.action = Some(Rc::new(action));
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
        self.edit(index, |item| item.text = text.to_owned());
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

    pub fn set_item_checked(&self, index: usize, checked: bool) {
        self.set_item_state(index, if checked { MenuItemState::On } else { MenuItemState::Off });
    }

    pub fn set_item_state(&self, index: usize, state: MenuItemState) {
        self.edit(index, |item| item.state = state);
    }

    pub fn set_item_icon(&self, index: usize, icon: &str) {
        self.edit(index, |item| item.icon = icon.to_owned());
    }

    /// The key, as typed without modifiers ("q"), that runs the item with
    /// `modifiers`; the menu shows it beside the title.
    pub fn set_item_key_equivalent(&self, index: usize, key: &str, modifiers: Modifiers) {
        self.edit(index, |item| {
            item.key = key.to_owned();
            item.modifiers = modifiers;
        });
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

    pub fn clear(&self) {
        self.0.items.borrow_mut().clear();
        self.changed();
    }

    /// Runs the item's action, if it has one and is enabled.
    pub fn activate(&self, index: usize) {
        let action = self.0.items.borrow().get(index).filter(|item| item.enabled).and_then(|item| item.action.clone());
        if let Some(action) = action {
            action();
        }
    }

    pub(crate) fn same(&self, other: &Menu) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }
}
