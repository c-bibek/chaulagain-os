// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! BlueZ as one process sees it: its adapters and devices from the object
//! manager, kept up to date from its signals, discovery while someone asks
//! for it, and optionally a pairing agent whose prompts the caller shows.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::rc::{Rc, Weak};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use danphe_base::i18n::format;
use danphe_base::{Signal, Subscription};
use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value};

use super::agent::{self, Agent, AgentCall, Answer};
use super::bluetooth_object::{BluetoothObject, Interfaces};
use super::rfkill::Rfkill;
use super::{ADAPTER_INTERFACE, AGENT_PATH, DEVICE_INTERFACE};
use crate::bus::{self, Bus, CallOptions, Error, Match, MatchRule, NameWatch, PendingCall, Proxy, Reply, Target};
use crate::i18n::tr;
use crate::timer::Timer;
use crate::variant::{self, VariantMap};

const SERVICE: &str = "org.bluez";
const PROPERTIES_INTERFACE: &str = "org.freedesktop.DBus.Properties";
const OBJECT_MANAGER_INTERFACE: &str = "org.freedesktop.DBus.ObjectManager";
const GATT_CHARACTERISTIC_INTERFACE: &str = "org.bluez.GattCharacteristic1";
const AGENT_MANAGER_PATH: &str = "/org/bluez";
const AGENT_MANAGER_INTERFACE: &str = "org.bluez.AgentManager1";
const MODEL_NUMBER_UUID: &str = "00002a24-0000-1000-8000-00805f9b34fb";
const FIRMWARE_REVISION_UUID: &str = "00002a26-0000-1000-8000-00805f9b34fb";

static NEXT_AGENT: AtomicU64 = AtomicU64::new(1);

thread_local! {
    static SHARED: RefCell<Weak<Manager>> = const { RefCell::new(Weak::new()) };
}

/// Background refreshes race object removal; their failures are not the
/// user's concern.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Errors {
    Report,
    Ignore,
}

type Completion = Box<dyn FnOnce(&Reply)>;
type Event = Box<dyn FnOnce(&Rc<Manager>)>;

pub struct Manager {
    this: Weak<Manager>,
    bus: Option<Bus>,
    agent_id: u64,
    owner: RefCell<String>,
    watch: RefCell<NameWatch>,
    matches: RefCell<Vec<Match>>,
    objects: RefCell<BTreeMap<String, Rc<BluetoothObject>>>,
    object_subscriptions: RefCell<BTreeMap<String, Subscription>>,
    rfkill: RefCell<Option<Box<Rfkill>>>,
    agent_served: Cell<bool>,
    prompt_timer: Timer,
    retry_timer: Timer,
    sync_timer: Timer,
    stop_retry_timer: Timer,
    generation: Cell<u64>,
    next_call: Cell<u64>,
    calls: RefCell<BTreeMap<u64, PendingCall>>,
    operational: Cell<bool>,
    ready: Cell<bool>,
    last_enabled: Cell<bool>,
    last_available: Cell<bool>,
    loading: Cell<bool>,
    discovery_requested: Cell<bool>,
    agent_enabled: Cell<bool>,
    agent_ready: Cell<bool>,
    registering_agent: Cell<bool>,
    discovery_owned: RefCell<BTreeSet<String>>,
    discovery_pending: RefCell<BTreeSet<String>>,
    discovery_failed: RefCell<BTreeSet<String>>,
    stop_retries: RefCell<BTreeMap<String, i32>>,
    pairing_operations: RefCell<BTreeSet<String>>,
    error: RefCell<String>,
    pairing_kind: RefCell<String>,
    pairing_path: RefCell<String>,
    pairing_device: RefCell<String>,
    pairing_code: RefCell<String>,
    pairing_entered: Cell<i32>,
    request: RefCell<Option<AgentCall>>,
    events: RefCell<Vec<Event>>,
    notifications: RefCell<Subscription>,

    pub changed: Signal<()>,
    pub enabled_changed: Signal<()>,
    pub available_changed: Signal<()>,
    pub ready_changed: Signal<()>,
    pub adapters_changed: Signal<()>,
    pub devices_changed: Signal<()>,
    pub error_changed: Signal<()>,
    pub pairing_changed: Signal<()>,
    /// Device actions report here rather than through error_text; shared()
    /// turns each one into a desktop notification: (summary, body).
    pub device_failed: Signal<(String, String)>,
}

impl Manager {
    /// The system bus's BlueZ, shared by everyone in the process who asks
    /// while one is alive. Device failures become desktop notifications.
    pub fn shared() -> Rc<Manager> {
        if let Some(manager) = SHARED.with(|shared| shared.borrow().upgrade()) {
            return manager;
        }
        let manager = Manager::new(Bus::system().as_ref(), true);
        let weak = Rc::downgrade(&manager);
        *manager.notifications.borrow_mut() = manager.device_failed.connect(move |(summary, body)| {
            if let Some(manager) = weak.upgrade() {
                manager.notify(summary, body);
            }
        });
        SHARED.with(|shared| *shared.borrow_mut() = Rc::downgrade(&manager));
        manager
    }

    /// Makes shared() return this manager while it lives: for tests.
    pub fn share(manager: &Rc<Manager>) {
        SHARED.with(|shared| *shared.borrow_mut() = Rc::downgrade(manager));
    }

