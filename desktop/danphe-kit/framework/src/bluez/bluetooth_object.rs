// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! An object BlueZ exports: an adapter, a device, or one of their parts,
//! with the properties of each of its interfaces.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::{Rc, Weak};

use danphe_base::Signal;
use zbus::zvariant::{OwnedObjectPath, OwnedValue};

use super::manager::Manager;
use super::{ADAPTER_INTERFACE, DEVICE_INTERFACE};
use crate::variant::{self, VariantMap};

/// The properties of each interface, by interface.
pub type Interfaces = BTreeMap<String, VariantMap>;

pub struct BluetoothObject {
    this: Weak<BluetoothObject>,
    path: String,
    manager: RefCell<Weak<Manager>>,
    interfaces: RefCell<Interfaces>,
    revisions: RefCell<BTreeMap<String, BTreeMap<String, u64>>>,
    revision: Cell<u64>,
    busy: Cell<bool>,
    model_number: RefCell<String>,
    firmware_revision: RefCell<String>,

    pub changed: Signal<()>,
}

impl BluetoothObject {
    pub fn new(path: &str, manager: Weak<Manager>) -> Rc<BluetoothObject> {
        Rc::new_cyclic(|this| BluetoothObject {
            this: this.clone(),
            path: path.to_owned(),
            manager: RefCell::new(manager),
            interfaces: RefCell::new(Interfaces::new()),
            revisions: RefCell::new(BTreeMap::new()),
            revision: Cell::new(0),
            busy: Cell::new(false),
            model_number: RefCell::new(String::new()),
            firmware_revision: RefCell::new(String::new()),
            changed: Signal::new(),
        })
    }

    pub fn path(&self) -> &str {
        &self.path
    }

    fn manager(&self) -> Option<Rc<Manager>> {
        self.manager.borrow().upgrade()
    }

    fn this(&self) -> Option<Rc<BluetoothObject>> {
        self.this.upgrade()
    }

    /// A property of the adapter or device interface.
    pub fn value(&self, property: &str) -> Option<OwnedValue> {
        let interface = if self.is_adapter() { ADAPTER_INTERFACE } else { DEVICE_INTERFACE };
        self.interface_value(interface, property)
    }

    pub fn interface_value(&self, interface: &str, property: &str) -> Option<OwnedValue> {
        self.interfaces.borrow().get(interface)?.get(property).cloned()
    }

    fn text(&self, property: &str) -> String {
        self.value(property).map(|v| variant::value_or(&v, String::new())).unwrap_or_default()
    }

    fn flag(&self, property: &str) -> bool {
        self.value(property).is_some_and(|v| variant::value_or(&v, false))
    }

    pub fn address(&self) -> String {
        self.text("Address")
    }

    /// The alias, else the name, else the address.
    pub fn name(&self) -> String {
        let mut name = self.text("Alias");
        if name.is_empty() {
            name = self.text("Name");
        }
        if name.is_empty() { self.address() } else { name }
    }

    pub fn icon(&self) -> String {
        self.text("Icon")
    }

    pub fn powered(&self) -> bool {
        self.flag("Powered")
    }

    pub fn discovering(&self) -> bool {
        self.flag("Discovering")
    }

    pub fn discoverable(&self) -> bool {
        self.flag("Discoverable")
    }

    pub fn pairable(&self) -> bool {
        self.flag("Pairable")
    }

    pub fn paired(&self) -> bool {
        self.flag("Paired")
    }

    pub fn connected(&self) -> bool {
        self.flag("Connected")
    }

    pub fn trusted(&self) -> bool {
        self.flag("Trusted")
    }

    pub fn blocked(&self) -> bool {
        self.flag("Blocked")
    }

    pub fn services_resolved(&self) -> bool {
        self.flag("ServicesResolved")
    }

    /// -32768 when not known.
    pub fn rssi(&self) -> i32 {
        self.value("RSSI").and_then(|v| variant::get::<i16>(&v)).map_or(-32768, i32::from)
    }

    /// -1 when not known.
    pub fn battery_percentage(&self) -> i32 {
        self.interface_value("org.bluez.Battery1", "Percentage").and_then(|v| variant::get::<u8>(&v)).map_or(-1, i32::from)
    }

    pub fn uuids(&self) -> Vec<String> {
        self.value("UUIDs").map(|v| variant::value_or(&v, Vec::new())).unwrap_or_default()
    }

    pub fn adapter_path(&self) -> String {
        self.value("Adapter").and_then(|v| variant::get::<OwnedObjectPath>(&v)).map(|p| p.as_str().to_owned()).unwrap_or_default()
    }

    /// Waiting for a pairing, connection or other operation to finish.
    pub fn busy(&self) -> bool {
        self.busy.get()
    }

    /// From the device's Device Information service; empty until
    /// read_device_information() finds them on a connected device.
    pub fn model_number(&self) -> String {
        self.model_number.borrow().clone()
    }

    pub fn firmware_revision(&self) -> String {
        self.firmware_revision.borrow().clone()
    }

