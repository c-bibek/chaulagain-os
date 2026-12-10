// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The fingerprint clients against a stand-in fprintd with one reader.

#![cfg(feature = "fprint")]

mod support;

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use danphe_base::EventLoop;
use danphe_framework::fprint::{EnrollmentState, Failure, Finger, Hint, Reader, ScanType};
use danphe_framework::variant;
use support::{Answer, Refusal, StandIn, TestBus, wait_for};
use zbus::zvariant::OwnedValue;

const SERVICE: &str = "net.reactivated.Fprint";
const MANAGER: &str = "net.reactivated.Fprint.Manager";
const DEVICE: &str = "net.reactivated.Fprint.Device";
const DEVICE_PATH: &str = "/net/reactivated/Fprint/Device/0";

#[derive(Default)]
struct Options {
    no_device: bool,
    deny_enroll: bool,
    busy: bool,
}

fn enrolled(service: &StandIn) -> Vec<String> {
    service.with(|state| state.values.get("enrolled").and_then(|v| variant::get::<Vec<String>>(v)).unwrap_or_default())
}

fn counter(service: &StandIn, name: &str) -> u32 {
    service.with(|state| state.values.get(name).and_then(|v| variant::get::<u32>(v)).unwrap_or(0))
}

fn bump(state: &mut support::State, name: &str) {
    let count = state.values.get(name).and_then(|v| variant::get::<u32>(v)).unwrap_or(0);
    state.values.insert(name.into(), OwnedValue::from(count + 1));
}

fn fprintd(bus: &TestBus, options: Options, fingers: &[&str]) -> StandIn {
    let service = StandIn::new(bus);
    service.declare_real(&[MANAGER, DEVICE]);
    let fingers: Vec<String> = fingers.iter().map(|f| f.to_string()).collect();
    service.with(|state| {
        state.objects.entry("/net/reactivated/Fprint/Manager".into()).or_default().entry(MANAGER.into()).or_default();
        let values = state.objects.entry(DEVICE_PATH.into()).or_default().entry(DEVICE.into()).or_default();
        values.insert("name".into(), variant::string("Test Sensor"));
        values.insert("scan-type".into(), variant::string("press"));
        values.insert("num-enroll-stages".into(), OwnedValue::from(21i32));
        values.insert("finger-present".into(), OwnedValue::from(false));
        values.insert("finger-needed".into(), OwnedValue::from(false));
        state.values.insert("enrolled".into(), variant::string_list(&fingers));
        state.flags.insert("no device".into(), options.no_device);
        state.flags.insert("deny enroll".into(), options.deny_enroll);
        state.flags.insert("busy".into(), options.busy);
    });
    service.method(MANAGER, "GetDefaultDevice", |context, _| {
        if context.state.flag("no device") {
            return Answer::Error(Refusal::new("net.reactivated.Fprint.Error.NoSuchDevice", "No devices available"));
        }
        Answer::Reply(vec![variant::object_path(DEVICE_PATH)])
    });
    service.method(DEVICE, "Claim", |context, call| {
        context.state.flags.insert("interactive".into(), call.interactive);
        if context.state.flag("busy") {
            return Answer::Error(Refusal::new("net.reactivated.Fprint.Error.AlreadyInUse", "Device was already claimed"));
        }
        bump(context.state, "claims");
        Answer::Reply(vec![])
    });
    service.method(DEVICE, "Release", |context, _| {
        bump(context.state, "releases");
        Answer::Reply(vec![])
    });
    service.method(DEVICE, "ListEnrolledFingers", |context, _| {
        let list = context.state.values.get("enrolled").and_then(|v| variant::get::<Vec<String>>(v)).unwrap_or_default();
        if list.is_empty() {
            return Answer::Error(Refusal::new("net.reactivated.Fprint.Error.NoEnrolledPrints", "No fingerprints enrolled"));
        }
        Answer::Reply(vec![variant::string_list(&list)])
    });
    service.method(DEVICE, "DeleteEnrolledFinger", |context, call| {
        let finger = call.argument::<String>(0).unwrap();
        let mut list = context.state.values.get("enrolled").and_then(|v| variant::get::<Vec<String>>(v)).unwrap_or_default();
        list.retain(|f| *f != finger);
        context.state.values.insert("enrolled".into(), variant::string_list(&list));
        Answer::Reply(vec![])
    });
    service.method(DEVICE, "EnrollStart", |context, call| {
        if context.state.flag("deny enroll") {
            return Answer::Error(Refusal::new(
                "net.reactivated.Fprint.Error.PermissionDenied",
                "Not Authorized: net.reactivated.fprint.device.enroll",
            ));
        }
        context.state.values.insert("enrolling".into(), call.arguments[0].clone());
        Answer::Reply(vec![])
    });
    service.method(DEVICE, "EnrollStop", |context, _| {
        bump(context.state, "stops");
        Answer::Reply(vec![])
    });
    assert!(service.serve(SERVICE));
    service
}

