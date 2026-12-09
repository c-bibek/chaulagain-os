// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Schedules, the sun's times, and the night light against a compositor
//! display service of the test's own, with a clock the test drives.

mod support;

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use danphe_base::EventLoop;
use danphe_base::settings_file::SettingsFile;
use danphe_services::bus::Bus;
use danphe_services::display::{LogicalDisplay, PhysicalDisplay, Placement, COLOR_TRANSFORM_CAPABILITY};
use danphe_services::nightlight::{NightLight, NightLightInterface, PATH};
use danphe_services::schedule::{
    self, Date, DateTime, Keys, ScheduledFeature, Times, position, sun_times, time_of_day, zone, zone_coordinates,
};
use danphe_services::served::Part;
use zbus::interface;

use support::*;

const DISPLAY_SERVICE: &str = "org.danphe.DisplayConfig.NightLightTest";

fn october(day: u32) -> Date {
    Date::new(2026, 10, day)
}

fn at(day: u32, hour: i64, minute: i64) -> DateTime {
    schedule::at(october(day), time_of_day(hour, minute, 0), &zone("UTC").unwrap(), false)
}

fn fixed(start: i64, end: i64) -> impl Fn(Date) -> Times {
    move |_| Times { start, end }
}

fn minutes_between(a: &DateTime, b: i64) -> i64 {
    ((a.time_of_day() - b) / 1000).abs() / 60
}

fn minutes_of_day(turn: &DateTime) -> i32 {
    (turn.time_of_day() / 60_000) as i32
}

// --- Where a day stands on a schedule. ---

#[test]
fn an_overnight_schedule_is_on_across_midnight() {
    let times = fixed(time_of_day(18, 0, 0), time_of_day(6, 0, 0));
    let p = position(&at(2, 12, 0), &times);
    assert!(!p.enabled);
    assert_eq!(p.next, at(2, 18, 0));
    let p = position(&at(2, 18, 0), &times);
    assert!(p.enabled);
    assert_eq!(p.next, at(3, 6, 0));
    let p = position(&at(3, 3, 0), &times);
    assert!(p.enabled);
    assert_eq!(p.next, at(3, 6, 0));
    let p = position(&at(3, 6, 0), &times);
    assert!(!p.enabled);
    assert_eq!(p.next, at(3, 18, 0));
}

#[test]
fn a_daytime_schedule_is_on_between_its_times() {
    let times = fixed(time_of_day(9, 0, 0), time_of_day(17, 0, 0));
    let p = position(&at(2, 8, 0), &times);
    assert!(!p.enabled);
    assert_eq!(p.next, at(2, 9, 0));
    let p = position(&at(2, 12, 0), &times);
    assert!(p.enabled);
    assert_eq!(p.next, at(2, 17, 0));
    let p = position(&at(2, 20, 0), &times);
    assert!(!p.enabled);
    assert_eq!(p.next, at(3, 9, 0));
}

#[test]
fn equal_times_never_turn_it_on() {
    let p = position(&at(2, 12, 0), &fixed(time_of_day(7, 0, 0), time_of_day(7, 0, 0)));
    assert!(!p.enabled);
    assert!(!p.next.is_valid());
}

// Tomorrow's sunrise is not today's: the turn comes from the day it falls on.
#[test]
fn the_next_turn_uses_its_own_days_times() {
    let times = |date: Date| Times { start: time_of_day(18, 0, 0), end: time_of_day(6, i64::from(date.day()), 0) };
    let p = position(&at(2, 22, 0), &times);
    assert!(p.enabled);
    assert_eq!(p.next, at(3, 6, 3));
}

