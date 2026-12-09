// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The night light's preferences and schedule, at
//! /org/danphe/Services/NightLight; the compositor only animates the
//! strength it is sent. A change the person makes takes a second, a
//! scheduled one a minute.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::time::Duration;

use danphe_base::{Signal, Subscription};
use zbus::message::Header;
use zbus::object_server::SignalEmitter;
use zbus::{fdo, interface};

use crate::bus::{Bus, NameWatch};
use crate::display::DisplayClient;
use crate::schedule::{Clock, DateTime, Keys, ScheduledFeature, MANUAL_DURATION};
use crate::served::Part;
use crate::settings::Settings;

pub const PATH: &str = "/org/danphe/Services/NightLight";
pub const INTERFACE: &str = "org.danphe.Services.NightLight";

// Settings sends a held slider's value every 100 ms; a second would trail it.
const PREVIEW_DURATION: Duration = Duration::from_millis(100);
const DEFAULT_TEMPERATURE: f64 = 0.5;

pub struct NightLight {
    this: Weak<NightLight>,
    feature: Rc<ScheduledFeature>,
    display: Rc<DisplayClient>,
    bus: RefCell<Option<Bus>>,
    preview_watch: RefCell<NameWatch>,
    subscriptions: RefCell<Vec<Subscription>>,
    temperature: Cell<f64>,
    available: Cell<bool>,
    previewing: Cell<bool>,
    temperature_changed: Signal<f64>,
    available_changed: Signal<bool>,
}

impl NightLight {
    /// `display_service` names the compositor's display service on
    /// `session`; tests run one of their own.
    pub fn new(settings: Settings, clock: Clock, display_service: &str, session: Option<Bus>) -> Rc<NightLight> {
        let keys = Keys {
            group: "NightLight",
            enabled: "Enabled",
            schedule: "Schedule",
            hold_until: "HoldUntil",
            custom_start: "CustomStart",
            custom_end: "CustomEnd",
        };
        let feature = ScheduledFeature::new(keys, settings.clone(), clock);
        let temperature = settings.double_value("NightLight/Temperature", DEFAULT_TEMPERATURE);
        let light = Rc::new_cyclic(|this| NightLight {
            this: this.clone(),
            feature,
            display: DisplayClient::new(session, display_service),
            bus: RefCell::new(None),
            preview_watch: RefCell::new(NameWatch::default()),
            subscriptions: RefCell::new(Vec::new()),
            temperature: Cell::new(if temperature.is_finite() { temperature.clamp(0.0, 1.0) } else { DEFAULT_TEMPERATURE }),
            available: Cell::new(false),
            previewing: Cell::new(false),
            temperature_changed: Signal::new(),
            available_changed: Signal::new(),
        });
        let weak = light.this.clone();
        let state = light.display.state_changed().connect(move |_| {
            if let Some(light) = weak.upgrade() {
                light.update_available();
            }
        });
        // A compositor that starts, or starts again, shows no tint until told.
        let weak = light.this.clone();
        let availability = light.display.availability_changed().connect(move |_| {
            if let Some(light) = weak.upgrade() {
                light.send_to_compositor(MANUAL_DURATION);
            }
        });
        light.subscriptions.borrow_mut().extend([state, availability]);
        let weak = light.this.clone();
        light.feature.set_show_enabled(move |duration| {
            if let Some(light) = weak.upgrade() {
                light.send_to_compositor(duration);
            }
        });
        light.feature.start();
        light
    }

    /// The schedule and the toggle it shares with dark mode's.
    pub fn feature(&self) -> &Rc<ScheduledFeature> {
        &self.feature
    }

