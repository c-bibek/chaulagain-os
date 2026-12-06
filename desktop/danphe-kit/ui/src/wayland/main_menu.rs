// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! A [`Menu`] mirrored to the compositor, which draws it in the menu bar.
//! Changes to the menu reach the compositor on the next turn of the loop,
//! all at once; just before it opens, the program gets to update it.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use super::connection::{Connection, MenuItemData, SurfaceEvent, SurfaceHandler, SurfaceKey};
use super::protocols::main_menu::danphe_menu_item_v1::{self, DanpheMenuItemV1};
use super::protocols::main_menu::danphe_menu_v1::{self, DanpheMenuV1};
use crate::event::{ALT, CONTROL, SHIFT, SUPER};
use crate::menu::{Item, Menu, MenuItemState, MenuRole};

struct Row {
    proxy: DanpheMenuItemV1,
    separator: bool,
    shown: Option<Shown>,
    submenu: Option<(Menu, Rc<MainMenuMirror>)>,
}

// What a row last told the compositor.
#[derive(PartialEq)]
struct Shown {
    text: String,
    enabled: bool,
    visible: bool,
    state: MenuItemState,
    icon: String,
    key: String,
    modifiers: u32,
}

pub struct MainMenuMirror {
    this: Weak<MainMenuMirror>,
    connection: Rc<Connection>,
    key: SurfaceKey,
    proxy: DanpheMenuV1,
    menu: Menu,
    rows: RefCell<Vec<Row>>,
    role: Cell<Option<MenuRole>>,
    sync_posted: Cell<bool>,
}

impl MainMenuMirror {
    /// Mirrors `menu`; None when the compositor has no menu bar.
    pub fn new(connection: &Rc<Connection>, menu: &Menu) -> Option<Rc<MainMenuMirror>> {
        let manager = connection.globals().main_menu.clone()?;
        let mirror = Rc::new_cyclic(|this: &Weak<MainMenuMirror>| {
            let handler: Weak<dyn SurfaceHandler> = this.clone();
            let key = connection.register(handler);
            MainMenuMirror {
                this: this.clone(),
                connection: connection.clone(),
                key,
                proxy: manager.create_menu(connection.qh(), key),
                menu: menu.clone(),
                rows: RefCell::new(Vec::new()),
                role: Cell::new(None),
                sync_posted: Cell::new(false),
            }
        });
        let weak = Rc::downgrade(&mirror);
        *menu.0.changed.borrow_mut() = Some(Rc::new(move || {
            if let Some(mirror) = weak.upgrade() {
                mirror.schedule_sync();
            }
        }));
        mirror.sync();
        Some(mirror)
    }

    pub fn proxy(&self) -> &DanpheMenuV1 {
        &self.proxy
    }

    fn schedule_sync(&self) {
        if self.sync_posted.replace(true) {
            return;
        }
        let weak = self.this.clone();
        danphe_base::event_loop::post(move || {
            if let Some(mirror) = weak.upgrade() {
                mirror.sync();
            }
        });
    }

    fn sync(&self) {
        self.sync_posted.set(false);
        let role = self.menu.role();
        if self.role.get() != Some(role) {
            self.role.set(Some(role));
            self.proxy.set_role(wire_role(role));
        }
        let items = self.menu.0.items.borrow().clone();
        let same_shape = {
            let rows = self.rows.borrow();
            rows.len() == items.len()
                && rows.iter().zip(&items).all(|(row, item)| {
                    row.separator == item.separator
                        && match (&row.submenu, &item.submenu) {
                            (Some((shown, _)), Some(menu)) => shown.same(menu),
                            (None, None) => true,
                            _ => false,
                        }
                })
        };
        if !same_shape {
            self.rebuild(&items);
            return;
        }
        let mut rows = self.rows.borrow_mut();
        for (row, item) in rows.iter_mut().zip(&items) {
            update(row, item);
            if let Some((_, mirror)) = &row.submenu {
                mirror.sync();
            }
        }
    }