// Europe/Berlin repeats 02:00 to 03:00 on 2026-10-25: each 02:30 waits for
// its own 02:45.
#[test]
fn a_repeated_hour_turns_at_its_own_occurrence() {
    let Some(berlin) = zone("Europe/Berlin") else {
        eprintln!("skipped: no time zone database");
        return;
    };
    let date = october(25);
    let times = fixed(time_of_day(18, 0, 0), time_of_day(2, 45, 0));
    let first = schedule::at(date, time_of_day(2, 30, 0), &berlin, false);
    let second = schedule::at(date, time_of_day(2, 30, 0), &berlin, true);
    assert_eq!(first.msecs_to(&second), 3600 * 1000);

    let p = position(&first, &times);
    assert!(p.enabled);
    assert_eq!(p.next, schedule::at(date, time_of_day(2, 45, 0), &berlin, false));

    let p = position(&second, &times);
    assert!(p.enabled);
    assert!(p.next > second);
    assert_eq!(p.next, schedule::at(date, time_of_day(2, 45, 0), &berlin, true));
}

// Against NOAA's solar calculator and the Julian-date sunrise equation,
// which agree to a few minutes.
#[test]
fn sun_times_match_the_almanac() {
    let (Some(shanghai), Some(london), Some(new_york)) = (zone("Asia/Shanghai"), zone("Europe/London"), zone("America/New_York"))
    else {
        eprintln!("skipped: no time zone database");
        return;
    };
    let sun = sun_times(Date::new(2026, 6, 21), 31.2333, 121.4667, &shanghai).unwrap();
    assert!(minutes_between(&sun.sunrise, time_of_day(4, 50, 0)) <= 3);
    assert!(minutes_between(&sun.sunset, time_of_day(19, 0, 0)) <= 3);
    assert_eq!(sun.sunrise.date(), Date::new(2026, 6, 21));

    let sun = sun_times(Date::new(2026, 12, 21), 51.5083, -0.1253, &london).unwrap();
    assert!(minutes_between(&sun.sunrise, time_of_day(8, 3, 0)) <= 3);
    assert!(minutes_between(&sun.sunset, time_of_day(15, 53, 0)) <= 3);

    let sun = sun_times(Date::new(2026, 7, 4), 40.7142, -74.0064, &new_york).unwrap();
    assert!(minutes_between(&sun.sunrise, time_of_day(5, 29, 0)) <= 3);
    assert!(minutes_between(&sun.sunset, time_of_day(20, 30, 0)) <= 3);
    assert_eq!(sun.sunset.date(), Date::new(2026, 7, 4));
}

#[test]
fn the_polar_day_and_night_have_no_turns() {
    let Some(oslo) = zone("Europe/Oslo") else { return };
    assert!(sun_times(Date::new(2026, 6, 21), 69.6489, 18.9551, &oslo).is_none());
    assert!(sun_times(Date::new(2026, 12, 21), 69.6489, 18.9551, &oslo).is_none());
}

#[test]
fn zone_tables_give_the_zones_city() {
    let directory = tempfile::tempdir().unwrap();
    let table = directory.path().join("zone-table").to_string_lossy().into_owned();
    std::fs::write(
        &table,
        "# comment\nCN\t+3114+12128\tAsia/Shanghai\tBeijing Time\nUS\t+404251-0740023\tAmerica/New_York\tEastern (most areas)\n\
         XX\tnonsense\tBroken/Zone\n",
    )
    .unwrap();
    let tables = [table];
    let coordinates = zone_coordinates("Asia/Shanghai", &tables).unwrap();
    assert!((coordinates.latitude - (31.0 + 14.0 / 60.0)).abs() < 1e-9);
    assert!((coordinates.longitude - (121.0 + 28.0 / 60.0)).abs() < 1e-9);
    let coordinates = zone_coordinates("America/New_York", &tables).unwrap();
    assert!((coordinates.latitude - (40.0 + 42.0 / 60.0 + 51.0 / 3600.0)).abs() < 1e-9);
    assert!((coordinates.longitude + (74.0 + 23.0 / 3600.0)).abs() < 1e-9);
    assert!(zone_coordinates("Broken/Zone", &tables).is_none());
    assert!(zone_coordinates("UTC", &tables).is_none());
}

// --- The service. ---

#[derive(Default)]
struct Calls(Vec<(f64, u32)>);

// Answers the way the compositor's display service does, on a connection
// of its own.
struct DisplayConfig {
    tintable: bool,
    calls: Arc<Mutex<Calls>>,
}

