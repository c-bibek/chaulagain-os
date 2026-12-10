// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! danphe-clock-alarms: rings the alarms and finished timers of the store,
//! a notification with its actions and a looping tone, until stopped or
//! for a capped time.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::{Rc, Weak};
use std::time::Duration;

use danphe_base::i18n::{format, tr, trc, trn};
use danphe_base::locale::{ClockTime, FormatType, Locale};
use danphe_base::signal::Subscription;
use danphe_base::timer::Timer;
use danphe_clock_engine::alarm_time;
use danphe_clock_engine::store::ClockStore;
use danphe_clock_engine::tone_player::{PlayOptions, Player};
use danphe_framework::bus::{self, Bus, Match, PendingCall, Proxy};
use zbus::zvariant::Value;

pub const SERVICE: &str = "org.danphe.ClockAlarms";
pub const NOTIFICATIONS: &str = "org.freedesktop.Notifications";
pub const NOTIFICATIONS_PATH: &str = "/org/freedesktop/Notifications";
pub const CLOCK_SERVICE: &str = "org.danphe.Clock";
pub const CLOCK_PATH: &str = "/Clock";

/// Rings missed by no more than this, as over a suspend, still ring.
pub const CATCH_UP_MS: i64 = 60 * 60 * 1000;
/// The tone of an alarm stops after this long, a timer's sooner.
pub const ALARM_TONE_MS: i64 = 10 * 60 * 1000;
pub const TIMER_TONE_MS: i64 = 2 * 60 * 1000;
// Checked at least this often, so a clock set or a wake is noticed soon.
const LONGEST_WAIT_MS: i64 = 30 * 1000;
const DAY_MS: i64 = 24 * 60 * 60 * 1000;

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum Kind {
    Alarm,
    Timer,
}

#[derive(Clone, Debug)]
struct Ring {
    kind: Kind,
    // "alarm:<id>" or "timer:<id>".
    key: String,
    id: String,
    label: String,
    sound: String,
    snooze: bool,
    hour: i32,
    minute: i32,
    duration_ms: i64,
    started_ms: i64,
    notification: u32,
}

impl Ring {
    fn new(kind: Kind, key: String, id: String) -> Ring {
        Ring {
            kind,
            key,
            id,
            label: String::new(),
            sound: String::new(),
            snooze: false,
            hour: 0,
            minute: 0,
            duration_ms: 0,
            started_ms: 0,
            notification: 0,
        }
    }

    fn tone_cap(&self) -> i64 {
        if self.kind == Kind::Alarm { ALARM_TONE_MS } else { TIMER_TONE_MS }
    }
}

struct Snoozed {
    ring: Ring,
    until_ms: i64,
}

#[derive(Default)]
struct State {
    checked_ms: i64,
    // Rings already rung, "<key>@<time>", kept a day against a clock set
    // back.
    rung: BTreeMap<String, i64>,
    ringing: Vec<Ring>,
    snoozed: Vec<Snoozed>,
    tone_key: String,
    pending: Vec<(PendingCall, Rc<Cell<bool>>)>,
}

/// Unix milliseconds; tests set their own.
pub type Clock = Box<dyn Fn() -> i64>;

pub struct AlarmService {
    this: Weak<AlarmService>,
    store: Rc<ClockStore>,
    bus: Option<Bus>,
    player: Rc<dyn Player>,
    clock: Option<Clock>,
    notifications: Proxy,
    timer: Timer,
    state: RefCell<State>,
    matches: RefCell<Vec<Match>>,
    changed: RefCell<Option<Subscription>>,
}

fn system_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|since| since.as_millis() as i64)
        .unwrap_or_else(|error| -(error.duration().as_millis() as i64))
}

fn escaped(text: &str) -> String {
    let mut result = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => result.push_str("&amp;"),
            '<' => result.push_str("&lt;"),
            '>' => result.push_str("&gt;"),
            other => result.push(other),
        }
    }
    result
}

/// "3 minutes", "1 hour 5 seconds": a timer's length in its notification.
pub fn duration_text(ms: i64) -> String {
    let seconds = (ms + 500) / 1000;
    let hours = seconds / 3600;
    let minutes = seconds / 60 % 60;
    let rest = seconds % 60;
    let mut parts = Vec::new();
    if hours > 0 {
        parts.push(trn("{n} hour", "{n} hours", hours as u64));
    }
    if minutes > 0 {
        parts.push(trn("{n} minute", "{n} minutes", minutes as u64));
    }
    if rest > 0 || parts.is_empty() {
        parts.push(trn("{n} second", "{n} seconds", rest as u64));
    }
    parts.join(" ")
}

