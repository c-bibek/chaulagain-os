// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! NetworkManager as one GetManagedObjects and the signals since describe
//! it, shared by everything in the process that shows or changes networks.
//! Nothing here blocks: every call is asynchronous, and the cache is only
//! ever read.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::{Rc, Weak};
use std::time::Duration;

use danphe_base::{EventLoop, Signal};
use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value};

use super::types::*;
use super::variants::*;
use crate::bus::{self, Bus, CallOptions, Error, Match, MatchRule, NameWatch, PendingCall, Proxy, Reply, Target};
use crate::timer::Timer;
use crate::variant::{self, Arguments, VariantMap};

// A scan sees its access points over a few seconds before LastScan, and
// NetworkManager starts scans at least 8 s apart while connected.
const SCAN_SPREAD_MS: i64 = 5000;
// A scan drops the access points it missed as it ends; age drops them 250 s
// after one.
const AGED_OUT_AFTER_MS: i64 = 60 * 1000;
const MISSED_SCANS_FORGOTTEN: i32 = 2;

/// For calls that may wait on an administrator password: they may prompt
/// for it and wait that long for the answer.
pub const AUTHORIZED_TIMEOUT: Duration = Duration::from_secs(2 * 60);

/// Calls made for an object hand their replies over only while the object's
/// context lives, so a reply arriving after it is gone goes nowhere.
#[derive(Clone, Default)]
pub struct CallContext {
    token: Rc<()>,
}

impl CallContext {
    pub fn new() -> CallContext {
        CallContext::default()
    }

    pub fn token(&self) -> Weak<()> {
        Rc::downgrade(&self.token)
    }
}

/// What a call's answer is handed to.
pub type Completion = Box<dyn FnOnce(&Reply)>;

// LastScan and LastSeen count CLOCK_BOOTTIME, which runs on through suspend.
fn boot_time_ms() -> i64 {
    let mut now = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    // SAFETY: fills the timespec.
    unsafe { libc::clock_gettime(libc::CLOCK_BOOTTIME, &mut now) };
    now.tv_sec * 1000 + now.tv_nsec / 1_000_000
}

#[derive(Clone)]
struct RememberedAccessPoint {
    device: String,
    properties: VariantMap,
    missed_scans: i32,
}

thread_local! {
    static SHARED: RefCell<Option<Rc<Client>>> = const { RefCell::new(None) };
    static INSTANCE_BUS: RefCell<Option<Bus>> = const { RefCell::new(None) };
}

pub struct Client {
    this: Weak<Client>,
    bus: Option<Bus>,
    context: CallContext,
    owner: RefCell<String>,
    generation: Cell<u64>,
    loading: Cell<bool>,
    loaded: Cell<bool>,
    ready: Cell<bool>,
    objects: RefCell<BTreeMap<String, BTreeMap<String, VariantMap>>>,
    settings: RefCell<BTreeMap<String, Settings>>,
    // The newest GetSettings per profile; an older reply is stale.
    settings_requests: RefCell<BTreeMap<String, u64>>,
    permissions_request: Cell<u64>,
    next_request: Cell<u64>,
    permissions: RefCell<BTreeMap<String, String>>,
    access_point_devices: RefCell<BTreeMap<String, String>>,
    // wpa_supplicant drops an access point 250 s after a scan last saw it,
    // and while connected NetworkManager hardly scans, so a list would open
    // with only the network in use. These stay until two later scans miss
    // them, as NetworkManager drops its own.
    remembered: RefCell<BTreeMap<String, RememberedAccessPoint>>,
    pending: RefCell<BTreeMap<u64, PendingCall>>,
    next_pending: Cell<u64>,
    matches: RefCell<Vec<Match>>,
    owner_watch: RefCell<NameWatch>,
    changed_timer: Timer,
    retry_timer: Timer,