#[interface(name = "org.danphe.DisplayConfig1")]
impl DisplayConfig {
    #[zbus(name = "GetState")]
    fn get_state(&self) -> (String, String, u64, u64, Vec<PhysicalDisplay>, Vec<LogicalDisplay>, Vec<Placement>, String, u64) {
        let capabilities = if self.tintable { COLOR_TRANSFORM_CAPABILITY } else { 0 };
        let display: PhysicalDisplay = (
            "internal".into(),
            String::new(),
            String::new(),
            String::new(),
            String::new(),
            String::new(),
            String::new(),
            Vec::new(),
            String::new(),
            String::new(),
            0,
            0,
            0,
            capabilities,
            120,
            Vec::new(),
        );
        ("test-instance".into(), "seat0".into(), 1, 1, vec![display], Vec::new(), Vec::new(), String::new(), 0)
    }

    #[zbus(name = "SetNightLight")]
    fn set_night_light(&self, strength: f64, duration_ms: u32) {
        self.calls.lock().unwrap().0.push((strength, duration_ms));
    }
}

struct FakeDisplay {
    connection: zbus::blocking::Connection,
    calls: Arc<Mutex<Calls>>,
}

struct Fixture {
    _guard: std::sync::MutexGuard<'static, ()>,
    directory: tempfile::TempDir,
    bus: TestBus,
    display: RefCell<Option<FakeDisplay>>,
    event_loop: EventLoop,
    services: Bus,
    now: Rc<Cell<i64>>,
    part: Part<NightLight>,
}

impl Fixture {
    fn new() -> Option<Fixture> {
        let guard = serial();
        let directory = tempfile::tempdir().unwrap();
        let Some(bus) = TestBus::start(directory.path()) else {
            eprintln!("skipped: no dbus-daemon to run a bus");
            return None;
        };
        let event_loop = EventLoop::new().unwrap();
        let part = Part::new(event_loop.handle());
        let interface = NightLightInterface { part: part.clone() };
        let services = bus.services_with(&event_loop, move |builder| builder.serve_at(PATH, interface).unwrap());
        let fixture = Fixture {
            _guard: guard,
            directory,
            bus,
            display: RefCell::new(None),
            event_loop,
            services,
            now: Rc::new(Cell::new(at(2, 12, 0).time)),
            part,
        };
        fixture.start_compositor(true);
        Some(fixture)
    }

    fn path(&self) -> String {
        self.directory.path().join("services.conf").to_string_lossy().into_owned()
    }

    fn start_compositor(&self, tintable: bool) {
        let calls = Arc::new(Mutex::new(Calls::default()));
        let connection = self.bus.connect();
        connection.object_server().at("/org/danphe/DisplayConfig1", DisplayConfig { tintable, calls: calls.clone() }).unwrap();
        connection.request_name(DISPLAY_SERVICE).unwrap();
        *self.display.borrow_mut() = Some(FakeDisplay { connection, calls });
    }

    fn stop_compositor(&self) {
        if let Some(display) = self.display.borrow_mut().take() {
            display.connection.release_name(DISPLAY_SERVICE).unwrap();
        }
    }

    fn calls(&self) -> Vec<(f64, u32)> {
        self.display.borrow().as_ref().map(|display| display.calls.lock().unwrap().0.clone()).unwrap_or_default()
    }

    fn calls_reach(&self, count: usize) -> bool {
        wait_for(&self.event_loop, || self.calls().len() == count)
    }

    fn set_now(&self, time: DateTime) {
        self.now.set(time.time);
    }

    fn clock(&self) -> schedule::Clock {
        let now = self.now.clone();
        let utc = zone("UTC");
        Rc::new(move || DateTime { time: now.get(), zone: utc.clone() })
    }

    fn start(&self) -> Rc<NightLight> {
        let settings = danphe_services::settings::open(&self.path());
        NightLight::new(settings, self.clock(), DISPLAY_SERVICE, Some(self.services.clone()))
    }