// What the driver reports while a finger is being recorded.
fn status(service: &StandIn, result: &str, done: bool) {
    service.act(|context| {
        if done && result == "enroll-completed" {
            let mut list = context.state.values.get("enrolled").and_then(|v| variant::get::<Vec<String>>(v)).unwrap_or_default();
            let finger = context.state.values.get("enrolling").and_then(|v| variant::get::<String>(v)).unwrap_or_default();
            list.push(finger);
            context.state.values.insert("enrolled".into(), variant::string_list(&list));
        }
        context.emit(DEVICE_PATH, DEVICE, "EnrollStatus", vec![variant::string(result), OwnedValue::from(done)]);
    });
}

fn setup(options: Options, fingers: &[&str]) -> Option<(EventLoop, TestBus, StandIn, Rc<Reader>)> {
    let event_loop = EventLoop::new().unwrap();
    let bus = TestBus::start()?;
    let service = fprintd(&bus, options, fingers);
    let reader = Reader::with_bus(Some(&bus.client()));
    Some((event_loop, bus, service, reader))
}

#[test]
fn reads_the_reader_and_the_stored_fingers() {
    let Some((event_loop, _bus, _service, reader)) =
        setup(Options::default(), &["right-index-finger", "left-thumb", "no-such-finger"])
    else {
        return;
    };
    assert!(wait_for(&event_loop, || reader.is_ready() && reader.is_listed()));
    assert!(reader.is_available());
    assert_eq!(reader.name(), "Test Sensor");
    assert_eq!(reader.scan_type(), ScanType::Press);
    assert_eq!(reader.enroll_stages(), 21);
    assert_eq!(reader.enrolled(), vec![Finger::LeftThumb, Finger::RightIndex]);
    assert_eq!(reader.list_error(), "");
}

#[test]
fn no_reader_means_not_available() {
    let Some((event_loop, _bus, _service, reader)) = setup(Options { no_device: true, ..Options::default() }, &[]) else {
        return;
    };
    assert!(wait_for(&event_loop, || reader.is_ready()));
    assert!(!reader.is_available());
    assert!(reader.enrolled().is_empty());
    assert!(reader.enroll(Finger::RightIndex).is_none());
}

#[test]
fn no_reader_without_the_service() {
    let event_loop = EventLoop::new().unwrap();
    let Some(bus) = TestBus::start() else { return };
    let reader = Reader::with_bus(Some(&bus.client()));
    assert!(wait_for(&event_loop, || reader.is_ready()));
    assert!(!reader.is_available());
}

#[test]
fn no_stored_fingers_is_not_an_error() {
    let Some((event_loop, _bus, _service, reader)) = setup(Options::default(), &[]) else { return };
    assert!(wait_for(&event_loop, || reader.is_listed()));
    assert!(reader.enrolled().is_empty());
    assert_eq!(reader.list_error(), "");
}

#[test]
fn deleting_claims_the_reader_and_gives_it_back() {
    let Some((event_loop, _bus, service, reader)) = setup(Options::default(), &["right-index-finger", "left-thumb"]) else {
        return;
    };
    assert!(wait_for(&event_loop, || reader.is_listed()));
    let result: Rc<RefCell<Option<Failure>>> = Rc::new(RefCell::new(None));
    let r = result.clone();
    reader.remove(Finger::LeftThumb, move |failure, _| *r.borrow_mut() = Some(failure));
    assert!(wait_for(&event_loop, || result.borrow().is_some()));
    assert_eq!(*result.borrow(), Some(Failure::None));
    assert!(service.with(|state| state.flag("interactive")));
    assert!(wait_for(&event_loop, || counter(&service, "releases") == 1));
    assert_eq!(counter(&service, "claims"), 1);
    assert_eq!(enrolled(&service), vec!["right-index-finger".to_owned()]);
    assert!(wait_for(&event_loop, || reader.enrolled().len() == 1));
    assert_eq!(reader.enrolled()[0], Finger::RightIndex);
}

#[test]
fn deleting_while_the_reader_is_busy_fails() {
    let Some((event_loop, _bus, service, reader)) =
        setup(Options { busy: true, ..Options::default() }, &["right-index-finger"])
    else {
        return;
    };
    assert!(wait_for(&event_loop, || reader.is_listed()));
    let result: Rc<RefCell<Option<Failure>>> = Rc::new(RefCell::new(None));
    let r = result.clone();
    reader.remove(Finger::RightIndex, move |failure, _| *r.borrow_mut() = Some(failure));
    assert!(wait_for(&event_loop, || result.borrow().is_some()));
    assert_eq!(*result.borrow(), Some(Failure::InUse));
    assert_eq!(enrolled(&service).len(), 1);
}

