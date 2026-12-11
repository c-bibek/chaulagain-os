// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The manager's devices that pass a filter, connected ones first, then
//! paired ones, then by name in the user's language.

use std::cell::{Cell, RefCell};
use std::cmp::Ordering;
use std::rc::{Rc, Weak};

use danphe_base::locale::Locale;
use danphe_base::{Signal, Subscription};

use super::bluetooth_object::BluetoothObject;
use super::manager::Manager;

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Filter {
    AllDevices,
    PairedDevices,
    UnpairedDevices,
}

pub struct DevicesModel {
    this: Weak<DevicesModel>,
    manager: RefCell<Option<Rc<Manager>>>,
    devices: RefCell<Vec<Rc<BluetoothObject>>>,
    subscriptions: RefCell<Vec<Subscription>>,
    filter: Cell<Filter>,
    named_only: Cell<bool>,

    /// Which devices are listed, or their order, changed.
    pub rows_changed: Signal<()>,
    /// The same devices in the same order, whose values may have changed.
    pub data_changed: Signal<()>,
}

impl DevicesModel {
    pub fn new(manager: Option<Rc<Manager>>) -> Rc<DevicesModel> {
        let model = Rc::new_cyclic(|this| DevicesModel {
            this: this.clone(),
            manager: RefCell::new(None),
            devices: RefCell::new(Vec::new()),
            subscriptions: RefCell::new(Vec::new()),
            filter: Cell::new(Filter::AllDevices),
            named_only: Cell::new(false),
            rows_changed: Signal::new(),
            data_changed: Signal::new(),
        });
        model.set_manager(manager);
        model
    }

    pub fn manager(&self) -> Option<Rc<Manager>> {
        self.manager.borrow().clone()
    }

    pub fn set_manager(&self, manager: Option<Rc<Manager>>) {
        let same = match (&*self.manager.borrow(), &manager) {
            (Some(a), Some(b)) => Rc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        };
        if same {
            return;
        }
        self.subscriptions.borrow_mut().clear();
        *self.manager.borrow_mut() = manager.clone();
        if let Some(manager) = manager {
            let weak = self.this.clone();
            let subscription = manager.devices_changed.connect(move |_| {
                if let Some(model) = weak.upgrade() {
                    model.rebuild();
                }
            });
            self.subscriptions.borrow_mut().push(subscription);
        }
        self.rebuild();
    }

    pub fn filter(&self) -> Filter {
        self.filter.get()
    }

    pub fn set_filter(&self, filter: Filter) {
        if self.filter.get() == filter {
            return;
        }
        self.filter.set(filter);
        self.rebuild();
    }

    /// Leaves out devices whose alias is only their address: mostly
    /// anonymous BLE advertisers nobody can pick out.
    pub fn named_only(&self) -> bool {
        self.named_only.get()
    }

    pub fn set_named_only(&self, named_only: bool) {
        if self.named_only.get() == named_only {
            return;
        }
        self.named_only.set(named_only);
        self.rebuild();
    }

    pub fn count(&self) -> i32 {
        self.devices.borrow().len() as i32
    }

    pub fn devices(&self) -> Vec<Rc<BluetoothObject>> {
        self.devices.borrow().clone()
    }

    fn accepts(&self, device: &BluetoothObject) -> bool {
        let filter = self.filter.get();
        if (filter == Filter::PairedDevices && !device.paired()) || (filter == Filter::UnpairedDevices && device.paired()) {
            return false;
        }
        if !self.named_only.get() {
            return true;
        }
        // BlueZ aliases an unnamed device to its address, dashes for colons.
        device.name() != device.address().replace(':', "-")
    }

    fn rebuild(&self) {
        let mut devices: Vec<Rc<BluetoothObject>> = match &*self.manager.borrow() {
            Some(manager) => manager.devices().into_iter().filter(|device| self.accepts(device)).collect(),
            None => Vec::new(),
        };
        let locale = Locale::system();
        devices.sort_by(|left, right| {
            if left.connected() != right.connected() {
                return if left.connected() { Ordering::Less } else { Ordering::Greater };
            }
            if left.paired() != right.paired() {
                return if left.paired() { Ordering::Less } else { Ordering::Greater };
            }
            match locale.compare(&left.name(), &right.name()) {
                Ordering::Equal => left.path().cmp(right.path()),
                other => other,
            }
        });
        // The manager reports every change of a device, so one that moves
        // nothing still updates the rows.
        let rows_differ = {
            let current = self.devices.borrow();
            current.len() != devices.len() || current.iter().zip(&devices).any(|(a, b)| !Rc::ptr_eq(a, b))
        };
        *self.devices.borrow_mut() = devices;
        if rows_differ {
            self.rows_changed.fire();
        } else {
            self.data_changed.fire();
        }
    }
}
