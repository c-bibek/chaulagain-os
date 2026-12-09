// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The computer's batteries, from UPower: taken together as UPower's
//! display device sums them up and published on the session bus
//! ([`Battery`]); what UPower knows of the power source and the lid
//! ([`PowerSupply`]); and the warnings as the charge runs low
//! ([`BatteryWarning`]).

use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::rc::{Rc, Weak};

use danphe_base::Signal;
use danphe_base::i18n::{format, tr, tr_noop};
use zbus::object_server::SignalEmitter;
use zbus::zvariant::{OwnedObjectPath, OwnedValue};
use zbus::{fdo, interface};

use crate::bus::{self, Bus, CallOptions, Match, NameWatch, PendingCall, PropertyMap, Target};
use crate::notification::{Notification, Urgency};
use crate::served::Part;
use crate::settings::Settings;

/// UPower's names.
pub mod upower {
    pub const SERVICE: &str = "org.freedesktop.UPower";
    pub const PATH: &str = "/org/freedesktop/UPower";
    pub const INTERFACE: &str = "org.freedesktop.UPower";
    pub const DEVICE_INTERFACE: &str = "org.freedesktop.UPower.Device";
    pub const DISPLAY_DEVICE: &str = "/org/freedesktop/UPower/devices/DisplayDevice";
    /// The Device Type property's value for a battery that powers the computer.
    pub const BATTERY_TYPE: u32 = 2;

    // The Device State property.
    pub const CHARGING: u32 = 1;
    pub const DISCHARGING: u32 = 2;
    pub const FULLY_CHARGED: u32 = 4;
    pub const PENDING_CHARGE: u32 = 5;
}

const LOGIN1_SERVICE: &str = "org.freedesktop.login1";
const LOGIN1_PATH: &str = "/org/freedesktop/login1";
const LOGIN1_MANAGER: &str = "org.freedesktop.login1.Manager";

pub const BATTERY_PATH: &str = "/org/danphe/Services/Battery";
pub const BATTERY_INTERFACE: &str = "org.danphe.Services.Battery";

const LAST_CHARGED_PERCENT_KEY: &str = "Battery/LastChargedPercent";
const LAST_CHARGED_SECS_KEY: &str = "Battery/LastChargedSecs";

fn upower_target() -> Target {
    Target::new(upower::SERVICE, upower::PATH, upower::INTERFACE)
}

fn device_target(path: &str) -> Target {
    Target::new(upower::SERVICE, path, upower::DEVICE_INTERFACE)
}

fn logind_target() -> Target {
    Target::new(LOGIN1_SERVICE, LOGIN1_PATH, LOGIN1_MANAGER)
}

fn seconds_since_epoch() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs() as i64)
        .unwrap_or(0)
}

/// org.danphe.Services.Battery's chargeState values.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChargeState {
    NoCharge = 0,
    Charging = 1,
    Discharging = 2,
    FullyCharged = 3,
}

/// "2h 5m"; empty under a minute.
pub fn format_duration(seconds: i64) -> String {
    if seconds < 60 {
        return String::new();
    }
    let minutes = seconds / 60;
    let parts = [
        // TRANSLATORS: days in a short battery time such as "1d 2h 5m".
        (minutes / (60 * 24), tr_noop("{n}d")),
        // TRANSLATORS: hours in a short battery time such as "2h 5m".
        (minutes / 60 % 24, tr_noop("{n}h")),
        // TRANSLATORS: minutes in a short battery time such as "2h 5m".
        (minutes % 60, tr_noop("{n}m")),
    ];
    let mut text = String::new();
    for (value, pattern) in parts {
        if value == 0 {
            continue;
        }
        if !text.is_empty() {
            text.push(' ');
        }
        text.push_str(&format(&tr(pattern), &[("n", &value.to_string())]));
    }
    text
}

/// A rounding as C's lround does it: halves away from zero.
fn round(value: f64) -> i32 {
    value.round() as i32
}

#[derive(Clone, Debug, Default, PartialEq)]
struct Reading {
    state: u32,
    percent: i32,
    time_to_empty: i64,
    time_to_full: i64,
    threshold_enabled: bool,
}

