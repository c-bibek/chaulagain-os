// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The batteries, the power supply and the battery warnings, against a
//! UPower and a notification server of the test's own, on a bus of its own
//! that stands in for both the system and the session bus.

mod support;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use danphe_base::EventLoop;
use danphe_services::battery::{BatteryWarning, PowerSupply, level};
use danphe_services::bus::Bus;
use zbus::object_server::SignalEmitter;
use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value};
use zbus::{fdo, interface};

use support::*;

const DEVICES: &str = "/org/freedesktop/UPower/devices/";
const DISPLAY_DEVICE: &str = "/org/freedesktop/UPower/devices/DisplayDevice";
const DEVICE_INTERFACE: &str = "org.freedesktop.UPower.Device";

#[derive(Clone, Debug, PartialEq)]
struct Notice {
    replaces_id: u32,
    summary: String,
    body: String,
    urgency: i32,
}

#[derive(Default)]
struct State {
    critical_action: String,
    warning_level: u32,
    percentage: f64,
    time_to_empty: i64,
    display_state: u32,
    notices: Vec<Notice>,
    closed: Vec<u32>,
    failures: i32,
    // Devices by name: type, power supply, charge limit.
    devices: std::collections::BTreeMap<String, (u32, bool, bool)>,
}

type Shared = Arc<Mutex<State>>;

struct UPower {
    state: Shared,
}

// Its members take and give exactly what UPower's do on the laptop:
// `stand_ins_take_what_the_real_services_take`.
#[interface(name = "org.freedesktop.UPower")]
impl UPower {
    #[zbus(name = "GetCriticalAction")]
    fn get_critical_action(&self) -> String {
        self.state.lock().unwrap().critical_action.clone()
    }

    #[zbus(name = "EnumerateDevices")]
    fn enumerate_devices(&self) -> Vec<OwnedObjectPath> {
        let state = self.state.lock().unwrap();
        state.devices.keys().map(|name| OwnedObjectPath::try_from(format!("{DEVICES}{name}")).unwrap()).collect()
    }

    #[zbus(property, name = "OnBattery")]
    fn on_battery(&self) -> bool {
        true
    }