    /// On the given bus, without rfkill or notifications unless asked: for
    /// tests.
    pub fn new(bus: Option<&Bus>, monitor_rfkill: bool) -> Rc<Manager> {
        let manager = Rc::new_cyclic(|this| Manager {
            this: this.clone(),
            bus: bus.cloned(),
            agent_id: NEXT_AGENT.fetch_add(1, Ordering::Relaxed),
            owner: RefCell::new(String::new()),
            watch: RefCell::new(NameWatch::default()),
            matches: RefCell::new(Vec::new()),
            objects: RefCell::new(BTreeMap::new()),
            object_subscriptions: RefCell::new(BTreeMap::new()),
            rfkill: RefCell::new(None),
            agent_served: Cell::new(false),
            prompt_timer: Timer::new(),
            retry_timer: Timer::new(),
            sync_timer: Timer::new(),
            stop_retry_timer: Timer::new(),
            generation: Cell::new(0),
            next_call: Cell::new(0),
            calls: RefCell::new(BTreeMap::new()),
            operational: Cell::new(false),
            ready: Cell::new(false),
            last_enabled: Cell::new(false),
            last_available: Cell::new(false),
            loading: Cell::new(false),
            discovery_requested: Cell::new(false),
            agent_enabled: Cell::new(false),
            agent_ready: Cell::new(false),
            registering_agent: Cell::new(false),
            discovery_owned: RefCell::new(BTreeSet::new()),
            discovery_pending: RefCell::new(BTreeSet::new()),
            discovery_failed: RefCell::new(BTreeSet::new()),
            stop_retries: RefCell::new(BTreeMap::new()),
            pairing_operations: RefCell::new(BTreeSet::new()),
            error: RefCell::new(String::new()),
            pairing_kind: RefCell::new(String::new()),
            pairing_path: RefCell::new(String::new()),
            pairing_device: RefCell::new(String::new()),
            pairing_code: RefCell::new(String::new()),
            pairing_entered: Cell::new(0),
            request: RefCell::new(None),
            events: RefCell::new(Vec::new()),
            notifications: RefCell::new(Subscription::default()),
            changed: Signal::new(),
            enabled_changed: Signal::new(),
            available_changed: Signal::new(),
            ready_changed: Signal::new(),
            adapters_changed: Signal::new(),
            devices_changed: Signal::new(),
            error_changed: Signal::new(),
            pairing_changed: Signal::new(),
            device_failed: Signal::new(),
        });
        agent::register(manager.agent_id, Rc::downgrade(&manager));

        manager.prompt_timer.set_single_shot(true);
        manager.prompt_timer.set_interval(Duration::from_secs(120));
        let weak = Rc::downgrade(&manager);
        manager.prompt_timer.set_on_timeout(move || {
            if let Some(manager) = weak.upgrade() {
                let device = manager.pairing_device.borrow().clone();
                manager.cancel_pairing();
                manager.device_failure("Pair", &device, &tr("The device didn't finish pairing in time. Try again."));
            }
        });
        manager.retry_timer.set_single_shot(true);
        manager.retry_timer.set_interval(Duration::from_secs(2));
        let weak = Rc::downgrade(&manager);
        manager.retry_timer.set_on_timeout(move || {
            if let Some(manager) = weak.upgrade() {
                manager.refresh();
            }
        });
        manager.sync_timer.set_single_shot(true);
        let weak = Rc::downgrade(&manager);
        manager.sync_timer.set_on_timeout(move || {
            if let Some(manager) = weak.upgrade() {
                manager.sync_discovery();
            }
        });
        manager.stop_retry_timer.set_single_shot(true);
        manager.stop_retry_timer.set_interval(Duration::from_secs(1));
        let weak = Rc::downgrade(&manager);
        manager.stop_retry_timer.set_on_timeout(move || {
            if let Some(manager) = weak.upgrade() {
                manager.sync_discovery();
            }
        });
        if monitor_rfkill {
            let rfkill = Rfkill::new(Rc::downgrade(&manager));
            *manager.rfkill.borrow_mut() = rfkill;
        }
        let Some(bus) = bus else {
            manager.fail(&tr("The system D-Bus connection is unavailable."));
            manager.set_ready();
            return manager;
        };
        // Reports the owner at once, which loads BlueZ when it runs.
        let weak = Rc::downgrade(&manager);
        *manager.watch.borrow_mut() = bus.watch_name(SERVICE, move |owner| {
            if let Some(manager) = weak.upgrade() {
                manager.owner_changed(owner);
            }
        });
        manager
    }


    pub fn operational(&self) -> bool {
        self.operational.get()
    }

    pub fn available(&self) -> bool {
        self.operational.get() && !self.adapters().is_empty()
    }

    /// BlueZ has been read, or found absent; until then available() is
    /// false either way.
    pub fn ready(&self) -> bool {
        self.ready.get()
    }

    /// An adapter is powered.
    pub fn enabled(&self) -> bool {
        self.adapters().iter().any(|adapter| adapter.powered())
    }

    pub fn hardware_blocked(&self) -> bool {
        self.rfkill.borrow().as_ref().is_some_and(|rfkill| rfkill.hardware_blocked())
    }

    pub fn adapters(&self) -> Vec<Rc<BluetoothObject>> {
        self.objects.borrow().values().filter(|object| object.is_adapter()).cloned().collect()
    }

    /// The devices of known adapters.
    pub fn devices(&self) -> Vec<Rc<BluetoothObject>> {
        let objects = self.objects.borrow();
        objects.values().filter(|entry| entry.is_device() && objects.contains_key(&entry.adapter_path())).cloned().collect()
    }

    pub fn scanning(&self) -> bool {
        self.adapters().iter().any(|adapter| adapter.discovering())
    }

    pub fn discovery_requested(&self) -> bool {
        self.discovery_requested.get()
    }

    pub fn agent_enabled(&self) -> bool {
        self.agent_enabled.get()
    }

    pub fn agent_ready(&self) -> bool {
        self.agent_ready.get()
    }

    pub fn error_text(&self) -> String {
        self.error.borrow().clone()
    }

    pub fn pairing_kind(&self) -> String {
        self.pairing_kind.borrow().clone()
    }

    pub fn pairing_device(&self) -> String {
        self.pairing_device.borrow().clone()
    }

    pub fn pairing_code(&self) -> String {
        self.pairing_code.borrow().clone()
    }

    pub fn pairing_entered(&self) -> i32 {
        self.pairing_entered.get()
    }

    pub fn object(&self, path: &str) -> Option<Rc<BluetoothObject>> {
        self.objects.borrow().get(path).cloned()
    }

    fn is_current(&self, entry: &Rc<BluetoothObject>) -> bool {
        self.object(entry.path()).is_some_and(|current| Rc::ptr_eq(&current, entry))
    }

    pub(crate) fn emit_changed(&self) {
        self.changed.fire();
        let present = self.available();
        if self.last_available.get() != present {
            self.last_available.set(present);
            self.available_changed.fire();
        }
        let powered = self.enabled();
        if self.last_enabled.get() != powered {
            self.last_enabled.set(powered);
            self.enabled_changed.fire();
        }
    }