impl Reading {
    fn charge_state(&self) -> ChargeState {
        match self.state {
            upower::CHARGING => ChargeState::Charging,
            upower::DISCHARGING => ChargeState::Discharging,
            upower::FULLY_CHARGED => ChargeState::FullyCharged,
            _ => ChargeState::NoCharge,
        }
    }

    // Seconds to full while charging, to empty while discharging, else -1.
    fn remaining_time(&self) -> i64 {
        match self.charge_state() {
            ChargeState::Charging => self.time_to_full,
            ChargeState::Discharging => self.time_to_empty,
            _ => -1,
        }
    }

    fn status(&self) -> String {
        match self.charge_state() {
            ChargeState::Charging | ChargeState::Discharging => {
                // UPower reports 0 for several seconds after the power source
                // changes, until it trusts the battery's rate again.
                let time = self.remaining_time();
                if time < 60 {
                    return tr("Calculating…");
                }
                if self.charge_state() == ChargeState::Charging {
                    return format(&tr("{time} until fully charged"), &[("time", &format_duration(time))]);
                }
                return format(&tr("{time} remaining"), &[("time", &format_duration(time))]);
            }
            ChargeState::FullyCharged => return tr("Fully charged."),
            ChargeState::NoCharge => {}
        }
        // Plugged in, but a charge limit holds the battery where it is.
        if self.state == upower::PENDING_CHARGE {
            return if self.threshold_enabled {
                format(&tr("Charging paused at {percent}%"), &[("percent", &self.percent.to_string())])
            } else {
                tr("Not charging")
            };
        }
        String::new()
    }
}

/// The batteries taken together, published at /org/danphe/Services/Battery.
pub struct Battery {
    this: Weak<Battery>,
    system: Option<Bus>,
    session: RefCell<Option<Bus>>,
    settings: Settings,
    device: Target,
    _properties_changed: RefCell<Match>,
    _prepare_for_sleep: RefCell<Match>,
    reading: RefCell<Reading>,
    batteries: RefCell<Vec<String>>,
    battery_matches: RefCell<Vec<Match>>,
    // Each battery's ChargeThresholdEnabled, by device path.
    battery_thresholds: RefCell<std::collections::BTreeMap<String, bool>>,
    last_charged_percent: Cell<i32>,
    last_charged_secs: Cell<u64>,
    part: RefCell<Option<Part<Battery>>>,
}

impl Battery {
    pub fn new(system: Option<Bus>, settings: Settings) -> Rc<Battery> {
        let battery = Rc::new_cyclic(|this| Battery {
            this: this.clone(),
            system: system.clone(),
            session: RefCell::new(None),
            settings,
            device: device_target(upower::DISPLAY_DEVICE),
            _properties_changed: RefCell::new(Match::default()),
            _prepare_for_sleep: RefCell::new(Match::default()),
            reading: RefCell::new(Reading::default()),
            batteries: RefCell::new(Vec::new()),
            battery_matches: RefCell::new(Vec::new()),
            battery_thresholds: RefCell::new(Default::default()),
            last_charged_percent: Cell::new(0),
            last_charged_secs: Cell::new(0),
            part: RefCell::new(None),
        });
        if let Some(system) = &system {
            let weak = battery.this.clone();
            *battery._properties_changed.borrow_mut() = system.on_properties_changed(&battery.device, move |_, _| {
                if let Some(battery) = weak.upgrade() {
                    battery.update();
                }
            });
            // UPower has no resume signal of its own; its readings are stale
            // after a sleep.
            let weak = battery.this.clone();
            *battery._prepare_for_sleep.borrow_mut() = system.on_signal(&logind_target(), "PrepareForSleep", move |message| {
                let sleeping = message.body().deserialize::<(bool,)>().map(|(sleeping,)| sleeping).unwrap_or(true);
                if sleeping {
                    return;
                }
                if let Some(battery) = weak.upgrade() {
                    if let Some(system) = &battery.system {
                        system.send(&battery.device, "Refresh", &());
                    }
                    battery.update();
                }
            });
        }
        *battery.reading.borrow_mut() = battery.read();
        battery
    }