    pub fn is_adapter(&self) -> bool {
        self.interfaces.borrow().contains_key(ADAPTER_INTERFACE)
    }

    pub fn is_device(&self) -> bool {
        self.interfaces.borrow().contains_key(DEVICE_INTERFACE)
    }

    pub fn has_interface(&self, interface: &str) -> bool {
        self.interfaces.borrow().contains_key(interface)
    }

    pub fn has_bluez_interface(&self) -> bool {
        self.interfaces.borrow().keys().any(|interface| interface.starts_with("org.bluez."))
    }

    pub fn revision(&self, interface: &str, property: &str) -> u64 {
        self.revisions.borrow().get(interface).and_then(|r| r.get(property)).copied().unwrap_or(0)
    }

    fn set_value(&self, property: &str, value: OwnedValue) {
        if let (Some(manager), Some(this)) = (self.manager(), self.this()) {
            manager.set_object_property(&this, property, value);
        }
    }

    pub fn set_name(&self, name: &str) {
        self.set_value("Alias", variant::string(name));
    }

    pub fn set_powered(&self, enabled: bool) {
        self.set_value("Powered", OwnedValue::from(enabled));
    }

    pub fn set_discoverable(&self, enabled: bool) {
        self.set_value("Discoverable", OwnedValue::from(enabled));
    }

    pub fn set_pairable(&self, enabled: bool) {
        self.set_value("Pairable", OwnedValue::from(enabled));
    }

    pub fn set_trusted(&self, enabled: bool) {
        self.set_value("Trusted", OwnedValue::from(enabled));
    }

    pub fn set_blocked(&self, enabled: bool) {
        self.set_value("Blocked", OwnedValue::from(enabled));
    }

    fn operate(&self, method: &str, argument: &str) {
        if let Some(manager) = self.manager() {
            manager.operate(self.this().as_ref(), method, argument);
        }
    }

    pub fn connect_to_device(&self) {
        self.operate("Connect", "");
    }

    pub fn disconnect_from_device(&self) {
        self.operate("Disconnect", "");
    }

    pub fn pair(&self) {
        self.operate("Pair", "");
    }

    pub fn cancel_pairing(&self) {
        self.operate("CancelPairing", "");
    }

    pub fn forget(&self) {
        self.operate("RemoveDevice", "");
    }

    pub fn connect_profile(&self, uuid: &str) {
        self.operate("ConnectProfile", uuid);
    }

    pub fn disconnect_profile(&self, uuid: &str) {
        self.operate("DisconnectProfile", uuid);
    }

    pub fn start_discovery(&self) {
        if let (Some(manager), Some(this)) = (self.manager(), self.this()) {
            manager.discovery(&this, true);
        }
    }

    pub fn stop_discovery(&self) {
        if let (Some(manager), Some(this)) = (self.manager(), self.this()) {
            manager.discovery(&this, false);
        }
    }

    pub fn media_command(&self, command: &str) {
        if let (Some(manager), Some(this)) = (self.manager(), self.this()) {
            manager.media_command(&this, command);
        }
    }

    pub fn read_device_information(&self) {
        if let (Some(manager), Some(this)) = (self.manager(), self.this()) {
            manager.read_device_information(&this);
        }
    }

    /// For the manager.
    pub fn update(&self, interface: &str, properties: &VariantMap, invalidated: &[String]) {
        {
            let mut interfaces = self.interfaces.borrow_mut();
            let mut revisions = self.revisions.borrow_mut();
            let values = interfaces.entry(interface.to_owned()).or_default();
            let numbers = revisions.entry(interface.to_owned()).or_default();
            for key in invalidated {
                values.remove(key);
                self.revision.set(self.revision.get() + 1);
                numbers.insert(key.clone(), self.revision.get());
            }
            for (key, value) in properties {
                values.insert(key.clone(), value.clone());
                self.revision.set(self.revision.get() + 1);
                numbers.insert(key.clone(), self.revision.get());
            }
        }
        self.changed.fire();
    }

    pub fn remove_interface(&self, interface: &str) {
        self.interfaces.borrow_mut().remove(interface);
        self.revisions.borrow_mut().remove(interface);
        self.changed.fire();
    }

    pub fn set_busy(&self, busy: bool) {
        if self.busy.get() == busy {
            return;
        }
        self.busy.set(busy);
        self.changed.fire();
    }

    pub fn set_model_number(&self, model_number: &str) {
        if *self.model_number.borrow() == model_number {
            return;
        }
        *self.model_number.borrow_mut() = model_number.to_owned();
        self.changed.fire();
    }

    pub fn set_firmware_revision(&self, firmware_revision: &str) {
        if *self.firmware_revision.borrow() == firmware_revision {
            return;
        }
        *self.firmware_revision.borrow_mut() = firmware_revision.to_owned();
        self.changed.fire();
    }

    /// Gone from the manager: the object no longer reaches BlueZ.
    pub fn detach(&self) {
        *self.manager.borrow_mut() = Weak::new();
    }
}
