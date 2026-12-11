// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The switches of NetworkManager and its devices, and one saved profile's
//! name and switches, written back to NetworkManager as they change.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use danphe_base::{Signal, Subscription};
use zbus::zvariant::OwnedValue;

use super::client::{AUTHORIZED_TIMEOUT, CallContext, Client};
use super::types::*;
use super::variants::*;
use crate::bus::Reply;
use crate::variant::{self, VariantMap};

pub struct EnabledConnections {
    client: Rc<Client>,
    subscription: RefCell<Subscription>,
    ready: Cell<bool>,
    networking_enabled: Cell<bool>,
    wireless_enabled: Cell<bool>,
    wireless_hw_enabled: Cell<bool>,
    wired_available: Cell<bool>,
    wired_enabled: Cell<bool>,

    /// After any of the switches changed.
    pub changed: Signal<()>,
}

impl EnabledConnections {
    pub fn new() -> Rc<EnabledConnections> {
        let connections = Rc::new(EnabledConnections {
            client: Client::instance(),
            subscription: RefCell::new(Subscription::default()),
            ready: Cell::new(false),
            networking_enabled: Cell::new(false),
            wireless_enabled: Cell::new(false),
            wireless_hw_enabled: Cell::new(false),
            wired_available: Cell::new(false),
            wired_enabled: Cell::new(false),
            changed: Signal::new(),
        });
        let weak = Rc::downgrade(&connections);
        *connections.subscription.borrow_mut() = connections.client.changed.connect(move |_| {
            if let Some(connections) = weak.upgrade() {
                connections.update();
            }
        });
        connections.update();
        connections
    }

    /// NetworkManager has been read; until then every switch reads off.
    pub fn is_ready(&self) -> bool {
        self.ready.get()
    }

    pub fn is_networking_enabled(&self) -> bool {
        self.networking_enabled.get()
    }

    pub fn is_wireless_enabled(&self) -> bool {
        self.wireless_enabled.get()
    }

    pub fn is_wireless_hw_enabled(&self) -> bool {
        self.wireless_hw_enabled.get()
    }

    pub fn is_wired_available(&self) -> bool {
        self.wired_available.get()
    }

    pub fn is_wired_enabled(&self) -> bool {
        self.wired_enabled.get()
    }

    fn update(&self) {
        let mut changed = false;
        let mut set = |field: &Cell<bool>, value: bool| {
            if field.get() != value {
                field.set(value);
                changed = true;
            }
        };
        let client = &self.client;
        let ready = client.ready();
        set(&self.networking_enabled, ready && to_bool(client.manager("NetworkingEnabled").as_deref(), false));
        set(&self.wireless_enabled, ready && to_bool(client.manager("WirelessEnabled").as_deref(), false));
        set(&self.wireless_hw_enabled, ready && to_bool(client.manager("WirelessHardwareEnabled").as_deref(), false));
        let (mut available, mut enabled) = (false, false);
        for device in client.devices() {
            if client.device_type(&device) != DEVICE_ETHERNET || !to_bool(client.property(&device, DEVICE_INTERFACE, "Managed").as_deref(), false) {
                continue;
            }
            available = true;
            // Disconnecting a device clears its autoconnect flag, so this
            // tracks the user's switch.
            let state = client.device_state(&device);
            if to_bool(client.property(&device, DEVICE_INTERFACE, "Autoconnect").as_deref(), false)
                || (DEVICE_PREPARE..=DEVICE_ACTIVATED).contains(&state)
            {
                enabled = true;
            }
        }
        set(&self.wired_available, available);
        set(&self.wired_enabled, enabled);
        set(&self.ready, ready);
        if changed {
            self.changed.fire();
        }
    }
}

pub struct ConnectionSettings {
    this: Weak<ConnectionSettings>,
    client: Rc<Client>,
    context: CallContext,
    subscription: RefCell<Subscription>,
    path: RefCell<String>,
    // Values written but not yet read back; the stale cache must not undo
    // them.
    pending: RefCell<VariantMap>,
    name: RefCell<String>,
    auto_connect: Cell<bool>,
    available_to_other_users: Cell<bool>,

    pub changed: Signal<()>,
}

impl ConnectionSettings {
    pub fn new(path: &str) -> Rc<ConnectionSettings> {
        let settings = Rc::new_cyclic(|this| ConnectionSettings {
            this: this.clone(),
            client: Client::instance(),
            context: CallContext::new(),
            subscription: RefCell::new(Subscription::default()),
            path: RefCell::new(String::new()),
            pending: RefCell::new(VariantMap::new()),
            name: RefCell::new(String::new()),
            auto_connect: Cell::new(true),
            available_to_other_users: Cell::new(false),
            changed: Signal::new(),
        });
        let weak = Rc::downgrade(&settings);
        *settings.subscription.borrow_mut() = settings.client.changed.connect(move |_| {
            if let Some(settings) = weak.upgrade() {
                settings.refresh();
            }
        });
        settings.set_path(path);
        settings
    }