    pub ready_changed: Signal<()>,
    /// Once per batch of applied changes.
    pub changed: Signal<()>,
    /// An active connection's state: its path, the state and the reason.
    pub active_state_changed: Signal<(String, u32, u32)>,
    pub object_removed: Signal<String>,
}

impl Client {
    pub fn new(bus: Option<&Bus>) -> Rc<Client> {
        let client = Rc::new_cyclic(|this| Client {
            this: this.clone(),
            bus: bus.cloned(),
            context: CallContext::new(),
            owner: RefCell::new(String::new()),
            generation: Cell::new(0),
            loading: Cell::new(false),
            loaded: Cell::new(false),
            ready: Cell::new(false),
            objects: RefCell::new(BTreeMap::new()),
            settings: RefCell::new(BTreeMap::new()),
            settings_requests: RefCell::new(BTreeMap::new()),
            permissions_request: Cell::new(0),
            next_request: Cell::new(0),
            permissions: RefCell::new(BTreeMap::new()),
            access_point_devices: RefCell::new(BTreeMap::new()),
            remembered: RefCell::new(BTreeMap::new()),
            pending: RefCell::new(BTreeMap::new()),
            next_pending: Cell::new(0),
            matches: RefCell::new(Vec::new()),
            owner_watch: RefCell::new(NameWatch::default()),
            changed_timer: Timer::new(),
            retry_timer: Timer::new(),
            ready_changed: Signal::new(),
            changed: Signal::new(),
            active_state_changed: Signal::new(),
            object_removed: Signal::new(),
        });
        client.changed_timer.set_single_shot(true);
        client.changed_timer.set_interval(Duration::ZERO);
        let weak = Rc::downgrade(&client);
        client.changed_timer.set_on_timeout(move || {
            if let Some(client) = weak.upgrade() {
                client.prune_remembered();
                client.changed.fire();
            }
        });
        client.retry_timer.set_single_shot(true);
        client.retry_timer.set_interval(Duration::from_secs(2));
        let weak = Rc::downgrade(&client);
        client.retry_timer.set_on_timeout(move || {
            if let Some(client) = weak.upgrade() {
                client.refresh();
            }
        });
        let Some(bus) = bus else { return client };
        // Answers at once with the current owner, then on every change.
        let weak = Rc::downgrade(&client);
        *client.owner_watch.borrow_mut() = bus.watch_name(SERVICE, move |owner| {
            if let Some(client) = weak.upgrade() {
                client.reset();
                if !owner.is_empty() {
                    client.load(owner);
                }
            }
        });
        client
    }

    /// The system bus's client of the calling thread's loop, made on first
    /// use and gone with the loop.
    pub fn instance() -> Rc<Client> {
        if let Some(client) = SHARED.with(|shared| shared.borrow().clone()) {
            return client;
        }
        let bus = INSTANCE_BUS.with(|bus| bus.borrow().clone()).or_else(Bus::system);
        let client = Client::new(bus.as_ref());
        SHARED.with(|shared| *shared.borrow_mut() = Some(client.clone()));
        // Before the loop closes the bus the client's calls and matches go.
        if let Some(event_loop) = EventLoop::current() {
            // The loop may go as the thread ends, when SHARED is gone already.
            event_loop.add_destroy_hook(|| {
                let client = SHARED.try_with(|shared| shared.borrow_mut().take()).ok().flatten();
                drop(client);
            });
        }
        client
    }

    /// Makes instance() a client of this bus from now on, for tests that
    /// serve NetworkManager on a bus of their own; the client made so far
    /// goes.
    pub fn set_instance_bus(bus: Option<Bus>) {
        INSTANCE_BUS.with(|slot| *slot.borrow_mut() = bus);
        let client = SHARED.with(|shared| shared.borrow_mut().take());
        drop(client);
    }

    pub fn bus(&self) -> Option<&Bus> {
        self.bus.as_ref()
    }

    /// NetworkManager's unique bus name; empty while it is not running.
    pub fn owner(&self) -> String {
        self.owner.borrow().clone()
    }

