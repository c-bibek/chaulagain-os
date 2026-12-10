// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! alarms.json: its text, and the store over it.

use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use danphe_base::EventLoop;
use danphe_base::file::{TemporaryDirectory, write_atomically};
use danphe_clock_engine::store::{self, Alarm, ClockData, ClockStore, RunningTimer};

fn sample() -> ClockData {
    ClockData {
        alarms: vec![
            Alarm {
                id: "a1".into(),
                hour: 6,
                minute: 45,
                repeat: 0b0111110,
                label: "Wake \"up\"".into(),
                sound: "chime".into(),
                snooze: false,
                enabled: true,
                armed_at: 1790000000,
            },
            Alarm { id: "a2".into(), hour: 23, minute: 0, enabled: false, ..Alarm::default() },
        ],
        timers: vec![
            RunningTimer {
                id: "t1".into(),
                label: "Tea".into(),
                duration_ms: 180000,
                ends_at_ms: 1790000123456,
                sound: "pulse".into(),
                ..RunningTimer::default()
            },
            RunningTimer { id: "t2".into(), duration_ms: 600000, remaining_ms: 250000, ..RunningTimer::default() },
        ],
    }
}

fn folder() -> TemporaryDirectory {
    TemporaryDirectory::new(std::env::temp_dir(), "clock-store-").unwrap()
}

fn text(folder: &TemporaryDirectory) -> String {
    folder.path().to_string_lossy().into_owned()
}

// The bytes the C++ store wrote for the sample, by its JSON writer: four
// spaces, members in order, the line break after the document and one more.
#[test]
fn writes_the_file_as_before() {
    let expected = "{\n    \"version\": 1,\n    \"alarms\": [\n        {\n            \"id\": \"a1\",\n            \"hour\": 6,\n            \"minute\": 45,\n            \"repeat\": [\n                1,\n                2,\n                3,\n                4,\n                5\n            ],\n            \"label\": \"Wake \\\"up\\\"\",\n            \"sound\": \"chime\",\n            \"snooze\": false,\n            \"enabled\": true,\n            \"armedAt\": 1790000000\n        },\n        {\n            \"id\": \"a2\",\n            \"hour\": 23,\n            \"minute\": 0,\n            \"repeat\": [\n            ],\n            \"label\": \"\",\n            \"sound\": \"\",\n            \"snooze\": true,\n            \"enabled\": false,\n            \"armedAt\": 0\n        }\n    ],\n    \"timers\": [\n        {\n            \"id\": \"t1\",\n            \"label\": \"Tea\",\n            \"duration\": 180000,\n            \"endsAt\": 1790000123456,\n            \"remaining\": 0,\n            \"sound\": \"pulse\"\n        },\n        {\n            \"id\": \"t2\",\n            \"label\": \"\",\n            \"duration\": 600000,\n            \"endsAt\": 0,\n            \"remaining\": 250000,\n            \"sound\": \"\"\n        }\n    ]\n}\n\n";
    assert_eq!(store::serialize(&sample()), expected);
}

// StoreTest.RoundTrip
#[test]
fn round_trip() {
    let data = sample();
    let read = store::parse(&store::serialize(&data)).unwrap();
    assert_eq!(read, data);
    assert!(read.timers[0].is_running());
    assert!(!read.timers[1].is_running());
    assert!(!read.alarms[0].is_one_time());
    assert!(read.alarms[1].is_one_time());
}

// StoreTest.RejectsCutShortText
#[test]
fn rejects_cut_short_text() {
    let text = store::serialize(&sample());
    for length in [0, 1, text.len() / 3, text.len() / 2, text.len() - 3] {
        assert!(store::parse(&text[..length]).is_none(), "{length}");
    }
    assert!(store::parse("[1, 2]").is_none());
    assert!(store::parse("not json").is_none());
}

