// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The BlueZ clients against a stand-in bluetoothd: every object below "/"
//! answers, as the object manager, the properties interface and the
//! adapter and device methods.

#![cfg(feature = "bluez")]

mod support;

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;
use std::time::Duration;

use danphe_base::EventLoop;
use danphe_framework::bluez::{DevicesModel, Filter, Interfaces, Manager};
use danphe_framework::variant::{self, VariantMap};
use support::{Answer, Call, Context, Refusal, StandIn, TestBus, answer, answered, run_for, wait_for};
use zbus::zvariant::{OwnedObjectPath, OwnedValue};

const ADAPTER: &str = "/org/bluez/hci0";
const DEVICE: &str = "/org/bluez/hci0/dev_AA_BB_CC_DD_EE_FF";
const ADAPTER_INTERFACE: &str = "org.bluez.Adapter1";
const DEVICE_INTERFACE: &str = "org.bluez.Device1";
const AGENT: &str = "org.bluez.Agent1";
const OBJECT_MANAGER: &str = "org.freedesktop.DBus.ObjectManager";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";

fn values(entries: &[(&str, OwnedValue)]) -> VariantMap {
    entries.iter().map(|(key, value)| (key.to_string(), value.clone())).collect()
}

fn interfaces(entries: &[(&str, VariantMap)]) -> Interfaces {
    entries.iter().map(|(key, value)| (key.to_string(), value.clone())).collect()
}

fn s(text: &str) -> OwnedValue {
    variant::string(text)
}

fn b(value: bool) -> OwnedValue {
    OwnedValue::from(value)
}

fn o(path: &str) -> OwnedValue {
    variant::object_path(path)
}

fn add(context: &mut Context<'_>, path: &str, added: &Interfaces) {
    for (interface, properties) in added {
        context.state.objects.entry(path.into()).or_default().insert(interface.clone(), properties.clone());
    }
    context.emit("/", OBJECT_MANAGER, "InterfacesAdded", vec![o(path), variant::map_map(added)]);
}

fn remove(context: &mut Context<'_>, path: &str, removed: &[&str]) {
    if let Some(object) = context.state.objects.get_mut(path) {
        for interface in removed {
            object.remove(*interface);
        }
        if object.is_empty() {
            context.state.objects.remove(path);
        }
    }
    let list: Vec<String> = removed.iter().map(|i| i.to_string()).collect();
    context.emit("/", OBJECT_MANAGER, "InterfacesRemoved", vec![o(path), variant::string_list(&list)]);
}

fn text(state: &support::State, name: &str) -> String {
    state.values.get(name).and_then(|v| variant::get::<String>(v)).unwrap_or_default()
}

fn token(state: &support::State, name: &str) -> Option<u64> {
    state.values.get(name).and_then(|v| variant::get::<u64>(v))
}

// A method of the stand-in, which fails as told to.
fn method(service: &StandIn, interface: &str, member: &'static str, handler: impl Fn(&mut Context<'_>, &Call) -> Answer + Send + Sync + 'static) {
    service.method(interface, member, move |context, call| {
        if text(context.state, "fail method") == member {
            return Answer::Error(Refusal::new(&text(context.state, "fail name"), &text(context.state, "fail message")));
        }
        handler(context, call)
    });
}