    /// Says what changes on `bus` from now on; its object is served there.
    pub fn publish(&self, bus: &Bus) {
        *self.bus.borrow_mut() = Some(bus.clone());
        let emit_i32 = |member: &'static str, signal: &Signal<i32>| {
            let weak = self.this.clone();
            signal.connect(move |value| {
                if let Some(light) = weak.upgrade() {
                    light.emit(member, &(*value,));
                }
            })
        };
        let weak = self.this.clone();
        let enabled = self.feature.enabled_changed().connect(move |value| {
            if let Some(light) = weak.upgrade() {
                light.emit("enabledChanged", &(*value,));
            }
        });
        let weak = self.this.clone();
        let temperature = self.temperature_changed.connect(move |value| {
            if let Some(light) = weak.upgrade() {
                light.emit("temperatureChanged", &(*value,));
            }
        });
        let weak = self.this.clone();
        let available = self.available_changed.connect(move |value| {
            if let Some(light) = weak.upgrade() {
                light.emit("availableChanged", &(*value,));
            }
        });
        let subscriptions = [
            enabled,
            temperature,
            emit_i32("scheduleChanged", self.feature.schedule_changed()),
            emit_i32("customStartChanged", self.feature.custom_start_changed()),
            emit_i32("customEndChanged", self.feature.custom_end_changed()),
            available,
            emit_i32("sunsetChanged", self.feature.sunset_changed()),
            emit_i32("sunriseChanged", self.feature.sunrise_changed()),
        ];
        self.subscriptions.borrow_mut().extend(subscriptions);
    }

    fn emit(&self, member: &str, body: &(impl serde::Serialize + zbus::zvariant::DynamicType)) {
        if let Some(bus) = self.bus.borrow().clone() {
            bus.emit_signal(PATH, INTERFACE, member, body);
        }
    }

    pub fn enabled(&self) -> bool {
        self.feature.enabled()
    }

    /// The strength, from 0 to 1.
    pub fn temperature(&self) -> f64 {
        self.temperature.get()
    }

    /// Whether a display the compositor shows can be tinted.
    pub fn available(&self) -> bool {
        self.available.get()
    }

    /// Whether the temperature shows while the night light is off, as it
    /// does while Settings' slider is held.
    pub fn previewing(&self) -> bool {
        self.previewing.get()
    }

    pub fn next_checkpoint(&self) -> DateTime {
        self.feature.next_checkpoint()
    }

    pub fn enabled_changed(&self) -> &Signal<bool> {
        self.feature.enabled_changed()
    }

    pub fn set_enabled(&self, enabled: bool) {
        self.feature.set_enabled(enabled);
    }

    pub fn set_temperature(&self, temperature: f64) {
        if !temperature.is_finite() {
            return;
        }
        let temperature = temperature.clamp(0.0, 1.0);
        if temperature == self.temperature.get() {
            return;
        }
        self.temperature.set(temperature);
        let settings = self.feature.settings();
        settings.set_double("NightLight/Temperature", temperature);
        settings.sync();
        if self.previewing.get() {
            self.send_to_compositor(PREVIEW_DURATION);
        } else if self.enabled() {
            self.send_to_compositor(MANUAL_DURATION);
        }
        self.temperature_changed.emit(&temperature);
    }

    /// Ends by itself when `caller`, a bus name, leaves the bus.
    pub fn set_preview(&self, preview: bool, caller: &str) {
        if !preview {
            self.end_preview();
            return;
        }
        // A caller that crashes mid-drag must not leave the screen tinted.
        let bus = self.bus.borrow().clone();
        if let (false, Some(bus)) = (caller.is_empty(), bus) {
            let weak = self.this.clone();
            *self.preview_watch.borrow_mut() = bus.watch_name(caller, move |owner| {
                if owner.is_empty() {
                    if let Some(light) = weak.upgrade() {
                        light.end_preview();
                    }
                }
            });
        }
        if self.previewing.replace(true) {
            return;
        }
        if !self.enabled() {
            self.send_to_compositor(MANUAL_DURATION);
        }
    }

    fn end_preview(&self) {
        let watch = std::mem::take(&mut *self.preview_watch.borrow_mut());
        drop(watch);
        if !self.previewing.replace(false) {
            return;
        }
        if !self.enabled() {
            self.send_to_compositor(MANUAL_DURATION);
        }
    }

    fn send_to_compositor(&self, duration: Duration) {
        // Until its state has loaded, availability_changed sends it all.
        if self.display.available() {
            let strength = if self.enabled() || self.previewing.get() { self.temperature.get() } else { 0.0 };
            self.display.set_night_light(strength, duration.as_millis() as u32);
        }
    }

    fn update_available(&self) {
        let available = self.display.night_light_available();
        if available == self.available.get() {
            return;
        }
        self.available.set(available);
        self.available_changed.emit(&available);
    }
}

/// org.danphe.Services.NightLight.
pub struct NightLightInterface {
    pub part: Part<NightLight>,
}