    fn dark_mode(&self) -> Rc<ScheduledFeature> {
        let keys = Keys {
            group: "Appearance",
            enabled: "DarkMode",
            schedule: "DarkModeSchedule",
            hold_until: "DarkModeHoldUntil",
            custom_start: "",
            custom_end: "",
        };
        let feature = ScheduledFeature::new(keys, danphe_services::settings::open(&self.path()), self.clock());
        feature.start();
        feature
    }

    // What the file holds, as another process reads it.
    fn saved(&self, key: &str, group: &str) -> Option<String> {
        SettingsFile::new(self.path()).raw_value(&format!("{group}/{key}"))
    }

    fn write(&self, key: &str, value: &str) {
        let mut file = SettingsFile::new(self.path());
        file.set_string(key, value);
    }

    fn until(&self, condition: impl FnMut() -> bool) -> bool {
        wait_for(&self.event_loop, condition)
    }

    fn wait(&self, milliseconds: u64) {
        settle(&self.event_loop, Duration::from_millis(milliseconds));
    }
}

#[test]
fn availability_follows_the_compositors_displays() {
    let Some(fixture) = Fixture::new() else { return };
    let light = fixture.start();
    assert!(fixture.until(|| light.available()));

    fixture.stop_compositor();
    assert!(fixture.until(|| !light.available()));
    fixture.start_compositor(false);
    fixture.wait(100);
    assert!(!light.available());
}

#[test]
fn the_saved_state_reaches_the_compositor_once_it_is_loaded() {
    let Some(fixture) = Fixture::new() else { return };
    fixture.write("NightLight/Enabled", "true");
    fixture.write("NightLight/Temperature", "0.3");
    let _light = fixture.start();
    assert!(fixture.calls_reach(1));
    assert_eq!(fixture.calls()[0], (0.3, 1000));

    // A compositor that starts again is told again.
    fixture.stop_compositor();
    fixture.start_compositor(true);
    assert!(fixture.calls_reach(1));
    assert_eq!(fixture.calls()[0].0, 0.3);
}

#[test]
fn a_manual_toggle_takes_a_second_and_is_saved() {
    let Some(fixture) = Fixture::new() else { return };
    let light = fixture.start();
    assert!(fixture.until(|| light.available()));
    let changed = Rc::new(Cell::new(0));
    let counter = changed.clone();
    let _subscription = light.enabled_changed().connect(move |_| counter.set(counter.get() + 1));

    light.set_enabled(true);
    assert_eq!(changed.get(), 1);
    assert!(fixture.calls_reach(2));
    assert_eq!(*fixture.calls().last().unwrap(), (0.5, 1000));
    assert_eq!(fixture.saved("Enabled", "NightLight").as_deref(), Some("true"));

    light.set_enabled(false);
    assert!(fixture.calls_reach(3));
    assert_eq!(fixture.calls().last().unwrap().0, 0.0);
}

#[test]
fn a_temperature_changed_while_off_is_only_saved() {
    let Some(fixture) = Fixture::new() else { return };
    let light = fixture.start();
    assert!(fixture.until(|| light.available()));
    assert!(fixture.calls_reach(1));

    light.set_temperature(0.8);
    fixture.wait(100);
    assert_eq!(fixture.calls().len(), 1);
    assert_eq!(fixture.saved("Temperature", "NightLight").as_deref(), Some("0.8"));

    light.set_enabled(true);
    assert!(fixture.calls_reach(2));
    assert_eq!(fixture.calls().last().unwrap().0, 0.8);
    light.set_temperature(2.0);
    assert_eq!(light.temperature(), 1.0);
}

#[test]
fn a_preview_shows_the_temperature_while_off() {
    let Some(fixture) = Fixture::new() else { return };
    let light = fixture.start();
    assert!(fixture.until(|| light.available()));
    assert!(fixture.calls_reach(1));

    light.set_preview(true, "");
    assert!(fixture.calls_reach(2));
    assert_eq!(*fixture.calls().last().unwrap(), (0.5, 1000));

    light.set_temperature(0.8);
    assert!(fixture.calls_reach(3));
    assert_eq!(*fixture.calls().last().unwrap(), (0.8, 100));

    light.set_preview(false, "");
    assert!(fixture.calls_reach(4));
    assert_eq!(*fixture.calls().last().unwrap(), (0.0, 1000));
    assert!(!light.enabled());
    assert_eq!(fixture.saved("Temperature", "NightLight").as_deref(), Some("0.8"));
    assert_eq!(fixture.saved("Enabled", "NightLight").unwrap_or_else(|| "false".into()), "false");
}