impl AlarmService {
    pub fn new(store: Rc<ClockStore>, bus: Option<Bus>, player: Rc<dyn Player>, clock: Option<Clock>) -> Rc<AlarmService> {
        let notifications = Proxy::new(bus.as_ref(), NOTIFICATIONS, NOTIFICATIONS_PATH, NOTIFICATIONS);
        let service = Rc::new_cyclic(|this: &Weak<AlarmService>| AlarmService {
            this: this.clone(),
            store,
            bus,
            player,
            clock,
            notifications,
            timer: Timer::new(),
            state: RefCell::new(State::default()),
            matches: RefCell::new(Vec::new()),
            changed: RefCell::new(None),
        });
        service.timer.set_single_shot(true);
        let weak = Rc::downgrade(&service);
        service.timer.set_on_timeout(move || {
            if let Some(service) = weak.upgrade() {
                service.check();
            }
        });
        let weak = Rc::downgrade(&service);
        *service.changed.borrow_mut() = Some(service.store.changed.connect(move |_| {
            if let Some(service) = weak.upgrade() {
                service.check();
            }
        }));
        // A ring of the last moments before the service started, as when
        // the application starts it for a timer about to end, still rings.
        service.state.borrow_mut().checked_ms = service.now() - 5000;

        let weak = Rc::downgrade(&service);
        let invoked = service.notifications.on_signal("ActionInvoked", move |message| {
            let Ok((id, action)) = message.body().deserialize::<(u32, String)>() else { return };
            if let Some(service) = weak.upgrade() {
                service.action_invoked(id, &action);
            }
        });
        let weak = Rc::downgrade(&service);
        let closed = service.notifications.on_signal("NotificationClosed", move |message| {
            let Ok((id, _reason)) = message.body().deserialize::<(u32, u32)>() else { return };
            let Some(service) = weak.upgrade() else { return };
            let key = service.state.borrow().ringing.iter().find(|ring| ring.notification == id).map(|ring| ring.key.clone());
            // Dismissed on screen: as good as Stop.
            if let Some(key) = key {
                service.stop(&key);
            }
        });
        service.matches.borrow_mut().extend([invoked, closed]);
        service
    }

    fn now(&self) -> i64 {
        match &self.clock {
            Some(clock) => clock(),
            None => system_now(),
        }
    }

    /// What rings now, for tests.
    pub fn ringing_count(&self) -> usize {
        self.state.borrow().ringing.len()
    }

