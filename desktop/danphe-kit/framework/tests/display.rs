// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The display clients: the draft model on its own, and the compositor's
//! client and the night light against stand-ins.

#![cfg(feature = "display")]

mod support;

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use danphe_base::EventLoop;
use danphe_framework::display::{
    DisplayClient, ErrorCode, LogicalDisplay, Mode, NightLight, OutputModel, PhysicalDisplay, Placement, Rotation, Screen,
    State,
};
use danphe_framework::variant;
use support::{Answer, StandIn, TestBus, run_for, wait_for};
use zbus::zvariant::{OwnedValue, Value};

const SERVICE: &str = "org.danphe.DisplayConfig.ClientTest";
const PATH: &str = "/org/danphe/DisplayConfig1";
const INTERFACE: &str = "org.danphe.DisplayConfig1";

fn mode(width: i32, height: i32, refresh: i32, current: bool) -> Mode {
    Mode { width, height, refresh_milli_hz: refresh, current, ..Mode::default() }
}

// Displays side by side from x = 0, each its own logical display, display 0
// primary.
fn extended_displays(count: usize) -> State {
    let mut state = State::default();
    for i in 0..count {
        let physical = PhysicalDisplay {
            session_id: i.to_string(),
            modes: vec![mode(1920, 1080, 60000, true)],
            ..PhysicalDisplay::default()
        };
        state.logical.push(LogicalDisplay {
            id: physical.session_id.clone(),
            destinations: vec![physical.session_id.clone()],
            primary: i == 0,
            scale120: 120,
            x: i as i32 * 1920,
            ..LogicalDisplay::default()
        });
        state.physical.push(physical);
    }
    state
}

#[test]
fn state_refresh_keeps_rows_and_layout() {
    let mut state = State::default();
    for i in 0..3 {
        let physical = PhysicalDisplay {
            session_id: i.to_string(),
            modes: vec![mode(1920, 1080, 60000, true)],
            ..PhysicalDisplay::default()
        };
        state.logical.push(LogicalDisplay {
            id: physical.session_id.clone(),
            destinations: vec![physical.session_id.clone()],
            primary: i == 0,
            scale120: 120,
            x: if i == 1 { -1920 } else { 0 },
            y: if i == 2 { 1080 } else { 0 },
            ..LogicalDisplay::default()
        });
        state.physical.push(physical);
    }
    state.placements = vec![
        Placement { display_id: "1".into(), parent_id: "0".into(), edge: 3, offset: 0 },
        Placement { display_id: "2".into(), parent_id: "0".into(), edge: 2, offset: 0 },
    ];
    let model = OutputModel::new();
    model.set_state(&state);
    let rows_changed = Rc::new(Cell::new(0));
    let r = rows_changed.clone();
    let _subscription = model.rows_changed.connect(move |_| r.set(r.get() + 1));
    assert!(model.set_scale(1, 1.25));
    let placements = model.placements();
    assert_eq!(placements.len(), 2);
    assert_eq!(placements[1].parent_id, "0");
    assert_eq!(placements[1].edge, 2);
    state.physical.reverse();
    model.set_state(&state);
    assert_eq!(rows_changed.get(), 0);
    assert_eq!(model.id(1), "1");
}

#[test]
fn only_mode_changes_need_confirmation() {
    let mut state = extended_displays(2);
    state.physical[0].connection_type = 1;
    for physical in &mut state.physical {
        physical.modes.push(mode(1280, 720, 60000, false));
    }
    let model = OutputModel::new();
    model.set_state(&state);
    assert!(!model.needs_confirmation());

    assert!(model.set_scale(1, 1.25));
    assert!(model.dirty());
    assert!(!model.needs_confirmation());

    // The internal panel is no exception.
    assert!(model.set_resolution_index(0, 1));
    assert!(model.needs_confirmation());
    assert!(model.set_resolution_index(0, 0));
    assert!(!model.needs_confirmation());

    assert!(model.set_resolution_index(1, 1));
    assert!(model.needs_confirmation());

    assert!(model.set_enabled(1, false));
    assert!(!model.needs_confirmation());

    model.discard();
    assert!(!model.needs_confirmation());

    // Switching a display on picks a mode without one to fall back to.
    for mode in &mut state.physical[1].modes {
        mode.current = false;
    }
    state.logical.pop();
    model.set_state(&state);
    assert!(model.set_enabled(1, true));
    assert!(model.dirty());
    assert!(!model.needs_confirmation());
}

