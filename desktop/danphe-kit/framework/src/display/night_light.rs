// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The night light danphe-services keeps. Its state is read once, without
//! blocking, and then follows the service's change signals; a setter shows
//! its value at once and the service's answer settles it.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use danphe_base::Signal;

use crate::bus::{Bus, Match, NameWatch, PendingCall, Proxy};
use crate::variant::{self, FromVariant};

const SERVICE: &str = "org.danphe.Services";
const PATH: &str = "/org/danphe/Services/NightLight";
const INTERFACE: &str = "org.danphe.Services.NightLight";

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Schedule {
    Never = 0,
    SunsetToSunrise = 1,
    Custom = 2,
}

pub struct NightLight {
    service: Proxy,
    watch: RefCell<NameWatch>,
    load_call: RefCell<PendingCall>,
    matches: RefCell<Vec<Match>>,
    loaded: Cell<bool>,
    available: Cell<bool>,
    enabled: Cell<bool>,
    temperature: Cell<f64>,
    schedule: Cell<i32>,
    custom_start: Cell<i32>,
    custom_end: Cell<i32>,
    preview: Cell<bool>,
    sunset: Cell<i32>,
    sunrise: Cell<i32>,

    /// Any value changed.
    pub changed: Signal<()>,
}

impl NightLight {
    /// On the session bus.
    pub fn new() -> Rc<NightLight> {
        Self::with_bus(Bus::session().as_ref())
    }

    pub fn with_bus(bus: Option<&Bus>) -> Rc<NightLight> {
        let light = Rc::new(NightLight {
            service: Proxy::new(bus, SERVICE, PATH, INTERFACE),
            watch: RefCell::new(NameWatch::default()),
            load_call: RefCell::new(PendingCall::default()),
            matches: RefCell::new(Vec::new()),
            loaded: Cell::new(false),
            available: Cell::new(false),
            enabled: Cell::new(false),
            temperature: Cell::new(0.5),
            schedule: Cell::new(Schedule::Never as i32),
            custom_start: Cell::new(18 * 60),
            custom_end: Cell::new(6 * 60),
            preview: Cell::new(false),
            sunset: Cell::new(18 * 60),
            sunrise: Cell::new(6 * 60),
            changed: Signal::new(),
        });
        let Some(bus) = bus else { return light };
        let follow_bool = |member: &str, field: fn(&NightLight) -> &Cell<bool>| {
            let weak = Rc::downgrade(&light);
            light.service.on_signal(member, move |message| {
                if let (Some(light), Some(value)) = (weak.upgrade(), variant::argument::<bool>(message, 0)) {
                    light.update(field(&light), value);
                }
            })
        };
        let follow_int = |member: &str, field: fn(&NightLight) -> &Cell<i32>| {
            let weak = Rc::downgrade(&light);
            light.service.on_signal(member, move |message| {
                if let (Some(light), Some(value)) = (weak.upgrade(), variant::argument::<i32>(message, 0)) {
                    light.update(field(&light), value);
                }
            })
        };
        let matches = vec![
            follow_bool("enabledChanged", |l| &l.enabled),
            follow_bool("availableChanged", |l| &l.available),
            follow_int("scheduleChanged", |l| &l.schedule),
            follow_int("customStartChanged", |l| &l.custom_start),
            follow_int("customEndChanged", |l| &l.custom_end),
            follow_int("sunsetChanged", |l| &l.sunset),
            follow_int("sunriseChanged", |l| &l.sunrise),
        ];
        light.matches.borrow_mut().extend(matches);
        let weak = Rc::downgrade(&light);
        let temperature = light.service.on_signal("temperatureChanged", move |message| {
            if let (Some(light), Some(value)) = (weak.upgrade(), variant::argument::<f64>(message, 0)) {
                light.update(&light.temperature, value);
            }
        });
        light.matches.borrow_mut().push(temperature);
        // Reports the owner at once, which starts the first read.
        let weak = Rc::downgrade(&light);
        *light.watch.borrow_mut() = bus.watch_name(SERVICE, move |owner| {
            if let (Some(light), false) = (weak.upgrade(), owner.is_empty()) {
                light.load();
            }
        });
        light
    }