    /// Rings what is due and sets the timer for the next; also after the
    /// machine wakes or the clock is set.
    pub fn check(&self) {
        let now_ms = self.now();
        let alarms = self.store.alarms();
        let timers = self.store.timers();
        let mut due: Vec<Ring> = Vec::new();
        {
            let mut state = self.state.borrow_mut();
            // The clock was set back: what lies ahead from here rings again.
            if now_ms < state.checked_ms {
                state.checked_ms = now_ms;
            }
            let from = state.checked_ms;
            for alarm in &alarms {
                let Some(next) = alarm_time::next_ring(alarm, from / 1000) else { continue };
                if next * 1000 > now_ms {
                    continue;
                }
                // Over the window a repeating alarm can come round more than
                // once; the latest of its rings is the one that counts.
                let mut at = next;
                while let Some(later) = alarm_time::next_ring(alarm, at) {
                    if later * 1000 > now_ms {
                        break;
                    }
                    at = later;
                }
                let key = format!("alarm:{}", alarm.id);
                let rung_key = format!("{key}@{at}");
                if state.rung.contains_key(&rung_key) {
                    continue;
                }
                state.rung.insert(rung_key, at * 1000);
                if now_ms - at * 1000 > CATCH_UP_MS {
                    continue;
                }
                let mut ring = Ring::new(Kind::Alarm, key, alarm.id.clone());
                ring.label = alarm.label.clone();
                ring.sound = alarm.sound.clone();
                ring.snooze = alarm.snooze;
                ring.hour = alarm.hour;
                ring.minute = alarm.minute;
                due.push(ring);
            }
            for timer in &timers {
                if !timer.is_running() || timer.ends_at_ms > now_ms || timer.ends_at_ms <= from {
                    continue;
                }
                let key = format!("timer:{}", timer.id);
                let rung_key = format!("{key}@{}", timer.ends_at_ms);
                if state.rung.contains_key(&rung_key) {
                    continue;
                }
                state.rung.insert(rung_key, timer.ends_at_ms);
                if now_ms - timer.ends_at_ms > CATCH_UP_MS {
                    continue;
                }
                let mut ring = Ring::new(Kind::Timer, key, timer.id.clone());
                ring.label = timer.label.clone();
                ring.sound = timer.sound.clone();
                ring.duration_ms = timer.duration_ms;
                due.push(ring);
            }
            // A snooze of an alarm since switched off or deleted is dropped.
            state.snoozed.retain(|snoozed| alarms.iter().any(|alarm| alarm.id == snoozed.ring.id && alarm.enabled));
            let mut index = 0;
            while index < state.snoozed.len() {
                if state.snoozed[index].until_ms <= now_ms {
                    due.push(state.snoozed.remove(index).ring);
                } else {
                    index += 1;
                }
            }
        }
        // Switched off or deleted in the application while ringing.
        let ringing: Vec<Ring> = self.state.borrow().ringing.clone();
        for ring in ringing {
            if ring.kind != Kind::Alarm {
                continue;
            }
            if !alarms.iter().any(|alarm| alarm.id == ring.id && alarm.enabled) {
                self.stop(&ring.key);
            }
        }
        {
            let mut state = self.state.borrow_mut();
            state.checked_ms = now_ms;
            state.rung.retain(|_, at| *at >= now_ms - DAY_MS);
        }
        for mut ring in due {
            ring.started_ms = now_ms;
            self.ring(ring);
        }
        self.update_tone();

        let mut next = now_ms + LONGEST_WAIT_MS;
        for alarm in &alarms {
            if let Some(at) = alarm_time::next_ring(alarm, now_ms / 1000) {
                next = next.min(at * 1000);
            }
        }
        for timer in &timers {
            if timer.is_running() && timer.ends_at_ms > now_ms {
                next = next.min(timer.ends_at_ms);
            }
        }
        {
            let state = self.state.borrow();
            for snoozed in &state.snoozed {
                next = next.min(snoozed.until_ms);
            }
            for ring in &state.ringing {
                let cap = ring.tone_cap();
                if ring.started_ms + cap > now_ms {
                    next = next.min(ring.started_ms + cap);
                }
            }
        }
        self.timer.start_with(Duration::from_millis((next - now_ms).clamp(1, LONGEST_WAIT_MS) as u64));
    }

    fn ring(&self, mut ring: Ring) {
        {
            let mut state = self.state.borrow_mut();
            // The same alarm or timer ringing again replaces its
            // notification.
            if let Some(index) = state.ringing.iter().position(|other| other.key == ring.key) {
                ring.notification = state.ringing[index].notification;
                state.ringing.remove(index);
            }
            state.ringing.push(ring.clone());
        }
        self.notify(&ring);
    }

    fn notify(&self, ring: &Ring) {
        let mut actions = vec![String::from("default"), String::new()];
        let (summary, body);
        if ring.kind == Kind::Alarm {
            summary = if ring.label.is_empty() { tr("Alarm") } else { ring.label.clone() };
            body = Locale::system()
                .to_string_time(&ClockTime { hour: ring.hour, minute: ring.minute, second: 0, millisecond: 0 }, FormatType::Short);
            if ring.snooze {
                actions.extend(["snooze".to_owned(), tr("Snooze")]);
            }
            actions.extend(["stop".to_owned(), tr("Stop")]);
        } else {
            summary = if ring.label.is_empty() { tr("Timer") } else { ring.label.clone() };
            // TRANSLATORS: a timer's notification, such as "5 minutes are up".
            body = format(&tr("{duration} done"), &[("duration", &duration_text(ring.duration_ms))]);
            actions.extend(["stop".to_owned(), tr("Stop"), "repeat".to_owned(), trc("button", "Repeat")]);
        }
        // Critical: the banner stays up until answered, also under Do Not
        // Disturb.
        let mut hints: BTreeMap<&str, Value> = BTreeMap::new();
        hints.insert("urgency", Value::U8(2));
        hints.insert("category", Value::from(if ring.kind == Kind::Alarm { "alarm" } else { "timer" }));
        hints.insert("desktop-entry", Value::from("danphe-clock"));

        // The reply brings the id that the actions arrive with.
        self.state.borrow_mut().pending.retain(|(_, done)| !done.get());
        let done = Rc::new(Cell::new(false));
        let finished = done.clone();
        let key = ring.key.clone();
        let weak = self.this.clone();
        let call = self.notifications.call_async(
            "Notify",
            &("Clock", ring.notification, "danphe-clock", summary.as_str(), escaped(&body).as_str(), &actions, &hints, 0i32),
            move |reply| {
                finished.set(true);
                let id = bus::value::<u32>(&reply, 0).unwrap_or(0);
                let Some(service) = weak.upgrade() else { return };
                let found = {
                    let mut state = service.state.borrow_mut();
                    match state.ringing.iter_mut().find(|ring| ring.key == key) {
                        Some(ring) => {
                            ring.notification = id;
                            true
                        }
                        None => false,
                    }
                };
                if !found && id != 0 {
                    service.close_notification(id);
                }
            },
        );
        self.state.borrow_mut().pending.push((call, done));
    }