    /// The objects and the settings of every profile have arrived.
    pub fn ready(&self) -> bool {
        self.ready.get()
    }

    pub fn has(&self, path: &str, interface: &str) -> bool {
        self.objects.borrow().get(path).is_some_and(|object| object.contains_key(interface))
    }

    pub fn properties(&self, path: &str, interface: &str) -> VariantMap {
        if let Some(object) = self.objects.borrow().get(path) {
            return object.get(interface).cloned().unwrap_or_default();
        }
        if interface == ACCESS_POINT_INTERFACE {
            if let Some(remembered) = self.remembered.borrow().get(path) {
                return remembered.properties.clone();
            }
        }
        VariantMap::new()
    }

    pub fn property(&self, path: &str, interface: &str, name: &str) -> Option<OwnedValue> {
        if let Some(object) = self.objects.borrow().get(path) {
            return object.get(interface)?.get(name).cloned();
        }
        if interface == ACCESS_POINT_INTERFACE {
            return self.remembered.borrow().get(path)?.properties.get(name).cloned();
        }
        None
    }

    pub fn manager(&self, name: &str) -> Option<OwnedValue> {
        self.property(MANAGER_PATH, MANAGER_INTERFACE, name)
    }

    pub fn devices(&self) -> Vec<String> {
        to_string_list(self.manager("Devices").as_deref())
    }

    pub fn device_type(&self, device: &str) -> u32 {
        to_uint(self.property(device, DEVICE_INTERFACE, "DeviceType").as_deref(), 0)
    }

    pub fn device_state(&self, device: &str) -> u32 {
        // StateReason carries the state and its reason together.
        if let Some(reason) = self.property(device, DEVICE_INTERFACE, "StateReason") {
            if let Value::Structure(structure) = &*reason {
                if variant::signature(&reason) == "(uu)" {
                    if let Some(first) = structure.fields().first() {
                        return to_uint(Some(first), 0);
                    }
                }
            }
        }
        to_uint(self.property(device, DEVICE_INTERFACE, "State").as_deref(), 0)
    }

    pub fn active_connection(&self, device: &str) -> String {
        object_path(self.property(device, DEVICE_INTERFACE, "ActiveConnection").as_deref())
    }

    pub fn active_connections(&self) -> Vec<String> {
        to_string_list(self.manager("ActiveConnections").as_deref())
    }

    pub fn access_points(&self, device: &str) -> Vec<String> {
        to_string_list(self.property(device, WIRELESS_INTERFACE, "AccessPoints").as_deref())
    }

    /// Access points the device no longer lists only because nothing
    /// scanned for a while; their properties stay readable through
    /// property().
    pub fn remembered_access_points(&self, device: &str) -> Vec<String> {
        let remembered = self.remembered.borrow().clone();
        remembered
            .into_iter()
            .filter(|(_, access_point)| access_point.device == device && self.listed_access_point(device, &access_point.properties).is_empty())
            .map(|(path, _)| path)
            .collect()
    }

    pub fn remembers(&self, access_point: &str) -> bool {
        self.remembered.borrow().contains_key(access_point)
    }

    /// The Wi-Fi device that lists the access point, or listed a remembered
    /// one.
    pub fn access_point_device(&self, access_point: &str) -> String {
        if let Some(remembered) = self.remembered.borrow().get(access_point) {
            return remembered.device.clone();
        }
        if !self.has(access_point, ACCESS_POINT_INTERFACE) {
            return String::new();
        }
        self.access_point_devices.borrow().get(access_point).cloned().unwrap_or_default()
    }

    /// `access_point` if NetworkManager lists it; for a remembered one, the
    /// same network's access point once a scan lists it again, empty until
    /// then.
    pub fn scanned_access_point(&self, access_point: &str) -> String {
        if self.has(access_point, ACCESS_POINT_INTERFACE) {
            return access_point.to_owned();
        }
        let remembered = self.remembered.borrow().get(access_point).cloned();
        match remembered {
            Some(remembered) => self.listed_access_point(&remembered.device, &remembered.properties),
            None => String::new(),
        }
    }