#[test]
fn a_preview_while_on_only_quickens_the_slider() {
    let Some(fixture) = Fixture::new() else { return };
    let light = fixture.start();
    assert!(fixture.until(|| light.available()));
    light.set_enabled(true);
    assert!(fixture.calls_reach(2));

    light.set_preview(true, "");
    light.set_temperature(0.8);
    assert!(fixture.calls_reach(3));
    assert_eq!(fixture.calls().last().unwrap().1, 100);
    light.set_preview(false, "");
    fixture.wait(100);
    assert_eq!(fixture.calls().len(), 3);
    assert_eq!(fixture.calls().last().unwrap().0, 0.8);
}

#[test]
fn a_preview_ends_when_its_caller_leaves() {
    let Some(fixture) = Fixture::new() else { return };
    let light = fixture.start();
    assert!(fixture.until(|| light.available()));
    assert!(fixture.calls_reach(1));
    // The service's own route: through its object, which hears the caller.
    fixture.part.attach(&light);
    light.publish(&fixture.services);

    let client = fixture.bus.connect();
    let service = fixture.services.unique_name();
    let message = zbus::Message::method_call(PATH, "setPreview")
        .unwrap()
        .destination(service.as_str())
        .unwrap()
        .interface("org.danphe.Services.NightLight")
        .unwrap()
        .with_flags(zbus::message::Flags::NoReplyExpected)
        .unwrap()
        .build(&(true,))
        .unwrap();
    client.send(&message).unwrap();
    assert!(fixture.until(|| light.previewing()));
    assert!(fixture.calls_reach(2));
    assert_eq!(fixture.calls().last().unwrap().0, 0.5);

    drop(client);
    assert!(fixture.until(|| !light.previewing()));
    assert!(fixture.calls_reach(3));
    assert_eq!(fixture.calls().last().unwrap().0, 0.0);
}

#[test]
fn a_custom_schedule_turns_on_within_its_hours() {
    let Some(fixture) = Fixture::new() else { return };
    fixture.set_now(at(2, 20, 0));
    let light = fixture.start();
    assert!(fixture.until(|| light.available()));

    light.feature().set_schedule(schedule::schedule::CUSTOM);
    assert!(light.enabled());
    assert_eq!(light.next_checkpoint(), at(3, 6, 0));
    assert!(fixture.calls_reach(2));
    assert_eq!(*fixture.calls().last().unwrap(), (0.5, 1000));

    // Moving the end before now turns it off at once.
    light.feature().set_custom_end(19 * 60);
    assert!(!light.enabled());
    assert_eq!(light.next_checkpoint(), at(3, 18, 0));
}

#[test]
fn a_scheduled_turn_takes_a_minute() {
    let Some(fixture) = Fixture::new() else { return };
    fixture.set_now(at(2, 17, 0));
    let light = fixture.start();
    light.feature().set_schedule(schedule::schedule::CUSTOM);
    assert!(fixture.until(|| light.available()));
    assert!(!light.enabled());
    assert_eq!(light.next_checkpoint(), at(2, 18, 0));

    fixture.set_now(at(2, 18, 0));
    light.feature().checkpoint_for_testing();
    assert!(light.enabled());
    assert!(fixture.calls_reach(2));
    assert_eq!(fixture.calls().last().unwrap().1, 60_000);
    assert_eq!(light.next_checkpoint(), at(3, 6, 0));
}

