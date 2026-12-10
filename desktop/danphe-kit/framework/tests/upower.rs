// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The battery clients against stand-ins for UPower and danphe-services'
//! battery.

#![cfg(feature = "upower")]

mod support;

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use danphe_base::EventLoop;
use danphe_framework::bus::Error;
use danphe_framework::upower::{BatteryStatus, Device, HistorySample, HistoryType};
use danphe_framework::variant::{self, VariantMap};
use support::{Answer, Refusal, StandIn, TestBus, run_for, wait_for};
use zbus::zvariant::{OwnedValue, Value};

const DEVICE_PATH: &str = "/org/freedesktop/UPower/devices/battery_BAT0";
const DEVICE: &str = "org.freedesktop.UPower.Device";
const UPOWER: &str = "org.freedesktop.UPower";
const BATTERY: &str = "org.danphe.Services.Battery";
const BATTERY_PATH: &str = "/org/danphe/Services/Battery";
const DISPLAY_PATH: &str = "/org/freedesktop/UPower/devices/DisplayDevice";

fn device_values(native: &str, kind: u32, present: bool, percentage: f64) -> VariantMap {
    let mut values = VariantMap::new();
    values.insert("NativePath".into(), variant::string(native));
    values.insert("Type".into(), OwnedValue::from(kind));
    values.insert("IsPresent".into(), OwnedValue::from(present));
    values.insert("Percentage".into(), OwnedValue::from(percentage));
    values.insert("State".into(), OwnedValue::from(2u32));
    values
}

// danphe-services' battery and UPower on one connection, as in the C++ tests.
fn services(bus: &TestBus, battery: bool) -> StandIn {
    let services = StandIn::new(bus);
    services.declare_real(&[UPOWER, DEVICE, BATTERY]);
    services.with(|state| {
        if battery {
            let values = state.objects.entry(BATTERY_PATH.into()).or_default().entry(BATTERY.into()).or_default();
            values.insert("chargeState".into(), OwnedValue::from(2i32));
            values.insert("chargePercent".into(), OwnedValue::from(64i32));
            values.insert("statusString".into(), variant::string("Discharging"));
            values.insert("lastChargedPercent".into(), OwnedValue::from(100i32));
            values.insert("lastChargedSecs".into(), OwnedValue::from(1_700_000_000i64));
            values.insert("batteries".into(), variant::object_path_list(&[DEVICE_PATH.into()]));
        }
        let upower = state.objects.entry("/org/freedesktop/UPower".into()).or_default().entry(UPOWER.into()).or_default();
        upower.insert("OnBattery".into(), OwnedValue::from(false));
        let mut device = device_values("BAT0", 2, true, 64.0);
        device.insert("ChargeThresholdSupported".into(), OwnedValue::from(true));
        device.insert("ChargeThresholdEnabled".into(), OwnedValue::from(false));
        device.insert("ChargeStartThreshold".into(), OwnedValue::from(70u32));
        device.insert("ChargeEndThreshold".into(), OwnedValue::from(90u32));
        state.objects.entry(DEVICE_PATH.into()).or_default().insert(DEVICE.into(), device);
        state.objects.entry(DISPLAY_PATH.into()).or_default().insert(
            DEVICE.into(),
            device_values("", if battery { 2 } else { 0 }, battery, 41.6),
        );
    });
    services.method(BATTERY, "refresh", |context, _| {
        let refreshes = context.state.values.get("refreshes").and_then(|v| variant::get::<u32>(v)).unwrap_or(0);
        context.state.values.insert("refreshes".into(), OwnedValue::from(refreshes + 1));
        Answer::Reply(vec![])
    });
    services.method(DEVICE, "EnableChargeThreshold", |context, call| {
        let enabled = call.argument::<bool>(0).unwrap();
        context.state.flags.insert("interactive".into(), call.interactive);
        let current = context.state.property(&call.path, DEVICE, "ChargeThresholdEnabled").and_then(|v| variant::get::<bool>(&v));
        if current == Some(enabled) {
            return Answer::Error(Refusal::new("org.freedesktop.UPower.GeneralError", "Unchanged"));
        }
        context.set(&call.path, DEVICE, "ChargeThresholdEnabled", OwnedValue::from(enabled));
        Answer::Reply(vec![])
    });
    services.method(DEVICE, "GetHistory", |_, _| {
        // Newest first, as UPower returns them.
        let samples = vec![(300u32, 80.5f64, 1u32), (200, 70.0, 2), (100, 75.0, 2)];
        Answer::Reply(vec![Value::from(samples).try_to_owned().unwrap()])
    });
    assert!(services.serve("org.danphe.Services"));
    assert!(services.serve(UPOWER));
    services
}

fn refreshes(services: &StandIn) -> u32 {
    services.with(|state| state.values.get("refreshes").and_then(|v| variant::get::<u32>(v)).unwrap_or(0))
}