    /// What `device` lists for the access point with these properties: the
    /// same BSSID, else the strongest with the same name and security.
    pub fn listed_access_point(&self, device: &str, access_point: &VariantMap) -> String {
        let bssid = to_string(value(access_point, "HwAddress"));
        let ssid = to_bytes(value(access_point, "Ssid"));
        let mut same_network = String::new();
        let mut strongest = -1;
        let objects = self.objects.borrow();
        for path in self.access_points(device) {
            let Some(listed) = objects.get(&path).and_then(|object| object.get(ACCESS_POINT_INTERFACE)) else { continue };
            if !bssid.is_empty() && to_string(value(listed, "HwAddress")).eq_ignore_ascii_case(&bssid) {
                return path;
            }
            let strength = to_int(value(listed, "Strength"), 0);
            if ssid.is_empty() || to_bytes(value(listed, "Ssid")) != ssid || strength <= strongest {
                continue;
            }
            let same_security = ["Mode", "Flags", "WpaFlags", "RsnFlags"]
                .iter()
                .all(|name| to_uint(value(listed, name), 0) == to_uint(value(access_point, name), 0));
            if !same_security {
                continue;
            }
            same_network = path;
            strongest = strength;
        }
        same_network
    }

    /// The profiles this user may read.
    pub fn connections(&self) -> Vec<String> {
        self.settings.borrow().keys().cloned().collect()
    }

    pub fn readable(&self, connection: &str) -> bool {
        self.settings.borrow().contains_key(connection)
    }

    /// As NetworkManager sent them, so an Update hands back the D-Bus types
    /// it was given.
    pub fn settings(&self, connection: &str) -> Settings {
        self.settings.borrow().get(connection).cloned().unwrap_or_default()
    }

    pub fn setting(&self, connection: &str, setting: &str, key: &str) -> Option<OwnedValue> {
        self.settings.borrow().get(connection)?.get(setting)?.get(key).cloned()
    }

    /// The profile that shares this machine's connection over Wi-Fi.
    pub fn hotspot_connection(&self) -> String {
        for connection in self.connections() {
            let mode = to_string(self.setting(&connection, "802-11-wireless", "mode").as_deref());
            if (mode == "ap" || mode == "adhoc") && to_string(self.setting(&connection, "ipv4", "method").as_deref()) == "shared" {
                return connection;
            }
        }
        String::new()
    }

    pub fn permission(&self, name: &str) -> String {
        self.permissions.borrow().get(name).cloned().unwrap_or_default()
    }

    /// New profiles are for every user when this user may change system
    /// profiles without an administrator password; otherwise a
    /// non-administrator could not join at all.
    pub fn shares_new_connections(&self) -> bool {
        self.permission("org.freedesktop.NetworkManager.settings.modify.system") == "yes"
    }

    /// This user's entry in a profile's connection.permissions.
    pub fn user_permission() -> String {
        let name = danphe_base::users::user_by_id(danphe_base::users::current_uid()).map(|user| user.name).unwrap_or_default();
        format!("user:{name}:")
    }

