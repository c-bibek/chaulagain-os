// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The alarm service on a bus of the test's own, a notification server of
//! the test's own on it, with the real Notifications interface's types.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use danphe_base::EventLoop;
use danphe_base::file::TemporaryDirectory;
use danphe_clock_alarms::AlarmService;
use danphe_clock_engine::alarm_time::{self, EVERY_DAY};
use danphe_clock_engine::store::{self, Alarm, ClockStore, RunningTimer};
use danphe_clock_engine::tone_player::{PlayOptions, Player};
use danphe_framework::bus::Bus;
use zbus::zvariant::OwnedValue;

const CONFIG: &str = r#"<!DOCTYPE busconfig PUBLIC "-//freedesktop//DTD D-Bus Bus Configuration 1.0//EN"
 "http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd">
<busconfig>
  <type>session</type>
  <listen>unix:dir=DIRECTORY</listen>
  <auth>EXTERNAL</auth>
  <policy context="default">
    <allow send_destination="*" eavesdrop="true"/>
    <allow eavesdrop="true"/>
    <allow own="*"/>
  </policy>
</busconfig>
"#;

/// A dbus-daemon of the test's own, gone with it.
struct TestBus {
    child: Child,
    address: String,
    _directory: TemporaryDirectory,
}

impl TestBus {
    fn start() -> Option<TestBus> {
        let directory = TemporaryDirectory::new(std::env::temp_dir(), "clock-bus-").ok()?;
        let config = directory.path().join("bus.conf");
        std::fs::write(&config, CONFIG.replace("DIRECTORY", &directory.path().display().to_string())).ok()?;
        let mut child = match Command::new("dbus-daemon")
            .arg(format!("--config-file={}", config.display()))
            .args(["--nofork", "--print-address=1"])
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
        {
            Ok(child) => child,
            Err(_) => {
                eprintln!("skipped: no dbus-daemon");
                return None;
            }
        };
        let mut line = String::new();
        BufReader::new(child.stdout.take()?).read_line(&mut line).ok()?;
        Some(TestBus { child, address: line.trim().to_owned(), _directory: directory })
    }
}

impl Drop for TestBus {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[derive(Clone, Debug)]
struct Shown {
    application: String,
    summary: String,
    body: String,
    actions: Vec<String>,
    hints: HashMap<String, OwnedValue>,
    timeout: i32,
}

#[derive(Default)]
struct Record {
    shown: Vec<Shown>,
    closed: Vec<u32>,
}

// The notification server, with org.freedesktop.Notifications' own types.
struct Notifications {
    record: Arc<Mutex<Record>>,
}

#[zbus::interface(name = "org.freedesktop.Notifications")]
impl Notifications {
    #[allow(clippy::too_many_arguments)]
    async fn notify(
        &self,
        app_name: String,
        _replaces_id: u32,
        _app_icon: String,
        summary: String,
        body: String,
        actions: Vec<String>,
        hints: HashMap<String, OwnedValue>,
        expire_timeout: i32,
    ) -> u32 {
        let mut record = self.record.lock().unwrap();
        record.shown.push(Shown { application: app_name, summary, body, actions, hints, timeout: expire_timeout });
        record.shown.len() as u32
    }

    async fn close_notification(&self, id: u32) {
        self.record.lock().unwrap().closed.push(id);
    }
}

#[derive(Default)]
struct FakeTonePlayer {
    playing: Cell<bool>,
    last_sound: RefCell<String>,
    last_rise: Cell<f64>,
}

impl Player for FakeTonePlayer {
    fn play(&self, sound: &str, options: PlayOptions) {
        self.playing.set(true);
        *self.last_sound.borrow_mut() = sound.to_owned();
        self.last_rise.set(options.rise);
    }

    fn stop(&self) {
        self.playing.set(false);
    }