#[test]
fn ready_without_a_battery() {
    let event_loop = EventLoop::new().unwrap();
    let Some(bus) = TestBus::start() else { return };
    let _services = services(&bus, false);
    let client = bus.client();
    let status = BatteryStatus::with_buses(Some(&client), Some(&client));
    assert!(wait_for(&event_loop, || status.is_ready()));
    assert!(!status.is_available());
    assert_eq!(status.charge_percent(), 0);
}

#[test]
fn battery_status_reads_and_follows_the_service() {
    let event_loop = EventLoop::new().unwrap();
    let Some(bus) = TestBus::start() else { return };
    let services = services(&bus, true);
    let client = bus.client();
    let status = BatteryStatus::with_buses(Some(&client), Some(&client));
    let available = Rc::new(Cell::new(0));
    let a = available.clone();
    let _available = status.available_changed.connect(move |_| a.set(a.get() + 1));
    assert!(wait_for(&event_loop, || status.is_ready()));
    assert!(status.is_available());
    assert_eq!(available.get(), 1);
    assert_eq!(status.charge_state(), 2);
    assert_eq!(status.charge_percent(), 64);
    assert_eq!(status.status_string(), "Discharging");
    assert_eq!(status.last_charged_percent(), 100);
    assert_eq!(status.last_charged_secs(), 1_700_000_000);
    assert_eq!(status.batteries(), vec![DEVICE_PATH.to_owned()]);

    // A change signal is only a cue: the values come from a fresh read.
    let percent = Rc::new(Cell::new(0));
    let p = percent.clone();
    let _percent = status.charge_percent_changed.connect(move |_| p.set(p.get() + 1));
    services.act(|context| {
        context.state.objects.get_mut(BATTERY_PATH).unwrap().get_mut(BATTERY).unwrap().insert("chargePercent".into(), OwnedValue::from(65i32));
        context.emit(BATTERY_PATH, BATTERY, "chargePercentChanged", vec![OwnedValue::from(0i32)]);
    });
    assert!(wait_for(&event_loop, || status.charge_percent() == 65));
    assert_eq!(percent.get(), 1);

    let batteries = Rc::new(Cell::new(0));
    let b = batteries.clone();
    let _batteries = status.batteries_changed.connect(move |_| b.set(b.get() + 1));
    services.act(|context| {
        context.state.objects.get_mut(BATTERY_PATH).unwrap().get_mut(BATTERY).unwrap().insert(
            "batteries".into(),
            variant::object_path_list(&[DEVICE_PATH.into(), "/org/freedesktop/UPower/devices/battery_BAT1".into()]),
        );
        context.emit(BATTERY_PATH, BATTERY, "batteriesChanged", vec![]);
    });
    assert!(wait_for(&event_loop, || status.batteries().len() == 2));
    assert_eq!(status.batteries()[1], "/org/freedesktop/UPower/devices/battery_BAT1");
    assert_eq!(batteries.get(), 1);

    status.refresh();
    assert!(wait_for(&event_loop, || refreshes(&services) == 1));
}

#[test]
fn the_power_source_follows_upower() {
    let event_loop = EventLoop::new().unwrap();
    let Some(bus) = TestBus::start() else { return };
    let services = services(&bus, true);
    let client = bus.client();
    let status = BatteryStatus::with_buses(Some(&client), Some(&client));
    assert!(wait_for(&event_loop, || status.is_ready()));
    assert!(!status.on_battery());
    let changes = Rc::new(Cell::new(0));
    let c = changes.clone();
    let _subscription = status.on_battery_changed.connect(move |_| c.set(c.get() + 1));
    services.set("/org/freedesktop/UPower", UPOWER, "OnBattery", OwnedValue::from(true));
    assert!(wait_for(&event_loop, || status.on_battery()));
    assert_eq!(changes.get(), 1);
    // The service's figures depend on the power source, so it reads again.
    assert!(wait_for(&event_loop, || refreshes(&services) == 1));
}

#[test]
fn without_a_session_bus_the_display_device_is_read() {
    let event_loop = EventLoop::new().unwrap();
    let Some(bus) = TestBus::start() else { return };
    let services = services(&bus, true);
    let client = bus.client();
    let status = BatteryStatus::with_buses(None, Some(&client));
    assert!(wait_for(&event_loop, || status.is_ready()));
    assert!(status.is_available());
    assert_eq!(status.charge_percent(), 42);
    assert_eq!(status.status_string(), "");

    let percent = Rc::new(Cell::new(0));
    let p = percent.clone();
    let _subscription = status.charge_percent_changed.connect(move |_| p.set(p.get() + 1));
    services.set(DISPLAY_PATH, DEVICE, "Percentage", OwnedValue::from(80.2f64));
    assert!(wait_for(&event_loop, || status.charge_percent() == 80));
    assert_eq!(percent.get(), 1);

    // Nothing asks a service that is not there.
    status.refresh();
    run_for(&event_loop, Duration::from_millis(50));
    assert_eq!(refreshes(&services), 0);
}