#[test]
fn mirroring_the_primary_hands_it_to_the_source() {
    let model = Rc::new(OutputModel::new());
    model.set_state(&extended_displays(3));
    // Screen applies on dirty_changed, so the handoff has to come before it.
    let applied = Rc::new(RefCell::new(String::new()));
    let (a, m) = (applied.clone(), Rc::downgrade(&model));
    let _subscription = model.dirty_changed.connect(move |_| *a.borrow_mut() = m.upgrade().unwrap().primary());
    assert!(model.set_replication_source_index(0, 1));
    assert_eq!(*applied.borrow(), "1");
    assert_eq!(model.primary(), "1");
    assert!(!model.is_primary(0));
    assert!(model.is_primary(1));
    let placements = model.placements();
    assert_eq!(placements.len(), 1);
    assert_eq!(placements[0].display_id, "2");
    assert_eq!(placements[0].parent_id, "1");
}

#[test]
fn mirroring_the_primary_needs_an_extended_source() {
    // Display 1 is off in the first state and mirrors display 2 in the second.
    let mut off = extended_displays(3);
    off.logical.remove(1);
    let mut mirroring = off.clone();
    mirroring.logical[1].destinations.push("1".into());
    for state in [off, mirroring] {
        let model = OutputModel::new();
        model.set_state(&state);
        assert!(model.set_replication_source_index(0, 1));
        assert_eq!(model.primary(), "0");
        assert!(model.is_primary(0));
    }
}

#[test]
fn switching_off_a_mirror_source_keeps_its_mirrors_on() {
    // Display 1 mirrors the primary display 0.
    let mut state = extended_displays(2);
    state.logical.pop();
    state.logical[0].destinations.push("1".into());
    let model = OutputModel::new();
    model.set_state(&state);
    assert_eq!(model.replication_source_index(1), 1);

    assert!(model.set_enabled(0, false));
    assert!(model.is_enabled(1));
    assert_eq!(model.replication_source_index(1), 0);
    assert_eq!(model.primary(), "1");
    assert!(model.mirror_groups().is_empty());
}

#[test]
fn mirroring_a_mirror_source_moves_its_mirrors() {
    // Display 1 mirrors the primary display 0; display 2 extends.
    let mut state = extended_displays(3);
    state.logical.remove(1);
    state.logical[0].destinations.push("1".into());
    {
        let model = OutputModel::new();
        model.set_state(&state);
        assert!(model.set_replication_source_index(0, 2));
        assert_eq!(model.mirror_groups(), vec![vec!["2".to_owned(), "0".to_owned(), "1".to_owned()]]);
        assert_eq!(model.primary(), "2");
    }
    {
        // Display 0 mirrors display 1 instead, which then mirrors nothing.
        let model = OutputModel::new();
        model.set_state(&state);
        assert!(model.set_replication_source_index(0, 1));
        assert_eq!(model.replication_source_index(1), 0);
        assert_eq!(model.mirror_groups(), vec![vec!["1".to_owned(), "0".to_owned()]]);
        assert_eq!(model.primary(), "1");
    }
}

#[test]
fn selected_resolution_and_refresh_stay_consistent() {
    let mut state = State::default();
    state.physical.push(PhysicalDisplay {
        session_id: "display-1".into(),
        modes: vec![mode(1920, 1080, 60000, true), mode(1920, 1080, 144000, false), mode(1280, 720, 60000, false)],
        ..PhysicalDisplay::default()
    });
    let model = OutputModel::new();
    model.set_state(&state);
    let changes = Rc::new(Cell::new(0));
    let c = changes.clone();
    let _subscription = model.changed.connect(move |_| c.set(c.get() + 1));
    assert!(model.set_refresh_rate_index(0, 1));
    assert_eq!(model.requests()[0].mode.refresh_milli_hz, 144000);
    assert_eq!(model.refresh_rates(0), vec!["60.00 Hz", "144.00 Hz"]);
    assert!(model.set_resolution_index(0, 1));
    assert_eq!(model.requests()[0].mode.width, 1280);
    assert_eq!(model.refresh_rate_index(0), 0);
    assert_eq!(model.refresh_rates(0).len(), 1);
    assert_eq!(model.resolutions(0), vec!["1920 × 1080", "1280 × 720"]);
    assert_eq!(changes.get(), 2);
}