#[interface(name = "org.danphe.Services.NightLight")]
impl NightLightInterface {
    #[zbus(property, name = "enabled")]
    async fn enabled(&self) -> fdo::Result<bool> {
        self.part.run(|light| light.enabled()).await
    }

    #[zbus(property, name = "temperature")]
    async fn temperature(&self) -> fdo::Result<f64> {
        self.part.run(|light| light.temperature()).await
    }

    #[zbus(property, name = "schedule")]
    async fn schedule(&self) -> fdo::Result<i32> {
        self.part.run(|light| light.feature.schedule()).await
    }

    #[zbus(property, name = "customStart")]
    async fn custom_start(&self) -> fdo::Result<i32> {
        self.part.run(|light| light.feature.custom_start()).await
    }

    #[zbus(property, name = "customEnd")]
    async fn custom_end(&self) -> fdo::Result<i32> {
        self.part.run(|light| light.feature.custom_end()).await
    }

    #[zbus(property, name = "available")]
    async fn available(&self) -> fdo::Result<bool> {
        self.part.run(|light| light.available()).await
    }

    #[zbus(property, name = "sunset")]
    async fn sunset(&self) -> fdo::Result<i32> {
        self.part.run(|light| light.feature.sunset()).await
    }

    #[zbus(property, name = "sunrise")]
    async fn sunrise(&self) -> fdo::Result<i32> {
        self.part.run(|light| light.feature.sunrise()).await
    }

    #[zbus(name = "setEnabled")]
    async fn set_enabled(&self, enabled: bool) -> fdo::Result<()> {
        self.part.run(move |light| light.set_enabled(enabled)).await
    }

    #[zbus(name = "setTemperature")]
    async fn set_temperature(&self, temperature: f64) -> fdo::Result<()> {
        self.part.run(move |light| light.set_temperature(temperature)).await
    }

    #[zbus(name = "setSchedule")]
    async fn set_schedule(&self, schedule: i32) -> fdo::Result<()> {
        self.part.run(move |light| light.feature.set_schedule(schedule)).await
    }

    #[zbus(name = "setCustomStart")]
    async fn set_custom_start(&self, minutes: i32) -> fdo::Result<()> {
        self.part.run(move |light| light.feature.set_custom_start(minutes)).await
    }

    #[zbus(name = "setCustomEnd")]
    async fn set_custom_end(&self, minutes: i32) -> fdo::Result<()> {
        self.part.run(move |light| light.feature.set_custom_end(minutes)).await
    }

    #[zbus(name = "setPreview")]
    async fn set_preview(&self, preview: bool, #[zbus(header)] header: Header<'_>) -> fdo::Result<()> {
        let caller = header.sender().map(|sender| sender.to_string()).unwrap_or_default();
        self.part.run(move |light| light.set_preview(preview, &caller)).await
    }

    #[zbus(signal, name = "enabledChanged")]
    async fn signal_enabled_changed(emitter: &SignalEmitter<'_>, enabled: bool) -> zbus::Result<()>;

    #[zbus(signal, name = "temperatureChanged")]
    async fn signal_temperature_changed(emitter: &SignalEmitter<'_>, temperature: f64) -> zbus::Result<()>;

    #[zbus(signal, name = "scheduleChanged")]
    async fn signal_schedule_changed(emitter: &SignalEmitter<'_>, schedule: i32) -> zbus::Result<()>;

    #[zbus(signal, name = "customStartChanged")]
    async fn signal_custom_start_changed(emitter: &SignalEmitter<'_>, minutes: i32) -> zbus::Result<()>;

    #[zbus(signal, name = "customEndChanged")]
    async fn signal_custom_end_changed(emitter: &SignalEmitter<'_>, minutes: i32) -> zbus::Result<()>;

    #[zbus(signal, name = "availableChanged")]
    async fn signal_available_changed(emitter: &SignalEmitter<'_>, available: bool) -> zbus::Result<()>;

    #[zbus(signal, name = "sunsetChanged")]
    async fn signal_sunset_changed(emitter: &SignalEmitter<'_>, minutes: i32) -> zbus::Result<()>;

    #[zbus(signal, name = "sunriseChanged")]
    async fn signal_sunrise_changed(emitter: &SignalEmitter<'_>, minutes: i32) -> zbus::Result<()>;
}
