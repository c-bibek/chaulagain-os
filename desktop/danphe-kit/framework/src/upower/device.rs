// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! A UPower device, such as a battery: its properties, read asynchronously
//! and kept up to date from PropertiesChanged, its charge limit and its
//! history.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use danphe_base::Signal;
use zbus::zvariant::Value;

use crate::bus::{self, Bus, Error, Match, PendingCall, Proxy};
use crate::variant::{self, VariantMap};

const SERVICE: &str = "org.freedesktop.UPower";
const INTERFACE: &str = "org.freedesktop.UPower.Device";

/// One sample of a device's history, as UPower records it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct HistorySample {
    /// Unix seconds.
    pub time: u32,
    pub value: f64,
    /// The device's state when the sample was taken, e.g. 1 charging.
    pub state: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HistoryType {
    Rate,
    Charge,
}

/// A whole number of any of D-Bus's integer types, or the fallback.
pub fn integer_value(value: &Value<'_>, fallback: i64) -> i64 {
    match value {
        Value::I32(v) => i64::from(*v),
        Value::U32(v) => i64::from(*v),
        Value::I64(v) => *v,
        Value::U64(v) => *v as i64,
        Value::I16(v) => i64::from(*v),
        Value::U16(v) => i64::from(*v),
        Value::U8(v) => i64::from(*v),
        Value::F64(v) => *v as i64,
        _ => fallback,
    }
}

pub struct Device {
    device: Proxy,
    properties_match: RefCell<Match>,
    load_call: RefCell<PendingCall>,
    enable_call: RefCell<PendingCall>,
    properties: RefCell<VariantMap>,
    ready: Cell<bool>,

    pub ready_changed: Signal<()>,
    /// With the properties that changed; a read's answer reports all of them.
    pub properties_changed: Signal<VariantMap>,
}

impl Device {
    /// The device at its object path, e.g.
    /// /org/freedesktop/UPower/devices/battery_BAT0, on the system bus.
    pub fn new(path: &str) -> Rc<Device> {
        Self::with_bus(path, Bus::system().as_ref())
    }

    pub fn with_bus(path: &str, bus: Option<&Bus>) -> Rc<Device> {
        let device = Rc::new(Device {
            device: Proxy::new(bus, SERVICE, path, INTERFACE),
            properties_match: RefCell::new(Match::default()),
            load_call: RefCell::new(PendingCall::default()),
            enable_call: RefCell::new(PendingCall::default()),
            properties: RefCell::new(VariantMap::new()),
            ready: Cell::new(false),
            ready_changed: Signal::new(),
            properties_changed: Signal::new(),
        });
        let weak = Rc::downgrade(&device);
        *device.properties_match.borrow_mut() = device.device.on_properties_changed(move |changed, _| {
            if let Some(device) = weak.upgrade() {
                device.merge(changed);
                device.properties_changed.emit(changed);
            }
        });
        let weak = Rc::downgrade(&device);
        *device.load_call.borrow_mut() = device.device.get_all_async(move |reply| {
            let Some(device) = weak.upgrade() else { return };
            if let Ok(properties) = reply {
                device.merge(&properties);
                device.properties_changed.emit(&properties);
            }
            if !device.ready.get() {
                device.ready.set(true);
                device.ready_changed.fire();
            }
        });
        device
    }

    pub fn path(&self) -> &str {
        self.device.path()
    }

    /// Whether the first read has answered.
    pub fn is_ready(&self) -> bool {
        self.ready.get()
    }

    /// The properties as last read or announced; empty when UPower has none.
    pub fn properties(&self) -> VariantMap {
        self.properties.borrow().clone()
    }

    /// The device's directory name in /sys/class/power_supply, e.g. "BAT0".
    pub fn native_path(&self) -> String {
        self.properties.borrow().get("NativePath").map(|v| variant::value_or(v, String::new())).unwrap_or_default()
    }

    /// UPower's charge limit; UPower before 1.90 has none of it.
    pub fn charge_threshold_supported(&self) -> bool {
        self.properties.borrow().get("ChargeThresholdSupported").is_some_and(|v| variant::value_or(v, false))
    }

    pub fn charge_threshold_enabled(&self) -> bool {
        self.properties.borrow().get("ChargeThresholdEnabled").is_some_and(|v| variant::value_or(v, false))
    }

    pub fn charge_start_threshold(&self) -> i32 {
        self.properties.borrow().get("ChargeStartThreshold").map_or(0, |v| integer_value(v, 0) as i32)
    }

    pub fn charge_end_threshold(&self) -> i32 {
        self.properties.borrow().get("ChargeEndThreshold").map_or(0, |v| integer_value(v, 0) as i32)
    }

    /// Turns the charge limit on or off between the thresholds the system
    /// sets. Polkit lets the active session through and asks anyone else.
    pub fn enable_charge_threshold(&self, enabled: bool, done: impl FnOnce(&Error) + 'static) {
        let mut device = Proxy::new(self.device.bus(), SERVICE, self.device.path(), INTERFACE);
        device.set_interactive_authorization_allowed(true);
        // Long enough for an authentication dialog.
        device.set_timeout(Some(Duration::from_secs(120)));
        *self.enable_call.borrow_mut() = device.call_async("EnableChargeThreshold", &(enabled,), move |reply| {
            done(&bus::error_of_reply(&reply));
        });
    }

    /// The samples over the last `timespan` seconds, at most `resolution`
    /// of them, newest first as UPower returns them; nothing on an error.
    pub fn history(
        &self,
        kind: HistoryType,
        timespan: u32,
        resolution: u32,
        done: impl FnOnce(Option<Vec<HistorySample>>) + 'static,
    ) -> PendingCall {
        let kind = match kind {
            HistoryType::Rate => "rate",
            HistoryType::Charge => "charge",
        };
        self.device.call_async("GetHistory", &(kind, timespan, resolution), move |reply| {
            let samples = bus::value::<Vec<(u32, f64, u32)>>(&reply, 0);
            done(samples.map(|samples| {
                samples.into_iter().map(|(time, value, state)| HistorySample { time, value, state }).collect()
            }));
        })
    }

    fn merge(&self, properties: &VariantMap) {
        let mut own = self.properties.borrow_mut();
        for (name, value) in properties {
            own.insert(name.clone(), value.clone());
        }
    }
}