    pub fn path(&self) -> String {
        self.path.borrow().clone()
    }

    pub fn set_path(&self, path: &str) {
        if *self.path.borrow() == path {
            return;
        }
        *self.path.borrow_mut() = path.to_owned();
        self.pending.borrow_mut().clear();
        self.refresh();
    }

    pub fn name(&self) -> String {
        self.name.borrow().clone()
    }

    pub fn set_name(&self, name: &str) {
        if *self.name.borrow() == name || !self.client.readable(&self.path.borrow()) {
            return;
        }
        *self.name.borrow_mut() = name.to_owned();
        self.update("id", variant::string(name));
        self.changed.fire();
    }

    pub fn auto_connect(&self) -> bool {
        self.auto_connect.get()
    }

    pub fn set_auto_connect(&self, value: bool) {
        if value == self.auto_connect.get() || !self.client.readable(&self.path.borrow()) {
            return;
        }
        self.auto_connect.set(value);
        self.update("autoconnect", OwnedValue::from(value));
        self.changed.fire();
    }

    pub fn available_to_other_users(&self) -> bool {
        self.available_to_other_users.get()
    }

    pub fn set_available_to_other_users(&self, value: bool) {
        if value == self.available_to_other_users.get() || !self.client.readable(&self.path.borrow()) {
            return;
        }
        self.available_to_other_users.set(value);
        let permissions = if value { Vec::new() } else { vec![Client::user_permission()] };
        self.update("permissions", variant::string_list(&permissions));
        self.changed.fire();
    }

    fn update(&self, key: &str, value: OwnedValue) {
        let path = self.path.borrow().clone();
        // Without secrets in it, an update keeps the ones NetworkManager and
        // the keyring hold.
        let mut settings = self.client.settings(&path);
        settings.entry("connection".into()).or_default().insert(key.into(), value.clone());
        self.pending.borrow_mut().insert(key.into(), value.clone());
        let weak = self.this.clone();
        let key = key.to_owned();
        let sent_path = path.clone();
        self.client.call(
            &path,
            CONNECTION_INTERFACE,
            "Update",
            vec![variant::map_map(&settings)],
            Some(&self.context),
            Some(Box::new(move |reply: &Reply| {
                let Err(error) = reply else { return };
                eprintln!("Cannot update the network: {}", error.message);
                let Some(settings) = weak.upgrade() else { return };
                // The profile keeps its old value, so show that again.
                let same = settings.pending.borrow().get(&key).is_some_and(|pending| variant::equal(pending, &value));
                if sent_path == *settings.path.borrow() && same {
                    settings.pending.borrow_mut().remove(&key);
                    settings.refresh();
                }
            })),
            Some(AUTHORIZED_TIMEOUT),
        );
    }

    // The cache is re-read after NetworkManager reports the profile updated,
    // which comes after any unrelated change. Until then a written value is
    // the truth.
    fn cached(&self, key: &str, default_value: Option<OwnedValue>) -> Option<OwnedValue> {
        let value = self.client.setting(&self.path.borrow(), "connection", key);
        let pending = self.pending.borrow().get(key).cloned();
        let Some(pending) = pending else { return value };
        // NetworkManager leaves out a value that is the default.
        let current = value.clone().or(default_value);
        if !current.is_some_and(|current| variant::equal(&current, &pending)) {
            return Some(pending);
        }
        self.pending.borrow_mut().remove(key);
        value
    }

    fn refresh(&self) {
        if !self.client.readable(&self.path.borrow()) {
            return;
        }
        let name = to_string(self.cached("id", None).as_deref());
        let auto_connect = self.cached("autoconnect", Some(OwnedValue::from(true)));
        let available = to_string_list(self.cached("permissions", Some(variant::string_list(&[]))).as_deref()).is_empty();
        let mut changed = false;
        if name != *self.name.borrow() {
            *self.name.borrow_mut() = name;
            changed = true;
        }
        // NetworkManager leaves out a value that is the default.
        let automatic = auto_connect.as_ref().is_none_or(|value| to_bool(Some(value), false));
        if automatic != self.auto_connect.get() {
            self.auto_connect.set(automatic);
            changed = true;
        }
        if available != self.available_to_other_users.get() {
            self.available_to_other_users.set(available);
            changed = true;
        }
        if changed {
            self.changed.fire();
        }
    }
}
