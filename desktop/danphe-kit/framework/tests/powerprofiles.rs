// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The power profiles client against a stand-in power-profiles-daemon.

#![cfg(feature = "powerprofiles")]

mod support;

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use danphe_base::EventLoop;
use danphe_framework::powerprofiles::PowerProfiles;
use danphe_framework::variant::{self, VariantMap};
use support::{Refusal, StandIn, TestBus, run_for, wait_for};

const SERVICE: &str = "org.freedesktop.UPower.PowerProfiles";
const PATH: &str = "/org/freedesktop/UPower/PowerProfiles";

fn profiles_value(names: &[&str]) -> zbus::zvariant::OwnedValue {
    let list: Vec<VariantMap> = names
        .iter()
        .map(|name| {
            let mut profile = VariantMap::new();
            profile.insert("Profile".into(), variant::string(name));
            profile.insert("Driver".into(), variant::string("placeholder"));
            profile
        })
        .collect();
    variant::map_list(&list)
}

fn daemon(bus: &TestBus) -> StandIn {
    let daemon = StandIn::new(bus);
    daemon.declare_real(&[SERVICE]);
    daemon.with(|state| {
        let values = state.objects.entry(PATH.into()).or_default().entry(SERVICE.into()).or_default();
        values.insert("Profiles".into(), profiles_value(&["power-saver", "balanced", "performance"]));
        values.insert("ActiveProfile".into(), variant::string("balanced"));
        values.insert("PerformanceDegraded".into(), variant::string(""));
    });
    // As polkit does for a session it does not let through.
    daemon.setter(SERVICE, "ActiveProfile", |context, path, value| {
        if context.state.flag("refuse") {
            return Err(Refusal::new("org.freedesktop.DBus.Error.AccessDenied", "Not allowed"));
        }
        context.set(path, SERVICE, "ActiveProfile", value.clone());
        Ok(())
    });
    assert!(daemon.serve(SERVICE));
    daemon
}

fn setup() -> Option<(EventLoop, TestBus, StandIn, danphe_framework::Bus)> {
    let event_loop = EventLoop::new().unwrap();
    let bus = TestBus::start()?;
    let daemon = daemon(&bus);
    let client = bus.client();
    Some((event_loop, bus, daemon, client))
}

#[test]
fn reads_the_profiles() {
    let Some((event_loop, _bus, _daemon, client)) = setup() else { return };
    let profiles = PowerProfiles::with_bus(Some(&client));
    assert!(wait_for(&event_loop, || profiles.is_ready()));
    assert_eq!(profiles.profiles(), vec!["power-saver", "balanced", "performance"]);
    assert_eq!(profiles.active_profile(), "balanced");
    assert_eq!(profiles.performance_degraded(), "");
}

#[test]
fn a_chosen_profile_shows_at_once() {
    let Some((event_loop, _bus, daemon, client)) = setup() else { return };
    let profiles = PowerProfiles::with_bus(Some(&client));
    assert!(wait_for(&event_loop, || profiles.is_ready()));
    let changes = Rc::new(Cell::new(0));
    let c = changes.clone();
    let _subscription = profiles.active_profile_changed.connect(move |_| c.set(c.get() + 1));
    profiles.set_active_profile("power-saver");
    assert_eq!(profiles.active_profile(), "power-saver");
    assert_eq!(changes.get(), 1);
    assert!(wait_for(&event_loop, || {
        daemon.with(|state| state.property(PATH, SERVICE, "ActiveProfile")).and_then(|v| variant::get::<String>(&v))
            == Some("power-saver".into())
    }));
    run_for(&event_loop, Duration::from_millis(50));
    assert_eq!(changes.get(), 1);

    // Profiles the daemon does not have are ignored.
    profiles.set_active_profile("turbo");
    assert_eq!(profiles.active_profile(), "power-saver");
}

#[test]
fn a_refused_profile_goes_back() {
    let Some((event_loop, _bus, daemon, client)) = setup() else { return };
    daemon.with(|state| state.flags.insert("refuse".into(), true));
    let profiles = PowerProfiles::with_bus(Some(&client));
    assert!(wait_for(&event_loop, || profiles.is_ready()));
    profiles.set_active_profile("performance");
    assert_eq!(profiles.active_profile(), "performance");
    assert!(wait_for(&event_loop, || profiles.active_profile() == "balanced"));
}

#[test]
fn follows_the_daemon() {
    let Some((event_loop, _bus, daemon, client)) = setup() else { return };
    let profiles = PowerProfiles::with_bus(Some(&client));
    assert!(wait_for(&event_loop, || profiles.is_ready()));
    let degraded_changes = Rc::new(Cell::new(0));
    let list_changes = Rc::new(Cell::new(0));
    let (d, l) = (degraded_changes.clone(), list_changes.clone());
    let _degraded = profiles.performance_degraded_changed.connect(move |_| d.set(d.get() + 1));
    let _list = profiles.profiles_changed.connect(move |_| l.set(l.get() + 1));
    daemon.act(|context| {
        let mut changed = VariantMap::new();
        changed.insert("PerformanceDegraded".into(), variant::string("lap-detected"));
        changed.insert("Profiles".into(), profiles_value(&["power-saver", "balanced"]));
        for (name, value) in &changed {
            context.state.objects.get_mut(PATH).unwrap().get_mut(SERVICE).unwrap().insert(name.clone(), value.clone());
        }
        context.emit(PATH, "org.freedesktop.DBus.Properties", "PropertiesChanged", vec![
            variant::string(SERVICE),
            variant::map(&changed),
            variant::string_list(&[]),
        ]);
    });
    assert!(wait_for(&event_loop, || profiles.performance_degraded() == "lap-detected"));
    assert_eq!(degraded_changes.get(), 1);
    assert_eq!(list_changes.get(), 1);
    assert_eq!(profiles.profiles(), vec!["power-saver", "balanced"]);
}
