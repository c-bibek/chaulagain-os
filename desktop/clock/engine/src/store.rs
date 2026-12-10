// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The alarms and running timers, kept in alarms.json. Only danphe-clock
//! writes the file, by replacing it whole; the alarm service only reads it
//! and follows its changes.

use std::cell::{Ref, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use danphe_base::file_watcher::FileWatch;
use danphe_base::json::Value;
use danphe_base::signal::Signal;
use danphe_base::uuid::Uuid;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Alarm {
    pub id: String,
    pub hour: i32,
    pub minute: i32,
    /// Bit d for weekday d, 0 Sunday to 6 Saturday; none for a one-time
    /// alarm.
    pub repeat: u8,
    pub label: String,
    pub sound: String,
    pub snooze: bool,
    pub enabled: bool,
    /// Unix seconds when the alarm was last switched on or saved. A
    /// one-time alarm rings at the first hour:minute after it and is over
    /// once that has passed, so the alarm service never has to write the
    /// file.
    pub armed_at: i64,
}

impl Default for Alarm {
    fn default() -> Self {
        Alarm {
            id: String::new(),
            hour: 7,
            minute: 0,
            repeat: 0,
            label: String::new(),
            sound: String::new(),
            snooze: true,
            enabled: true,
            armed_at: 0,
        }
    }
}

impl Alarm {
    pub fn is_one_time(&self) -> bool {
        self.repeat == 0
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RunningTimer {
    pub id: String,
    pub label: String,
    pub duration_ms: i64,
    /// Unix milliseconds the timer ends at while it runs; 0 while paused.
    pub ends_at_ms: i64,
    /// What is left while paused.
    pub remaining_ms: i64,
    pub sound: String,
}

impl RunningTimer {
    pub fn is_running(&self) -> bool {
        self.ends_at_ms > 0
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ClockData {
    pub alarms: Vec<Alarm>,
    pub timers: Vec<RunningTimer>,
}

/// ~/.local/share/danphe/clock/alarms.json
pub fn default_path() -> String {
    path_in(&format!("{}/danphe/clock", danphe_base::paths::data_home()))
}

/// alarms.json in the folder.
pub fn path_in(folder: &str) -> String {
    format!("{folder}/alarms.json")
}

/// The tones a sound name can be; the first is the default.
pub fn sound_names() -> &'static [&'static str] {
    &["dawn", "chime", "pulse", "ripple", "glow"]
}

fn repeat_value(repeat: u8) -> Value {
    let mut days = Value::Array(Vec::new());
    for day in 0..7 {
        if repeat & (1 << day) != 0 {
            days.append(day);
        }
    }
    days
}

fn member(key: &str, value: impl Into<Value>) -> (String, Value) {
    (key.to_owned(), value.into())
}

pub fn serialize(data: &ClockData) -> String {
    let mut alarms = Value::Array(Vec::new());
    for alarm in &data.alarms {
        alarms.append(Value::object(vec![
            member("id", alarm.id.as_str()),
            member("hour", alarm.hour),
            member("minute", alarm.minute),
            member("repeat", repeat_value(alarm.repeat)),
            member("label", alarm.label.as_str()),
            member("sound", alarm.sound.as_str()),
            member("snooze", alarm.snooze),
            member("enabled", alarm.enabled),
            member("armedAt", alarm.armed_at),
        ]));
    }
    let mut timers = Value::Array(Vec::new());
    for timer in &data.timers {
        timers.append(Value::object(vec![
            member("id", timer.id.as_str()),
            member("label", timer.label.as_str()),
            member("duration", timer.duration_ms),
            member("endsAt", timer.ends_at_ms),
            member("remaining", timer.remaining_ms),
            member("sound", timer.sound.as_str()),
        ]));
    }
    let root = Value::object(vec![member("version", 1), member("alarms", alarms), member("timers", timers)]);
    root.serialize(false) + "\n"
}

/// Nothing when the text is not a JSON object, as when it was cut short;
/// entries without an id or with times out of range are left out.
pub fn parse(text: &str) -> Option<ClockData> {
    let root = Value::parse(text)?;
    if !root.is_object() {
        return None;
    }
    let mut data = ClockData::default();
    let alarms = &root["alarms"];
    if alarms.is_array() {
        for item in alarms.to_array() {
            let mut alarm = Alarm {
                id: item["id"].to_string_or(""),
                hour: item["hour"].to_int(-1) as i32,
                minute: item["minute"].to_int(-1) as i32,
                ..Alarm::default()
            };
            if alarm.id.is_empty() || !(0..=23).contains(&alarm.hour) || !(0..=59).contains(&alarm.minute) {
                continue;
            }
            if item["repeat"].is_array() {
                for day in item["repeat"].to_array() {
                    let d = day.to_int(-1);
                    if (0..7).contains(&d) {
                        alarm.repeat |= 1 << d;
                    }
                }
            }
            alarm.label = item["label"].to_string_or("");
            alarm.sound = item["sound"].to_string_or("");
            alarm.snooze = item["snooze"].to_bool(true);
            alarm.enabled = item["enabled"].to_bool(true);
            alarm.armed_at = item["armedAt"].to_int(0);
            data.alarms.push(alarm);
        }
    }
    let timers = &root["timers"];
    if timers.is_array() {
        for item in timers.to_array() {
            let mut timer =
                RunningTimer { id: item["id"].to_string_or(""), duration_ms: item["duration"].to_int(0), ..Default::default() };
            if timer.id.is_empty() || timer.duration_ms <= 0 {
                continue;
            }
            timer.label = item["label"].to_string_or("");
            timer.ends_at_ms = item["endsAt"].to_int(0).max(0);
            timer.remaining_ms = item["remaining"].to_int(0).clamp(0, timer.duration_ms);
            timer.sound = item["sound"].to_string_or("");
            data.timers.push(timer);
        }
    }
    Some(data)
}

/// The alarms and running timers of one file. Each change is written at
/// once and emits `changed`.
pub struct ClockStore {
    path: String,
    data: RefCell<ClockData>,
    watch: RefCell<Option<FileWatch>>,
    pub changed: Signal<()>,
}

thread_local! {
    static STORES: RefCell<HashMap<String, Rc<ClockStore>>> = RefCell::new(HashMap::new());
}

impl ClockStore {
    pub fn new(path: &str) -> Rc<ClockStore> {
        let store = Rc::new(ClockStore {
            path: path.to_owned(),
            data: RefCell::new(ClockData::default()),
            watch: RefCell::new(None),
            changed: Signal::new(),
        });
        store.load();
        store
    }

    /// The thread's one store over the data file in the folder (the page
    /// context's data folder), made on first use, so every page of the
    /// window shares it.
    pub fn in_folder(folder: &str) -> Rc<ClockStore> {
        STORES.with(|stores| {
            stores.borrow_mut().entry(folder.to_owned()).or_insert_with(|| ClockStore::new(&path_in(folder))).clone()
        })
    }

    pub fn path(&self) -> &str {
        &self.path
    }

    /// Reads the file again. A missing file reads as empty; an unreadable
    /// or invalid one keeps what was read before. Emits `changed` when the
    /// contents differ.
    pub fn load(&self) {
        let mut data = ClockData::default();
        if std::fs::exists(&self.path).unwrap_or(false) {
            let parsed = std::fs::read(&self.path).ok().and_then(|bytes| parse(&String::from_utf8_lossy(&bytes)));
            match parsed {
                Some(parsed) => data = parsed,
                None => return,
            }
        }
        if data == *self.data.borrow() {
            return;
        }
        *self.data.borrow_mut() = data;
        self.changed.fire();
    }

    /// Reloads whenever the file changes, for the alarm service.
    pub fn watch(self: &Rc<Self>) {
        if let Some(parent) = std::path::Path::new(&self.path).parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let weak = Rc::downgrade(self);
        let watch = FileWatch::file(&self.path, move || {
            if let Some(store) = weak.upgrade() {
                store.load();
            }
        });
        *self.watch.borrow_mut() = Some(watch);
    }

    pub fn data(&self) -> Ref<'_, ClockData> {
        self.data.borrow()
    }

    pub fn alarms(&self) -> Vec<Alarm> {
        self.data.borrow().alarms.clone()
    }

    pub fn timers(&self) -> Vec<RunningTimer> {
        self.data.borrow().timers.clone()
    }

    pub fn alarm(&self, id: &str) -> Option<Alarm> {
        self.data.borrow().alarms.iter().find(|alarm| alarm.id == id).cloned()
    }

    pub fn timer(&self, id: &str) -> Option<RunningTimer> {
        self.data.borrow().timers.iter().find(|timer| timer.id == id).cloned()
    }

    /// An alarm with an empty id gets a new one; a known id is replaced in
    /// place. Returns the id.
    pub fn set_alarm(&self, mut alarm: Alarm) -> String {
        if alarm.id.is_empty() {
            alarm.id = Uuid::generate().to_string();
        }
        let id = alarm.id.clone();
        {
            let mut data = self.data.borrow_mut();
            match data.alarms.iter_mut().find(|other| other.id == id) {
                Some(existing) => *existing = alarm,
                None => data.alarms.push(alarm),
            }
        }
        self.save();
        id
    }

    pub fn remove_alarm(&self, id: &str) {
        let removed = {
            let mut data = self.data.borrow_mut();
            let before = data.alarms.len();
            data.alarms.retain(|alarm| alarm.id != id);
            data.alarms.len() != before
        };
        if removed {
            self.save();
        }
    }

    /// As [`ClockStore::set_alarm`], for a timer.
    pub fn set_timer(&self, mut timer: RunningTimer) -> String {
        if timer.id.is_empty() {
            timer.id = Uuid::generate().to_string();
        }
        let id = timer.id.clone();
        {
            let mut data = self.data.borrow_mut();
            match data.timers.iter_mut().find(|other| other.id == id) {
                Some(existing) => *existing = timer,
                None => data.timers.push(timer),
            }
        }
        self.save();
        id
    }

    pub fn remove_timer(&self, id: &str) {
        let removed = {
            let mut data = self.data.borrow_mut();
            let before = data.timers.len();
            data.timers.retain(|timer| timer.id != id);
            data.timers.len() != before
        };
        if removed {
            self.save();
        }
    }

    fn save(&self) {
        let text = serialize(&self.data.borrow());
        let _ = danphe_base::file::write_atomically(&self.path, text);
        self.changed.fire();
    }
}