    fn keep_call(&self, id: u64, call: PendingCall) {
        if call.is_pending() {
            self.calls.borrow_mut().insert(id, call);
        } else {
            call.detach();
        }
    }

    pub fn refresh(&self) {
        let Some(bus) = &self.bus else { return };
        if self.loading.get() {
            return;
        }
        let generation = self.generation.get();
        let id = self.next_call.get() + 1;
        self.next_call.set(id);
        let weak = self.this.clone();
        let daemon = Proxy::new(Some(bus), "org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus");
        let call = daemon.call_async("GetNameOwner", &(SERVICE,), move |reply| {
            let Some(manager) = weak.upgrade() else { return };
            manager.calls.borrow_mut().remove(&id);
            if generation != manager.generation.get() {
                return;
            }
            match bus::value::<String>(&reply, 0) {
                None => {
                    if manager.operational.get() {
                        manager.reset();
                    }
                    manager.set_ready();
                }
                Some(owner) => {
                    if !manager.operational.get() {
                        manager.load(&owner);
                    }
                }
            }
        });
        self.keep_call(id, call);
    }

    fn set_ready(&self) {
        if self.ready.get() {
            return;
        }
        self.ready.set(true);
        self.ready_changed.fire();
    }

    fn owner_changed(&self, owner: &str) {
        // The first report of an owner already being read.
        if *self.owner.borrow() == owner && (self.loading.get() || self.operational.get()) {
            return;
        }
        self.reset();
        if !owner.is_empty() {
            self.load(owner);
        } else {
            self.set_ready();
        }
    }

    fn reset(&self) {
        self.generation.set(self.generation.get() + 1);
        self.retry_timer.stop();
        self.matches.borrow_mut().clear();
        self.calls.borrow_mut().clear();
        self.finish_prompt("org.bluez.Error.Canceled");
        self.owner.borrow_mut().clear();
        self.operational.set(false);
        self.loading.set(false);
        self.agent_ready.set(false);
        self.registering_agent.set(false);
        self.events.borrow_mut().clear();
        self.discovery_owned.borrow_mut().clear();
        self.discovery_pending.borrow_mut().clear();
        self.discovery_failed.borrow_mut().clear();
        self.stop_retries.borrow_mut().clear();
        self.pairing_operations.borrow_mut().clear();
        let objects = std::mem::take(&mut *self.objects.borrow_mut());
        self.object_subscriptions.borrow_mut().clear();
        for object in objects.values() {
            object.detach();
        }
        drop(objects);
        self.adapters_changed.fire();
        self.devices_changed.fire();
        self.emit_changed();
    }

    fn load(&self, owner: &str) {
        let Some(bus) = self.bus.clone() else { return };
        if self.loading.get() {
            return;
        }
        *self.owner.borrow_mut() = owner.to_owned();
        self.loading.set(true);
        let rule = |path: &str, interface: &str, member: &str| MatchRule {
            sender: owner.to_owned(),
            path: path.to_owned(),
            interface: interface.to_owned(),
            member: member.to_owned(),
            ..MatchRule::default()
        };
        let weak = self.this.clone();
        let added = bus.subscribe(&rule("/", OBJECT_MANAGER_INTERFACE, "InterfacesAdded"), move |message| {
            let Some(manager) = weak.upgrade() else { return };
            let arguments = variant::arguments(message);
            let path = arguments.first().and_then(|v| variant::get::<OwnedObjectPath>(v));
            let interfaces = arguments.get(1).and_then(|v| variant::get::<Interfaces>(v));
            if let (Some(path), Some(interfaces)) = (path, interfaces) {
                manager.interfaces_added(path.as_str(), interfaces);
            }
        });
        let weak = self.this.clone();
        let removed = bus.subscribe(&rule("/", OBJECT_MANAGER_INTERFACE, "InterfacesRemoved"), move |message| {
            let Some(manager) = weak.upgrade() else { return };
            let arguments = variant::arguments(message);
            let path = arguments.first().and_then(|v| variant::get::<OwnedObjectPath>(v));
            let interfaces = arguments.get(1).and_then(|v| variant::get::<Vec<String>>(v));
            if let (Some(path), Some(interfaces)) = (path, interfaces) {
                manager.interfaces_removed(path.as_str(), interfaces);
            }
        });
        let weak = self.this.clone();
        let changed = bus.subscribe(&rule("", PROPERTIES_INTERFACE, "PropertiesChanged"), move |message| {
            let Some(manager) = weak.upgrade() else { return };
            let arguments = variant::arguments(message);
            let interface = arguments.first().and_then(|v| variant::get::<String>(v));
            let properties = arguments.get(1).and_then(|v| variant::get::<VariantMap>(v));
            let invalidated = arguments.get(2).and_then(|v| variant::get::<Vec<String>>(v));
            let path = message.header().path().map(|p| p.to_string()).unwrap_or_default();
            if let (Some(interface), Some(properties), Some(invalidated)) = (interface, properties, invalidated) {
                manager.properties_changed(&path, &interface, properties, invalidated);
            }
        });
        self.matches.borrow_mut().extend([added, removed, changed]);
        let weak = self.this.clone();
        self.call("/", OBJECT_MANAGER_INTERFACE, "GetManagedObjects", vec![], Some(Box::new(move |reply: &Reply| {
            let Some(manager) = weak.upgrade() else { return };
            let Some(objects) = managed_objects(reply) else {
                manager.reset();
                manager.retry_timer.start();
                manager.set_ready();
                return;
            };
            manager.loading.set(false);
            for (path, interfaces) in objects {
                manager.interfaces_added(&path, interfaces);
            }
            let events = std::mem::take(&mut *manager.events.borrow_mut());
            for event in events {
                event(&manager);
            }
            manager.operational.set(true);
            manager.emit_changed();
            manager.set_ready();
            manager.register_agent();
            manager.sync_discovery();
        })), Errors::Report, Duration::from_secs(30));
    }