    fn rebuild(&self, items: &[Item]) {
        self.destroy_rows();
        let Some(manager) = self.connection.globals().main_menu.clone() else { return };
        let mut rows = Vec::with_capacity(items.len());
        for (index, item) in items.iter().enumerate() {
            let kind = if item.separator {
                danphe_menu_item_v1::Kind::Separator
            } else {
                danphe_menu_item_v1::Kind::Normal
            };
            let proxy = manager.create_item(kind, self.connection.qh(), MenuItemData { menu: self.key, row: index });
            let mut row = Row { proxy, separator: item.separator, shown: None, submenu: None };
            update(&mut row, item);
            if let Some(menu) = &item.submenu {
                if let Some(mirror) = MainMenuMirror::new(&self.connection, menu) {
                    row.proxy.set_submenu(Some(mirror.proxy()));
                    row.submenu = Some((menu.clone(), mirror));
                }
            }
            self.proxy.insert_item(&row.proxy, index as u32);
            rows.push(row);
        }
        *self.rows.borrow_mut() = rows;
    }

    fn destroy_rows(&self) {
        for row in self.rows.borrow_mut().drain(..) {
            row.proxy.destroy();
        }
    }
}

fn update(row: &mut Row, item: &Item) {
    if row.separator {
        return;
    }
    let shown = Shown {
        text: item.text.clone(),
        enabled: item.enabled,
        visible: item.visible,
        state: item.state,
        icon: item.icon.clone(),
        key: item.key.clone(),
        modifiers: item.modifiers,
    };
    let old = row.shown.take();
    let changed = |same: fn(&Shown, &Shown) -> bool| old.as_ref().is_none_or(|old| !same(old, &shown));
    if changed(|a, b| a.text == b.text) {
        row.proxy.set_title(shown.text.clone());
    }
    if changed(|a, b| a.enabled == b.enabled) {
        row.proxy.set_enabled(shown.enabled as u32);
    }
    if changed(|a, b| a.visible == b.visible) {
        row.proxy.set_hidden(!shown.visible as u32);
    }
    if changed(|a, b| a.state == b.state) {
        row.proxy.set_state(match shown.state {
            MenuItemState::Off => danphe_menu_item_v1::State::Off,
            MenuItemState::On => danphe_menu_item_v1::State::On,
            MenuItemState::Mixed => danphe_menu_item_v1::State::Mixed,
        });
    }
    if changed(|a, b| a.icon == b.icon) {
        row.proxy.set_icon_name(shown.icon.clone());
    }
    if changed(|a, b| a.key == b.key && a.modifiers == b.modifiers) {
        let mut modifiers = danphe_menu_item_v1::Modifier::empty();
        if shown.modifiers & SHIFT != 0 {
            modifiers |= danphe_menu_item_v1::Modifier::Shift;
        }
        if shown.modifiers & CONTROL != 0 {
            modifiers |= danphe_menu_item_v1::Modifier::Control;
        }
        if shown.modifiers & ALT != 0 {
            modifiers |= danphe_menu_item_v1::Modifier::Alt;
        }
        if shown.modifiers & SUPER != 0 {
            modifiers |= danphe_menu_item_v1::Modifier::Super;
        }
        row.proxy.set_key_equivalent(shown.key.clone(), modifiers);
    }
    row.shown = Some(shown);
}

fn wire_role(role: MenuRole) -> danphe_menu_v1::Role {
    match role {
        MenuRole::None => danphe_menu_v1::Role::None,
        MenuRole::Application => danphe_menu_v1::Role::Application,
        MenuRole::Windows => danphe_menu_v1::Role::Windows,
        MenuRole::Help => danphe_menu_v1::Role::Help,
        MenuRole::Services => danphe_menu_v1::Role::Services,
    }
}

impl SurfaceHandler for MainMenuMirror {
    fn surface_event(&self, event: SurfaceEvent) {
        match event {
            SurfaceEvent::MenuWillOpen { serial } => {
                let handler = self.menu.0.about_to_show.borrow().clone();
                if let Some(handler) = handler {
                    // The handler may change the menus, this one included.
                    handler();
                }
                self.sync();
                self.proxy.ready(serial);
                self.connection.flush();
            }
            SurfaceEvent::MenuClosed => {
                let handler = self.menu.0.closed.borrow().clone();
                if let Some(handler) = handler {
                    handler();
                }
            }
            SurfaceEvent::MenuItemActivated { row, serial } => {
                if serial != 0 {
                    self.connection.set_last_serial(serial);
                }
                self.menu.activate(row);
            }
            _ => {}
        }
    }
}

impl Drop for MainMenuMirror {
    fn drop(&mut self) {
        self.destroy_rows();
        self.proxy.destroy();
        self.connection.unregister(self.key);
    }
}