    /// The reply reaches `completion` unless `context` is gone by then.
    pub fn call(
        &self,
        path: &str,
        interface: &str,
        method: &str,
        arguments: Arguments,
        context: Option<&CallContext>,
        completion: Option<Completion>,
        timeout: Option<Duration>,
    ) {
        let owner = self.owner.borrow().clone();
        let Some(bus) = self.bus.clone().filter(|_| !owner.is_empty()) else {
            if let Some(completion) = completion {
                completion(&Err(Error::new("org.freedesktop.DBus.Error.ServiceUnknown", "NetworkManager is not running")));
            }
            return;
        };
        let timeout = timeout.filter(|t| !t.is_zero());
        let options = CallOptions {
            timeout: timeout.unwrap_or(bus::DEFAULT_TIMEOUT),
            interactive: timeout.is_some_and(|t| t >= AUTHORIZED_TIMEOUT),
            no_auto_start: false,
        };
        let id = self.next_pending.get() + 1;
        self.next_pending.set(id);
        let token = context.unwrap_or(&self.context).token();
        let weak = self.this.clone();
        let target = Target::new(&owner, path, interface);
        let call = bus.call_arguments_async(&target, method, &arguments, options, move |reply| {
            if let Some(client) = weak.upgrade() {
                client.pending.borrow_mut().remove(&id);
            }
            if let (Some(completion), Some(_)) = (completion, token.upgrade()) {
                completion(&reply);
            }
        });
        if call.is_pending() {
            self.pending.borrow_mut().insert(id, call);
        } else {
            call.detach();
        }
    }

    pub fn set_property(
        &self,
        path: &str,
        interface: &str,
        name: &str,
        value: &OwnedValue,
        context: Option<&CallContext>,
        completion: Option<Completion>,
    ) {
        let arguments = vec![variant::string(interface), variant::string(name), variant::wrapped(value)];
        self.call(path, PROPERTIES_INTERFACE, "Set", arguments, context, completion, None);
    }

    fn refresh(&self) {
        let Some(bus) = &self.bus else { return };
        if self.loading.get() || self.loaded.get() {
            return;
        }
        let generation = self.generation.get();
        let daemon = Proxy::new(Some(bus), "org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus");
        let id = self.next_pending.get() + 1;
        self.next_pending.set(id);
        let weak = self.this.clone();
        let call = daemon.call_async("GetNameOwner", &(SERVICE,), move |reply| {
            let Some(client) = weak.upgrade() else { return };
            client.pending.borrow_mut().remove(&id);
            if generation != client.generation.get() || client.loading.get() || client.loaded.get() {
                return;
            }
            if let Some(owner) = bus::value::<String>(&reply, 0) {
                client.load(&owner);
            }
        });
        if call.is_pending() {
            self.pending.borrow_mut().insert(id, call);
        } else {
            call.detach();
        }
    }

    fn reset(&self) {
        self.generation.set(self.generation.get() + 1);
        self.retry_timer.stop();
        self.matches.borrow_mut().clear();
        self.owner.borrow_mut().clear();
        self.loading.set(false);
        self.loaded.set(false);
        let paths: Vec<String> = std::mem::take(&mut *self.objects.borrow_mut()).into_keys().collect();
        self.settings.borrow_mut().clear();
        self.settings_requests.borrow_mut().clear();
        self.permissions.borrow_mut().clear();
        self.access_point_devices.borrow_mut().clear();
        self.remembered.borrow_mut().clear();
        for path in paths {
            self.object_removed.emit(&path);
        }
        if self.ready.get() {
            self.ready.set(false);
            self.ready_changed.fire();
        }
        self.schedule_changed();
    }

    fn load(&self, owner: &str) {
        *self.owner.borrow_mut() = owner.to_owned();
        self.loading.set(true);
        // Subscribed before the fetch: a signal that arrives before its
        // reply describes a state the reply already holds, so the handlers
        // ignore everything while loading.
        self.subscribe(owner);
        let generation = self.generation.get();
        let weak = self.this.clone();
        self.call(ROOT_PATH, OBJECT_MANAGER_INTERFACE, "GetManagedObjects", vec![], None, Some(Box::new(move |reply: &Reply| {
            let Some(client) = weak.upgrade() else { return };
            if generation != client.generation.get() {
                return;
            }
            let Some(objects) = managed_objects(reply) else {
                // NetworkManager most likely quit while answering.
                client.reset();
                client.retry_timer.start();
                return;
            };
            for (path, interfaces) in objects {
                client.add_interfaces(&path, &interfaces);
            }
            client.loading.set(false);
            client.loaded.set(true);
            client.fetch_permissions();
            client.update_ready();
            client.schedule_changed();
        })), None);
    }