// StoreTest.SkipsInvalidEntries
#[test]
fn skips_invalid_entries() {
    let data = store::parse(
        r#"{
        "alarms": [
            {"id": "ok", "hour": 7, "minute": 30, "repeat": [0, 6, 9, -1, "x"]},
            {"id": "", "hour": 7, "minute": 30},
            {"id": "late", "hour": 24, "minute": 0},
            {"id": "minute", "hour": 3, "minute": 60},
            "nonsense"
        ],
        "timers": [
            {"id": "t", "duration": 1000, "remaining": 5000},
            {"id": "zero", "duration": 0},
            {"duration": 1000}
        ],
        "future": {"keys": true}
    }"#,
    )
    .unwrap();
    assert_eq!(data.alarms.len(), 1);
    assert_eq!(data.alarms[0].id, "ok");
    assert_eq!(data.alarms[0].repeat, 0b1000001);
    assert!(data.alarms[0].snooze);
    assert!(data.alarms[0].enabled);
    assert_eq!(data.timers.len(), 1);
    assert_eq!(data.timers[0].remaining_ms, 1000);
}

// StoreFileTest.WritesAndReadsBack
#[test]
fn writes_and_reads_back() {
    let _event_loop = EventLoop::new().unwrap();
    let folder = folder();
    let store = ClockStore::new(&store::path_in(&format!("{}/clock", text(&folder))));
    assert!(store.alarms().is_empty());
    let changes = Rc::new(Cell::new(0));
    let counter = changes.clone();
    let _subscription = store.changed.connect(move |_| counter.set(counter.get() + 1));

    let mut alarm = Alarm { hour: 8, ..Alarm::default() };
    let id = store.set_alarm(alarm.clone());
    assert!(!id.is_empty());
    assert_eq!(changes.get(), 1);
    alarm.id = id.clone();
    alarm.minute = 15;
    assert_eq!(store.set_alarm(alarm), id);
    assert_eq!(store.alarms().len(), 1);
    assert_eq!(store.alarm(&id).unwrap().minute, 15);

    let timer_id = store.set_timer(RunningTimer { duration_ms: 60000, ..RunningTimer::default() });
    let reader = ClockStore::new(store.path());
    assert_eq!(*reader.data(), *store.data());

    store.remove_alarm(&id);
    store.remove_timer(&timer_id);
    reader.load();
    assert!(reader.alarms().is_empty());
    assert!(reader.timers().is_empty());
}

// StoreFileTest.ReaderKeepsLastGoodContents
#[test]
fn reader_keeps_last_good_contents() {
    let _event_loop = EventLoop::new().unwrap();
    let folder = folder();
    let path = store::path_in(&text(&folder));
    write_atomically(&path, store::serialize(&sample())).unwrap();
    let reader = ClockStore::new(&path);
    assert_eq!(reader.alarms().len(), 2);

    let changes = Rc::new(Cell::new(0));
    let counter = changes.clone();
    let _subscription = reader.changed.connect(move |_| counter.set(counter.get() + 1));
    let written = store::serialize(&sample());
    write_atomically(&path, &written[..written.len() / 2]).unwrap();
    reader.load();
    assert_eq!(reader.alarms().len(), 2);
    assert_eq!(changes.get(), 0);

    // Gone altogether: nothing is set any more.
    std::fs::remove_file(&path).unwrap();
    reader.load();
    assert!(reader.alarms().is_empty());
    assert_eq!(changes.get(), 1);
}

// StoreFileTest.WatchFollowsTheWriter
#[test]
fn watch_follows_the_writer() {
    let event_loop = EventLoop::new().unwrap();
    let folder = folder();
    let path = store::path_in(&text(&folder));
    let reader = ClockStore::new(&path);
    reader.watch();
    let writer = ClockStore::new(&path);
    let changed = Rc::new(Cell::new(false));
    let flag = changed.clone();
    let _subscription = reader.changed.connect(move |_| flag.set(true));
    writer.set_alarm(Alarm { hour: 5, ..Alarm::default() });
    let deadline = Instant::now() + Duration::from_secs(5);
    while !changed.get() && Instant::now() < deadline {
        event_loop.turn(Some(Duration::from_millis(10)));
    }
    assert_eq!(reader.alarms().len(), 1);
    assert_eq!(reader.alarms()[0].hour, 5);
}

// StoreFileTest.SharedPerFolder
#[test]
fn shared_per_folder() {
    let _event_loop = EventLoop::new().unwrap();
    let folder = folder();
    let first = ClockStore::in_folder(&text(&folder));
    assert!(Rc::ptr_eq(&first, &ClockStore::in_folder(&text(&folder))));
    assert!(!Rc::ptr_eq(&first, &ClockStore::in_folder(&format!("{}/other", text(&folder)))));
    assert_eq!(first.path(), format!("{}/alarms.json", text(&folder)));
}