// The person's toggle holds until the schedule's next turn.
#[test]
fn a_manual_toggle_holds_until_the_next_turn() {
    let Some(fixture) = Fixture::new() else { return };
    fixture.set_now(at(2, 20, 0));
    let light = fixture.start();
    light.feature().set_schedule(schedule::schedule::CUSTOM);
    assert!(light.enabled());

    fixture.set_now(at(2, 21, 0));
    light.set_enabled(false);
    fixture.set_now(at(2, 23, 0));
    light.feature().checkpoint_for_testing();
    assert!(!light.enabled());

    fixture.set_now(at(3, 6, 0));
    light.feature().checkpoint_for_testing();
    assert!(!light.enabled());
    assert_eq!(light.next_checkpoint(), at(3, 18, 0));
    fixture.set_now(at(3, 18, 0));
    light.feature().checkpoint_for_testing();
    assert!(light.enabled());
}

#[test]
fn a_manual_toggle_holds_across_sessions_until_its_turn() {
    let Some(fixture) = Fixture::new() else { return };
    fixture.set_now(at(2, 20, 0));
    let light = fixture.start();
    light.feature().set_schedule(schedule::schedule::CUSTOM);
    fixture.set_now(at(2, 21, 0));
    light.set_enabled(false);
    drop(light);

    fixture.set_now(at(2, 23, 0));
    let light = fixture.start();
    assert!(!light.enabled());
    assert_eq!(light.next_checkpoint(), at(3, 6, 0));
    assert!(fixture.calls_reach(1));
    assert_eq!(fixture.calls().last().unwrap().0, 0.0);
    drop(light);

    // Once its turn has passed, the schedule decides again.
    fixture.set_now(at(3, 19, 0));
    let light = fixture.start();
    assert!(light.enabled());
    assert!(fixture.saved("HoldUntil", "NightLight").is_none());
}

#[test]
fn a_resume_keeps_a_toggle_unless_its_turn_passed_during_the_sleep() {
    let Some(fixture) = Fixture::new() else { return };
    fixture.set_now(at(2, 12, 0));
    let light = fixture.start();
    light.feature().set_schedule(schedule::schedule::CUSTOM);
    light.set_enabled(true);

    fixture.set_now(at(2, 13, 0));
    light.feature().resume_for_testing();
    assert!(light.enabled());
    assert_eq!(light.next_checkpoint(), at(2, 18, 0));

    // Asleep through the evening and the night.
    fixture.set_now(at(3, 7, 0));
    light.feature().resume_for_testing();
    assert!(!light.enabled());
    assert_eq!(light.next_checkpoint(), at(3, 18, 0));
}

#[test]
fn the_sun_times_are_the_schedule_turns_to_come() {
    let Some(fixture) = Fixture::new() else { return };
    fixture.set_now(at(2, 12, 0));
    let light = fixture.start();
    light.feature().set_schedule(schedule::schedule::SUNSET_TO_SUNRISE);
    assert!(!light.enabled());
    assert_eq!(light.feature().sunset(), minutes_of_day(&light.next_checkpoint()));

    fixture.set_now(light.next_checkpoint());
    light.feature().checkpoint_for_testing();
    assert!(light.enabled());
    assert_eq!(light.feature().sunrise(), minutes_of_day(&light.next_checkpoint()));
    // Today's sunset has passed; tomorrow's is a minute or two away from it.
    let now = DateTime { time: fixture.now.get(), zone: zone("UTC") };
    assert!((light.feature().sunset() - minutes_of_day(&now)).abs() <= 3);
}

#[test]
fn a_session_started_during_a_hold_shows_the_sun_times() {
    let Some(fixture) = Fixture::new() else { return };
    fixture.set_now(at(2, 12, 0));
    let light = fixture.start();
    light.feature().set_schedule(schedule::schedule::SUNSET_TO_SUNRISE);
    light.set_enabled(true);
    let (sunset, sunrise) = (light.feature().sunset(), light.feature().sunrise());
    drop(light);

    let light = fixture.start();
    assert!(light.enabled());
    assert_eq!(light.feature().sunset(), sunset);
    assert_eq!(light.feature().sunrise(), sunrise);
    assert_eq!(light.feature().sunset(), minutes_of_day(&light.next_checkpoint()));
}