#[test]
fn external_state_does_not_become_an_edit() {
    let model = Rc::new(OutputModel::new());
    let edit = Rc::new(Cell::new(false));
    let (e, m) = (edit.clone(), Rc::downgrade(&model));
    let _subscription = model.dirty_changed.connect(move |_| e.set(e.get() | m.upgrade().unwrap().dirty()));
    model.set_state(&State::default());
    assert!(!edit.get());
}

#[test]
fn recommendations_follow_the_compositor() {
    let mut state = State::default();
    let mut physical = PhysicalDisplay { session_id: "0".into(), recommended_scale120: 180, ..PhysicalDisplay::default() };
    for (width, height) in [(1920, 1080), (3840, 2160), (2560, 1440)] {
        physical.modes.push(Mode {
            width,
            height,
            refresh_milli_hz: 60000,
            preferred: width == 3840,
            current: width == 1920,
            ..Mode::default()
        });
    }
    state.logical.push(LogicalDisplay {
        id: physical.session_id.clone(),
        destinations: vec![physical.session_id.clone()],
        ..LogicalDisplay::default()
    });
    state.physical.push(physical);

    let model = OutputModel::new();
    model.set_state(&state);
    // Largest first: 3840 × 2160 heads the list.
    assert_eq!(model.recommended_resolution_index(0), 0);
    assert_eq!(model.recommended_scale(0), 1.5);
}

#[test]
fn screens_are_named_for_people() {
    let mut state = State::default();
    let mut add = |connector: &str, monitor: &str, kind: u32| {
        state.physical.push(PhysicalDisplay {
            session_id: connector.into(),
            connector_name: connector.into(),
            model: monitor.into(),
            connection_type: kind,
            ..PhysicalDisplay::default()
        });
        state.logical.push(LogicalDisplay {
            id: connector.into(),
            destinations: vec![connector.into()],
            ..LogicalDisplay::default()
        });
    };
    add("eDP-1", "eDP-1", 1);
    add("DP-1", "DELL U2720Q", 2);
    add("DP-2", "DELL U2720Q", 2);
    add("HDMI-A-1", "HDMI-A-1", 2);

    let model = OutputModel::new();
    model.set_state(&state);
    let names: Vec<String> = (0..model.count()).map(|row| model.name(row)).collect();
    assert_eq!(names, vec!["Built-in Display", "DELL U2720Q (DP-1)", "DELL U2720Q (DP-2)", "HDMI-A-1"]);
    assert_eq!(
        model.replication_sources(3),
        vec!["Extend", "Built-in Display", "DELL U2720Q (DP-1)", "DELL U2720Q (DP-2)"]
    );
}

#[test]
fn rotations_map_both_ways() {
    let model = OutputModel::new();
    model.set_state(&extended_displays(1));
    assert_eq!(model.rotation(0), Rotation::None as i32);
    assert!(model.set_rotation(0, Rotation::Right as i32));
    assert_eq!(model.rotation(0), Rotation::Right as i32);
    assert_eq!(model.requests()[0].rotation, 3);
    assert!(!model.set_rotation(0, 3));
    assert!(!model.set_scale(0, 0.5));
}

// The compositor side, on a connection of its own.
#[derive(Copy, Clone, PartialEq, Eq)]
enum Report {
    BeforeReply,
    AfterReply,
    Never,
}