fn bluez(bus: &TestBus) -> StandIn {
    let service = StandIn::new(bus);
    service.declare_real(&[
        ADAPTER_INTERFACE,
        DEVICE_INTERFACE,
        "org.bluez.AgentManager1",
        "org.bluez.Battery1",
        "org.bluez.GattCharacteristic1",
        "org.bluez.MediaPlayer1",
    ]);
    service.declare_properties();
    service.declare_object_manager();
    service.with(|state| {
        state.flags.insert("any path".into(), true);
        state.values.insert("fail name".into(), s("org.bluez.Error.Failed"));
        state.values.insert("fail message".into(), s("Injected failure"));
        state.objects.entry(ADAPTER.into()).or_default().insert(
            ADAPTER_INTERFACE.into(),
            values(&[("Address", s("11:22:33:44:55:66")), ("Alias", s("Test adapter")), ("Powered", b(true)), ("Pairable", b(true))]),
        );
        state.objects.entry(DEVICE.into()).or_default().insert(
            DEVICE_INTERFACE.into(),
            values(&[
                ("Address", s("AA:BB:CC:DD:EE:FF")),
                ("Alias", s("Headphones")),
                ("Adapter", o(ADAPTER)),
                ("Paired", b(false)),
                ("Connected", b(false)),
            ]),
        );
    });
    method(&service, OBJECT_MANAGER, "GetManagedObjects", |context, call| {
        let answer = support::managed_objects(context, call, Some("/".into()));
        if context.state.flag("hold snapshot") {
            let Answer::Reply(snapshot) = answer else { return answer };
            let token = context.defer();
            context.state.values.insert("pending snapshot".into(), OwnedValue::from(token));
            context.state.values.insert("snapshot".into(), snapshot[0].clone());
            return Answer::Later(token);
        }
        answer
    });
    method(&service, PROPERTIES, "GetAll", |context, call| {
        if context.state.flag("hold getall") {
            let interface = call.argument::<String>(0).unwrap_or_default();
            let old = context.state.property_map(&call.path, &interface);
            let token = context.defer();
            context.state.values.insert("pending getall".into(), OwnedValue::from(token));
            context.state.values.insert("old properties".into(), variant::map(&old));
            return Answer::Later(token);
        }
        support::properties_get_all(context, call)
    });
    method(&service, PROPERTIES, "Set", |context, call| {
        let interface = call.argument::<String>(0).unwrap();
        let key = call.argument::<String>(1).unwrap();
        let value = call.argument::<OwnedValue>(2).unwrap();
        context.set(&call.path, &interface, &key, value);
        Answer::Reply(vec![])
    });
    method(&service, "org.bluez.AgentManager1", "RegisterAgent", |context, call| {
        context.state.values.insert("agent owner".into(), s(&call.sender));
        context.state.values.insert("agent path".into(), s(call.argument::<OwnedObjectPath>(0).unwrap().as_str()));
        Answer::Reply(vec![])
    });
    for member in ["RequestDefaultAgent", "UnregisterAgent"] {
        method(&service, "org.bluez.AgentManager1", member, |_, _| Answer::Reply(vec![]));
    }
    method(&service, DEVICE_INTERFACE, "Pair", |context, call| {
        if context.state.flag("hold pair") {
            let token = context.defer();
            context.state.values.insert("pending pair".into(), OwnedValue::from(token));
            return Answer::Later(token);
        }
        context.set(&call.path, DEVICE_INTERFACE, "Paired", b(true));
        Answer::Reply(vec![])
    });
    method(&service, DEVICE_INTERFACE, "CancelPairing", |context, _| {
        if let Some(token) = token(context.state, "pending pair") {
            context.state.values.remove("pending pair");
            // A pending Pair is turned down the way bluetoothd does it.
            context.after(Duration::ZERO, move |service| {
                service.reply_later(token, Err(Refusal::new("org.bluez.Error.AuthenticationCanceled", "Canceled")));
            });
        }
        Answer::Reply(vec![])
    });
    for member in ["Connect", "Disconnect"] {
        method(&service, DEVICE_INTERFACE, member, move |context, call| {
            context.set(&call.path, DEVICE_INTERFACE, "Connected", b(member == "Connect"));
            Answer::Reply(vec![])
        });
    }
    for member in ["ConnectProfile", "DisconnectProfile"] {
        method(&service, DEVICE_INTERFACE, member, |_, _| Answer::Reply(vec![]));
    }
    method(&service, "org.bluez.GattCharacteristic1", "ReadValue", |context, call| {
        let value = context.state.property(&call.path, "org.bluez.GattCharacteristic1", "Value").unwrap();
        Answer::Reply(vec![value])
    });
    method(&service, ADAPTER_INTERFACE, "RemoveDevice", |context, call| {
        let path = call.argument::<OwnedObjectPath>(0).unwrap().as_str().to_owned();
        remove(context, &path, &[DEVICE_INTERFACE]);
        Answer::Reply(vec![])
    });
    for member in ["StartDiscovery", "StopDiscovery"] {
        method(&service, ADAPTER_INTERFACE, member, move |context, call| {
            context.set(&call.path, ADAPTER_INTERFACE, "Discovering", b(member == "StartDiscovery"));
            Answer::Reply(vec![])
        });
    }
    service
}


fn count(service: &StandIn, member: &str) -> usize {
    service.count(member)
}

fn index_of(service: &StandIn, member: &str) -> Option<usize> {
    service.calls().iter().position(|call| call.member == member)
}

