// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The computer's batteries taken together, as danphe-services reports
//! them, and whether the system runs on them (UPower's OnBattery).
//! Everything is read asynchronously and kept here, so the getters never
//! block.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use danphe_base::{EventLoop, Signal, Subscription};
use zbus::zvariant::OwnedObjectPath;

use super::device::{Device, integer_value};
use crate::bus::{Bus, Match, PendingCall, Proxy};
use crate::variant::{self, VariantMap};

const SERVICE: &str = "org.danphe.Services";
const PATH: &str = "/org/danphe/Services/Battery";
const INTERFACE: &str = "org.danphe.Services.Battery";

const UPOWER_SERVICE: &str = "org.freedesktop.UPower";
const UPOWER_PATH: &str = "/org/freedesktop/UPower";
const DISPLAY_DEVICE_PATH: &str = "/org/freedesktop/UPower/devices/DisplayDevice";
// UPower's device type of a battery.
const TYPE_BATTERY: i64 = 2;

thread_local! {
    static SHARED: RefCell<Weak<BatteryStatus>> = const { RefCell::new(Weak::new()) };
}

pub struct BatteryStatus {
    service: Proxy,
    upower: Proxy,
    display_device: Option<Rc<Device>>,
    display_device_subscriptions: RefCell<Vec<Subscription>>,
    matches: RefCell<Vec<Match>>,
    state_call: RefCell<PendingCall>,
    on_battery_call: RefCell<PendingCall>,
    ready: Cell<bool>,
    available: Cell<bool>,
    on_battery: Cell<bool>,
    charge_state: Cell<i32>,
    charge_percent: Cell<i32>,
    status_string: RefCell<String>,
    last_charged_percent: Cell<i32>,
    last_charged_secs: Cell<i64>,
    batteries: RefCell<Vec<String>>,

    pub ready_changed: Signal<()>,
    pub available_changed: Signal<()>,
    pub on_battery_changed: Signal<()>,
    pub charge_state_changed: Signal<()>,
    pub charge_percent_changed: Signal<()>,
    pub status_string_changed: Signal<()>,
    pub last_charged_changed: Signal<()>,
    pub batteries_changed: Signal<()>,
}

impl BatteryStatus {
    /// One instance for everyone on the calling thread's loop, while anyone
    /// holds it.
    pub fn shared() -> Rc<BatteryStatus> {
        if let Some(status) = SHARED.with(|shared| shared.borrow().upgrade()) {
            return status;
        }
        let status = Self::new();
        SHARED.with(|shared| *shared.borrow_mut() = Rc::downgrade(&status));
        // Gone with the loop: the next loop gets one of its own.
        if let Some(event_loop) = EventLoop::current() {
            event_loop.add_destroy_hook(|| {
                let _ = SHARED.try_with(|shared| *shared.borrow_mut() = Weak::new());
            });
        }
        status
    }

    /// On the session and system buses.
    pub fn new() -> Rc<BatteryStatus> {
        Self::with_buses(Bus::session().as_ref(), Bus::system().as_ref())
    }

    /// Without a session bus, as at the login screen, the level and whether
    /// there is a battery come from UPower's display device; the service's
    /// other figures stay unset.
    pub fn with_buses(session: Option<&Bus>, system: Option<&Bus>) -> Rc<BatteryStatus> {
        let display_device = if session.is_none() && system.is_some() {
            Some(Device::with_bus(DISPLAY_DEVICE_PATH, system))
        } else {
            None
        };
        let status = Rc::new(BatteryStatus {
            service: Proxy::new(session, SERVICE, PATH, INTERFACE),
            upower: Proxy::new(system, UPOWER_SERVICE, UPOWER_PATH, UPOWER_SERVICE),
            display_device,
            display_device_subscriptions: RefCell::new(Vec::new()),
            matches: RefCell::new(Vec::new()),
            state_call: RefCell::new(PendingCall::default()),
            on_battery_call: RefCell::new(PendingCall::default()),
            ready: Cell::new(false),
            available: Cell::new(false),
            on_battery: Cell::new(false),
            charge_state: Cell::new(0),
            charge_percent: Cell::new(0),
            status_string: RefCell::new(String::new()),
            last_charged_percent: Cell::new(0),
            last_charged_secs: Cell::new(0),
            batteries: RefCell::new(Vec::new()),
            ready_changed: Signal::new(),
            available_changed: Signal::new(),
            on_battery_changed: Signal::new(),
            charge_state_changed: Signal::new(),
            charge_percent_changed: Signal::new(),
            status_string_changed: Signal::new(),
            last_charged_changed: Signal::new(),
            batteries_changed: Signal::new(),
        });

        if let Some(device) = &status.display_device {
            let mut subscriptions = status.display_device_subscriptions.borrow_mut();
            let weak = Rc::downgrade(&status);
            subscriptions.push(device.properties_changed.connect(move |_| {
                if let Some(status) = weak.upgrade() {
                    status.apply_display_device();
                }
            }));
            let weak = Rc::downgrade(&status);
            subscriptions.push(device.ready_changed.connect(move |_| {
                if let Some(status) = weak.upgrade() {
                    if !status.ready.get() {
                        status.ready.set(true);
                        status.ready_changed.fire();
                    }
                }
            }));
        }

        // The signals only say that something moved; one GetAll brings every
        // value up to date.
        for signal in [
            "chargeStateChanged",
            "chargePercentChanged",
            "remainingTimeChanged",
            "lastChargedPercentChanged",
            "lastChargedSecsChanged",
            "batteriesChanged",
        ] {
            let weak = Rc::downgrade(&status);
            let subscription = status.service.on_signal(signal, move |_| {
                if let Some(status) = weak.upgrade() {
                    status.fetch_state();
                }
            });
            status.matches.borrow_mut().push(subscription);
        }

        let weak = Rc::downgrade(&status);
        let subscription = status.upower.on_properties_changed(move |changed, invalidated| {
            let Some(status) = weak.upgrade() else { return };
            if let Some(value) = changed.get("OnBattery") {
                status.set_on_battery(variant::value_or(value, false));
            } else if invalidated.iter().any(|name| name == "OnBattery") {
                status.fetch_on_battery();
            }
        });
        status.matches.borrow_mut().push(subscription);

        if status.display_device.is_none() {
            status.fetch_state();
        }
        status.fetch_on_battery();
        status
    }