    fn interfaces_added(&self, path: &str, interfaces: Interfaces) {
        if self.loading.get() {
            let path = path.to_owned();
            self.events.borrow_mut().push(Box::new(move |manager| manager.interfaces_added(&path, interfaces)));
            return;
        }
        let existing = self.object(path);
        let object = match existing {
            Some(object) => object,
            None => {
                let object = BluetoothObject::new(path, self.this.clone());
                let weak = self.this.clone();
                let subscription = object.changed.connect(move |_| {
                    if let Some(manager) = weak.upgrade() {
                        manager.emit_changed();
                        manager.devices_changed.fire();
                        manager.sync_timer.start_with(Duration::ZERO);
                    }
                });
                self.objects.borrow_mut().insert(path.to_owned(), object.clone());
                self.object_subscriptions.borrow_mut().insert(path.to_owned(), subscription);
                object
            }
        };
        let was_adapter = object.is_adapter();
        for (interface, properties) in &interfaces {
            object.update(interface, properties, &[]);
        }
        if !was_adapter && object.is_adapter() {
            self.adapters_changed.fire();
        }
        self.devices_changed.fire();
        self.emit_changed();
    }

    fn interfaces_removed(&self, path: &str, interfaces: Vec<String>) {
        if self.loading.get() {
            let path = path.to_owned();
            self.events.borrow_mut().push(Box::new(move |manager| manager.interfaces_removed(&path, interfaces)));
            return;
        }
        let Some(entry) = self.object(path) else { return };
        let contains = |interface: &str| interfaces.iter().any(|i| i == interface);
        let drop_object = || {
            self.objects.borrow_mut().remove(path);
            self.object_subscriptions.borrow_mut().remove(path);
            entry.detach();
        };
        if contains(DEVICE_INTERFACE) || contains(ADAPTER_INTERFACE) {
            if *self.pairing_path.borrow() == path {
                self.finish_prompt("org.bluez.Error.Canceled");
            }
            let adapter = entry.is_adapter();
            drop_object();
            self.discovery_owned.borrow_mut().remove(path);
            self.discovery_pending.borrow_mut().remove(path);
            self.discovery_failed.borrow_mut().remove(path);
            self.stop_retries.borrow_mut().remove(path);
            self.pairing_operations.borrow_mut().remove(path);
            // bluetoothd removes an adapter's devices itself, one
            // InterfacesRemoved each, before the adapter.
            if adapter {
                self.adapters_changed.fire();
            }
        } else {
            for interface in &interfaces {
                entry.remove_interface(interface);
            }
            // bluetoothd names media transports from a global counter, so
            // their paths never return; the standard interfaces alone do not
            // keep an object.
            if !entry.has_bluez_interface() {
                drop_object();
            }
        }
        drop(entry);
        self.devices_changed.fire();
        self.emit_changed();
    }

    fn properties_changed(&self, path: &str, interface: &str, properties: VariantMap, invalidated: Vec<String>) {
        if self.loading.get() {
            let (path, interface) = (path.to_owned(), interface.to_owned());
            self.events
                .borrow_mut()
                .push(Box::new(move |manager| manager.properties_changed(&path, &interface, properties, invalidated)));
            return;
        }
        let Some(entry) = self.object(path) else { return };
        entry.update(interface, &properties, &invalidated);
        // A code shown for a pairing another process started has nothing
        // left to wait for once the device reports it paired.
        if interface == DEVICE_INTERFACE && entry.path() == *self.pairing_path.borrow() && self.request.borrow().is_none() {
            if properties.get("Paired").is_some_and(|v| variant::value_or(v, false)) {
                self.finish_prompt("org.bluez.Error.Canceled");
            }
        }
        if interface == ADAPTER_INTERFACE && !entry.powered() {
            self.discovery_owned.borrow_mut().remove(entry.path());
            self.discovery_failed.borrow_mut().remove(entry.path());
            self.stop_retries.borrow_mut().remove(entry.path());
        }
        // Invalidated values must be fetched again; a missing optional value
        // stays absent.
        if !invalidated.is_empty() {
            let guard = Rc::downgrade(&entry);
            let revisions: BTreeMap<String, u64> =
                invalidated.iter().map(|key| (key.clone(), entry.revision(interface, key))).collect();
            let interface = interface.to_owned();
            self.call(
                entry.path(),
                PROPERTIES_INTERFACE,
                "GetAll",
                vec![variant::string(&interface)],
                Some(Box::new(move |reply: &Reply| {
                    let Some(object) = guard.upgrade() else { return };
                    let Some(values) = bus::value::<VariantMap>(reply, 0) else { return };
                    if !object.has_interface(&interface) {
                        return;
                    }
                    let mut refreshed = VariantMap::new();
                    for (key, revision) in &revisions {
                        if let (true, Some(value)) = (object.revision(&interface, key) == *revision, values.get(key)) {
                            refreshed.insert(key.clone(), value.clone());
                        }
                    }
                    if !refreshed.is_empty() {
                        object.update(&interface, &refreshed, &[]);
                    }
                })),
                Errors::Ignore,
                Duration::from_secs(30),
            );
        }
    }

    /// Powers every adapter, unblocking rfkill first.
    pub fn set_enabled(&self, enabled: bool) {
        self.clear_error();
        if enabled {
            let unblocked = self.rfkill.borrow().as_ref().is_none_or(|rfkill| rfkill.unblock());
            if !unblocked {
                return;
            }
        }
        if enabled && self.hardware_blocked() {
            self.fail(&tr("Bluetooth is blocked by a hardware switch."));
        }
        if !enabled {
            self.set_discovery_requested(false);
        }
        if !self.operational.get() {
            self.fail(&tr("The Bluetooth service is unavailable."));
            return;
        }
        for adapter in self.adapters() {
            adapter.set_powered(enabled);
        }
    }