    fn update<T: PartialEq + Copy>(&self, member: &Cell<T>, value: T) {
        if member.get() == value {
            return;
        }
        member.set(value);
        self.changed.fire();
    }

    fn load(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        *self.load_call.borrow_mut() = self.service.get_all_async(move |reply| {
            let Some(light) = weak.upgrade() else { return };
            let Ok(values) = reply else { return };
            fn value<T: FromVariant>(values: &crate::variant::VariantMap, name: &str, fallback: T) -> T {
                variant::entry_or(values, name, fallback)
            }
            light.enabled.set(value(&values, "enabled", false));
            light.temperature.set(value(&values, "temperature", light.temperature.get()));
            light.schedule.set(value(&values, "schedule", 0));
            light.custom_start.set(value(&values, "customStart", light.custom_start.get()));
            light.custom_end.set(value(&values, "customEnd", light.custom_end.get()));
            light.available.set(value(&values, "available", false));
            light.sunset.set(value(&values, "sunset", light.sunset.get()));
            light.sunrise.set(value(&values, "sunrise", light.sunrise.get()));
            light.loaded.set(true);
            light.changed.fire();
        });
    }

    pub fn loaded(&self) -> bool {
        self.loaded.get()
    }

    /// Whether a display can be tinted at all.
    pub fn available(&self) -> bool {
        self.available.get()
    }

    pub fn enabled(&self) -> bool {
        self.enabled.get()
    }

    pub fn set_enabled(&self, enabled: bool) {
        if enabled == self.enabled.get() {
            return;
        }
        self.update(&self.enabled, enabled);
        self.service.send("setEnabled", &(enabled,));
    }

    /// How warm, from 0 to 1.
    pub fn temperature(&self) -> f64 {
        self.temperature.get()
    }

    pub fn set_temperature(&self, temperature: f64) {
        if temperature == self.temperature.get() {
            return;
        }
        self.update(&self.temperature, temperature);
        self.service.send("setTemperature", &(temperature,));
    }

    pub fn schedule(&self) -> i32 {
        self.schedule.get()
    }

    pub fn set_schedule(&self, schedule: i32) {
        if schedule == self.schedule.get() {
            return;
        }
        self.update(&self.schedule, schedule);
        self.service.send("setSchedule", &(schedule,));
    }

    /// Minutes after midnight.
    pub fn custom_start(&self) -> i32 {
        self.custom_start.get()
    }

    pub fn set_custom_start(&self, minutes: i32) {
        if minutes == self.custom_start.get() {
            return;
        }
        self.update(&self.custom_start, minutes);
        self.service.send("setCustomStart", &(minutes,));
    }

    pub fn custom_end(&self) -> i32 {
        self.custom_end.get()
    }

    pub fn set_custom_end(&self, minutes: i32) {
        if minutes == self.custom_end.get() {
            return;
        }
        self.update(&self.custom_end, minutes);
        self.service.send("setCustomEnd", &(minutes,));
    }

    /// The next sunset and sunrise the schedule turns at, in minutes after
    /// midnight.
    pub fn sunset(&self) -> i32 {
        self.sunset.get()
    }

    pub fn sunrise(&self) -> i32 {
        self.sunrise.get()
    }

    /// Shows the temperature while the night light is off; the service ends
    /// it if this process leaves the bus.
    pub fn preview(&self) -> bool {
        self.preview.get()
    }

    pub fn set_preview(&self, preview: bool) {
        if preview == self.preview.get() {
            return;
        }
        self.update(&self.preview, preview);
        self.service.send("setPreview", &(preview,));
    }
}