fn set_fail(service: &StandIn, member: &str) {
    service.with(|state| state.values.insert("fail method".into(), s(member)));
}

struct Setup {
    event_loop: EventLoop,
    bus: TestBus,
    server: StandIn,
    manager: Rc<Manager>,
}

fn setup() -> Option<Setup> {
    let event_loop = EventLoop::new().unwrap();
    let bus = TestBus::start()?;
    let server = bluez(&bus);
    assert!(server.serve("org.bluez"));
    let manager = Manager::new(Some(&bus.client()), false);
    assert!(wait_for(&event_loop, || manager.operational()));
    assert!(wait_for(&event_loop, || manager.devices().len() == 1));
    Some(Setup { event_loop, bus, server, manager })
}

impl Setup {
    fn wait(&self, condition: impl FnMut() -> bool) -> bool {
        wait_for(&self.event_loop, condition)
    }

    fn enable_agent(&self) {
        self.manager.set_agent_enabled(true);
        assert!(self.wait(|| self.manager.agent_ready()));
    }

    // Calls the registered agent, as bluetoothd does.
    fn ask(&self, member: &str, arguments: Vec<OwnedValue>) -> support::Asked {
        let (owner, path) = self.server.with(|state| (text(state, "agent owner"), text(state, "agent path")));
        self.server.ask(&owner, &path, AGENT, member, arguments)
    }
}

#[test]
fn availability_does_not_depend_on_power() {
    let Some(t) = setup() else { return };
    assert!(t.manager.available());
    let availability = Rc::new(Cell::new(0));
    let a = availability.clone();
    let _subscription = t.manager.available_changed.connect(move |_| a.set(a.get() + 1));
    t.manager.set_enabled(false);
    assert!(t.wait(|| !t.manager.enabled()));
    assert!(t.manager.available());
    assert_eq!(availability.get(), 0);
    let properties: Interfaces = t.server.with(|state| state.objects[ADAPTER].clone());
    t.server.act(|context| remove(context, ADAPTER, &[ADAPTER_INTERFACE]));
    assert!(t.wait(|| !t.manager.available()));
    assert!(t.manager.operational());
    assert_eq!(availability.get(), 1);
    t.server.act(|context| add(context, ADAPTER, &properties));
    assert!(t.wait(|| t.manager.available()));
    assert_eq!(availability.get(), 2);
    t.server.release("org.bluez");
    assert!(t.wait(|| !t.manager.available()));
    assert!(!t.manager.operational());
}

#[test]
fn properties_and_hotplug() {
    let Some(t) = setup() else { return };
    let model = DevicesModel::new(Some(t.manager.clone()));
    assert_eq!(model.count(), 1);
    assert!(t.manager.enabled());
    assert_eq!(t.manager.devices()[0].name(), "Headphones");
    let entry = t.manager.object(DEVICE).unwrap();
    assert_eq!(entry.battery_percentage(), -1);
    t.server.act(|context| add(context, DEVICE, &interfaces(&[("org.bluez.Battery1", values(&[("Percentage", OwnedValue::from(72u8))]))])));
    assert!(t.wait(|| entry.battery_percentage() == 72));
    t.server.act(|context| remove(context, DEVICE, &["org.bluez.Battery1"]));
    assert!(t.wait(|| entry.battery_percentage() == -1));
    t.server.set(DEVICE, DEVICE_INTERFACE, "Alias", s("Renamed"));
    assert!(t.wait(|| entry.name() == "Renamed"));
    t.manager.set_enabled(false);
    assert!(t.wait(|| !t.manager.enabled()));
    t.manager.set_enabled(true);
    assert!(t.wait(|| t.manager.enabled()));
    t.server.act(|context| remove(context, ADAPTER, &[ADAPTER_INTERFACE]));
    assert!(t.wait(|| t.manager.adapters().is_empty()));
    assert!(t.wait(|| model.count() == 0));
}

#[test]
fn removed_child_object_is_dropped() {
    let Some(t) = setup() else { return };
    let transport = format!("{DEVICE}/sep1/fd0");
    let added = interfaces(&[
        ("org.bluez.MediaTransport1", values(&[("State", s("idle")), ("Device", o(DEVICE))])),
        ("org.freedesktop.DBus.Properties", VariantMap::new()),
    ]);
    t.server.act(|context| add(context, &transport, &added));
    assert!(t.wait(|| t.manager.object(&transport).is_some()));
    let entry = Rc::downgrade(&t.manager.object(&transport).unwrap());
    t.server.act(|context| remove(context, &transport, &["org.bluez.MediaTransport1"]));
    assert!(t.wait(|| entry.upgrade().is_none()));
    assert!(t.manager.object(&transport).is_none());
    assert_eq!(t.manager.devices().len(), 1);
}