    fn is_playing(&self) -> bool {
        self.playing.get()
    }
}

struct Fixture {
    event_loop: EventLoop,
    bus: Bus,
    server: zbus::Connection,
    record: Arc<Mutex<Record>>,
    writer: Rc<ClockStore>,
    reader: Rc<ClockStore>,
    player: Rc<FakeTonePlayer>,
    now_ms: Rc<Cell<i64>>,
    service: Option<Rc<AlarmService>>,
    _folder: TemporaryDirectory,
    _test_bus: TestBus,
}

impl Fixture {
    fn new() -> Option<Fixture> {
        let test_bus = TestBus::start()?;
        let event_loop = EventLoop::new().unwrap();
        let bus = Bus::open_address(&test_bus.address).expect("connects to the test bus");
        let record = Arc::new(Mutex::new(Record::default()));
        let server = zbus::block_on(async {
            zbus::connection::Builder::address(test_bus.address.as_str())?
                .name("org.freedesktop.Notifications")?
                .serve_at("/org/freedesktop/Notifications", Notifications { record: record.clone() })?
                .build()
                .await
        })
        .expect("serves the notifications");
        let folder = TemporaryDirectory::new(std::env::temp_dir(), "clock-service-").unwrap();
        let path = store::path_in(&folder.path().to_string_lossy());
        let writer = ClockStore::new(&path);
        let reader = ClockStore::new(&path);
        Some(Fixture {
            event_loop,
            bus,
            server,
            record,
            writer,
            reader,
            player: Rc::new(FakeTonePlayer::default()),
            now_ms: Rc::new(Cell::new(0)),
            service: None,
            _folder: folder,
            _test_bus: test_bus,
        })
    }

    fn start(&mut self) {
        let now = self.now_ms.clone();
        let player: Rc<dyn Player> = self.player.clone();
        let service = AlarmService::new(self.reader.clone(), Some(self.bus.clone()), player, Some(Box::new(move || now.get())));
        service.check();
        self.service = Some(service);
    }

    fn service(&self) -> &AlarmService {
        self.service.as_ref().unwrap()
    }

    fn set_now(&self, ms: i64) {
        self.now_ms.set(ms);
    }

    fn now(&self) -> i64 {
        self.now_ms.get()
    }

    fn invoke(&self, id: u32, action: &str) {
        zbus::block_on(self.server.emit_signal(
            None::<&str>,
            "/org/freedesktop/Notifications",
            "org.freedesktop.Notifications",
            "ActionInvoked",
            &(id, action),
        ))
        .unwrap();
    }

    fn shown(&self) -> Vec<Shown> {
        self.record.lock().unwrap().shown.clone()
    }

    fn closed(&self) -> Vec<u32> {
        self.record.lock().unwrap().closed.clone()
    }

    fn run_until(&self, mut condition: impl FnMut() -> bool, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        while !condition() {
            if Instant::now() > deadline {
                return false;
            }
            self.event_loop.turn(Some(Duration::from_millis(5)));
        }
        true
    }

    fn wait(&self, condition: impl FnMut() -> bool) -> bool {
        self.run_until(condition, Duration::from_secs(5))
    }