#[test]
fn enrollment_follows_the_scans() {
    let Some((event_loop, _bus, service, reader)) = setup(Options::default(), &[]) else { return };
    assert!(wait_for(&event_loop, || reader.is_listed()));
    let enrollment = reader.enroll(Finger::LeftIndex).unwrap();
    assert_eq!(enrollment.state(), EnrollmentState::Starting);
    assert_eq!(enrollment.stages(), 21);
    assert!(wait_for(&event_loop, || enrollment.state() == EnrollmentState::Scanning));
    assert!(service.with(|state| state.flag("interactive")));
    assert_eq!(
        service.with(|state| state.values.get("enrolling").and_then(|v| variant::get::<String>(v))),
        Some("left-index-finger".into())
    );

    status(&service, "enroll-stage-passed", false);
    status(&service, "enroll-stage-passed", false);
    assert!(wait_for(&event_loop, || enrollment.stages_passed() == 2));
    status(&service, "enroll-retry-scan", false);
    assert!(wait_for(&event_loop, || enrollment.hint() == Hint::RetryScan));
    assert_eq!(enrollment.stages_passed(), 2);
    status(&service, "enroll-stage-passed", false);
    assert!(wait_for(&event_loop, || enrollment.stages_passed() == 3));
    assert_eq!(enrollment.hint(), Hint::None);

    status(&service, "enroll-completed", true);
    assert!(wait_for(&event_loop, || enrollment.state() == EnrollmentState::Completed));
    assert_eq!(enrollment.stages_passed(), 21);
    // The reader is stopped, then given back, and the list follows.
    assert!(wait_for(&event_loop, || counter(&service, "releases") == 1));
    assert_eq!(counter(&service, "stops"), 1);
    assert!(wait_for(&event_loop, || reader.enrolled().len() == 1));
    assert_eq!(reader.enrolled()[0], Finger::LeftIndex);
}

#[test]
fn enrollment_refused_by_polkit_gives_the_reader_back() {
    let Some((event_loop, _bus, service, reader)) = setup(Options { deny_enroll: true, ..Options::default() }, &[]) else {
        return;
    };
    assert!(wait_for(&event_loop, || reader.is_listed()));
    let enrollment = reader.enroll(Finger::RightIndex).unwrap();
    assert!(wait_for(&event_loop, || enrollment.state() == EnrollmentState::Failed));
    assert_eq!(enrollment.failure(), Failure::NotAuthorized);
    assert!(wait_for(&event_loop, || counter(&service, "releases") == 1));
    assert_eq!(counter(&service, "stops"), 0);
}

#[test]
fn enrollment_on_a_busy_reader_fails() {
    let Some((event_loop, _bus, service, reader)) = setup(Options { busy: true, ..Options::default() }, &[]) else {
        return;
    };
    assert!(wait_for(&event_loop, || reader.is_listed()));
    let enrollment = reader.enroll(Finger::RightIndex).unwrap();
    assert!(wait_for(&event_loop, || enrollment.state() == EnrollmentState::Failed));
    assert_eq!(enrollment.failure(), Failure::InUse);
    // Nothing was claimed, so nothing is released.
    assert_eq!(counter(&service, "releases"), 0);
}

#[test]
fn enrollment_reports_why_it_failed() {
    let Some((event_loop, _bus, service, reader)) = setup(Options::default(), &[]) else { return };
    assert!(wait_for(&event_loop, || reader.is_listed()));
    let enrollment = reader.enroll(Finger::RightIndex).unwrap();
    assert!(wait_for(&event_loop, || enrollment.state() == EnrollmentState::Scanning));
    status(&service, "enroll-duplicate", true);
    assert!(wait_for(&event_loop, || enrollment.state() == EnrollmentState::Failed));
    assert_eq!(enrollment.failure(), Failure::Duplicate);
    assert!(wait_for(&event_loop, || counter(&service, "releases") == 1));
    assert!(reader.enrolled().is_empty());
}

#[test]
fn cancelling_stops_the_enrollment_and_gives_the_reader_back() {
    let Some((event_loop, _bus, service, reader)) = setup(Options::default(), &[]) else { return };
    assert!(wait_for(&event_loop, || reader.is_listed()));
    let enrollment = reader.enroll(Finger::RightIndex).unwrap();
    assert!(wait_for(&event_loop, || enrollment.state() == EnrollmentState::Scanning));
    enrollment.cancel();
    assert_eq!(enrollment.state(), EnrollmentState::Cancelled);
    assert!(wait_for(&event_loop, || counter(&service, "releases") == 1));
    assert_eq!(counter(&service, "stops"), 1);
}

#[test]
fn dropping_an_enrollment_gives_the_reader_back() {
    let Some((event_loop, _bus, service, reader)) = setup(Options::default(), &[]) else { return };
    assert!(wait_for(&event_loop, || reader.is_listed()));
    {
        let enrollment = reader.enroll(Finger::RightIndex).unwrap();
        assert!(wait_for(&event_loop, || enrollment.state() == EnrollmentState::Scanning));
    }
    assert!(wait_for(&event_loop, || counter(&service, "releases") == 1));
    assert_eq!(counter(&service, "stops"), 1);
}

#[test]
fn deleting_without_a_reader_says_so() {
    let _event_loop = EventLoop::new().unwrap();
    let reader = Reader::with_bus(None);
    assert!(reader.is_ready());
    let result = Rc::new(Cell::new(Failure::None));
    let r = result.clone();
    reader.remove(Finger::RightIndex, move |failure, _| r.set(failure));
    assert_eq!(result.get(), Failure::Failed);
}