    /// A call to BlueZ's current owner, forgotten when BlueZ goes.
    pub fn call(
        &self,
        path: &str,
        interface: &str,
        method: &str,
        arguments: Vec<OwnedValue>,
        completion: Option<Completion>,
        errors: Errors,
        timeout: Duration,
    ) {
        let owner = self.owner.borrow().clone();
        let Some(bus) = self.bus.clone().filter(|_| !owner.is_empty()) else {
            let error: Reply = Err(Error::new("org.bluez.Error.NotReady", &tr("The Bluetooth service is unavailable.")));
            if errors == Errors::Report {
                self.fail(&bus::error_of_reply(&error).message);
            }
            if let Some(completion) = completion {
                completion(&error);
            }
            return;
        };
        let generation = self.generation.get();
        let id = self.next_call.get() + 1;
        self.next_call.set(id);
        let weak = self.this.clone();
        let method_name = method.to_owned();
        let target = Target::new(&owner, path, interface);
        let call = bus.call_arguments_async(&target, method, &arguments, CallOptions::with_timeout(timeout), move |reply| {
            let Some(manager) = weak.upgrade() else { return };
            manager.calls.borrow_mut().remove(&id);
            if generation != manager.generation.get() {
                return;
            }
            if let (Err(error), Errors::Report) = (&reply, errors) {
                eprintln!("danphe.bluez: {method_name} failed: {} {}", error.name, error.message);
                let reason = manager.describe(error);
                manager.fail(&if reason.is_empty() { tr("Bluetooth couldn't complete the request.") } else { reason });
            }
            if let Some(completion) = completion {
                completion(&reply);
            }
        });
        self.keep_call(id, call);
    }

    fn quick_call(&self, path: &str, interface: &str, method: &str, arguments: Vec<OwnedValue>) {
        self.call(path, interface, method, arguments, None, Errors::Report, Duration::from_secs(30));
    }

    /// For BluetoothObject.
    pub fn set_object_property(&self, entry: &Rc<BluetoothObject>, property: &str, value: OwnedValue) {
        if !self.is_current(entry) {
            return;
        }
        let interface = if entry.is_adapter() { ADAPTER_INTERFACE } else { DEVICE_INTERFACE };
        self.quick_call(entry.path(), PROPERTIES_INTERFACE, "Set", vec![
            variant::string(interface),
            variant::string(property),
            variant::wrapped(&value),
        ]);
    }

    /// For BluetoothObject.
    pub fn operate(&self, entry: Option<&Rc<BluetoothObject>>, method: &str, argument: &str) {
        let Some(entry) = entry.filter(|entry| self.is_current(entry) && entry.is_device()) else {
            let name = entry.map(|entry| entry.name()).unwrap_or_default();
            self.device_failure(method, &name, &tr("This device is no longer available."));
            return;
        };
        let cancel = method == "CancelPairing";
        let pair = method == "Pair";
        if entry.busy() && !cancel {
            self.device_failure(method, &entry.name(), &tr("The device is busy. Try again in a moment."));
            return;
        }
        // Without an agent of its own the caller pairs through BlueZ's
        // default one, which the shell keeps registered.
        if pair && self.agent_enabled.get() && !self.agent_ready.get() {
            self.device_failure(method, &entry.name(), &tr("Bluetooth isn't ready yet. Try again in a moment."));
            return;
        }
        self.clear_error();
        if !cancel {
            entry.set_busy(true);
        }
        let remove = method == "RemoveDevice";
        let guard = Rc::downgrade(entry);
        let path = entry.path().to_owned();
        let name = entry.name();
        if pair {
            self.pairing_operations.borrow_mut().insert(path.clone());
        }
        let mut arguments = Vec::new();
        if remove {
            arguments.push(variant::object_path(&path));
        } else if !argument.is_empty() {
            arguments.push(variant::string(argument));
        }
        let weak = self.this.clone();
        let method_name = method.to_owned();
        let (call_path, interface) =
            if remove { (entry.adapter_path(), ADAPTER_INTERFACE) } else { (path.clone(), DEVICE_INTERFACE) };
        let timeout = if pair { Duration::from_secs(180) } else { Duration::from_secs(60) };
        self.call(&call_path, interface, method, arguments, Some(Box::new(move |reply: &Reply| {
            let Some(manager) = weak.upgrade() else { return };
            let device = guard.upgrade();
            if pair {
                manager.pairing_operations.borrow_mut().remove(&path);
            }
            if let (Some(device), false) = (&device, cancel) {
                device.set_busy(false);
            }
            if (pair || cancel) && *manager.pairing_path.borrow() == path {
                manager.finish_prompt("org.bluez.Error.Canceled");
            }
            if let (Err(error), false) = (reply, cancel) {
                eprintln!("danphe.bluez: {method_name} failed: {} {}", error.name, error.message);
                // Dismissing the pairing prompt ends Pair with Canceled or
                // Rejected, and a device that is already in the requested
                // state needs no report.
                const QUIET: [&str; 5] = [
                    "org.bluez.Error.AuthenticationCanceled",
                    "org.bluez.Error.AuthenticationRejected",
                    "org.bluez.Error.AlreadyConnected",
                    "org.bluez.Error.AlreadyExists",
                    "org.bluez.Error.NotConnected",
                ];
                let quiet = QUIET.contains(&error.name.as_str());
                let already_connected = error.message.ends_with("-already-connected");
                if !quiet && !already_connected {
                    let shown = device.as_ref().map(|device| device.name()).unwrap_or(name);
                    manager.device_failure(&method_name, &shown, &manager.describe(error));
                }
            }
            let Some(device) = device else { return };
            if reply.is_err() || !pair {
                return;
            }
            // Trust is granted only after a successful user-initiated pairing.
            device.set_busy(true);
            let guard = Rc::downgrade(&device);
            let weak = Rc::downgrade(&manager);
            manager.call(
                &path,
                PROPERTIES_INTERFACE,
                "Set",
                vec![variant::string(DEVICE_INTERFACE), variant::string("Trusted"), variant::wrapped(&OwnedValue::from(true))],
                Some(Box::new(move |trusted_reply: &Reply| {
                    let (Some(trusted), Some(manager)) = (guard.upgrade(), weak.upgrade()) else { return };
                    trusted.set_busy(false);
                    if trusted_reply.is_ok() {
                        manager.operate(Some(&trusted), "Connect", "");
                    }
                })),
                Errors::Report,
                Duration::from_secs(30),
            );
        })), Errors::Ignore, timeout);
    }

    pub fn set_discovery_requested(&self, requested: bool) {
        self.discovery_failed.borrow_mut().clear();
        self.stop_retries.borrow_mut().clear();
        if self.discovery_requested.get() != requested {
            self.discovery_requested.set(requested);
            self.emit_changed();
        }
        self.sync_discovery();
    }