fn device_values(address: &str, alias: &str) -> VariantMap {
    values(&[("Address", s(address)), ("Alias", s(alias)), ("Adapter", o(ADAPTER)), ("Paired", b(false)), ("Connected", b(false))])
}

#[test]
fn model_keeps_order() {
    let Some(t) = setup() else { return };
    let model = DevicesModel::new(Some(t.manager.clone()));
    let row_changes = Rc::new(Cell::new(0));
    let r = row_changes.clone();
    let _subscription = model.rows_changed.connect(move |_| r.set(r.get() + 1));
    let name_at = |row: usize| model.devices()[row].name();
    let second = format!("{ADAPTER}/dev_11_11_11_11_11_11");
    t.server.act(|context| add(context, &second, &interfaces(&[(DEVICE_INTERFACE, device_values("11:11:11:11:11:11", "Zebra"))])));
    assert!(t.wait(|| model.count() == 2));
    assert_eq!(name_at(0), "Headphones");
    assert_eq!(name_at(1), "Zebra");
    let added = row_changes.get();
    t.server.set(&second, DEVICE_INTERFACE, "Connected", b(true));
    assert!(t.wait(|| name_at(0) == "Zebra"));
    assert_eq!(row_changes.get(), added + 1);
    t.server.act(|context| remove(context, &second, &[DEVICE_INTERFACE]));
    assert!(t.wait(|| model.count() == 1));
    assert_eq!(name_at(0), "Headphones");
}

#[test]
fn model_filters() {
    let Some(t) = setup() else { return };
    let unnamed = format!("{ADAPTER}/dev_22_22_22_22_22_22");
    t.server.act(|context| add(context, &unnamed, &interfaces(&[(DEVICE_INTERFACE, device_values("22:22:22:22:22:22", "22-22-22-22-22-22"))])));
    assert!(t.wait(|| t.manager.devices().len() == 2));
    let paired = DevicesModel::new(None);
    paired.set_filter(Filter::PairedDevices);
    paired.set_manager(Some(t.manager.clone()));
    let other = DevicesModel::new(None);
    other.set_filter(Filter::UnpairedDevices);
    other.set_named_only(true);
    other.set_manager(Some(t.manager.clone()));
    assert_eq!(paired.count(), 0);
    assert_eq!(other.count(), 1);
    t.server.set(DEVICE, DEVICE_INTERFACE, "Paired", b(true));
    assert!(t.wait(|| paired.count() == 1));
    assert_eq!(other.count(), 0);
    other.set_named_only(false);
    assert_eq!(other.count(), 1);
}

#[test]
fn discovery_ownership() {
    let Some(t) = setup() else { return };
    t.server.set(ADAPTER, ADAPTER_INTERFACE, "Discovering", b(true));
    assert!(t.wait(|| t.manager.scanning()));
    assert_eq!(count(&t.server, "StartDiscovery"), 0);
    t.manager.set_discovery_requested(true);
    assert!(t.wait(|| count(&t.server, "StartDiscovery") == 1));
    t.manager.set_discovery_requested(true);
    t.manager.set_discovery_requested(false);
    assert!(t.wait(|| count(&t.server, "StopDiscovery") == 1));
    t.manager.set_discovery_requested(false);
    run_for(&t.event_loop, Duration::from_millis(30));
    assert_eq!(count(&t.server, "StopDiscovery"), 1);
}

#[test]
fn pair_trust_connect_forget() {
    let Some(t) = setup() else { return };
    t.enable_agent();
    let entry = t.manager.object(DEVICE).unwrap();
    entry.pair();
    assert!(t.wait(|| entry.paired() && entry.trusted() && entry.connected() && !entry.busy()));
    let set = t.server.calls().iter().position(|call| call.member == "Set" && call.path == DEVICE);
    assert!(index_of(&t.server, "Pair") < set);
    assert!(set < index_of(&t.server, "Connect"));
    entry.disconnect_from_device();
    assert!(t.wait(|| !entry.connected() && !entry.busy()));
    entry.forget();
    assert!(t.wait(|| t.manager.devices().is_empty()));
    assert_eq!(t.server.last("RemoveDevice").unwrap().path, ADAPTER);
}