    fn close_notification(&self, id: u32) {
        if id != 0 {
            self.notifications.send("CloseNotification", &(id,));
        }
    }

    fn update_tone(&self) {
        let now_ms = self.now();
        let loudest = {
            let state = self.state.borrow();
            state.ringing.iter().filter(|ring| now_ms - ring.started_ms < ring.tone_cap()).last().cloned()
        };
        let Some(loudest) = loudest else {
            self.state.borrow_mut().tone_key.clear();
            self.player.stop();
            return;
        };
        if loudest.key == self.state.borrow().tone_key && self.player.is_playing() {
            return;
        }
        self.state.borrow_mut().tone_key = loudest.key.clone();
        // An alarm wakes gently; a timer is heard at once.
        let options = PlayOptions { rise: if loudest.kind == Kind::Alarm { 20.0 } else { 3.0 }, periods: 0 };
        self.player.play(&loudest.sound, options);
    }

    /// For the notification's actions and tests.
    pub fn snooze(&self, key: &str) {
        let ring = {
            let mut state = self.state.borrow_mut();
            let Some(index) = state.ringing.iter().position(|ring| ring.key == key) else { return };
            if state.ringing[index].kind != Kind::Alarm {
                return;
            }
            state.ringing.remove(index)
        };
        self.close_notification(ring.notification);
        let mut ring = ring;
        ring.notification = 0;
        let until_ms = self.now() + alarm_time::SNOOZE_MINUTES * 60 * 1000;
        self.state.borrow_mut().snoozed.push(Snoozed { ring, until_ms });
        self.check();
    }

    pub fn stop(&self, key: &str) {
        let id = {
            let mut state = self.state.borrow_mut();
            let Some(index) = state.ringing.iter().position(|ring| ring.key == key) else { return };
            state.ringing.remove(index).notification
        };
        self.close_notification(id);
        self.update_tone();
    }

    pub fn repeat_timer(&self, key: &str) {
        let id = {
            let state = self.state.borrow();
            let Some(ring) = state.ringing.iter().find(|ring| ring.key == key) else { return };
            if ring.kind != Kind::Timer {
                return;
            }
            ring.id.clone()
        };
        self.stop(key);
        // Only the application writes the store; the bus starts it if need
        // be.
        if let Some(bus) = &self.bus {
            Proxy::new(Some(bus), CLOCK_SERVICE, CLOCK_PATH, CLOCK_SERVICE).send("RepeatTimer", &(id.as_str(),));
        }
    }

    fn open_clock(&self) {
        if let Some(bus) = &self.bus {
            Proxy::new(Some(bus), CLOCK_SERVICE, CLOCK_PATH, CLOCK_SERVICE).send("open", &(Vec::<String>::new(), ""));
        }
    }

    fn action_invoked(&self, id: u32, action: &str) {
        let key = self.state.borrow().ringing.iter().find(|ring| ring.notification == id).map(|ring| ring.key.clone());
        let Some(key) = key else { return };
        match action {
            "snooze" => self.snooze(&key),
            "repeat" => self.repeat_timer(&key),
            "default" => {
                self.stop(&key);
                self.open_clock();
            }
            _ => self.stop(&key),
        }
    }
}

impl Drop for AlarmService {
    fn drop(&mut self) {
        self.player.stop();
    }
}