    #[zbus(signal, name = "DeviceAdded")]
    async fn device_added(emitter: &SignalEmitter<'_>, device: OwnedObjectPath) -> zbus::Result<()>;

    #[zbus(signal, name = "DeviceRemoved")]
    async fn device_removed(emitter: &SignalEmitter<'_>, device: OwnedObjectPath) -> zbus::Result<()>;
}

struct DisplayDevice {
    state: Shared,
}

#[interface(name = "org.freedesktop.UPower.Device")]
impl DisplayDevice {
    #[zbus(property, name = "WarningLevel")]
    fn warning_level(&self) -> u32 {
        self.state.lock().unwrap().warning_level
    }

    #[zbus(property, name = "Percentage")]
    fn percentage(&self) -> f64 {
        self.state.lock().unwrap().percentage
    }

    #[zbus(property, name = "TimeToEmpty")]
    fn time_to_empty(&self) -> i64 {
        self.state.lock().unwrap().time_to_empty
    }

    #[zbus(property, name = "TimeToFull")]
    fn time_to_full(&self) -> i64 {
        0
    }

    #[zbus(property, name = "State")]
    fn state(&self) -> u32 {
        self.state.lock().unwrap().display_state
    }

    #[zbus(property, name = "ChargeThresholdEnabled")]
    fn charge_threshold_enabled(&self) -> bool {
        false
    }
}

struct Device {
    state: Shared,
    name: String,
}

#[interface(name = "org.freedesktop.UPower.Device")]
impl Device {
    #[zbus(property, name = "Type")]
    fn kind(&self) -> u32 {
        self.state.lock().unwrap().devices.get(&self.name).map(|device| device.0).unwrap_or(0)
    }

    #[zbus(property, name = "PowerSupply")]
    fn power_supply(&self) -> bool {
        self.state.lock().unwrap().devices.get(&self.name).is_some_and(|device| device.1)
    }

    #[zbus(property, name = "ChargeThresholdEnabled")]
    fn charge_threshold_enabled(&self) -> bool {
        self.state.lock().unwrap().devices.get(&self.name).is_some_and(|device| device.2)
    }
}

struct Notifications {
    state: Shared,
}

#[interface(name = "org.freedesktop.Notifications")]
impl Notifications {
    #[allow(clippy::too_many_arguments)]
    #[zbus(name = "Notify")]
    fn notify(
        &self,
        app_name: String,
        replaces_id: u32,
        app_icon: String,
        summary: String,
        body: String,
        actions: Vec<String>,
        hints: HashMap<String, OwnedValue>,
        expire_timeout: i32,
    ) -> fdo::Result<u32> {
        let _ = (app_name, app_icon, actions, expire_timeout);
        let mut state = self.state.lock().unwrap();
        if state.failures > 0 {
            state.failures -= 1;
            return Err(fdo::Error::ServiceUnknown("No server yet".into()));
        }
        let urgency = hints.get("urgency").and_then(|value| u8::try_from(value).ok()).map_or(-1, i32::from);
        state.notices.push(Notice { replaces_id, summary, body, urgency });
        Ok(if replaces_id != 0 { replaces_id } else { state.notices.len() as u32 })
    }

    #[zbus(name = "CloseNotification")]
    fn close_notification(&self, id: u32) {
        self.state.lock().unwrap().closed.push(id);
    }

    #[zbus(signal, name = "NotificationClosed")]
    async fn notification_closed(emitter: &SignalEmitter<'_>, id: u32, reason: u32) -> zbus::Result<()>;

    #[zbus(signal, name = "ActionInvoked")]
    async fn action_invoked(emitter: &SignalEmitter<'_>, id: u32, action_key: String) -> zbus::Result<()>;
}

struct Fixture {
    _guard: std::sync::MutexGuard<'static, ()>,
    _directory: tempfile::TempDir,
    _bus: TestBus,
    fakes: zbus::blocking::Connection,
    reader: zbus::blocking::Connection,
    state: Shared,
    event_loop: EventLoop,
    services: Bus,
    settings_path: String,
}

impl Fixture {
    fn new(prepare: impl FnOnce(&mut State)) -> Option<Fixture> {
        let guard = serial();
        let directory = tempfile::tempdir().unwrap();
        let Some(bus) = TestBus::start(directory.path()) else {
            eprintln!("skipped: no dbus-daemon to run a bus");
            return None;
        };
        let mut state = State { critical_action: "PowerOff".into(), warning_level: level::NONE, percentage: 80.0, ..State::default() };
        state.display_state = 2;
        state.devices.insert("battery_BAT1".into(), (2, true, false));
        state.devices.insert("battery_BAT0".into(), (2, true, false));
        state.devices.insert("mouse_hid".into(), (5, false, false));
        // A peripheral reporting itself as a battery, which the display
        // device leaves out.
        state.devices.insert("battery_hidpp".into(), (2, false, false));
        prepare(&mut state);
        let state = Arc::new(Mutex::new(state));

        let fakes = bus.connect();
        {
            let server = fakes.object_server();
            server.at("/org/freedesktop/UPower", UPower { state: state.clone() }).unwrap();
            server.at(DISPLAY_DEVICE, DisplayDevice { state: state.clone() }).unwrap();
            server.at("/org/freedesktop/Notifications", Notifications { state: state.clone() }).unwrap();
            let names: Vec<String> = state.lock().unwrap().devices.keys().cloned().collect();
            for name in names {
                server.at(format!("{DEVICES}{name}"), Device { state: state.clone(), name }).unwrap();
            }
        }
        fakes.request_name("org.freedesktop.UPower").unwrap();
        fakes.request_name("org.freedesktop.Notifications").unwrap();

        let event_loop = EventLoop::new().unwrap();
        let services = bus.services(&event_loop);
        let reader = bus.connect();
        let settings_path = directory.path().join("services.conf").to_string_lossy().into_owned();
        Some(Fixture { _guard: guard, _directory: directory, _bus: bus, fakes, reader, state, event_loop, services, settings_path })
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap()
    }

    fn emit_display_changes(&self, changes: HashMap<&str, Value<'_>>) {
        self.fakes
            .emit_signal(
                None::<&str>,
                DISPLAY_DEVICE,
                "org.freedesktop.DBus.Properties",
                "PropertiesChanged",
                &(DEVICE_INTERFACE, changes, Vec::<String>::new()),
            )
            .unwrap();
    }

    fn change(&self, warning_level: u32, percentage: f64, time: i64) {
        {
            let mut state = self.state();
            state.warning_level = warning_level;
            state.percentage = percentage;
            state.time_to_empty = time;
        }
        let mut changes = HashMap::new();
        changes.insert("WarningLevel", Value::from(warning_level));
        changes.insert("Percentage", Value::from(percentage));
        changes.insert("TimeToEmpty", Value::from(time));
        self.emit_display_changes(changes);
    }

    fn change_display(&self, state: u32, percentage: f64) {
        {
            let mut shared = self.state();
            shared.display_state = state;
            shared.percentage = percentage;
        }
        let mut changes = HashMap::new();
        changes.insert("State", Value::from(state));
        changes.insert("Percentage", Value::from(percentage));
        self.emit_display_changes(changes);
    }

    fn dismiss(&self, id: u32) {
        self.fakes
            .emit_signal(
                None::<&str>,
                "/org/freedesktop/Notifications",
                "org.freedesktop.Notifications",
                "NotificationClosed",
                &(id, 2u32),
            )
            .unwrap();
    }

    fn notices(&self) -> Vec<Notice> {
        self.state().notices.clone()
    }

    fn notices_reach(&self, count: usize) -> bool {
        wait_for(&self.event_loop, || self.state().notices.len() == count)
    }

    fn settle(&self) {
        settle(&self.event_loop, Duration::from_millis(150));
    }

    fn warning(&self) -> std::rc::Rc<BatteryWarning> {
        // UPower is on the system bus, which the test's bus stands in for.
        BatteryWarning::new(Some(self.services.clone()), Some(self.services.clone()))
    }

    fn supply(&self) -> std::rc::Rc<PowerSupply> {
        let settings = danphe_services::settings::open(&self.settings_path);
        PowerSupply::new(Some(self.services.clone()), Some(self.services.clone()), settings)
    }

    fn add_device(&self, name: &str, kind: u32, power_supply: bool) {
        self.state().devices.insert(name.into(), (kind, power_supply, false));
        let path = format!("{DEVICES}{name}");
        self.fakes.object_server().at(path.as_str(), Device { state: self.state.clone(), name: name.into() }).unwrap();
        let path = OwnedObjectPath::try_from(path).unwrap();
        self.fakes
            .emit_signal(None::<&str>, "/org/freedesktop/UPower", "org.freedesktop.UPower", "DeviceAdded", &(path,))
            .unwrap();
    }

    fn remove_device(&self, name: &str) {
        self.state().devices.remove(name);
        let path = OwnedObjectPath::try_from(format!("{DEVICES}{name}")).unwrap();
        self.fakes
            .emit_signal(None::<&str>, "/org/freedesktop/UPower", "org.freedesktop.UPower", "DeviceRemoved", &(path,))
            .unwrap();
    }

    fn enable_threshold(&self, name: &str) {
        if let Some(device) = self.state().devices.get_mut(name) {
            device.2 = true;
        }
        let mut changes = HashMap::new();
        changes.insert("ChargeThresholdEnabled", Value::from(true));
        self.fakes
            .emit_signal(
                None::<&str>,
                format!("{DEVICES}{name}").as_str(),
                "org.freedesktop.DBus.Properties",
                "PropertiesChanged",
                &(DEVICE_INTERFACE, changes, Vec::<String>::new()),
            )
            .unwrap();
    }

    // The published battery's properties, read over a connection of their own.
    fn published(&self) -> HashMap<String, OwnedValue> {
        let reader = self.reader.clone();
        let service = self.services.unique_name();
        let call = call_in_thread(move || {
            reader
                .call_method(
                    Some(service.as_str()),
                    "/org/danphe/Services/Battery",
                    Some("org.freedesktop.DBus.Properties"),
                    "GetAll",
                    &("org.danphe.Services.Battery",),
                )
                .ok()
                .and_then(|reply| reply.body().deserialize::<HashMap<String, OwnedValue>>().ok())
                .unwrap_or_default()
        });
        answer(&self.event_loop, call)
    }

    fn batteries(&self) -> Vec<String> {
        let properties = self.published();
        let Some(value) = properties.get("batteries") else { return Vec::new() };
        let paths: Vec<OwnedObjectPath> = value.try_clone().ok().and_then(|value| Vec::try_from(value).ok()).unwrap_or_default();
        paths.into_iter().map(|path| path.as_str().to_owned()).collect()
    }

    fn status_string(&self) -> String {
        self.published().get("statusString").and_then(|value| value.try_clone().ok()).and_then(|v| String::try_from(v).ok()).unwrap_or_default()
    }

    fn charge_percent(&self) -> i32 {
        self.published().get("chargePercent").and_then(|value| i32::try_from(value).ok()).unwrap_or(-1)
    }
}

fn device(name: &str) -> String {
    format!("{DEVICES}{name}")
}

#[test]
fn escalates_in_one_notification() {
    let Some(fixture) = Fixture::new(|_| {}) else { return };
    let _warning = fixture.warning();
    fixture.settle();
    assert!(fixture.notices().is_empty());

    fixture.change(level::LOW, 20.0, 65 * 60);
    assert!(fixture.notices_reach(1));
    let notice = &fixture.notices()[0];
    assert_eq!(notice.replaces_id, 0);
    assert_eq!(notice.summary, "Low Battery");
    assert_eq!(notice.body, "20% of battery remaining (1h 5m).");
    assert_eq!(notice.urgency, 1);

    fixture.change(level::LOW, 19.0, 62 * 60);
    fixture.settle();
    assert_eq!(fixture.notices().len(), 1);

    fixture.change(level::CRITICAL, 5.0, 0);
    assert!(fixture.notices_reach(2));
    let notice = &fixture.notices()[1];
    assert_eq!(notice.replaces_id, 1);
    assert_eq!(notice.summary, "Battery Critically Low");
    assert!(notice.body.contains("will shut down"));
    assert_eq!(notice.urgency, 2);

    fixture.change(level::ACTION, 2.0, 0);
    assert!(fixture.notices_reach(3));
    let notice = &fixture.notices()[2];
    assert_eq!(notice.replaces_id, 1);
    assert_eq!(notice.summary, "Battery Empty");
    assert!(notice.body.contains("about to shut down"));
    assert_eq!(notice.urgency, 2);
}

#[test]
fn unknown_time_leaves_it_out() {
    let Some(fixture) = Fixture::new(|_| {}) else { return };
    let _warning = fixture.warning();
    fixture.change(level::LOW, 18.0, 0);
    assert!(fixture.notices_reach(1));
    assert_eq!(fixture.notices()[0].body, "18% of battery remaining.");
}

#[test]
fn power_closes_the_warning() {
    let Some(fixture) = Fixture::new(|_| {}) else { return };
    let _warning = fixture.warning();
    fixture.change(level::CRITICAL, 4.0, 0);
    assert!(fixture.notices_reach(1));

    fixture.change(level::NONE, 4.0, 0);
    assert!(wait_for(&fixture.event_loop, || fixture.state().closed == [1]));

    // The next discharge warns again from the start.
    fixture.change(level::LOW, 15.0, 0);
    assert!(fixture.notices_reach(2));
    assert_eq!(fixture.notices()[1].replaces_id, 0);
    assert_eq!(fixture.notices()[1].summary, "Low Battery");
}

#[test]
fn a_dismissed_warning_stays_dismissed() {
    let Some(fixture) = Fixture::new(|_| {}) else { return };
    let _warning = fixture.warning();
    fixture.change(level::LOW, 20.0, 0);
    assert!(fixture.notices_reach(1));

    fixture.dismiss(1);
    fixture.change(level::LOW, 12.0, 0);
    fixture.settle();
    assert_eq!(fixture.notices().len(), 1);

    fixture.change(level::CRITICAL, 5.0, 0);
    assert!(fixture.notices_reach(2));
    assert_eq!(fixture.notices()[1].replaces_id, 0);

    fixture.change(level::NONE, 5.0, 0);
    assert!(wait_for(&fixture.event_loop, || fixture.state().closed == [2]));
}

#[test]
fn starts_at_the_current_level() {
    let Some(fixture) = Fixture::new(|state| {
        state.warning_level = level::CRITICAL;
        state.percentage = 4.0;
    }) else {
        return;
    };
    let _warning = fixture.warning();
    assert!(fixture.notices_reach(1));
    assert_eq!(fixture.notices()[0].summary, "Battery Critically Low");
    fixture.settle();
    assert_eq!(fixture.notices().len(), 1);
}

#[test]
fn names_the_critical_action() {
    let cases = [
        ("Hibernate", "will hibernate", "about to hibernate"),
        ("HybridSleep", "will hibernate", "about to hibernate"),
        ("Suspend", "will go to sleep", "about to go to sleep"),
        ("Ignore", "Connect to power soon.", "Connect to power now."),
    ];
    for (action, critical, empty) in cases {
        let Some(fixture) = Fixture::new(|state| state.critical_action = action.into()) else { return };
        let _warning = fixture.warning();
        fixture.change(level::CRITICAL, 5.0, 0);
        assert!(fixture.notices_reach(1));
        assert!(fixture.notices()[0].body.contains(critical), "{}", fixture.notices()[0].body);
        fixture.change(level::ACTION, 2.0, 0);
        assert!(fixture.notices_reach(2));
        assert!(fixture.notices()[1].body.contains(empty), "{}", fixture.notices()[1].body);
    }
}

#[test]
fn retries_once_the_server_answers() {
    let Some(fixture) = Fixture::new(|state| state.failures = 1) else { return };
    let _warning = fixture.warning();
    fixture.change(level::LOW, 20.0, 0);
    fixture.settle();
    assert!(fixture.notices().is_empty());

    fixture.change(level::LOW, 19.0, 0);
    assert!(fixture.notices_reach(1));
    assert_eq!(fixture.notices()[0].summary, "Low Battery");
}

#[test]
fn publishes_the_batteries_together() {
    let Some(fixture) = Fixture::new(|state| state.percentage = 57.4) else { return };
    let _supply = fixture.supply();
    assert!(wait_for(&fixture.event_loop, || fixture.batteries() == [device("battery_BAT0"), device("battery_BAT1")]));
    assert_eq!(fixture.charge_percent(), 57);

    fixture.change_display(2, 55.6);
    assert!(wait_for(&fixture.event_loop, || fixture.charge_percent() == 56));
}

#[test]
fn any_battery_holding_the_limit_pauses_charging() {
    let Some(fixture) = Fixture::new(|state| state.percentage = 57.4) else { return };
    let _supply = fixture.supply();
    assert!(wait_for(&fixture.event_loop, || fixture.batteries().len() == 2));

    // UPower's pending-charge.
    fixture.change_display(5, 79.6);
    assert!(wait_for(&fixture.event_loop, || fixture.status_string() == "Not charging"));

    fixture.enable_threshold("battery_BAT1");
    assert!(wait_for(&fixture.event_loop, || fixture.status_string() == "Charging paused at 80%"));
}

#[test]
fn follows_batteries_coming_and_going() {
    let Some(fixture) = Fixture::new(|state| state.percentage = 57.4) else { return };
    let _supply = fixture.supply();
    assert!(wait_for(&fixture.event_loop, || fixture.batteries().len() == 2));

    fixture.remove_device("battery_BAT1");
    assert!(wait_for(&fixture.event_loop, || fixture.batteries() == [device("battery_BAT0")]));

    fixture.add_device("battery_BAT2", 2, true);
    fixture.add_device("keyboard_hid", 6, false);
    assert!(wait_for(&fixture.event_loop, || fixture.batteries() == [device("battery_BAT0"), device("battery_BAT2")]));

    // Without a battery nothing is published.
    fixture.remove_device("battery_BAT0");
    fixture.remove_device("battery_BAT2");
    assert!(wait_for(&fixture.event_loop, || fixture.published().is_empty()));
}

#[test]
fn follows_upower_restarting() {
    let Some(fixture) = Fixture::new(|state| state.percentage = 57.4) else { return };
    fixture.fakes.release_name("org.freedesktop.UPower").unwrap();
    let supply = fixture.supply();
    settle(&fixture.event_loop, Duration::from_millis(200));
    assert!(fixture.published().is_empty());

    fixture.fakes.request_name("org.freedesktop.UPower").unwrap();
    assert!(wait_for(&fixture.event_loop, || fixture.batteries().len() == 2));
    assert!(supply.on_battery());

    fixture.fakes.release_name("org.freedesktop.UPower").unwrap();
    assert!(wait_for(&fixture.event_loop, || fixture.published().is_empty()));

    fixture.state().devices.remove("battery_BAT1");
    fixture.fakes.request_name("org.freedesktop.UPower").unwrap();
    assert!(wait_for(&fixture.event_loop, || fixture.batteries() == [device("battery_BAT0")]));
    assert_eq!(fixture.charge_percent(), 57);
}

#[test]
fn the_published_interface_is_what_clients_read() {
    let Some(fixture) = Fixture::new(|_| {}) else { return };
    let _supply = fixture.supply();
    assert!(wait_for(&fixture.event_loop, || fixture.batteries().len() == 2));
    let reader = fixture.reader.clone();
    let service = fixture.services.unique_name();
    let xml = answer(&fixture.event_loop, call_in_thread(move || introspect(&reader, &service, "/org/danphe/Services/Battery")));
    let interface = "org.danphe.Services.Battery";
    // As the installed program has it on the laptop.
    assert_eq!(method_signature(&xml, interface, "refresh"), Some((String::new(), String::new())));
    for (name, kind) in [
        ("batteries", "ao"),
        ("chargePercent", "i"),
        ("chargeState", "i"),
        ("lastChargedPercent", "i"),
        ("lastChargedSecs", "x"),
        ("lastChargedTime", "s"),
        ("remainingTime", "x"),
        ("statusString", "s"),
    ] {
        assert_eq!(property_signature(&xml, interface, name), Some((kind.into(), "read".into())), "{name}");
    }
    for (name, kind) in [
        ("batteriesChanged", ""),
        ("chargePercentChanged", "i"),
        ("chargeStateChanged", "i"),
        ("lastChargedPercentChanged", ""),
        ("lastChargedSecsChanged", ""),
        ("remainingTimeChanged", "x"),
    ] {
        assert_eq!(signal_signature(&xml, interface, name), Some(kind.into()), "{name}");
    }
    assert_eq!(members(&xml, interface, "method"), ["refresh"]);
}

#[test]
fn stand_ins_take_what_the_real_services_take() {
    let Some(fixture) = Fixture::new(|_| {}) else { return };
    let xml = introspect(&fixture.reader, "org.freedesktop.UPower", "/org/freedesktop/UPower");
    // Read on the laptop with busctl introspect: UPower 1.90.
    assert_eq!(method_signature(&xml, "org.freedesktop.UPower", "EnumerateDevices"), Some(("".into(), "ao".into())));
    assert_eq!(method_signature(&xml, "org.freedesktop.UPower", "GetCriticalAction"), Some(("".into(), "s".into())));
    assert_eq!(signal_signature(&xml, "org.freedesktop.UPower", "DeviceAdded"), Some("o".into()));
    assert_eq!(signal_signature(&xml, "org.freedesktop.UPower", "DeviceRemoved"), Some("o".into()));
    assert_eq!(property_signature(&xml, "org.freedesktop.UPower", "OnBattery"), Some(("b".into(), "read".into())));
    let xml = introspect(&fixture.reader, "org.freedesktop.UPower", DISPLAY_DEVICE);
    for (name, kind) in [
        ("WarningLevel", "u"),
        ("Percentage", "d"),
        ("TimeToEmpty", "x"),
        ("TimeToFull", "x"),
        ("State", "u"),
        ("ChargeThresholdEnabled", "b"),
    ] {
        assert_eq!(property_signature(&xml, DEVICE_INTERFACE, name), Some((kind.into(), "read".into())), "{name}");
    }
    let xml = introspect(&fixture.reader, "org.freedesktop.UPower", &device("battery_BAT0"));
    assert_eq!(property_signature(&xml, DEVICE_INTERFACE, "Type"), Some(("u".into(), "read".into())));
    assert_eq!(property_signature(&xml, DEVICE_INTERFACE, "PowerSupply"), Some(("b".into(), "read".into())));
    let xml = introspect(&fixture.reader, "org.freedesktop.Notifications", "/org/freedesktop/Notifications");
    let notifications = "org.freedesktop.Notifications";
    assert_eq!(method_signature(&xml, notifications, "Notify"), Some(("susssasa{sv}i".into(), "u".into())));
    assert_eq!(method_signature(&xml, notifications, "CloseNotification"), Some(("u".into(), "".into())));
    assert_eq!(signal_signature(&xml, notifications, "NotificationClosed"), Some("uu".into()));
    assert_eq!(signal_signature(&xml, notifications, "ActionInvoked"), Some("us".into()));
}