    fn read(&self) -> Reading {
        let properties = match &self.system {
            Some(system) => system.get_all(&self.device).unwrap_or_default(),
            None => PropertyMap::new(),
        };
        let mut reading = Reading {
            state: bus::property::<u32>(&properties, "State").unwrap_or(0),
            percent: round(bus::property::<f64>(&properties, "Percentage").unwrap_or(0.0)),
            time_to_empty: bus::property::<i64>(&properties, "TimeToEmpty").unwrap_or(0),
            time_to_full: bus::property::<i64>(&properties, "TimeToFull").unwrap_or(0),
            threshold_enabled: bus::property::<bool>(&properties, "ChargeThresholdEnabled").unwrap_or(false),
        };
        // Some UPower versions leave the limit out of the display device.
        for enabled in self.battery_thresholds.borrow().values() {
            reading.threshold_enabled = reading.threshold_enabled || *enabled;
        }
        reading
    }

    fn last_charged_time(&self) -> String {
        // A clock set back also lands under a minute.
        let elapsed = seconds_since_epoch() - self.last_charged_secs.get() as i64;
        if elapsed < 60 {
            // TRANSLATORS: when the battery was last fully charged, under a minute ago.
            return tr("now");
        }
        format(&tr("{time} ago"), &[("time", &format_duration(elapsed))])
    }

    /// Puts it on `session`. The object is added on the connection's
    /// thread; once it is there, `done` runs with whether it was, and the
    /// battery's signals start.
    pub fn publish(self: &Rc<Self>, session: &Bus, done: impl FnOnce(bool) + 'static) {
        let part = Part::new(session.handle().clone());
        part.attach(self);
        *self.part.borrow_mut() = Some(part.clone());
        let weak = self.this.clone();
        let bus = session.clone();
        session.serve_later(BATTERY_PATH, BatteryInterface { part }, move |added| {
            let Some(battery) = weak.upgrade() else {
                // Gone before it was there.
                if added {
                    bus.unserve_later::<BatteryInterface>(BATTERY_PATH);
                }
                return done(false);
            };
            if !added {
                if let Some(part) = battery.part.borrow_mut().take() {
                    part.detach();
                }
                return done(false);
            }
            *battery.session.borrow_mut() = Some(bus);
            battery.last_charged_percent.set(battery.settings.int_value(LAST_CHARGED_PERCENT_KEY, 0) as i32);
            battery.last_charged_secs.set(battery.settings.int_value(LAST_CHARGED_SECS_KEY, 0) as u64);
            // What set_batteries() said while it wasn't there yet.
            battery.emit("batteriesChanged", &());
            battery.update();
            done(true);
        });
    }

    fn unpublish(&self) {
        if let Some(part) = self.part.borrow_mut().take() {
            part.detach();
        }
        let Some(session) = self.session.borrow_mut().take() else { return };
        session.unserve_later::<BatteryInterface>(BATTERY_PATH);
    }

    fn emit(&self, member: &str, body: &(impl serde::Serialize + zbus::zvariant::DynamicType)) {
        if let Some(session) = self.session.borrow().clone() {
            session.emit_signal(BATTERY_PATH, BATTERY_INTERFACE, member, body);
        }
    }

    /// The UPower device paths of the batteries summed up.
    pub fn set_batteries(&self, paths: Vec<String>) {
        if *self.batteries.borrow() == paths {
            return;
        }
        *self.batteries.borrow_mut() = paths.clone();
        self.battery_matches.borrow_mut().clear();
        self.battery_thresholds.borrow_mut().clear();
        if let Some(system) = self.system.clone() {
            for path in &paths {
                let device = device_target(path);
                let enabled = system
                    .get_property(&device, "ChargeThresholdEnabled")
                    .ok()
                    .and_then(|value| bool::try_from(value).ok())
                    .unwrap_or(false);
                self.battery_thresholds.borrow_mut().insert(path.clone(), enabled);
                // The display device announces the batteries' other changes itself.
                let weak = self.this.clone();
                let path = path.clone();
                let matched = system.on_properties_changed(&device, move |changed, _| {
                    let Some(battery) = weak.upgrade() else { return };
                    let Some(value) = changed.get("ChargeThresholdEnabled") else { return };
                    battery.battery_thresholds.borrow_mut().insert(path.clone(), bool::try_from(value).unwrap_or(false));
                    battery.update();
                });
                self.battery_matches.borrow_mut().push(matched);
            }
        }
        self.emit("batteriesChanged", &());
        self.update();
    }