    fn subscribe(&self, owner: &str) {
        let Some(bus) = &self.bus else { return };
        type Handler = fn(&Client, &zbus::Message);
        let bindings: [(&str, &str, &str, Handler); 6] = [
            (ROOT_PATH, OBJECT_MANAGER_INTERFACE, "InterfacesAdded", Client::interfaces_added),
            (ROOT_PATH, OBJECT_MANAGER_INTERFACE, "InterfacesRemoved", Client::interfaces_removed),
            ("", PROPERTIES_INTERFACE, "PropertiesChanged", Client::properties_changed),
            ("", CONNECTION_INTERFACE, "Updated", Client::connection_updated),
            // The reason of an active connection's state exists only on this signal.
            ("", ACTIVE_INTERFACE, "StateChanged", Client::active_state_signal),
            (MANAGER_PATH, MANAGER_INTERFACE, "CheckPermissions", |client, _| client.fetch_permissions()),
        ];
        for (path, interface, member, handler) in bindings {
            let rule = MatchRule {
                sender: owner.to_owned(),
                path: path.to_owned(),
                interface: interface.to_owned(),
                member: member.to_owned(),
                ..MatchRule::default()
            };
            let weak = self.this.clone();
            let subscription = bus.subscribe(&rule, move |message| {
                if let Some(client) = weak.upgrade() {
                    handler(&client, message);
                }
            });
            self.matches.borrow_mut().push(subscription);
        }
    }

    fn add_interfaces(&self, path: &str, interfaces: &BTreeMap<String, VariantMap>) {
        {
            let mut objects = self.objects.borrow_mut();
            let object = objects.entry(path.to_owned()).or_default();
            for (interface, added) in interfaces {
                let properties = object.entry(interface.clone()).or_default();
                for (name, property) in added {
                    properties.insert(name.clone(), property.clone());
                }
            }
        }
        if interfaces.contains_key(CONNECTION_INTERFACE) {
            self.fetch_settings(path);
        }
        if interfaces.contains_key(WIRELESS_INTERFACE) {
            self.note_access_points(path);
        }
    }

    fn interfaces_added(&self, message: &zbus::Message) {
        if self.loading.get() {
            return;
        }
        let arguments = variant::arguments(message);
        let path = arguments.first().and_then(|v| variant::get::<OwnedObjectPath>(v));
        let interfaces = arguments.get(1).and_then(|v| variant::get::<BTreeMap<String, VariantMap>>(v));
        let (Some(path), Some(interfaces)) = (path, interfaces) else { return };
        self.add_interfaces(path.as_str(), &interfaces);
        self.schedule_changed();
    }

    fn interfaces_removed(&self, message: &zbus::Message) {
        if self.loading.get() {
            return;
        }
        let arguments = variant::arguments(message);
        let path = arguments.first().and_then(|v| variant::get::<OwnedObjectPath>(v));
        let interfaces = arguments.get(1).and_then(|v| variant::get::<Vec<String>>(v));
        let (Some(path), Some(interfaces)) = (path, interfaces) else { return };
        let path = path.as_str().to_owned();
        let Some(object) = self.objects.borrow().get(&path).cloned() else { return };
        let removes = |interface: &str| interfaces.iter().any(|i| i == interface);
        if removes(ACCESS_POINT_INTERFACE) {
            self.remember_access_point(&path, &object.get(ACCESS_POINT_INTERFACE).cloned().unwrap_or_default());
        }
        let empty = {
            let mut objects = self.objects.borrow_mut();
            let object = objects.get_mut(&path).unwrap();
            for interface in &interfaces {
                object.remove(interface);
            }
            object.is_empty()
        };
        if removes(CONNECTION_INTERFACE) {
            self.settings.borrow_mut().remove(&path);
            self.settings_requests.borrow_mut().remove(&path);
        }
        if empty {
            self.objects.borrow_mut().remove(&path);
            self.object_removed.emit(&path);
        }
        self.update_ready();
        self.schedule_changed();
    }