    fn sync_discovery(&self) {
        if !self.operational.get() {
            return;
        }
        for adapter in self.adapters() {
            self.discovery(&adapter, self.discovery_requested.get() && adapter.powered());
        }
    }

    /// For BluetoothObject.
    pub fn discovery(&self, adapter: &Rc<BluetoothObject>, start: bool) {
        if !adapter.is_adapter() || !self.operational.get() {
            return;
        }
        let path = adapter.path().to_owned();
        let retries = self.stop_retries.borrow().get(&path).copied();
        if self.discovery_pending.borrow().contains(&path)
            || self.discovery_owned.borrow().contains(&path) == start
            || (start && self.discovery_failed.borrow().contains(&path))
            || (!start && retries.is_some_and(|retries| retries >= 3))
        {
            return;
        }
        self.discovery_pending.borrow_mut().insert(path.clone());
        let guard = self.object(&path).map(|object| Rc::downgrade(&object)).unwrap_or_default();
        let weak = self.this.clone();
        let method = if start { "StartDiscovery" } else { "StopDiscovery" };
        let call_path = path.clone();
        self.call(&call_path, ADAPTER_INTERFACE, method, vec![], Some(Box::new(move |reply: &Reply| {
            let Some(manager) = weak.upgrade() else { return };
            manager.discovery_pending.borrow_mut().remove(&path);
            let Some(current) = guard.upgrade() else { return };
            if !manager.object(&path).is_some_and(|object| Rc::ptr_eq(&object, &current)) {
                return;
            }
            if reply.is_err() {
                if start {
                    manager.discovery_failed.borrow_mut().insert(path.clone());
                    if manager.discovery_owned.borrow().is_empty() && manager.discovery_pending.borrow().is_empty() {
                        manager.discovery_requested.set(false);
                    }
                    manager.emit_changed();
                } else {
                    *manager.stop_retries.borrow_mut().entry(path.clone()).or_insert(0) += 1;
                    manager.stop_retry_timer.start();
                }
                return;
            }
            if start {
                manager.discovery_owned.borrow_mut().insert(path.clone());
            } else {
                manager.discovery_owned.borrow_mut().remove(&path);
            }
            manager.stop_retries.borrow_mut().remove(&path);
            if start != (manager.discovery_requested.get() && current.powered()) {
                manager.sync_discovery();
            }
        })), Errors::Report, Duration::from_secs(30));
    }

    /// For BluetoothObject.
    pub fn media_command(&self, device: &Rc<BluetoothObject>, command: &str) {
        const COMMANDS: [&str; 7] = ["Play", "Pause", "Stop", "Next", "Previous", "FastForward", "Rewind"];
        if !COMMANDS.contains(&command) {
            return;
        }
        let prefix = format!("{}/", device.path());
        let player = self
            .objects
            .borrow()
            .iter()
            .find(|(path, entry)| path.starts_with(&prefix) && entry.has_interface("org.bluez.MediaPlayer1"))
            .map(|(path, _)| path.clone());
        match player {
            Some(path) => self.quick_call(&path, "org.bluez.MediaPlayer1", command, vec![]),
            None => self.fail(&tr("This device has no media player.")),
        }
    }

    /// For BluetoothObject.
    pub fn read_device_information(&self, device: &Rc<BluetoothObject>) {
        if !self.is_current(device) || !device.connected() {
            return;
        }
        let guard = Rc::downgrade(device);
        let prefix = format!("{}/", device.path());
        let characteristics: Vec<(String, bool)> = self
            .objects
            .borrow()
            .iter()
            .filter(|(path, entry)| path.starts_with(&prefix) && entry.has_interface(GATT_CHARACTERISTIC_INTERFACE))
            .filter_map(|(path, entry)| {
                let uuid = entry
                    .interface_value(GATT_CHARACTERISTIC_INTERFACE, "UUID")
                    .map(|v| variant::value_or(&v, String::new()))
                    .unwrap_or_default()
                    .to_ascii_lowercase();
                let model = uuid == MODEL_NUMBER_UUID;
                (model || uuid == FIRMWARE_REVISION_UUID).then(|| (path.clone(), model))
            })
            .collect();
        for (path, model) in characteristics {
            let guard = guard.clone();
            self.call(
                &path,
                GATT_CHARACTERISTIC_INTERFACE,
                "ReadValue",
                vec![variant::map(&VariantMap::new())],
                Some(Box::new(move |reply: &Reply| {
                    let (Some(target), Some(bytes)) = (guard.upgrade(), bus::value::<Vec<u8>>(reply, 0)) else { return };
                    // Some devices pad the string with NUL bytes.
                    let end = bytes.iter().position(|b| *b == 0).unwrap_or(bytes.len());
                    let text = String::from_utf8_lossy(&bytes[..end]).into_owned();
                    let text = text.trim_matches(|c| matches!(c, ' ' | '\t' | '\n' | '\r' | '\x0C' | '\x0B'));
                    if model {
                        target.set_model_number(text);
                    } else {
                        target.set_firmware_revision(text);
                    }
                })),
                Errors::Ignore,
                Duration::from_secs(30),
            );
        }
    }

    pub fn set_agent_enabled(&self, enabled: bool) {
        if self.agent_enabled.get() == enabled {
            return;
        }
        if enabled {
            let Some(bus) = self.bus.clone() else {
                self.fail(&tr("Cannot export the Bluetooth pairing agent: no system bus."));
                return;
            };
            let weak = self.this.clone();
            bus.serve_later(AGENT_PATH, Agent { id: self.agent_id, handle: bus.handle().clone() }, move |added| {
                let Some(manager) = weak.upgrade() else { return };
                if !added {
                    manager.agent_enabled.set(false);
                    manager.fail(&tr("Cannot export the Bluetooth pairing agent."));
                    manager.emit_changed();
                    return;
                }
                manager.agent_served.set(true);
                manager.register_agent();
            });
        }
        self.agent_enabled.set(enabled);
        if !enabled {
            let prompt_path = self.pairing_path.borrow().clone();
            self.cancel_pairing();
            let pending: Vec<String> = self.pairing_operations.borrow().iter().cloned().collect();
            for path in pending {
                if path == prompt_path {
                    continue;
                }
                if let Some(device) = self.object(&path) {
                    self.operate(Some(&device), "CancelPairing", "");
                }
            }
            if self.agent_ready.get() {
                self.quick_call(AGENT_MANAGER_PATH, AGENT_MANAGER_INTERFACE, "UnregisterAgent", vec![variant::object_path(AGENT_PATH)]);
            }
            self.agent_ready.set(false);
            if let Some(bus) = &self.bus {
                bus.unserve_later::<Agent>(AGENT_PATH);
            }
            self.agent_served.set(false);
        }
        self.emit_changed();
    }