#[test]
fn device_information() {
    let Some(t) = setup() else { return };
    let service = format!("{DEVICE}/service000e");
    let characteristic = "org.bluez.GattCharacteristic1";
    let add_characteristic = |name: &str, uuid: &str, value: &[u8]| {
        let path = format!("{service}{name}");
        let added = interfaces(&[(
            characteristic,
            values(&[("UUID", s(uuid)), ("Service", o(&service)), ("Value", variant::bytes(value)), ("Flags", variant::string_list(&["read".into()]))]),
        )]);
        t.server.act(|context| add(context, &path, &added));
    };
    add_characteristic("/char000f", "00002a29-0000-1000-8000-00805f9b34fb", b"Logitech");
    add_characteristic("/char0011", "00002a24-0000-1000-8000-00805f9b34fb", b"Pebble K390");
    add_characteristic("/char0015", "00002A26-0000-1000-8000-00805F9B34FB", b"RBK80.00_0011\0\0");
    assert!(t.wait(|| t.manager.object(&format!("{service}/char0015")).is_some()));
    let entry = t.manager.object(DEVICE).unwrap();
    entry.read_device_information();
    run_for(&t.event_loop, Duration::from_millis(30));
    assert_eq!(count(&t.server, "ReadValue"), 0);
    t.server.set(DEVICE, DEVICE_INTERFACE, "Connected", b(true));
    assert!(t.wait(|| entry.connected()));
    entry.read_device_information();
    assert!(t.wait(|| entry.model_number() == "Pebble K390"));
    assert!(t.wait(|| entry.firmware_revision() == "RBK80.00_0011"));
    assert_eq!(count(&t.server, "ReadValue"), 2);
    assert_eq!(t.server.last("ReadValue").unwrap().signature, "a{sv}");
}

#[test]
fn pair_through_default_agent() {
    let Some(t) = setup() else { return };
    assert!(!t.manager.agent_enabled());
    let entry = t.manager.object(DEVICE).unwrap();
    entry.pair();
    assert!(t.wait(|| entry.paired() && entry.trusted() && !entry.busy()));
    assert!(t.manager.error_text().is_empty());
}

#[test]
fn displayed_code_closes_when_paired() {
    let Some(t) = setup() else { return };
    t.enable_agent();
    let display = t.ask("DisplayPasskey", vec![o(DEVICE), OwnedValue::from(7u32), OwnedValue::from(0u16)]);
    assert!(t.wait(|| answered(&display)));
    assert_eq!(t.manager.pairing_kind(), "DisplayPasskey");
    t.server.set(DEVICE, DEVICE_INTERFACE, "Paired", b(true));
    assert!(t.wait(|| t.manager.pairing_kind().is_empty()));
}

#[test]
fn failed_pair_does_not_trust() {
    let Some(t) = setup() else { return };
    t.enable_agent();
    set_fail(&t.server, "Pair");
    let failures = Rc::new(Cell::new(0));
    let f = failures.clone();
    let _subscription = t.manager.device_failed.connect(move |_| f.set(f.get() + 1));
    let entry = t.manager.object(DEVICE).unwrap();
    entry.pair();
    assert!(t.wait(|| failures.get() == 1 && !entry.busy()));
    assert!(!entry.trusted());
    assert_eq!(count(&t.server, "Connect"), 0);
    assert!(t.manager.error_text().is_empty());
}

#[test]
fn connect_failure_is_explained() {
    let Some(t) = setup() else { return };
    set_fail(&t.server, "Connect");
    t.server.with(|state| state.values.insert("fail message".into(), s("br-connection-page-timeout")));
    let failures: Rc<RefCell<Vec<(String, String)>>> = Rc::new(RefCell::new(Vec::new()));
    let f = failures.clone();
    let _subscription = t.manager.device_failed.connect(move |failure| f.borrow_mut().push(failure.clone()));
    let entry = t.manager.object(DEVICE).unwrap();
    entry.connect_to_device();
    assert!(t.wait(|| failures.borrow().len() == 1));
    let (summary, body) = failures.borrow()[0].clone();
    assert!(summary.contains(&entry.name()));
    assert!(body.contains("didn't respond"));
    assert!(!body.contains("br-connection"));
    assert!(t.manager.error_text().is_empty());
}