#[test]
fn without_a_session_bus_or_a_battery_nothing_is_available() {
    let event_loop = EventLoop::new().unwrap();
    let Some(bus) = TestBus::start() else { return };
    let _services = services(&bus, false);
    let client = bus.client();
    let status = BatteryStatus::with_buses(None, Some(&client));
    assert!(wait_for(&event_loop, || status.is_ready()));
    assert!(!status.is_available());
}

#[test]
fn shared_status_is_one_while_held() {
    let _event_loop = EventLoop::new().unwrap();
    let first = BatteryStatus::shared();
    let second = BatteryStatus::shared();
    assert!(Rc::ptr_eq(&first, &second));
    let held = Rc::downgrade(&first);
    drop(first);
    drop(second);
    assert!(held.upgrade().is_none());
    let _again = BatteryStatus::shared();
}

#[test]
fn device_reads_its_charge_limit() {
    let event_loop = EventLoop::new().unwrap();
    let Some(bus) = TestBus::start() else { return };
    let _services = services(&bus, true);
    let device = Device::with_bus(DEVICE_PATH, Some(&bus.client()));
    let changes = Rc::new(Cell::new(0));
    let c = changes.clone();
    let _subscription = device.properties_changed.connect(move |_| c.set(c.get() + 1));
    assert!(wait_for(&event_loop, || device.is_ready()));
    assert_eq!(changes.get(), 1);
    assert_eq!(device.native_path(), "BAT0");
    assert!(device.charge_threshold_supported());
    assert!(!device.charge_threshold_enabled());
    assert_eq!(device.charge_start_threshold(), 70);
    assert_eq!(device.charge_end_threshold(), 90);
}

#[test]
fn enabling_the_charge_limit_may_ask_and_announces_it() {
    let event_loop = EventLoop::new().unwrap();
    let Some(bus) = TestBus::start() else { return };
    let services = services(&bus, true);
    let device = Device::with_bus(DEVICE_PATH, Some(&bus.client()));
    assert!(wait_for(&event_loop, || device.is_ready()));
    let answer: Rc<RefCell<Option<Error>>> = Rc::new(RefCell::new(None));
    let a = answer.clone();
    device.enable_charge_threshold(true, move |error| *a.borrow_mut() = Some(error.clone()));
    assert!(wait_for(&event_loop, || answer.borrow().is_some()));
    assert!(!answer.borrow().as_ref().unwrap().is_set());
    assert!(services.with(|state| state.flag("interactive")));
    assert!(wait_for(&event_loop, || device.charge_threshold_enabled()));

    // A refusal comes back as an error.
    *answer.borrow_mut() = None;
    let a = answer.clone();
    device.enable_charge_threshold(true, move |error| *a.borrow_mut() = Some(error.clone()));
    assert!(wait_for(&event_loop, || answer.borrow().is_some()));
    assert!(answer.borrow().as_ref().unwrap().is_set());
}

#[test]
fn history_comes_back_as_samples() {
    let event_loop = EventLoop::new().unwrap();
    let Some(bus) = TestBus::start() else { return };
    let services = services(&bus, true);
    let device = Device::with_bus(DEVICE_PATH, Some(&bus.client()));
    let samples: Rc<RefCell<Option<Option<Vec<HistorySample>>>>> = Rc::new(RefCell::new(None));
    let s = samples.clone();
    let _call = device.history(HistoryType::Charge, 86400, 100, move |result| *s.borrow_mut() = Some(result));
    assert!(wait_for(&event_loop, || samples.borrow().is_some()));
    let result = samples.borrow().clone().unwrap().unwrap();
    assert_eq!(result.len(), 3);
    assert_eq!(result[0], HistorySample { time: 300, value: 80.5, state: 1 });
    assert_eq!(result[2].time, 100);
    let request = services.last("GetHistory").unwrap();
    assert_eq!(request.argument::<String>(0).unwrap(), "charge");
    assert_eq!(request.argument::<u32>(1).unwrap(), 86400);
    assert_eq!(request.argument::<u32>(2).unwrap(), 100);

    *samples.borrow_mut() = None;
    let s = samples.clone();
    let _call = device.history(HistoryType::Rate, 600, 10, move |result| *s.borrow_mut() = Some(result));
    assert!(wait_for(&event_loop, || samples.borrow().is_some()));
    assert_eq!(services.last("GetHistory").unwrap().argument::<String>(0).unwrap(), "rate");
}

#[test]
fn history_of_a_missing_device_is_empty() {
    let event_loop = EventLoop::new().unwrap();
    let Some(bus) = TestBus::start() else { return };
    let _services = services(&bus, true);
    let device = Device::with_bus("/org/freedesktop/UPower/devices/battery_BAT9", Some(&bus.client()));
    let samples: Rc<RefCell<Option<Option<Vec<HistorySample>>>>> = Rc::new(RefCell::new(None));
    let s = samples.clone();
    let _call = device.history(HistoryType::Charge, 86400, 100, move |result| *s.borrow_mut() = Some(result));
    assert!(wait_for(&event_loop, || samples.borrow().is_some()));
    assert!(samples.borrow().clone().unwrap().is_none());
}