    fn properties_changed(&self, message: &zbus::Message) {
        if self.loading.get() {
            return;
        }
        let arguments = variant::arguments(message);
        let interface = arguments.first().and_then(|v| variant::get::<String>(v));
        let properties = arguments.get(1).and_then(|v| variant::get::<VariantMap>(v));
        let (Some(interface), Some(properties)) = (interface, properties) else { return };
        // Counters tick for whoever set a refresh rate; nothing here shows them.
        if interface == STATISTICS_INTERFACE {
            return;
        }
        let path = message.header().path().map(|p| p.to_string()).unwrap_or_default();
        {
            let mut objects = self.objects.borrow_mut();
            let Some(cached) = objects.get_mut(&path).and_then(|object| object.get_mut(&interface)) else { return };
            for (name, property) in &properties {
                cached.insert(name.clone(), property.clone());
            }
        }
        if interface == WIRELESS_INTERFACE {
            if properties.contains_key("AccessPoints") {
                self.note_access_points(&path);
            }
            if properties.contains_key("LastScan") {
                self.scan_finished(&path);
            }
        }
        self.schedule_changed();
    }

    fn connection_updated(&self, message: &zbus::Message) {
        let path = message.header().path().map(|p| p.to_string()).unwrap_or_default();
        if self.loading.get() || !self.has(&path, CONNECTION_INTERFACE) {
            return;
        }
        self.fetch_settings(&path);
    }

    fn active_state_signal(&self, message: &zbus::Message) {
        if self.loading.get() {
            return;
        }
        let (Some(state), Some(reason)) = (variant::argument::<u32>(message, 0), variant::argument::<u32>(message, 1)) else { return };
        let path = message.header().path().map(|p| p.to_string()).unwrap_or_default();
        if self.has(&path, ACTIVE_INTERFACE) {
            if let Some(active) = self.objects.borrow_mut().get_mut(&path).and_then(|object| object.get_mut(ACTIVE_INTERFACE)) {
                active.insert("State".into(), OwnedValue::from(state));
            }
        }
        self.active_state_changed.emit(&(path, state, reason));
        self.schedule_changed();
    }

    fn fetch_settings(&self, path: &str) {
        // A newer request makes an older reply stale, whichever arrives first.
        let request = self.next_request.get() + 1;
        self.next_request.set(request);
        self.settings_requests.borrow_mut().insert(path.to_owned(), request);
        let generation = self.generation.get();
        let weak = self.this.clone();
        let path = path.to_owned();
        let connection = path.clone();
        self.call(&connection, CONNECTION_INTERFACE, "GetSettings", vec![], None, Some(Box::new(move |reply: &Reply| {
            let Some(client) = weak.upgrade() else { return };
            let pending = client.settings_requests.borrow().get(&path).copied();
            if generation != client.generation.get() || pending != Some(request) {
                return;
            }
            client.settings_requests.borrow_mut().remove(&path);
            // Another user's private profile: it exists, but its settings
            // are not ours to read.
            match bus::value::<Settings>(reply, 0) {
                Some(settings) => {
                    client.settings.borrow_mut().insert(path.clone(), settings);
                }
                None => {
                    client.settings.borrow_mut().remove(&path);
                }
            }
            client.update_ready();
            client.schedule_changed();
        })), None);
    }

    fn fetch_permissions(&self) {
        if self.loading.get() {
            return;
        }
        let request = self.next_request.get() + 1;
        self.next_request.set(request);
        self.permissions_request.set(request);
        let generation = self.generation.get();
        let weak = self.this.clone();
        self.call(MANAGER_PATH, MANAGER_INTERFACE, "GetPermissions", vec![], None, Some(Box::new(move |reply: &Reply| {
            let Some(client) = weak.upgrade() else { return };
            if generation != client.generation.get() || request != client.permissions_request.get() {
                return;
            }
            *client.permissions.borrow_mut() = bus::value::<BTreeMap<String, String>>(reply, 0).unwrap_or_default();
            client.schedule_changed();
        })), None);
    }