#[test]
fn dismissed_pairing_is_quiet() {
    let Some(t) = setup() else { return };
    set_fail(&t.server, "Pair");
    t.server.with(|state| state.values.insert("fail name".into(), s("org.bluez.Error.AuthenticationCanceled")));
    let failures = Rc::new(Cell::new(0));
    let f = failures.clone();
    let _subscription = t.manager.device_failed.connect(move |_| f.set(f.get() + 1));
    let entry = t.manager.object(DEVICE).unwrap();
    entry.pair();
    assert!(t.wait(|| !entry.busy()));
    run_for(&t.event_loop, Duration::from_millis(30));
    assert_eq!(failures.get(), 0);
}

#[test]
fn confirmation_and_validation() {
    let Some(t) = setup() else { return };
    t.enable_agent();
    let confirm = t.ask("RequestConfirmation", vec![o(DEVICE), OwnedValue::from(42u32)]);
    assert!(t.wait(|| t.manager.pairing_code() == "000042"));
    assert!(!answered(&confirm));
    t.manager.respond_pairing(true, "");
    assert!(t.wait(|| answered(&confirm)));
    assert!(answer(&confirm).unwrap().is_ok());

    let passkey = t.ask("RequestPasskey", vec![o(DEVICE)]);
    assert!(t.wait(|| t.manager.pairing_kind() == "RequestPasskey"));
    t.manager.respond_pairing(true, "1000000");
    run_for(&t.event_loop, Duration::from_millis(30));
    assert!(!answered(&passkey));
    t.manager.respond_pairing(true, "000123");
    assert!(t.wait(|| answered(&passkey)));
    let reply = answer(&passkey).unwrap().unwrap();
    assert_eq!(support::signature_of(&reply), "u");
    assert_eq!(variant::get::<u32>(&reply[0]), Some(123));

    let pin = t.ask("RequestPinCode", vec![o(DEVICE)]);
    assert!(t.wait(|| t.manager.pairing_kind() == "RequestPinCode"));
    t.manager.respond_pairing(true, "");
    run_for(&t.event_loop, Duration::from_millis(30));
    assert!(!answered(&pin));
    t.manager.respond_pairing(true, "abc123");
    assert!(t.wait(|| answered(&pin)));
    assert_eq!(variant::get::<String>(&answer(&pin).unwrap().unwrap()[0]), Some("abc123".into()));
}

#[test]
fn cancellation_and_concurrent_requests() {
    let Some(t) = setup() else { return };
    t.enable_agent();
    let first = t.ask("RequestAuthorization", vec![o(DEVICE)]);
    assert!(t.wait(|| t.manager.pairing_kind() == "RequestAuthorization"));
    let second = t.ask("RequestPinCode", vec![o(DEVICE)]);
    assert!(t.wait(|| answered(&second)));
    assert_eq!(answer(&second).unwrap().unwrap_err().name, "org.bluez.Error.Rejected");
    t.manager.respond_pairing(false, "");
    assert!(t.wait(|| answered(&first)));
    assert_eq!(answer(&first).unwrap().unwrap_err().name, "org.bluez.Error.Rejected");

    let display = t.ask("DisplayPasskey", vec![o(DEVICE), OwnedValue::from(7u32), OwnedValue::from(2u16)]);
    assert!(t.wait(|| answered(&display)));
    assert_eq!(t.manager.pairing_code(), "000007");
    assert_eq!(t.manager.pairing_entered(), 2);
    let cancel = t.ask("Cancel", vec![]);
    assert!(t.wait(|| answered(&cancel)));
    assert!(t.manager.pairing_kind().is_empty());
}

#[test]
fn restart_and_pending_operation() {
    let Some(t) = setup() else { return };
    t.enable_agent();
    t.server.with(|state| state.flags.insert("hold pair".into(), true));
    let old_device = Rc::downgrade(&t.manager.object(DEVICE).unwrap());
    old_device.upgrade().unwrap().pair();
    assert!(t.wait(|| t.server.with(|state| token(state, "pending pair")).is_some()));
    t.server.release("org.bluez");
    assert!(t.wait(|| !t.manager.operational()));
    assert!(t.manager.devices().is_empty());
    assert!(old_device.upgrade().is_none());
    assert!(t.server.serve("org.bluez"));
    assert!(t.wait(|| t.manager.operational() && t.manager.agent_ready()));
    assert_eq!(t.manager.devices().len(), 1);
    let pending = t.server.with(|state| token(state, "pending pair")).unwrap();
    t.server.reply_later(pending, Ok(vec![]));
    run_for(&t.event_loop, Duration::from_millis(30));
    assert!(!t.manager.devices()[0].trusted());
    assert_eq!(count(&t.server, "Connect"), 0);
}

