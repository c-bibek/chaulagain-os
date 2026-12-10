// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The clock settings client against a stand-in timedated.

#![cfg(feature = "timedate")]

mod support;

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use danphe_base::EventLoop;
use danphe_framework::timedate::TimeDate;
use danphe_framework::variant;
use support::{Answer, Refusal, StandIn, TestBus, wait_for};
use zbus::zvariant::OwnedValue;

const SERVICE: &str = "org.freedesktop.timedate1";
const PATH: &str = "/org/freedesktop/timedate1";

fn timedated(bus: &TestBus) -> StandIn {
    let service = StandIn::new(bus);
    service.declare_real(&[SERVICE]);
    service.with(|state| {
        let values = state.objects.entry(PATH.into()).or_default().entry(SERVICE.into()).or_default();
        values.insert("Timezone".into(), variant::string("Asia/Singapore"));
        values.insert("LocalRTC".into(), OwnedValue::from(false));
        values.insert("CanNTP".into(), OwnedValue::from(true));
        values.insert("NTP".into(), OwnedValue::from(true));
        values.insert("NTPSynchronized".into(), OwnedValue::from(true));
        values.insert("TimeUSec".into(), OwnedValue::from(1_765_000_000_000_000u64));
        values.insert("RTCTimeUSec".into(), OwnedValue::from(1_765_000_000_000_000u64));
    });
    service.method(SERVICE, "SetNTP", |context, call| {
        context.state.flags.insert("interactive".into(), call.interactive);
        context.set(PATH, SERVICE, "NTP", OwnedValue::from(call.argument::<bool>(0).unwrap()));
        Answer::Reply(vec![])
    });
    service.method(SERVICE, "SetTimezone", |context, call| {
        context.state.flags.insert("interactive".into(), call.interactive);
        let zone = call.argument::<String>(0).unwrap();
        if zone == "Nowhere/Land" {
            return Answer::Error(Refusal::new("org.freedesktop.timedate1.InvalidTimezone", "Invalid or not installed time zone"));
        }
        context.set_after_reply(PATH, SERVICE, "Timezone", variant::string(&zone));
        Answer::Reply(vec![])
    });
    assert!(service.serve(SERVICE));
    service
}

#[test]
fn reads_at_once_and_follows_changes() {
    let event_loop = EventLoop::new().unwrap();
    let Some(bus) = TestBus::start() else { return };
    let service = timedated(&bus);
    let time_date = TimeDate::with_bus(Some(&bus.client()));
    assert!(time_date.is_available());
    assert_eq!(time_date.timezone(), "Asia/Singapore");
    assert!(time_date.ntp());
    assert!(time_date.can_ntp());
    assert!(time_date.ntp_synchronized());
    assert!(!time_date.local_rtc());

    let changes = Rc::new(Cell::new(0));
    let c = changes.clone();
    let _subscription = time_date.changed.connect(move |_| c.set(c.get() + 1));
    let error = Rc::new(RefCell::new(String::from("unset")));
    let e = error.clone();
    time_date.set_ntp(false, move |message| *e.borrow_mut() = message.to_owned());
    assert!(wait_for(&event_loop, || *error.borrow() != "unset" && !time_date.ntp()));
    assert_eq!(*error.borrow(), "");
    assert!(changes.get() >= 1);
    assert!(service.with(|state| state.flag("interactive")));
}

#[test]
fn sets_the_timezone() {
    let event_loop = EventLoop::new().unwrap();
    let Some(bus) = TestBus::start() else { return };
    let service = timedated(&bus);
    // The reply alone, without PropertiesChanged, as it may come later.
    service.method(SERVICE, "SetTimezone", |context, call| {
        let zone = call.argument::<String>(0).unwrap();
        if zone == "Nowhere/Land" {
            return Answer::Error(Refusal::new("org.freedesktop.timedate1.InvalidTimezone", "Invalid or not installed time zone"));
        }
        context.state.objects.get_mut(PATH).unwrap().get_mut(SERVICE).unwrap().insert("Timezone".into(), variant::string(&zone));
        Answer::Reply(vec![])
    });
    let time_date = TimeDate::with_bus(Some(&bus.client()));
    let error = Rc::new(RefCell::new(String::from("unset")));
    let e = error.clone();
    time_date.set_timezone("Europe/Berlin", move |message| *e.borrow_mut() = message.to_owned());
    assert!(wait_for(&event_loop, || *error.borrow() != "unset"));
    assert_eq!(*error.borrow(), "");
    // Known from the reply, before PropertiesChanged.
    assert_eq!(time_date.timezone(), "Europe/Berlin");

    *error.borrow_mut() = "unset".into();
    let e = error.clone();
    time_date.set_timezone("Nowhere/Land", move |message| *e.borrow_mut() = message.to_owned());
    assert!(wait_for(&event_loop, || *error.borrow() != "unset"));
    assert_eq!(*error.borrow(), "Invalid or not installed time zone");
    assert_eq!(time_date.timezone(), "Europe/Berlin");
    assert_eq!(service.last("SetTimezone").unwrap().signature, "sb");
}

#[test]
fn without_the_service_nothing_is_available() {
    let _event_loop = EventLoop::new().unwrap();
    let Some(bus) = TestBus::start() else { return };
    let time_date = TimeDate::with_bus(Some(&bus.client()));
    assert!(!time_date.is_available());
    assert_eq!(time_date.timezone(), "");
    let none = TimeDate::with_bus(None);
    assert!(!none.is_available());
}