    fn update(&self) {
        let now = self.read();
        let before = self.reading.replace(now.clone());
        if self.session.borrow().is_none() || before == now {
            return;
        }
        if before.percent != now.percent {
            self.emit("chargePercentChanged", &(now.percent,));
        }
        if before.charge_state() != now.charge_state() {
            self.emit("chargeStateChanged", &(now.charge_state() as i32,));
        }

        // Unplugged: remember where the charge stopped.
        let was_plugged_in = matches!(before.charge_state(), ChargeState::Charging | ChargeState::FullyCharged)
            || before.state == upower::PENDING_CHARGE;
        if was_plugged_in && now.charge_state() == ChargeState::Discharging {
            self.last_charged_percent.set(now.percent);
            self.last_charged_secs.set(seconds_since_epoch() as u64);
            self.settings.set_int(LAST_CHARGED_PERCENT_KEY, i64::from(now.percent));
            self.settings.set_int(LAST_CHARGED_SECS_KEY, self.last_charged_secs.get() as i64);
            self.settings.sync();
            self.emit("lastChargedPercentChanged", &());
            self.emit("lastChargedSecsChanged", &());
        }

        // Also tells statusString readers, which a state change alone can alter.
        if before.time_to_full != now.time_to_full
            || before.time_to_empty != now.time_to_empty
            || before.status() != now.status()
        {
            self.emit("remainingTimeChanged", &(now.remaining_time(),));
        }
    }

    fn refresh(&self) {
        if let Some(system) = &self.system {
            system.send(&self.device, "Refresh", &());
        }
    }
}

impl Drop for Battery {
    fn drop(&mut self) {
        self.unpublish();
    }
}

/// org.danphe.Services.Battery.
pub struct BatteryInterface {
    part: Part<Battery>,
}

#[interface(name = "org.danphe.Services.Battery")]
impl BatteryInterface {
    #[zbus(name = "refresh")]
    async fn refresh(&self) -> fdo::Result<()> {
        self.part.run(|battery| battery.refresh()).await
    }

    #[zbus(property, name = "chargeState")]
    async fn charge_state(&self) -> fdo::Result<i32> {
        self.part.run(|battery| battery.reading.borrow().charge_state() as i32).await
    }

    #[zbus(property, name = "chargePercent")]
    async fn charge_percent(&self) -> fdo::Result<i32> {
        self.part.run(|battery| battery.reading.borrow().percent).await
    }

    #[zbus(property, name = "remainingTime")]
    async fn remaining_time(&self) -> fdo::Result<i64> {
        self.part.run(|battery| battery.reading.borrow().remaining_time()).await
    }

    #[zbus(property, name = "statusString")]
    async fn status_string(&self) -> fdo::Result<String> {
        self.part.run(|battery| battery.reading.borrow().status()).await
    }

    #[zbus(property, name = "lastChargedPercent")]
    async fn last_charged_percent(&self) -> fdo::Result<i32> {
        self.part.run(|battery| battery.last_charged_percent.get()).await
    }

    #[zbus(property, name = "lastChargedSecs")]
    async fn last_charged_secs(&self) -> fdo::Result<i64> {
        self.part.run(|battery| battery.last_charged_secs.get() as i64).await
    }

    #[zbus(property, name = "lastChargedTime")]
    async fn last_charged_time(&self) -> fdo::Result<String> {
        self.part.run(|battery| battery.last_charged_time()).await
    }