#[test]
fn closing_page_cancels_pending_pair() {
    let Some(t) = setup() else { return };
    t.enable_agent();
    t.server.with(|state| state.flags.insert("hold pair".into(), true));
    let entry = t.manager.object(DEVICE).unwrap();
    entry.pair();
    assert!(t.wait(|| t.server.with(|state| token(state, "pending pair")).is_some()));
    t.manager.set_agent_enabled(false);
    assert!(t.wait(|| count(&t.server, "CancelPairing") > 0));
    assert!(t.wait(|| !entry.busy()));
    assert!(!entry.trusted());
}

#[test]
fn reject_foreign_agent_caller() {
    let Some(t) = setup() else { return };
    t.enable_agent();
    let foreign = StandIn::new(&t.bus);
    let (owner, path) = t.server.with(|state| (text(state, "agent owner"), text(state, "agent path")));
    let reply = foreign.ask(&owner, &path, AGENT, "RequestAuthorization", vec![o(DEVICE)]);
    assert!(t.wait(|| answered(&reply)));
    assert_eq!(answer(&reply).unwrap().unwrap_err().name, "org.bluez.Error.Rejected");
    assert!(t.manager.pairing_kind().is_empty());
}

#[test]
fn snapshot_preserves_concurrent_events() {
    let Some(t) = setup() else { return };
    t.server.release("org.bluez");
    assert!(t.wait(|| !t.manager.operational()));
    t.server.with(|state| state.flags.insert("hold snapshot".into(), true));
    assert!(t.server.serve("org.bluez"));
    assert!(t.wait(|| t.server.with(|state| token(state, "pending snapshot")).is_some()));
    t.server.set(DEVICE, DEVICE_INTERFACE, "Alias", s("New name"));
    t.server.act(|context| add(context, DEVICE, &interfaces(&[("org.bluez.Battery1", values(&[("Percentage", OwnedValue::from(50u8))]))])));
    let (pending, snapshot) = t.server.with(|state| (token(state, "pending snapshot").unwrap(), state.values["snapshot"].clone()));
    t.server.reply_later(pending, Ok(vec![snapshot]));
    assert!(t.wait(|| t.manager.operational()));
    assert_eq!(t.manager.object(DEVICE).unwrap().name(), "New name");
    assert_eq!(t.manager.object(DEVICE).unwrap().battery_percentage(), 50);
}

fn invalidate(t: &Setup, key: &str) {
    t.server.emit(DEVICE, PROPERTIES, "PropertiesChanged", vec![
        s(DEVICE_INTERFACE),
        variant::map(&VariantMap::new()),
        variant::string_list(&[key.to_owned()]),
    ]);
}

#[test]
fn invalidated_properties_do_not_overwrite_new_signals() {
    let Some(t) = setup() else { return };
    t.server.with(|state| state.flags.insert("hold getall".into(), true));
    invalidate(&t, "Alias");
    assert!(t.wait(|| t.server.with(|state| token(state, "pending getall")).is_some()));
    t.server.set(DEVICE, DEVICE_INTERFACE, "Alias", s("New alias"));
    assert!(t.wait(|| t.manager.object(DEVICE).unwrap().name() == "New alias"));
    let (pending, old) = t.server.with(|state| (token(state, "pending getall").unwrap(), state.values["old properties"].clone()));
    t.server.reply_later(pending, Ok(vec![old]));
    run_for(&t.event_loop, Duration::from_millis(30));
    assert_eq!(t.manager.object(DEVICE).unwrap().name(), "New alias");
}