    fn schedule_changed(&self) {
        if !self.changed_timer.is_active() {
            self.changed_timer.start();
        }
    }

    fn update_ready(&self) {
        // Once ready, later profile fetches don't take the network lists
        // away again.
        if self.ready.get() || !self.loaded.get() || !self.settings_requests.borrow().is_empty() {
            return;
        }
        self.ready.set(true);
        self.ready_changed.fire();
    }

    // NetworkManager drops every access point when Wi-Fi goes off, the
    // device goes down or asleep, or it starts a hotspot.
    fn keeps_access_points(&self, device: &str) -> bool {
        self.has(device, WIRELESS_INTERFACE)
            && to_bool(self.manager("WirelessEnabled").as_deref(), false)
            && self.device_state(device) >= DEVICE_DISCONNECTED
            && to_uint(self.property(device, WIRELESS_INTERFACE, "Mode").as_deref(), 0) != MODE_AP
    }

    fn note_access_points(&self, device: &str) {
        let access_points = self.access_points(device);
        let mut devices = self.access_point_devices.borrow_mut();
        for access_point in access_points {
            devices.insert(access_point, device.to_owned());
        }
    }

    fn remember_access_point(&self, path: &str, properties: &VariantMap) {
        let Some(device) = self.access_point_devices.borrow_mut().remove(path) else { return };
        if device.is_empty() || !self.keeps_access_points(&device) {
            return;
        }
        // Seen by the last scan and gone long after it: it aged out rather
        // than went away.
        let last_scan = to_int64(self.property(&device, WIRELESS_INTERFACE, "LastScan").as_deref(), -1);
        let last_seen = if properties.contains_key("LastSeen") { to_int64(value(properties, "LastSeen"), -1) } else { -1 };
        if last_scan < 0 || last_seen < 0 || last_seen * 1000 < last_scan - SCAN_SPREAD_MS || boot_time_ms() - last_scan < AGED_OUT_AFTER_MS {
            return;
        }
        self.remembered
            .borrow_mut()
            .insert(path.to_owned(), RememberedAccessPoint { device, properties: properties.clone(), missed_scans: 0 });
    }

    fn scan_finished(&self, device: &str) {
        let remembered = self.remembered.borrow().clone();
        let mut kept = BTreeMap::new();
        for (path, mut access_point) in remembered {
            if access_point.device == device {
                if !self.listed_access_point(device, &access_point.properties).is_empty() {
                    continue;
                }
                access_point.missed_scans += 1;
                if access_point.missed_scans >= MISSED_SCANS_FORGOTTEN {
                    continue;
                }
            }
            kept.insert(path, access_point);
        }
        *self.remembered.borrow_mut() = kept;
    }

    fn prune_remembered(&self) {
        let remembered = self.remembered.borrow().clone();
        let kept: BTreeMap<String, RememberedAccessPoint> =
            remembered.into_iter().filter(|(_, access_point)| self.keeps_access_points(&access_point.device)).collect();
        *self.remembered.borrow_mut() = kept;
    }
}

// GetManagedObjects' answer, a{oa{sa{sv}}}, by path.
fn managed_objects(reply: &Reply) -> Option<BTreeMap<String, BTreeMap<String, VariantMap>>> {
    let arguments = variant::arguments(reply.as_ref().ok()?);
    let Value::Dict(dict) = &**arguments.first()? else { return None };
    if dict.signature().to_string() != "a{oa{sa{sv}}}" {
        return None;
    }
    let mut objects = BTreeMap::new();
    for (path, interfaces) in dict.iter() {
        let path = variant::get::<OwnedObjectPath>(path)?;
        let interfaces = variant::get::<BTreeMap<String, VariantMap>>(interfaces)?;
        objects.insert(path.as_str().to_owned(), interfaces);
    }
    Some(objects)
}