    fn register_agent(&self) {
        if !self.agent_enabled.get()
            || !self.agent_served.get()
            || !self.operational.get()
            || self.agent_ready.get()
            || self.registering_agent.get()
        {
            return;
        }
        self.registering_agent.set(true);
        let weak = self.this.clone();
        self.call(
            AGENT_MANAGER_PATH,
            AGENT_MANAGER_INTERFACE,
            "RegisterAgent",
            vec![variant::object_path(AGENT_PATH), variant::string("KeyboardDisplay")],
            Some(Box::new(move |reply: &Reply| {
                let Some(manager) = weak.upgrade() else { return };
                manager.registering_agent.set(false);
                if reply.is_err() {
                    return;
                }
                if !manager.agent_enabled.get() {
                    manager.quick_call(AGENT_MANAGER_PATH, AGENT_MANAGER_INTERFACE, "UnregisterAgent", vec![variant::object_path(AGENT_PATH)]);
                    return;
                }
                manager.agent_ready.set(true);
                manager.emit_changed();
                manager.quick_call(AGENT_MANAGER_PATH, AGENT_MANAGER_INTERFACE, "RequestDefaultAgent", vec![variant::object_path(AGENT_PATH)]);
            })),
            Errors::Report,
            Duration::from_secs(30),
        );
    }

    pub(crate) fn handle_agent_call(&self, call: AgentCall) {
        if call.sender != *self.owner.borrow() || !self.agent_enabled.get() {
            call.reply_error("org.bluez.Error.Rejected", "Agent unavailable");
            return;
        }
        if call.member == "Cancel" || call.member == "Release" {
            self.finish_prompt("org.bluez.Error.Canceled");
            if call.member == "Release" {
                self.agent_ready.set(false);
                self.emit_changed();
            }
            call.reply(Answer::Empty);
        } else {
            self.prompt(call);
        }
    }

    fn prompt(&self, call: AgentCall) {
        let path = call.argument::<OwnedObjectPath>(0).map(|p| p.as_str().to_owned()).unwrap_or_default();
        let kind = call.member.clone();
        let display = kind.starts_with("Display");
        if self.request.borrow().is_some() || (!self.pairing_path.borrow().is_empty() && *self.pairing_path.borrow() != path) {
            call.reply_error("org.bluez.Error.Rejected", "Another pairing request is active.");
            return;
        }
        *self.pairing_path.borrow_mut() = path.clone();
        *self.pairing_device.borrow_mut() = self.object(&path).map(|device| device.name()).unwrap_or(path);
        *self.pairing_kind.borrow_mut() = kind.clone();
        self.pairing_code.borrow_mut().clear();
        self.pairing_entered.set(0);
        if kind == "RequestConfirmation" || kind == "DisplayPasskey" {
            *self.pairing_code.borrow_mut() = format!("{:06}", call.argument::<u32>(1).unwrap_or(0));
        } else if kind == "DisplayPinCode" || kind == "AuthorizeService" {
            *self.pairing_code.borrow_mut() = call.argument::<String>(1).unwrap_or_default();
        }
        if kind == "DisplayPasskey" {
            self.pairing_entered.set(i32::from(call.argument::<u16>(2).unwrap_or(0)));
        }
        if display {
            call.reply(Answer::Empty);
        } else {
            *self.request.borrow_mut() = Some(call);
        }
        self.prompt_timer.start();
        self.pairing_changed.fire();
        self.changed.fire();
    }

    pub fn respond_pairing(&self, accept: bool, code: &str) {
        if self.request.borrow().is_none() {
            return;
        }
        if !accept {
            self.finish_prompt("org.bluez.Error.Rejected");
            return;
        }
        let kind = self.pairing_kind.borrow().clone();
        let answer = if kind == "RequestPinCode" {
            if code.is_empty() || code.len() > 16 {
                self.fail(&tr("Enter a PIN containing 1–16 bytes."));
                return;
            }
            Answer::Text(code.to_owned())
        } else if kind == "RequestPasskey" {
            let digits = !code.is_empty() && code.len() <= 6 && code.bytes().all(|c| c.is_ascii_digit());
            if !digits {
                self.fail(&tr("Enter a passkey containing 1–6 digits."));
                return;
            }
            Answer::Number(code.parse().unwrap_or(0))
        } else {
            Answer::Empty
        };
        let request = self.request.borrow_mut().take();
        if let Some(request) = request {
            request.reply(answer);
        }
        self.finish_prompt("org.bluez.Error.Canceled");
    }

    fn finish_prompt(&self, error: &str) {
        let request = self.request.borrow_mut().take();
        if let Some(request) = request {
            request.reply_error(error, "Pairing request dismissed.");
        }
        self.prompt_timer.stop();
        self.pairing_kind.borrow_mut().clear();
        self.pairing_path.borrow_mut().clear();
        self.pairing_device.borrow_mut().clear();
        self.pairing_code.borrow_mut().clear();
        self.pairing_entered.set(0);
        self.pairing_changed.fire();
        self.changed.fire();
    }

    pub fn cancel_pairing(&self) {
        let path = self.pairing_path.borrow().clone();
        self.finish_prompt("org.bluez.Error.Canceled");
        if let Some(device) = self.object(&path) {
            self.operate(Some(&device), "CancelPairing", "");
        }
    }

    pub fn clear_error(&self) {
        if self.error.borrow().is_empty() {
            return;
        }
        self.error.borrow_mut().clear();
        self.error_changed.fire();
        self.changed.fire();
    }

    /// For BluetoothObject and the parts.
    pub fn fail(&self, message: &str) {
        *self.error.borrow_mut() = message.to_owned();
        self.error_changed.fire();
        self.changed.fire();
    }