#[test]
fn refresh_of_removed_object_is_not_an_error() {
    let Some(t) = setup() else { return };
    t.server.with(|state| state.flags.insert("hold getall".into(), true));
    invalidate(&t, "RSSI");
    assert!(t.wait(|| t.server.with(|state| token(state, "pending getall")).is_some()));
    t.server.act(|context| remove(context, DEVICE, &[DEVICE_INTERFACE]));
    assert!(t.wait(|| t.manager.devices().is_empty()));
    let pending = t.server.with(|state| token(state, "pending getall").unwrap());
    t.server.reply_later(pending, Err(Refusal::new("org.freedesktop.DBus.Error.UnknownObject", "Method \"GetAll\" doesn't exist")));
    run_for(&t.event_loop, Duration::from_millis(30));
    assert!(t.manager.error_text().is_empty());
}

#[test]
fn failed_discovery_can_be_retried() {
    let Some(t) = setup() else { return };
    set_fail(&t.server, "StartDiscovery");
    t.manager.set_discovery_requested(true);
    assert!(t.wait(|| !t.manager.discovery_requested()));
    assert!(!t.manager.error_text().is_empty());
    assert!(!t.manager.error_text().contains("Injected failure"));
    set_fail(&t.server, "");
    t.manager.set_discovery_requested(true);
    assert!(t.wait(|| t.manager.scanning()));
    set_fail(&t.server, "StopDiscovery");
    t.manager.set_discovery_requested(false);
    assert!(t.wait(|| count(&t.server, "StopDiscovery") > 0));
    set_fail(&t.server, "");
    assert!(t.wait(|| !t.manager.scanning()));
}

#[test]
fn multiple_adapters() {
    let Some(t) = setup() else { return };
    let second_adapter = "/org/bluez/hci1";
    let second_device = format!("{second_adapter}/dev_AA_BB_CC_DD_EE_FF");
    t.server.act(|context| {
        add(context, second_adapter, &interfaces(&[(ADAPTER_INTERFACE, values(&[("Powered", b(true))]))]));
        add(context, &second_device, &interfaces(&[(DEVICE_INTERFACE, values(&[("Address", s("AA:BB:CC:DD:EE:FF")), ("Adapter", o(second_adapter))]))]));
    });
    assert!(t.wait(|| t.manager.devices().len() == 2));
    t.manager.object(&second_device).unwrap().connect_to_device();
    assert!(t.wait(|| t.manager.object(&second_device).unwrap().connected()));
    assert!(!t.manager.object(DEVICE).unwrap().connected());
}

#[test]
fn media_commands_reach_the_player() {
    let Some(t) = setup() else { return };
    let player = format!("{DEVICE}/player0");
    t.server.act(|context| add(context, &player, &interfaces(&[("org.bluez.MediaPlayer1", values(&[("Status", s("paused")), ("Device", o(DEVICE)), ("Name", s("Music"))]))])));
    assert!(t.wait(|| t.manager.object(&player).is_some()));
    t.server.method("org.bluez.MediaPlayer1", "Play", |_, _| Answer::Reply(vec![]));
    let entry = t.manager.object(DEVICE).unwrap();
    entry.media_command("Play");
    assert!(t.wait(|| count(&t.server, "Play") == 1));
    assert_eq!(t.server.last("Play").unwrap().path, player);
    // Not a command a player takes.
    entry.media_command("Eject");
    t.server.act(|context| remove(context, &player, &["org.bluez.MediaPlayer1"]));
    assert!(t.wait(|| t.manager.object(&player).is_none()));
    entry.media_command("Play");
    assert!(t.wait(|| t.manager.error_text() == "This device has no media player."));
}

#[test]
fn settings_go_to_the_right_interface() {
    let Some(t) = setup() else { return };
    let adapter = t.manager.object(ADAPTER).unwrap();
    adapter.set_name("Laptop");
    adapter.set_discoverable(true);
    let device = t.manager.object(DEVICE).unwrap();
    device.set_blocked(true);
    device.set_trusted(true);
    assert!(t.wait(|| device.trusted() && device.blocked() && adapter.discoverable() && adapter.name() == "Laptop"));
    let sets: BTreeMap<String, String> = t
        .server
        .calls()
        .iter()
        .filter(|call| call.member == "Set")
        .map(|call| (call.argument::<String>(1).unwrap(), call.argument::<String>(0).unwrap()))
        .collect();
    assert_eq!(sets["Alias"], ADAPTER_INTERFACE);
    assert_eq!(sets["Discoverable"], ADAPTER_INTERFACE);
    assert_eq!(sets["Blocked"], DEVICE_INTERFACE);
    assert_eq!(sets["Trusted"], DEVICE_INTERFACE);
}