    /// Whether the service has answered once; until then available() is
    /// false either way.
    pub fn is_ready(&self) -> bool {
        self.ready.get()
    }

    /// danphe-services publishes the battery object only when there is a
    /// battery.
    pub fn is_available(&self) -> bool {
        self.available.get()
    }

    pub fn on_battery(&self) -> bool {
        self.on_battery.get()
    }

    /// The service's enum: NoCharge, Charging, Discharging, FullyCharged.
    pub fn charge_state(&self) -> i32 {
        self.charge_state.get()
    }

    pub fn charge_percent(&self) -> i32 {
        self.charge_percent.get()
    }

    pub fn status_string(&self) -> String {
        self.status_string.borrow().clone()
    }

    pub fn last_charged_percent(&self) -> i32 {
        self.last_charged_percent.get()
    }

    pub fn last_charged_secs(&self) -> i64 {
        self.last_charged_secs.get()
    }

    /// The UPower device object paths of the batteries, each with its own
    /// capacity, charge limit and history.
    pub fn batteries(&self) -> Vec<String> {
        self.batteries.borrow().clone()
    }

    /// Asks the service to read the battery again.
    pub fn refresh(&self) {
        if self.service.is_valid() {
            self.service.send("refresh", &());
        }
    }

    fn fetch_state(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        *self.state_call.borrow_mut() = self.service.get_all_async(move |reply| {
            let Some(status) = weak.upgrade() else { return };
            if let Ok(properties) = reply {
                status.apply_state(&properties);
                if !status.available.get() {
                    status.available.set(true);
                    status.available_changed.fire();
                }
            }
            if !status.ready.get() {
                status.ready.set(true);
                status.ready_changed.fire();
            }
        });
    }

    fn apply_state(&self, properties: &VariantMap) {
        let integer = |name: &str, fallback: i64| properties.get(name).map_or(fallback, |v| integer_value(v, fallback));
        let charge_state = integer("chargeState", i64::from(self.charge_state.get())) as i32;
        let charge_percent = integer("chargePercent", i64::from(self.charge_percent.get())) as i32;
        let status_string = properties
            .get("statusString")
            .map_or_else(|| self.status_string.borrow().clone(), |v| variant::value_or(v, self.status_string.borrow().clone()));
        let last_charged_percent = integer("lastChargedPercent", i64::from(self.last_charged_percent.get())) as i32;
        let last_charged_secs = integer("lastChargedSecs", self.last_charged_secs.get());
        let mut batteries = self.batteries.borrow().clone();
        if let Some(value) = properties.get("batteries") {
            batteries = variant::value_or::<Vec<OwnedObjectPath>>(value, Vec::new())
                .into_iter()
                .map(|path| path.as_str().to_owned())
                .collect();
        }

        if self.charge_state.get() != charge_state {
            self.charge_state.set(charge_state);
            self.charge_state_changed.fire();
        }
        if self.charge_percent.get() != charge_percent {
            self.charge_percent.set(charge_percent);
            self.charge_percent_changed.fire();
        }
        if *self.status_string.borrow() != status_string {
            *self.status_string.borrow_mut() = status_string;
            self.status_string_changed.fire();
        }
        if self.last_charged_percent.get() != last_charged_percent || self.last_charged_secs.get() != last_charged_secs {
            self.last_charged_percent.set(last_charged_percent);
            self.last_charged_secs.set(last_charged_secs);
            self.last_charged_changed.fire();
        }
        if *self.batteries.borrow() != batteries {
            *self.batteries.borrow_mut() = batteries;
            self.batteries_changed.fire();
        }
    }

    fn apply_display_device(&self) {
        let Some(device) = &self.display_device else { return };
        let properties = device.properties();
        let present = properties.get("IsPresent").is_some_and(|v| variant::value_or(v, false));
        let battery = properties.get("Type").is_some_and(|v| integer_value(v, 0) == TYPE_BATTERY);
        let available = present && battery;
        // Rounded as the service rounds it: halves away from zero.
        let charge_percent = properties.get("Percentage").map_or(0, |v| variant::value_or(v, 0.0f64).round() as i32);

        if self.charge_percent.get() != charge_percent {
            self.charge_percent.set(charge_percent);
            self.charge_percent_changed.fire();
        }
        if self.available.get() != available {
            self.available.set(available);
            self.available_changed.fire();
        }
    }

    fn fetch_on_battery(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        *self.on_battery_call.borrow_mut() = self.upower.get_property_async("OnBattery", move |reply| {
            let Some(status) = weak.upgrade() else { return };
            if let Ok(value) = reply {
                status.set_on_battery(variant::value_or(&value, false));
            }
        });
    }

    fn set_on_battery(&self, on_battery: bool) {
        if on_battery == self.on_battery.get() {
            return;
        }
        self.on_battery.set(on_battery);
        // The service's figures depend on the power source.
        self.refresh();
        self.on_battery_changed.fire();
    }
}