    fn device_failure(&self, method: &str, device: &str, body: &str) {
        let named = !device.is_empty();
        let summary = match method {
            "Connect" | "ConnectProfile" => {
                if named {
                    format(&tr("Couldn't connect to {device}"), &[("device", device)])
                } else {
                    tr("Couldn't connect to the device")
                }
            }
            "Disconnect" | "DisconnectProfile" => {
                if named {
                    format(&tr("Couldn't disconnect {device}"), &[("device", device)])
                } else {
                    tr("Couldn't disconnect the device")
                }
            }
            "Pair" => {
                if named {
                    format(&tr("Couldn't pair with {device}"), &[("device", device)])
                } else {
                    tr("Couldn't pair with the device")
                }
            }
            "RemoveDevice" => {
                if named {
                    format(&tr("Couldn't forget {device}"), &[("device", device)])
                } else {
                    tr("Couldn't forget the device")
                }
            }
            _ => return,
        };
        let body = if body.is_empty() { tr("Try again. If it keeps failing, turn the device off and on again.") } else { body.to_owned() };
        self.device_failed.emit(&(summary, body));
    }

    // BlueZ reports most connection failures as org.bluez.Error.Failed with
    // a "br-connection-*" or "le-connection-*" reason, or an errno string on
    // older versions.
    fn describe(&self, error: &Error) -> String {
        let name = error.name.rsplit('.').next().unwrap_or(&error.name);
        let mut reason = error.message.as_str();
        for prefix in ["br-connection-", "le-connection-"] {
            if let Some(rest) = reason.strip_prefix(prefix) {
                reason = rest;
            }
        }
        let text = if name == "NoReply" || name == "AuthenticationTimeout" || reason == "timeout" || reason == "Connection timed out" {
            "The device didn't respond in time. Make sure it is turned on and nearby."
        } else if name == "ConnectionAttemptFailed" || reason == "page-timeout" || reason == "Host is down" {
            "The device didn't respond. Make sure it is turned on, nearby, and not connected to another device."
        } else if reason == "key-missing" {
            "The device no longer recognizes this computer. Forget the device and pair it again."
        } else if name == "AuthenticationFailed" {
            "Pairing failed. Make sure the code matches on both devices and try again."
        } else if name == "AuthenticationRejected" {
            "The device declined the request."
        } else if reason == "refused" || reason == "Connection refused" {
            "The device refused the connection."
        } else if name == "NotSupported"
            || reason == "profile-unavailable"
            || reason == "not-supported"
            || reason == "sdp-search"
            || reason == "Protocol not available"
        {
            "The device has no features this computer can use."
        } else if reason == "adapter-not-powered" {
            "Bluetooth is turned off."
        } else if name == "Blocked" && self.hardware_blocked() {
            "Bluetooth is blocked by a hardware switch."
        } else if name == "NotReady" {
            "Bluetooth isn't ready yet. Try again in a moment."
        } else if name == "InProgress" || reason == "busy" || reason == "Operation already in progress" {
            "The device is busy. Try again in a moment."
        } else if reason == "concurrent-connection-limit" {
            "Too many devices are connected. Disconnect one and try again."
        } else if reason == "aborted-by-remote" {
            "The device ended the connection."
        } else if reason == "aborted-by-local" || reason == "canceled" {
            "The connection was interrupted. Try again."
        } else if name == "DoesNotExist" || name == "UnknownObject" {
            "This device is no longer available."
        } else {
            return String::new();
        };
        tr(text)
    }

    fn notify(&self, summary: &str, body: &str) {
        // Sent from whichever process shows Bluetooth, so no desktop entry
        // of its own.
        let Some(session) = Bus::session() else { return };
        let mut hints = VariantMap::new();
        hints.insert("urgency".into(), OwnedValue::from(1u8));
        let hints: std::collections::HashMap<String, Value<'_>> =
            hints.iter().map(|(key, value)| (key.clone(), Value::from(value.clone()))).collect();
        let target = Target::new("org.freedesktop.Notifications", "/org/freedesktop/Notifications", "org.freedesktop.Notifications");
        session.send(&target, "Notify", &("Bluetooth", 0u32, "bluetooth", summary, body, Vec::<String>::new(), hints, -1i32));
    }
}

// GetManagedObjects' answer, a{oa{sa{sv}}}, by path.
fn managed_objects(reply: &Reply) -> Option<BTreeMap<String, Interfaces>> {
    let arguments = variant::arguments(reply.as_ref().ok()?);
    let Value::Dict(dict) = &**arguments.first()? else { return None };
    if dict.signature().to_string() != "a{oa{sa{sv}}}" {
        return None;
    }
    let mut objects = BTreeMap::new();
    for (path, interfaces) in dict.iter() {
        let path = variant::get::<OwnedObjectPath>(path)?;
        let interfaces = variant::get::<Interfaces>(interfaces)?;
        objects.insert(path.as_str().to_owned(), interfaces);
    }
    Some(objects)
}

impl Drop for Manager {
    fn drop(&mut self) {
        agent::unregister(self.agent_id);
        if let Some(request) = self.request.get_mut().take() {
            request.reply_error("org.bluez.Error.Canceled", "Pairing request dismissed.");
        }
        let owner = self.owner.borrow().clone();
        let Some(bus) = self.bus.clone().filter(|_| !owner.is_empty()) else { return };
        for path in self.pairing_operations.borrow().iter() {
            bus.send(&Target::new(&owner, path, DEVICE_INTERFACE), "CancelPairing", &());
        }
        if self.agent_ready.get() {
            let agent = OwnedObjectPath::try_from(AGENT_PATH).unwrap();
            bus.send(&Target::new(&owner, AGENT_MANAGER_PATH, AGENT_MANAGER_INTERFACE), "UnregisterAgent", &(agent,));
        }
        if self.agent_served.get() {
            bus.unserve_later::<Agent>(AGENT_PATH);
        }
        for path in self.discovery_owned.borrow().iter() {
            bus.send(&Target::new(&owner, path, ADAPTER_INTERFACE), "StopDiscovery", &());
        }
        for object in self.objects.borrow().values() {
            object.detach();
        }
    }
}