fn display_config(bus: &TestBus, report: Report) -> StandIn {
    let service = StandIn::new(bus);
    service.declare_real(&[INTERFACE]);
    service.with(|state| {
        state.objects.entry(PATH.into()).or_default().entry(INTERFACE.into()).or_default();
        state.flags.insert("succeeded".into(), true);
        state.values.insert("error".into(), OwnedValue::from(0u32));
    });
    let finish = move |context: &mut support::Context<'_>, success: bool, code: u32| -> String {
        let serial = context.state.values.get("serial").and_then(|v| variant::get::<u32>(v)).unwrap_or(0) + 1;
        context.state.values.insert("serial".into(), OwnedValue::from(serial));
        let token = format!("token-{serial}");
        let arguments = vec![
            variant::string(&token),
            OwnedValue::from(success),
            OwnedValue::from(false),
            OwnedValue::from(code),
            variant::string(""),
            variant::string_list(&[]),
            OwnedValue::from(1u64),
            OwnedValue::from(1u64),
        ];
        match report {
            Report::BeforeReply => context.emit(PATH, INTERFACE, "OperationFinished", arguments),
            Report::AfterReply => context.emit_after_reply(PATH, INTERFACE, "OperationFinished", arguments),
            Report::Never => {}
        }
        token
    };
    service.method(INTERFACE, "SetDockedLidClosed", move |context, call| {
        let mut docked = context.state.values.get("docked").and_then(|v| variant::get::<Vec<bool>>(v)).unwrap_or_default();
        docked.push(call.argument::<bool>(0).unwrap());
        context.state.values.insert("docked".into(), Value::from(docked).try_to_owned().unwrap());
        let success = context.state.flag("succeeded");
        let code = context.state.values.get("error").and_then(|v| variant::get::<u32>(v)).unwrap_or(0);
        Answer::Reply(vec![variant::string(&finish(context, success, code))])
    });
    service.method(INTERFACE, "SetDisplayPower", move |context, call| {
        let mut power = context.state.values.get("power").and_then(|v| variant::get::<Vec<u32>>(v)).unwrap_or_default();
        power.push(call.argument::<u32>(1).unwrap());
        context.state.values.insert("power".into(), variant::uint_list(&power));
        Answer::Reply(vec![variant::string(&finish(context, true, 0))])
    });
    service.method(INTERFACE, "SetNightLight", |context, call| {
        context.state.values.insert("night light".into(), call.arguments[0].clone());
        context.state.values.insert("duration".into(), call.arguments[1].clone());
        Answer::Reply(vec![])
    });
    assert!(service.serve(SERVICE));
    service
}

type Outcome = Rc<RefCell<Option<(bool, ErrorCode)>>>;

fn outcome() -> (Outcome, Box<dyn FnOnce(bool, ErrorCode)>) {
    let result: Outcome = Rc::new(RefCell::new(None));
    let r = result.clone();
    (result, Box::new(move |succeeded, error| *r.borrow_mut() = Some((succeeded, error))))
}

#[test]
fn requests_need_the_service() {
    let event_loop = EventLoop::new().unwrap();
    let Some(bus) = TestBus::start() else { return };
    let client = DisplayClient::with_service(SERVICE, Some(&bus.client()));
    assert!(!client.set_docked_lid_closed(true, Some(Box::new(|_, _| panic!("a request that was never sent must not complete")))));
    assert!(!client.set_display_power(false, None));
    assert!(!client.set_night_light(0.5, 1000));
    run_for(&event_loop, Duration::from_millis(100));
}

#[test]
fn sends_the_night_light() {
    let event_loop = EventLoop::new().unwrap();
    let Some(bus) = TestBus::start() else { return };
    let service = display_config(&bus, Report::AfterReply);
    let client = DisplayClient::with_service(SERVICE, Some(&bus.client()));
    assert!(client.set_night_light(0.25, 60000));
    assert!(wait_for(&event_loop, || service.count("SetNightLight") == 1));
    let call = service.last("SetNightLight").unwrap();
    assert_eq!(call.argument::<f64>(0), Some(0.25));
    assert_eq!(call.argument::<u32>(1), Some(60000));
}

#[test]
fn completes_when_the_operation_finishes_after_the_reply() {
    let event_loop = EventLoop::new().unwrap();
    let Some(bus) = TestBus::start() else { return };
    let service = display_config(&bus, Report::AfterReply);
    let client = DisplayClient::with_service(SERVICE, Some(&bus.client()));
    let (result, done) = outcome();
    assert!(client.set_docked_lid_closed(true, Some(done)));
    assert!(wait_for(&event_loop, || result.borrow().is_some()));
    assert_eq!(*result.borrow(), Some((true, ErrorCode::None)));
    assert_eq!(service.with(|state| state.values.get("docked").and_then(|v| variant::get::<Vec<bool>>(v))), Some(vec![true]));
}

#[test]
fn completes_when_a_rejection_arrives_before_the_reply() {
    let event_loop = EventLoop::new().unwrap();
    let Some(bus) = TestBus::start() else { return };
    let service = display_config(&bus, Report::BeforeReply);
    service.with(|state| {
        state.flags.insert("succeeded".into(), false);
        state.values.insert("error".into(), OwnedValue::from(3u32));
    });
    let client = DisplayClient::with_service(SERVICE, Some(&bus.client()));
    let (result, done) = outcome();
    assert!(client.set_docked_lid_closed(true, Some(done)));
    assert!(wait_for(&event_loop, || result.borrow().is_some()));
    assert_eq!(*result.borrow(), Some((false, ErrorCode::Busy)));
}

