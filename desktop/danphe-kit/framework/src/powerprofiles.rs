// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! power-profiles-daemon's profiles, read asynchronously and kept up to
//! date from its PropertiesChanged, so the getters never block.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use danphe_base::Signal;

use crate::bus::{Bus, Match, PendingCall, Proxy};
use crate::variant::{self, VariantMap};

const SERVICE: &str = "org.freedesktop.UPower.PowerProfiles";
const PATH: &str = "/org/freedesktop/UPower/PowerProfiles";

pub struct PowerProfiles {
    daemon: Proxy,
    properties_match: RefCell<Match>,
    load_call: RefCell<PendingCall>,
    set_call: RefCell<PendingCall>,
    ready: Cell<bool>,
    profiles: RefCell<Vec<String>>,
    active_profile: RefCell<String>,
    performance_degraded: RefCell<String>,

    pub ready_changed: Signal<()>,
    pub profiles_changed: Signal<()>,
    pub active_profile_changed: Signal<()>,
    pub performance_degraded_changed: Signal<()>,
}

impl PowerProfiles {
    /// On the system bus.
    pub fn new() -> Rc<PowerProfiles> {
        Self::with_bus(Bus::system().as_ref())
    }

    pub fn with_bus(bus: Option<&Bus>) -> Rc<PowerProfiles> {
        let profiles = Rc::new(PowerProfiles {
            daemon: Proxy::new(bus, SERVICE, PATH, SERVICE),
            properties_match: RefCell::new(Match::default()),
            load_call: RefCell::new(PendingCall::default()),
            set_call: RefCell::new(PendingCall::default()),
            ready: Cell::new(false),
            profiles: RefCell::new(Vec::new()),
            active_profile: RefCell::new(String::new()),
            performance_degraded: RefCell::new(String::new()),
            ready_changed: Signal::new(),
            profiles_changed: Signal::new(),
            active_profile_changed: Signal::new(),
            performance_degraded_changed: Signal::new(),
        });
        let weak = Rc::downgrade(&profiles);
        *profiles.properties_match.borrow_mut() = profiles.daemon.on_properties_changed(move |changed, _| {
            if let Some(profiles) = weak.upgrade() {
                profiles.update(changed);
            }
        });
        Self::load(&profiles);
        profiles
    }

    /// Whether the daemon has answered once.
    pub fn is_ready(&self) -> bool {
        self.ready.get()
    }

    /// The profile names in the daemon's order, e.g. "power-saver", "balanced".
    pub fn profiles(&self) -> Vec<String> {
        self.profiles.borrow().clone()
    }

    pub fn active_profile(&self) -> String {
        self.active_profile.borrow().clone()
    }

    /// Why the performance profile holds back, e.g. "lap-detected"; empty
    /// when it does not.
    pub fn performance_degraded(&self) -> String {
        self.performance_degraded.borrow().clone()
    }

    /// Shown as active at once; a refused switch, which announces nothing,
    /// reads the daemon's profile back.
    pub fn set_active_profile(self: &Rc<Self>, profile: &str) {
        if *self.active_profile.borrow() == profile || !self.profiles.borrow().iter().any(|p| p == profile) {
            return;
        }
        let weak = Rc::downgrade(self);
        *self.set_call.borrow_mut() = self.daemon.set_property_async("ActiveProfile", &variant::string(profile), move |reply| {
            if reply.is_err() {
                if let Some(profiles) = weak.upgrade() {
                    Self::load(&profiles);
                }
            }
        });
        *self.active_profile.borrow_mut() = profile.to_owned();
        self.active_profile_changed.fire();
    }

    fn load(profiles: &Rc<PowerProfiles>) {
        let weak: Weak<PowerProfiles> = Rc::downgrade(profiles);
        *profiles.load_call.borrow_mut() = profiles.daemon.get_all_async(move |reply| {
            let Some(profiles) = weak.upgrade() else { return };
            if let Ok(properties) = reply {
                profiles.update(&properties);
            }
            if !profiles.ready.get() {
                profiles.ready.set(true);
                profiles.ready_changed.fire();
            }
        });
    }

    fn update(&self, properties: &VariantMap) {
        if let Some(value) = properties.get("Profiles") {
            let list: Vec<VariantMap> = variant::value_or(value, Vec::new());
            let names: Vec<String> = list
                .iter()
                .filter_map(|profile| profile.get("Profile").map(|name| variant::value_or(name, String::new())))
                .collect();
            if names != *self.profiles.borrow() {
                *self.profiles.borrow_mut() = names;
                self.profiles_changed.fire();
            }
        }
        if let Some(value) = properties.get("ActiveProfile") {
            let profile = variant::value_or(value, String::new());
            if profile != *self.active_profile.borrow() {
                *self.active_profile.borrow_mut() = profile;
                self.active_profile_changed.fire();
            }
        }
        if let Some(value) = properties.get("PerformanceDegraded") {
            let degraded = variant::value_or(value, String::new());
            if degraded != *self.performance_degraded.borrow() {
                *self.performance_degraded.borrow_mut() = degraded;
                self.performance_degraded_changed.fire();
            }
        }
    }
}