    #[zbus(property, name = "batteries")]
    async fn batteries(&self) -> fdo::Result<Vec<OwnedObjectPath>> {
        let paths = self.part.run(|battery| battery.batteries.borrow().clone()).await?;
        Ok(paths.into_iter().filter_map(|path| OwnedObjectPath::try_from(path).ok()).collect())
    }

    #[zbus(signal, name = "chargeStateChanged")]
    async fn signal_charge_state_changed(emitter: &SignalEmitter<'_>, value: i32) -> zbus::Result<()>;

    #[zbus(signal, name = "chargePercentChanged")]
    async fn signal_charge_percent_changed(emitter: &SignalEmitter<'_>, value: i32) -> zbus::Result<()>;

    #[zbus(signal, name = "remainingTimeChanged")]
    async fn signal_remaining_time_changed(emitter: &SignalEmitter<'_>, value: i64) -> zbus::Result<()>;

    #[zbus(signal, name = "lastChargedPercentChanged")]
    async fn signal_last_charged_percent_changed(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;

    #[zbus(signal, name = "lastChargedSecsChanged")]
    async fn signal_last_charged_secs_changed(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;

    #[zbus(signal, name = "batteriesChanged")]
    async fn signal_batteries_changed(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;
}

/// What UPower knows of the power source and the lid, and the computer's
/// batteries, which it publishes together while there are any.
pub struct PowerSupply {
    this: Weak<PowerSupply>,
    system: Option<Bus>,
    session: Option<Bus>,
    settings: Settings,
    _activation: RefCell<PendingCall>,
    _upower_watch: RefCell<NameWatch>,
    upower_owner: RefCell<String>,
    _matches: RefCell<Vec<Match>>,
    // The UPower device paths of the batteries that power the computer.
    batteries: RefCell<BTreeSet<String>>,
    published: RefCell<Option<Rc<Battery>>>,
    on_battery: Cell<bool>,
    has_lid: Cell<bool>,
    lid_closed: Cell<bool>,
    power_source_changed: Signal,
    lid_presence_changed: Signal,
    lid_changed: Signal,
}

impl PowerSupply {
    /// UPower on `system`; the batteries, taken together, are published on
    /// `session`.
    pub fn new(system: Option<Bus>, session: Option<Bus>, settings: Settings) -> Rc<PowerSupply> {
        let supply = Rc::new_cyclic(|this| PowerSupply {
            this: this.clone(),
            system: system.clone(),
            session,
            settings,
            _activation: RefCell::new(PendingCall::default()),
            _upower_watch: RefCell::new(NameWatch::default()),
            upower_owner: RefCell::new(String::new()),
            _matches: RefCell::new(Vec::new()),
            batteries: RefCell::new(BTreeSet::new()),
            published: RefCell::new(None),
            on_battery: Cell::new(false),
            has_lid: Cell::new(false),
            lid_closed: Cell::new(false),
            power_source_changed: Signal::new(),
            lid_presence_changed: Signal::new(),
            lid_changed: Signal::new(),
        });
        let Some(system) = system else { return supply };

        let weak = supply.this.clone();
        let added = system.on_signal(&upower_target(), "DeviceAdded", move |message| {
            let Some(supply) = weak.upgrade() else { return };
            if let Ok((path,)) = message.body().deserialize::<(OwnedObjectPath,)>() {
                supply.add_battery(path.as_str());
            }
        });
        let weak = supply.this.clone();
        let removed = system.on_signal(&upower_target(), "DeviceRemoved", move |message| {
            let Some(supply) = weak.upgrade() else { return };
            if let Ok((path,)) = message.body().deserialize::<(OwnedObjectPath,)>() {
                supply.remove_battery(path.as_str());
            }
        });
        let weak = supply.this.clone();
        let changed = system.on_properties_changed(&upower_target(), move |changed, invalidated| {
            let Some(supply) = weak.upgrade() else { return };
            if !invalidated.is_empty() {
                let all = supply.system.as_ref().and_then(|system| system.get_all(&upower_target()).ok());
                supply.read_flags(&all.unwrap_or_else(|| clone_map(changed)));
                return;
            }
            supply.read_flags(changed);
        });
        *supply._matches.borrow_mut() = vec![added, removed, changed];

        // UPower may start after this, or stop and come back; each new owner
        // is read afresh.
        let weak = supply.this.clone();
        *supply._upower_watch.borrow_mut() = system.watch_name(upower::SERVICE, move |owner| {
            let Some(supply) = weak.upgrade() else { return };
            if *supply.upower_owner.borrow() == owner {
                return;
            }
            *supply.upower_owner.borrow_mut() = owner.to_owned();
            if owner.is_empty() {
                supply.batteries.borrow_mut().clear();
                supply.publish_batteries();
                return;
            }
            supply.load();
        });

        // Activates UPower if it is not running yet; the watch reads it once it is.
        *supply._activation.borrow_mut() = system.get_all_async(&upower_target(), |result| {
            if let Err(error) = result {
                warning!("Cannot start UPower: {}", error.name);
            }
        });
        supply
    }

    pub fn on_battery(&self) -> bool {
        self.on_battery.get()
    }

    pub fn has_lid(&self) -> bool {
        self.has_lid.get()
    }

    pub fn lid_closed(&self) -> bool {
        self.lid_closed.get()
    }

    pub fn power_source_changed(&self) -> &Signal {
        &self.power_source_changed
    }

    pub fn lid_presence_changed(&self) -> &Signal {
        &self.lid_presence_changed
    }

    pub fn lid_changed(&self) -> &Signal {
        &self.lid_changed
    }

    fn load(&self) {
        let Some(system) = self.system.clone() else { return };
        let properties = match system.get_all(&upower_target()) {
            Ok(properties) => properties,
            Err(error) => {
                warning!("Cannot read UPower: {}", error.name);
                return;
            }
        };
        self.read_flags(&properties);

        let devices = system.call(&upower_target(), "EnumerateDevices", &());
        let Some(paths) = bus::read::<Vec<OwnedObjectPath>>(&devices) else {
            let name = devices.err().map(|error| error.name).unwrap_or_default();
            warning!("Cannot list UPower devices: {name}");
            return;
        };
        let batteries: BTreeSet<String> =
            paths.iter().map(|path| path.as_str().to_owned()).filter(|path| self.is_battery(path)).collect();
        if batteries == *self.batteries.borrow() {
            return;
        }
        *self.batteries.borrow_mut() = batteries;
        self.publish_batteries();
    }

    fn read_flags(&self, values: &PropertyMap) {
        let on_battery = bus::flag(values, "OnBattery", self.on_battery.get());
        let has_lid = bus::flag(values, "LidIsPresent", self.has_lid.get());
        let lid_closed = bus::flag(values, "LidIsClosed", self.lid_closed.get());
        if on_battery != self.on_battery.get() {
            self.on_battery.set(on_battery);
            self.power_source_changed.fire();
        }
        if has_lid != self.has_lid.get() {
            self.has_lid.set(has_lid);
            self.lid_presence_changed.fire();
        }
        if lid_closed != self.lid_closed.get() {
            self.lid_closed.set(lid_closed);
            self.lid_changed.fire();
        }
    }

    // A battery of the computer, not of a mouse, a phone or a UPS; the same
    // test UPower's display device sums the batteries up by.
    fn is_battery(&self, path: &str) -> bool {
        let Some(system) = &self.system else { return false };
        let values = system.get_all(&device_target(path)).unwrap_or_default();
        bus::property::<u32>(&values, "Type") == Some(upower::BATTERY_TYPE) && bus::flag(&values, "PowerSupply", false)
    }

    fn add_battery(&self, path: &str) {
        if self.batteries.borrow().contains(path) || !self.is_battery(path) {
            return;
        }
        self.batteries.borrow_mut().insert(path.to_owned());
        self.publish_batteries();
    }

    fn remove_battery(&self, path: &str) {
        let removed = self.batteries.borrow_mut().remove(path);
        if removed {
            self.publish_batteries();
        }
    }

    fn publish_batteries(&self) {
        let Some(session) = &self.session else { return };
        if self.batteries.borrow().is_empty() {
            let battery = self.published.borrow_mut().take();
            drop(battery);
            return;
        }
        if self.published.borrow().is_none() {
            let battery = Battery::new(self.system.clone(), self.settings.clone());
            let weak = self.this.clone();
            let published = Rc::downgrade(&battery);
            battery.publish(session, move |added| {
                // Not there: the next change of batteries tries again.
                let Some(supply) = weak.upgrade() else { return };
                let current = supply.published.borrow().as_ref().is_some_and(|battery| Weak::ptr_eq(&Rc::downgrade(battery), &published));
                if !added && current {
                    supply.published.borrow_mut().take();
                }
            });
            *self.published.borrow_mut() = Some(battery);
        }
        let battery = self.published.borrow().clone();
        if let Some(battery) = battery {
            battery.set_batteries(self.batteries.borrow().iter().cloned().collect());
        }
    }
}

fn clone_map(map: &PropertyMap) -> PropertyMap {
    map.iter().filter_map(|(key, value)| Some((key.clone(), value.try_clone().ok()?))).collect()
}

/// UpDeviceLevel; UPower keeps it at None unless the battery is discharging.
pub mod level {
    pub const NONE: u32 = 1;
    pub const LOW: u32 = 3;
    pub const CRITICAL: u32 = 4;
    pub const ACTION: u32 = 5;
}

// A number UPower gives as an integer or a double.
fn integer(value: &OwnedValue) -> i64 {
    if let Ok(number) = i64::try_from(value) {
        return number;
    }
    if let Ok(number) = f64::try_from(value) {
        return number as i64;
    }
    0
}

/// Warns at the levels UPower.conf sets, before UPower's critical power action.
pub struct BatteryWarning {
    this: Weak<BatteryWarning>,
    system: Option<Bus>,
    device: Target,
    _changed: RefCell<Match>,
    properties_call: RefCell<PendingCall>,
    action_call: RefCell<PendingCall>,
    notification: Notification,
    _failed: RefCell<Option<danphe_base::Subscription>>,
    properties: RefCell<PropertyMap>,
    critical_action: RefCell<String>,
    critical_action_known: Cell<bool>,
    // GetCriticalAction is in flight; its reply runs update() again.
    fetching_action: Cell<bool>,
    shown_level: Cell<u32>,
}

impl BatteryWarning {
    /// UPower on `system`, the notification on `session`.
    pub fn new(system: Option<Bus>, session: Option<Bus>) -> Rc<BatteryWarning> {
        let warning = Rc::new_cyclic(|this| BatteryWarning {
            this: this.clone(),
            system: system.clone(),
            device: device_target(upower::DISPLAY_DEVICE),
            _changed: RefCell::new(Match::default()),
            properties_call: RefCell::new(PendingCall::default()),
            action_call: RefCell::new(PendingCall::default()),
            notification: Notification::new(session),
            _failed: RefCell::new(None),
            properties: RefCell::new(PropertyMap::new()),
            critical_action: RefCell::new(String::new()),
            critical_action_known: Cell::new(false),
            fetching_action: Cell::new(false),
            shown_level: Cell::new(level::NONE),
        });
        warning.notification.set_desktop_entry("danphe-settings");
        warning.notification.set_icon_name("battery-caution");
        // No notification server yet, as early in a session: the next battery
        // change retries.
        let weak = warning.this.clone();
        *warning._failed.borrow_mut() = Some(warning.notification.failed().connect(move |_| {
            if let Some(warning) = weak.upgrade() {
                warning.shown_level.set(level::NONE);
            }
        }));
        let Some(system) = system else { return warning };
        let weak = warning.this.clone();
        *warning._changed.borrow_mut() = system.on_properties_changed(&warning.device, move |changed, invalidated| {
            if let Some(warning) = weak.upgrade() {
                warning.on_properties_changed(changed, invalidated);
            }
        });
        warning.fetch_properties();
        warning
    }

    fn on_properties_changed(&self, changed: &PropertyMap, invalidated: &[String]) {
        if !invalidated.is_empty() {
            self.fetch_properties();
            return;
        }
        {
            let mut properties = self.properties.borrow_mut();
            for (name, value) in changed {
                if let Ok(value) = value.try_clone() {
                    properties.insert(name.clone(), value);
                }
            }
        }
        self.update();
    }

    fn fetch_properties(&self) {
        let Some(system) = &self.system else { return };
        let weak = self.this.clone();
        let call = system.get_all_async(&self.device, move |result| {
            let (Some(warning), Ok(properties)) = (weak.upgrade(), result) else { return };
            *warning.properties.borrow_mut() = properties;
            warning.update();
        });
        *self.properties_call.borrow_mut() = call;
    }

    fn fetch_critical_action(&self) {
        let Some(system) = &self.system else { return };
        self.fetching_action.set(true);
        let weak = self.this.clone();
        let call = system.call_async(&upower_target(), "GetCriticalAction", &(), CallOptions::default(), move |reply| {
            let Some(warning) = weak.upgrade() else { return };
            *warning.critical_action.borrow_mut() = bus::read::<String>(&reply).unwrap_or_default();
            warning.critical_action_known.set(true);
            warning.fetching_action.set(false);
            warning.update();
        });
        *self.action_call.borrow_mut() = call;
    }

    fn update(&self) {
        if self.fetching_action.get() {
            return;
        }
        let warning_level = bus::property::<u32>(&self.properties.borrow(), "WarningLevel").unwrap_or(0);
        if warning_level < level::LOW {
            if self.shown_level.get() != level::NONE {
                self.notification.close();
            }
            self.shown_level.set(level::NONE);
            // logind may allow hibernation by the next discharge.
            self.critical_action_known.set(false);
            return;
        }
        // Each level is announced once per discharge; a dismissed warning
        // stays dismissed, and the next level after it is a banner of its own.
        if warning_level <= self.shown_level.get() {
            return;
        }
        if warning_level >= level::CRITICAL && !self.critical_action_known.get() {
            self.fetch_critical_action();
            return;
        }
        self.notify(warning_level);
    }

    fn notify(&self, warning_level: u32) {
        let summary = match warning_level {
            level::LOW => tr("Low Battery"),
            level::CRITICAL => tr("Battery Critically Low"),
            _ => tr("Battery Empty"),
        };
        self.notification.set_summary(&summary);
        self.notification.set_body(&self.body(warning_level));
        self.notification.set_urgency(if warning_level == level::LOW { Urgency::Normal } else { Urgency::Critical });
        self.shown_level.set(warning_level);
        self.notification.show();
    }

    fn body(&self, warning_level: u32) -> String {
        if warning_level == level::LOW {
            let properties = self.properties.borrow();
            let percent = round(bus::property::<f64>(&properties, "Percentage").unwrap_or(0.0));
            let time = properties.get("TimeToEmpty").map(integer).unwrap_or(0);
            // UPower reports 0 until it trusts the discharge rate.
            if time >= 60 {
                return format(
                    &tr("{percent}% of battery remaining ({time})."),
                    &[("percent", &percent.to_string()), ("time", &format_duration(time))],
                );
            }
            return format(&tr("{percent}% of battery remaining."), &[("percent", &percent.to_string())]);
        }

        let action = self.critical_action.borrow();
        let power_off = *action == "PowerOff";
        let hibernate = *action == "Hibernate" || *action == "HybridSleep";
        let suspend = *action == "Suspend";

        if warning_level == level::CRITICAL {
            if power_off {
                return tr("Save your work and connect to power. The computer will shut down when the battery is nearly empty.");
            }
            if hibernate {
                return tr("Connect to power. The computer will hibernate when the battery is nearly empty.");
            }
            if suspend {
                return tr("Save your work and connect to power. The computer will go to sleep when the battery is nearly empty.");
            }
            return tr("Connect to power soon.");
        }

        // UPower waits 20 seconds before the action and drops it once power returns.
        if power_off {
            return tr("The computer is about to shut down. Connect to power to keep it running.");
        }
        if hibernate {
            return tr("The computer is about to hibernate. Connect to power to keep it running.");
        }
        if suspend {
            return tr("The computer is about to go to sleep. Connect to power to keep it running.");
        }
        tr("Connect to power now.")
    }
}