#[test]
fn each_request_gets_its_own_result() {
    let event_loop = EventLoop::new().unwrap();
    let Some(bus) = TestBus::start() else { return };
    let service = display_config(&bus, Report::BeforeReply);
    let client = DisplayClient::with_service(SERVICE, Some(&bus.client()));
    let (power, power_done) = outcome();
    let (docked, docked_done) = outcome();
    // Read when the call is handled, after both are sent.
    service.with(|state| {
        state.flags.insert("succeeded".into(), false);
        state.values.insert("error".into(), OwnedValue::from(9u32));
    });
    assert!(client.set_display_power(false, Some(power_done)));
    assert!(client.set_docked_lid_closed(true, Some(docked_done)));
    assert!(wait_for(&event_loop, || power.borrow().is_some() && docked.borrow().is_some()));
    assert!(power.borrow().unwrap().0);
    assert_eq!(*docked.borrow(), Some((false, ErrorCode::NoEnabledOutput)));
    assert_eq!(service.with(|state| state.values.get("power").and_then(|v| variant::get::<Vec<u32>>(v))), Some(vec![1]));
    assert_eq!(service.last("SetDisplayPower").unwrap().signature, "asu");
}

#[test]
fn losing_the_service_fails_what_is_pending() {
    let event_loop = EventLoop::new().unwrap();
    let Some(bus) = TestBus::start() else { return };
    let service = display_config(&bus, Report::Never);
    let client = DisplayClient::with_service(SERVICE, Some(&bus.client()));
    let (result, done) = outcome();
    assert!(client.set_docked_lid_closed(true, Some(done)));
    assert!(wait_for(&event_loop, || service.count("SetDockedLidClosed") == 1));
    // Let the reply arrive, so the request waits on its OperationFinished.
    run_for(&event_loop, Duration::from_millis(100));
    assert!(result.borrow().is_none());
    service.release(SERVICE);
    assert!(wait_for(&event_loop, || result.borrow().is_some()));
    assert_eq!(*result.borrow(), Some((false, ErrorCode::Unavailable)));
}

// A compositor with a state to read and apply, for the screen.
fn compositor_with_state(bus: &TestBus) -> StandIn {
    let service = display_config(bus, Report::AfterReply);
    service.method(INTERFACE, "GetState", |context, _| {
        let generation = context.state.values.get("revision").and_then(|v| variant::get::<u64>(v)).unwrap_or(1);
        let physical = vec![PhysicalDisplay {
            session_id: "eDP-1".into(),
            connector_name: "eDP-1".into(),
            connection_type: 1,
            capabilities: 1 << 7,
            modes: vec![mode(1920, 1080, 60000, true), mode(1280, 720, 60000, false)],
            ..PhysicalDisplay::default()
        }];
        let logical = vec![LogicalDisplay {
            id: "eDP-1".into(),
            destinations: vec!["eDP-1".into()],
            primary: true,
            scale120: context.state.values.get("scale").and_then(|v| variant::get::<u32>(v)).unwrap_or(120),
            ..LogicalDisplay::default()
        }];
        let body = (
            "instance-1",
            "seat0",
            1u64,
            generation,
            physical,
            logical,
            Vec::<Placement>::new(),
            "",
            0u64,
        );
        let message = zbus::Message::method_return(&zbus::Message::method_call("/", "x").unwrap().build(&()).unwrap().header())
            .unwrap()
            .build(&body)
            .unwrap();
        Answer::Reply(variant::arguments(&message))
    });
    service.method(INTERFACE, "SetConfiguration", |context, call| {
        let displays = call.arguments[3].clone();
        let scale = variant::get::<Vec<(String, bool, (i32, i32, i32, i32, i32, i32, u32, bool, String), u32, u32)>>(&displays)
            .and_then(|list| list.first().map(|d| d.3))
            .unwrap_or(120);
        context.state.values.insert("scale".into(), OwnedValue::from(scale));
        context.state.values.insert("revision".into(), OwnedValue::from(2u64));
        let token = "apply-1".to_owned();
        context.emit_after_reply(PATH, INTERFACE, "StateChanged", vec![OwnedValue::from(1u64), OwnedValue::from(2u64)]);
        context.emit_after_reply(PATH, INTERFACE, "OperationFinished", vec![
            variant::string(&token),
            OwnedValue::from(true),
            OwnedValue::from(false),
            OwnedValue::from(0u32),
            variant::string(""),
            variant::string_list(&["eDP-1".into()]),
            OwnedValue::from(1u64),
            OwnedValue::from(2u64),
        ]);
        Answer::Reply(vec![variant::string(&token)])
    });
    service
}