    fn idle(&self, milliseconds: u64) {
        self.run_until(|| false, Duration::from_millis(milliseconds));
    }
}

fn today_at(hour: i32, minute: i32) -> i64 {
    // SAFETY: time with a null pointer only returns the time.
    let now = unsafe { libc::time(std::ptr::null_mut()) } as i64;
    let mut tm = alarm_time::local_time(now);
    tm.tm_hour = hour;
    tm.tm_min = minute;
    tm.tm_sec = 0;
    tm.tm_isdst = -1;
    alarm_time::make_time(&mut tm)
}

fn hint_u8(shown: &Shown, name: &str) -> Option<u8> {
    u8::try_from(shown.hints.get(name)?.try_clone().ok()?).ok()
}

fn hint_string(shown: &Shown, name: &str) -> Option<String> {
    String::try_from(shown.hints.get(name)?.try_clone().ok()?).ok()
}

fn strings(items: &[&str]) -> Vec<String> {
    items.iter().map(|item| item.to_string()).collect()
}

// AlarmServiceTest.DueAlarmNotifiesAndSnoozes
#[test]
fn due_alarm_notifies_and_snoozes() {
    let Some(mut fixture) = Fixture::new() else { return };
    let ring = today_at(10, 0);
    fixture.set_now((ring - 30) * 1000);
    fixture.writer.set_alarm(Alarm {
        hour: 10,
        minute: 0,
        repeat: EVERY_DAY,
        label: "Stand <up>".into(),
        sound: "chime".into(),
        ..Alarm::default()
    });
    fixture.reader.load();
    fixture.start();
    fixture.idle(100);
    assert!(fixture.shown().is_empty());

    fixture.set_now((ring + 1) * 1000);
    fixture.service().check();
    assert!(fixture.wait(|| !fixture.shown().is_empty()));
    let notification = fixture.shown()[0].clone();
    assert_eq!(notification.application, "Clock");
    assert_eq!(notification.summary, "Stand <up>");
    assert_eq!(notification.actions, strings(&["default", "", "snooze", "Snooze", "stop", "Stop"]));
    assert_eq!(hint_u8(&notification, "urgency"), Some(2));
    assert_eq!(hint_string(&notification, "desktop-entry").as_deref(), Some("danphe-clock"));
    assert_eq!(notification.timeout, 0);
    assert!(fixture.player.playing.get());
    assert_eq!(*fixture.player.last_sound.borrow(), "chime");
    assert!(fixture.player.last_rise.get() > 0.0);
    assert_eq!(fixture.service().ringing_count(), 1);

    // Once, however often the file changes.
    fixture.reader.changed.fire();
    fixture.service().check();
    fixture.idle(100);
    assert_eq!(fixture.shown().len(), 1);

    fixture.invoke(1, "snooze");
    assert!(fixture.wait(|| !fixture.closed().is_empty()));
    assert_eq!(fixture.closed()[0], 1);
    assert!(!fixture.player.playing.get());
    assert_eq!(fixture.service().ringing_count(), 0);

    fixture.set_now(fixture.now() + (alarm_time::SNOOZE_MINUTES * 60 - 1) * 1000);
    fixture.service().check();
    fixture.idle(100);
    assert_eq!(fixture.shown().len(), 1);
    fixture.set_now(fixture.now() + 2000);
    fixture.service().check();
    assert!(fixture.wait(|| fixture.shown().len() == 2));
    assert!(fixture.player.playing.get());

    fixture.invoke(2, "stop");
    assert!(fixture.wait(|| fixture.closed().len() == 2));
    assert!(!fixture.player.playing.get());
}

// AlarmServiceTest.FinishedTimerNotifies
#[test]
fn finished_timer_notifies() {
    let Some(mut fixture) = Fixture::new() else { return };
    fixture.set_now(1790000000000);
    fixture.writer.set_timer(RunningTimer {
        label: "Tea".into(),
        duration_ms: 3 * 60 * 1000,
        ends_at_ms: fixture.now() + 2000,
        sound: "pulse".into(),
        ..RunningTimer::default()
    });
    fixture.writer.set_timer(RunningTimer { duration_ms: 60000, remaining_ms: 1000, ..RunningTimer::default() });
    fixture.reader.load();
    fixture.start();

    fixture.set_now(fixture.now() + 2500);
    fixture.service().check();
    assert!(fixture.wait(|| !fixture.shown().is_empty()));
    assert_eq!(fixture.shown()[0].summary, "Tea");
    assert_eq!(fixture.shown()[0].body, "3 minutes done");
    assert_eq!(fixture.shown()[0].actions, strings(&["default", "", "stop", "Stop", "repeat", "Repeat"]));
    assert_eq!(*fixture.player.last_sound.borrow(), "pulse");
    fixture.idle(100);
    assert_eq!(fixture.shown().len(), 1);
}

// AlarmServiceTest.OneTimeAlarmRingsOnceAndMissedOnesStayQuiet
#[test]
fn one_time_alarm_rings_once_and_missed_ones_stay_quiet() {
    let Some(mut fixture) = Fixture::new() else { return };
    let ring = today_at(10, 0);
    fixture.writer.set_alarm(Alarm { hour: 10, minute: 0, armed_at: ring - 3600, ..Alarm::default() });
    // Missed by more than the catch-up: over, but not rung.
    fixture.writer.set_alarm(Alarm { hour: 7, minute: 0, armed_at: today_at(6, 0), ..Alarm::default() });
    fixture.reader.load();

    fixture.set_now((ring - 10) * 1000);
    fixture.start();
    fixture.set_now((ring + 2) * 1000);
    fixture.service().check();
    assert!(fixture.wait(|| !fixture.shown().is_empty()));
    assert_eq!(fixture.shown()[0].summary, "Alarm");

    // A wake hours later rings nothing new.
    fixture.set_now(fixture.now() + 5 * 3600 * 1000);
    fixture.service().check();
    fixture.idle(100);
    assert_eq!(fixture.shown().len(), 1);
}

// AlarmServiceTest.SwitchedOffWhileRingingStops
#[test]
fn switched_off_while_ringing_stops() {
    let Some(mut fixture) = Fixture::new() else { return };
    let ring = today_at(10, 0);
    fixture.set_now((ring - 10) * 1000);
    let mut alarm = Alarm { hour: 10, minute: 0, repeat: EVERY_DAY, ..Alarm::default() };
    let id = fixture.writer.set_alarm(alarm.clone());
    fixture.reader.load();
    fixture.start();
    fixture.set_now((ring + 1) * 1000);
    fixture.service().check();
    assert!(fixture.wait(|| !fixture.shown().is_empty()));
    assert!(fixture.player.playing.get());

    alarm.id = id;
    alarm.enabled = false;
    fixture.writer.set_alarm(alarm);
    fixture.reader.load();
    assert!(fixture.wait(|| !fixture.closed().is_empty()));
    assert!(!fixture.player.playing.get());
    assert_eq!(fixture.service().ringing_count(), 0);
}

// AlarmServiceTest.FinishedTimerRingsOnceUntilRepeated
#[test]
fn finished_timer_rings_once_until_repeated() {
    let Some(mut fixture) = Fixture::new() else { return };
    fixture.set_now(1790000000000);
    let mut timer = RunningTimer { duration_ms: 60 * 1000, ends_at_ms: fixture.now() + 1000, ..RunningTimer::default() };
    let id = fixture.writer.set_timer(timer.clone());
    timer.id = id;
    fixture.reader.load();
    fixture.start();

    fixture.set_now(fixture.now() + 1500);
    fixture.service().check();
    assert!(fixture.wait(|| fixture.shown().len() == 1));

    // Still in the store, finished: later checks, a wake from a long
    // suspend and a restarted service ring nothing more.
    fixture.set_now(fixture.now() + 20 * 1000);
    fixture.service().check();
    fixture.set_now(fixture.now() + 3 * 3600 * 1000);
    fixture.service().check();
    fixture.service = None;
    fixture.start();
    fixture.set_now(fixture.now() + 1000);
    fixture.service().check();
    fixture.idle(150);
    assert_eq!(fixture.shown().len(), 1);

    // Repeated: a new end, which rings again.
    timer.ends_at_ms = fixture.now() + 1000;
    fixture.writer.set_timer(timer);
    fixture.reader.load();
    fixture.set_now(fixture.now() + 1500);
    fixture.service().check();
    assert!(fixture.wait(|| fixture.shown().len() == 2));
    assert_eq!(fixture.shown()[1].actions, strings(&["default", "", "stop", "Stop", "repeat", "Repeat"]));
}