#[test]
fn the_session_starts_where_the_schedule_is() {
    let Some(fixture) = Fixture::new() else { return };
    fixture.write("NightLight/Schedule", &schedule::schedule::CUSTOM.to_string());
    fixture.write("NightLight/Enabled", "false");
    fixture.set_now(at(2, 22, 0));
    let light = fixture.start();
    assert!(light.enabled());
    assert!(fixture.calls_reach(1));
    assert_eq!(fixture.calls()[0].0, 0.5);
}

// --- A feature without custom times, the way dark mode keeps one. ---

#[test]
fn a_feature_without_custom_times_follows_only_the_sun() {
    let Some(fixture) = Fixture::new() else { return };
    fixture.write("Appearance/DarkModeSchedule", &schedule::schedule::CUSTOM.to_string());
    let feature = fixture.dark_mode();
    assert_eq!(feature.schedule(), schedule::schedule::SUNSET_TO_SUNRISE);

    feature.set_schedule(schedule::schedule::NEVER);
    feature.set_schedule(schedule::schedule::CUSTOM);
    assert_eq!(feature.schedule(), schedule::schedule::NEVER);
    assert!(!feature.next_checkpoint().is_valid());

    feature.set_schedule(schedule::schedule::SUNSET_TO_SUNRISE);
    assert!(!feature.enabled());
    fixture.set_now(feature.next_checkpoint());
    feature.checkpoint_for_testing();
    assert!(feature.enabled());
    assert_eq!(fixture.saved("DarkMode", "Appearance").as_deref(), Some("true"));
}

#[test]
fn a_feature_keeps_its_hold_under_its_own_keys() {
    let Some(fixture) = Fixture::new() else { return };
    let feature = fixture.dark_mode();
    feature.set_schedule(schedule::schedule::SUNSET_TO_SUNRISE);
    feature.set_enabled(true);
    assert_eq!(
        fixture.saved("DarkModeHoldUntil", "Appearance"),
        Some(feature.next_checkpoint().to_msecs_since_epoch().to_string())
    );
    assert!(fixture.saved("HoldUntil", "NightLight").is_none());

    let restarted = fixture.dark_mode();
    assert!(restarted.enabled());
}

#[test]
fn the_published_interface_is_what_clients_read() {
    let Some(fixture) = Fixture::new() else { return };
    let light = fixture.start();
    fixture.part.attach(&light);
    light.publish(&fixture.services);
    let reader = fixture.bus.connect();
    let service = fixture.services.unique_name();
    let xml = answer(&fixture.event_loop, call_in_thread(move || introspect(&reader, &service, PATH)));
    let interface = "org.danphe.Services.NightLight";
    // As the installed program has it on the laptop.
    for (name, kind) in [
        ("available", "b"),
        ("customEnd", "i"),
        ("customStart", "i"),
        ("enabled", "b"),
        ("schedule", "i"),
        ("sunrise", "i"),
        ("sunset", "i"),
        ("temperature", "d"),
    ] {
        assert_eq!(property_signature(&xml, interface, name), Some((kind.into(), "read".into())), "{name}");
    }
    for (name, kind) in [
        ("setCustomEnd", "i"),
        ("setCustomStart", "i"),
        ("setEnabled", "b"),
        ("setPreview", "b"),
        ("setSchedule", "i"),
        ("setTemperature", "d"),
    ] {
        assert_eq!(method_signature(&xml, interface, name), Some((kind.into(), "".into())), "{name}");
    }
    for (name, kind) in [
        ("availableChanged", "b"),
        ("customEndChanged", "i"),
        ("customStartChanged", "i"),
        ("enabledChanged", "b"),
        ("scheduleChanged", "i"),
        ("sunriseChanged", "i"),
        ("sunsetChanged", "i"),
        ("temperatureChanged", "d"),
    ] {
        assert_eq!(signal_signature(&xml, interface, name), Some(kind.into()), "{name}");
    }
    let fake = fixture.bus.connect();
    let xml = introspect(&fake, DISPLAY_SERVICE, "/org/danphe/DisplayConfig1");
    // The compositor's, as the laptop has it.
    assert_eq!(method_signature(&xml, "org.danphe.DisplayConfig1", "SetNightLight"), Some(("du".into(), "".into())));
}