#[test]
fn the_screen_applies_an_edit_and_settles() {
    let event_loop = EventLoop::new().unwrap();
    let Some(bus) = TestBus::start() else { return };
    let service = compositor_with_state(&bus);
    let screen = Screen::with_service(SERVICE, Some(&bus.client()));
    assert!(wait_for(&event_loop, || screen.available()));
    let model = screen.output_model().clone();
    assert_eq!(model.count(), 1);
    assert_eq!(model.name(0), "Built-in Display");
    assert!(screen.client().night_light_available());
    // A scale applies at once, without a confirmation.
    assert!(model.set_scale(0, 1.5));
    assert!(wait_for(&event_loop, || service.count("SetConfiguration") == 1));
    let call = service.last("SetConfiguration").unwrap();
    assert_eq!(call.signature, "stta(sb(iiiiiiubs)uu)sa(ssui)aas");
    assert_eq!(call.argument::<String>(0).unwrap(), "instance-1");
    assert!(wait_for(&event_loop, || !screen.busy() && !screen.dirty()));
    assert_eq!(screen.error(), "");
    assert_eq!(model.scale(0), 1.5);
}

fn night_light_service(bus: &TestBus) -> StandIn {
    const LIGHT: &str = "org.danphe.Services.NightLight";
    const LIGHT_PATH: &str = "/org/danphe/Services/NightLight";
    let service = StandIn::new(bus);
    service.declare_real(&[LIGHT]);
    service.with(|state| {
        let values = state.objects.entry(LIGHT_PATH.into()).or_default().entry(LIGHT.into()).or_default();
        values.insert("available".into(), OwnedValue::from(true));
        values.insert("enabled".into(), OwnedValue::from(false));
        values.insert("temperature".into(), OwnedValue::from(0.4f64));
        values.insert("schedule".into(), OwnedValue::from(1i32));
        values.insert("customStart".into(), OwnedValue::from(20 * 60i32));
        values.insert("customEnd".into(), OwnedValue::from(7 * 60i32));
        values.insert("sunset".into(), OwnedValue::from(17 * 60i32));
        values.insert("sunrise".into(), OwnedValue::from(6 * 60i32 + 30));
    });
    for method in ["setEnabled", "setTemperature", "setSchedule", "setCustomStart", "setCustomEnd", "setPreview"] {
        service.method(LIGHT, method, |_, _| Answer::Reply(vec![]));
    }
    assert!(service.serve("org.danphe.Services"));
    service
}

#[test]
fn the_night_light_reads_follows_and_writes_the_service() {
    let event_loop = EventLoop::new().unwrap();
    let Some(bus) = TestBus::start() else { return };
    let service = night_light_service(&bus);
    let light = NightLight::with_bus(Some(&bus.client()));
    assert!(wait_for(&event_loop, || light.loaded()));
    assert!(light.available());
    assert!(!light.enabled());
    assert_eq!(light.temperature(), 0.4);
    assert_eq!(light.schedule(), 1);
    assert_eq!(light.custom_start(), 1200);
    assert_eq!(light.custom_end(), 420);
    assert_eq!(light.sunset(), 1020);
    assert_eq!(light.sunrise(), 390);

    let changes = Rc::new(Cell::new(0));
    let c = changes.clone();
    let _subscription = light.changed.connect(move |_| c.set(c.get() + 1));
    light.set_enabled(true);
    assert!(light.enabled());
    assert_eq!(changes.get(), 1);
    light.set_temperature(0.7);
    light.set_schedule(2);
    light.set_custom_start(19 * 60);
    light.set_custom_end(6 * 60);
    light.set_preview(true);
    assert!(wait_for(&event_loop, || service.count("setPreview") == 1));
    for (method, signature) in [
        ("setEnabled", "b"),
        ("setTemperature", "d"),
        ("setSchedule", "i"),
        ("setCustomStart", "i"),
        ("setCustomEnd", "i"),
        ("setPreview", "b"),
    ] {
        assert_eq!(service.last(method).unwrap().signature, signature);
    }
    // The same value again sends nothing.
    light.set_enabled(true);

    service.emit("/org/danphe/Services/NightLight", "org.danphe.Services.NightLight", "sunsetChanged", vec![OwnedValue::from(1000i32)]);
    assert!(wait_for(&event_loop, || light.sunset() == 1000));
    run_for(&event_loop, Duration::from_millis(20));
    assert_eq!(service.count("setEnabled"), 1);
}
