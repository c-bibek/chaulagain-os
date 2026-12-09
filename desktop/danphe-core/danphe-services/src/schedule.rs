// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Features that turn on and off on a schedule: from sunset to sunrise, or
//! between custom times ([`ScheduledFeature`]), and where a day stands on
//! such a schedule, with the sunset and sunrise it follows, the location
//! taken from the time zone.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::time::Duration;

use danphe_base::Signal;

use crate::bus::{Bus, Match, Target};
use crate::settings::Settings;
use crate::timer::Timer;
use crate::zone::{self, LocalInfo, Zone};

const DAY_MS: i64 = 86_400_000;

/// A day, as days since 1970-01-01.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Date(pub i64);

impl Date {
    pub fn new(year: i64, month: u32, day: u32) -> Date {
        Date(zone::days_from_civil(year, month, day))
    }

    pub fn ymd(self) -> (i64, u32, u32) {
        zone::civil_from_days(self.0)
    }

    pub fn year(self) -> i64 {
        self.ymd().0
    }

    pub fn day(self) -> u32 {
        self.ymd().2
    }

    pub fn next(self) -> Date {
        Date(self.0 + 1)
    }
}

/// A moment, and the time zone its date and time of day are read in.
#[derive(Clone, Debug, Default)]
pub struct DateTime {
    /// Milliseconds since the epoch.
    pub time: i64,
    pub zone: Option<Rc<Zone>>,
}

impl PartialEq for DateTime {
    fn eq(&self, other: &Self) -> bool {
        self.time == other.time
    }
}

impl PartialOrd for DateTime {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.time.cmp(&other.time))
    }
}

impl DateTime {
    pub fn is_valid(&self) -> bool {
        self.zone.is_some()
    }

    pub fn to_msecs_since_epoch(&self) -> i64 {
        self.time
    }

    fn local(&self) -> i64 {
        let offset = self.zone.as_ref().map_or(0, |zone| zone.offset_at(self.time.div_euclid(1000)));
        self.time + i64::from(offset) * 1000
    }

    pub fn date(&self) -> Date {
        Date(self.local().div_euclid(DAY_MS))
    }

    /// Milliseconds since midnight.
    pub fn time_of_day(&self) -> i64 {
        self.local().rem_euclid(DAY_MS)
    }

    pub fn msecs_to(&self, other: &DateTime) -> i64 {
        other.time - self.time
    }
}

/// The system's time zone, UTC when it cannot be read.
pub fn system_zone() -> Rc<Zone> {
    zone::current().or_else(|| zone::locate("UTC")).unwrap_or_else(|| Rc::new(Zone::utc()))
}

/// A zone by its IANA id; None when unknown.
pub fn zone(id: &str) -> Option<Rc<Zone>> {
    zone::locate(id)
}

pub fn current_date_time() -> DateTime {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0);
    DateTime { time: now, zone: Some(system_zone()) }
}

pub fn from_msecs_since_epoch(msecs: i64, zone: Option<Rc<Zone>>) -> DateTime {
    DateTime { time: msecs, zone }
}

/// The moment a wall clock shows the time of day (milliseconds after
/// midnight) on the date. A time the clocks skip counts with the offset
/// before the change; a repeated one is its first occurrence, or its second
/// with `later`.
pub fn at(date: Date, time_of_day: i64, zone: &Rc<Zone>, later: bool) -> DateTime {
    let local = date.0 * DAY_MS + time_of_day;
    let offset = match zone.local_info(local.div_euclid(1000)) {
        LocalInfo::Unique(offset) => offset,
        LocalInfo::Nonexistent(before, _) => before,
        LocalInfo::Ambiguous(first, second) => {
            if later {
                second
            } else {
                first
            }
        }
    };
    DateTime { time: local - i64::from(offset) * 1000, zone: Some(zone.clone()) }
}

/// Milliseconds after midnight.
pub fn time_of_day(hours: i64, minutes: i64, seconds: i64) -> i64 {
    ((hours * 60 + minutes) * 60 + seconds) * 1000
}

/// The times of day a feature turns on and off, in milliseconds after midnight.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Times {
    pub start: i64,
    pub end: i64,
}

/// What the schedule says now, and when it next says the opposite; that
/// is invalid when it never turns on.
#[derive(Clone, Debug, Default)]
pub struct Position {
    pub enabled: bool,
    pub next: DateTime,
}

/// On from `start` to `end` every day, across midnight when `end` comes
/// first. Equal times never turn it on.
pub fn position(now: &DateTime, times: &dyn Fn(Date) -> Times) -> Position {
    let today = now.date();
    let day = times(today);
    if day.start == day.end {
        return Position::default();
    }
    let zone = now.zone.clone().unwrap_or_else(|| Rc::new(Zone::utc()));
    let turn_at = |date: Date, time: i64| {
        let turn = at(date, time, &zone, false);
        // When the clocks go back, the first occurrence of a repeated time
        // may have passed.
        if turn > *now { turn } else { at(date, time, &zone, true) }
    };
    let time = now.time_of_day();
    let tomorrow = today.next();
    if day.start < day.end {
        if time < day.start {
            return Position { enabled: false, next: turn_at(today, day.start) };
        }
        if time < day.end {
            return Position { enabled: true, next: turn_at(today, day.end) };
        }
        return Position { enabled: false, next: turn_at(tomorrow, times(tomorrow).start) };
    }
    if time < day.end {
        return Position { enabled: true, next: turn_at(today, day.end) };
    }
    if time < day.start {
        return Position { enabled: false, next: turn_at(today, day.start) };
    }
    Position { enabled: true, next: turn_at(tomorrow, times(tomorrow).end) }
}

#[derive(Clone, Debug)]
pub struct SunTimes {
    pub sunrise: DateTime,
    pub sunset: DateTime,
}

/// NOAA's sunrise equation, good to a few minutes, for `date` at a latitude
/// and longitude in degrees, north and east positive, as times in `zone`.
/// None on a day the sun does not rise or does not set.
pub fn sun_times(date: Date, latitude: f64, longitude: f64, zone: &Rc<Zone>) -> Option<SunTimes> {
    use std::f64::consts::PI;
    let radians = |degrees: f64| degrees * PI / 180.0;
    // The fractional year, the equation of time in minutes and the solar
    // declination, from NOAA's General Solar Position Calculations.
    let year = date.year();
    let days_in_year = if zone::is_leap(year) { 366.0 } else { 365.0 };
    let day_of_year = (date.0 - Date::new(year, 1, 1).0 + 1) as f64;
    let gamma = 2.0 * PI / days_in_year * (day_of_year - 1.0);
    let equation_of_time = 229.18
        * (0.000075 + 0.001868 * gamma.cos() - 0.032077 * gamma.sin() - 0.014615 * (2.0 * gamma).cos()
            - 0.040849 * (2.0 * gamma).sin());
    let declination = 0.006918 - 0.399912 * gamma.cos() + 0.070257 * gamma.sin() - 0.006758 * (2.0 * gamma).cos()
        + 0.000907 * (2.0 * gamma).sin()
        - 0.002697 * (3.0 * gamma).cos()
        + 0.00148 * (3.0 * gamma).sin();

    // The sun's centre 0.833° below the horizon allows for refraction and its radius.
    let phi = radians(latitude);
    let cos_hour_angle = radians(90.833).cos() / (phi.cos() * declination.cos()) - phi.tan() * declination.tan();
    if !((-1.0..=1.0).contains(&cos_hour_angle)) {
        return None;
    }
    let hour_angle = cos_hour_angle.acos() * 180.0 / PI;

    // Minutes from UTC midnight, which may fall on the day before or after.
    let midnight = date.0 * DAY_MS;
    let turn_at = |minutes: f64| DateTime { time: midnight + (minutes * 60.0).round() as i64 * 1000, zone: Some(zone.clone()) };
    Some(SunTimes {
        sunrise: turn_at(720.0 - 4.0 * (longitude + hour_angle) - equation_of_time),
        sunset: turn_at(720.0 - 4.0 * (longitude - hour_angle) - equation_of_time),
    })
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Coordinates {
    pub latitude: f64,
    pub longitude: f64,
}

/// tzdata's zone1970.tab and zone.tab.
pub fn zone_tables() -> Vec<String> {
    vec!["/usr/share/zoneinfo/zone1970.tab".into(), "/usr/share/zoneinfo/zone.tab".into()]
}

fn digits(text: &str) -> Option<i32> {
    if text.is_empty() || !text.bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

// One ISO 6709 angle of zone.tab: a sign, the degrees in `degree_digits`
// digits, then minutes and optionally seconds.
fn parse_angle(text: &str, degree_digits: usize) -> Option<f64> {
    let negative = match text.as_bytes().first()? {
        b'+' => false,
        b'-' => true,
        _ => return None,
    };
    let body = &text[1..];
    if body.len() != degree_digits + 2 && body.len() != degree_digits + 4 {
        return None;
    }
    let degrees = digits(body.get(..degree_digits)?)?;
    let minutes = digits(body.get(degree_digits..degree_digits + 2)?)?;
    let seconds = if body.len() > degree_digits + 2 { digits(body.get(degree_digits + 2..)?)? } else { 0 };
    let value = f64::from(degrees) + f64::from(minutes) / 60.0 + f64::from(seconds) / 3600.0;
    Some(if negative { -value } else { value })
}

/// Where `tables` place `zone_id`'s principal city; None for a zone they
/// do not list, such as UTC.
pub fn zone_coordinates(zone_id: &str, tables: &[String]) -> Option<Coordinates> {
    if zone_id.is_empty() {
        return None;
    }
    for path in tables {
        let Ok(contents) = std::fs::read(path) else { continue };
        let contents = String::from_utf8_lossy(&contents);
        for line in contents.split('\n') {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            // Country codes, coordinates, zone, comment.
            let fields: Vec<&str> = line.split('\t').collect();
            if fields.len() < 3 || fields[2] != zone_id {
                continue;
            }
            let iso = fields[1];
            let split = iso[1.min(iso.len())..].find(['+', '-']).map_or(iso.len(), |at| at + 1);
            if let (Some(latitude), Some(longitude)) = (parse_angle(&iso[..split], 2), parse_angle(&iso[split..], 3)) {
                return Some(Coordinates { latitude, longitude });
            }
        }
    }
    None
}

// kManualAnimationDuration and kAutomaticAnimationDuration.
pub const MANUAL_DURATION: Duration = Duration::from_secs(1);
pub const SCHEDULED_DURATION: Duration = Duration::from_secs(60);

// A custom schedule from 6 PM to 6 AM, and the same times for sunset and
// sunrise where the location is unknown or the sun does not set.
const DEFAULT_START: i32 = 18 * 60;
const DEFAULT_END: i32 = 6 * 60;
const MINUTES_PER_DAY: i32 = 24 * 60;

fn minutes_of_day(minutes: i32) -> i32 {
    minutes.rem_euclid(MINUTES_PER_DAY)
}

fn minutes_of_time(time: i64) -> i32 {
    time.div_euclid(60_000) as i32
}

/// The schedules.
pub mod schedule {
    pub const NEVER: i32 = 0;
    pub const SUNSET_TO_SUNRISE: i32 = 1;
    pub const CUSTOM: i32 = 2;
}

/// Where a feature keeps its state in services.conf. A feature without
/// custom time keys offers no custom schedule.
#[derive(Clone, Debug)]
pub struct Keys {
    pub group: &'static str,
    pub enabled: &'static str,
    pub schedule: &'static str,
    pub hold_until: &'static str,
    pub custom_start: &'static str,
    pub custom_end: &'static str,
}

/// What the feature reads the time from; tests drive their own.
pub type Clock = Rc<dyn Fn() -> DateTime>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Reason {
    // The schedule reached a turn.
    Scheduled,
    // The schedule, its times or the time zone changed, or the service started.
    SettingsChanged,
    // The system woke up.
    Reset,
}

/// A feature on a schedule. Where the schedule says otherwise it wins, and
/// a manual toggle holds until the schedule's next turn, across sessions
/// too.
pub struct ScheduledFeature {
    this: Weak<ScheduledFeature>,
    keys: Keys,
    settings: Settings,
    clock: Clock,
    timer: Timer,
    next: RefCell<DateTime>,
    enabled: Cell<bool>,
    schedule: Cell<i32>,
    custom_start: Cell<i32>,
    custom_end: Cell<i32>,
    sunset: Cell<i32>,
    sunrise: Cell<i32>,
    zone: RefCell<String>,
    coordinates: RefCell<Option<Coordinates>>,
    _prepare_for_sleep: RefCell<Match>,
    _time_date_changed: RefCell<Match>,
    show_enabled: RefCell<Option<Rc<dyn Fn(Duration)>>>,
    enabled_changed: Signal<bool>,
    schedule_changed: Signal<i32>,
    custom_start_changed: Signal<i32>,
    custom_end_changed: Signal<i32>,
    sunset_changed: Signal<i32>,
    sunrise_changed: Signal<i32>,
}

impl ScheduledFeature {
    pub fn new(keys: Keys, settings: Settings, clock: Clock) -> Rc<ScheduledFeature> {
        let feature = Rc::new_cyclic(|this| ScheduledFeature {
            this: this.clone(),
            keys,
            settings,
            clock,
            timer: Timer::new(),
            next: RefCell::new(DateTime::default()),
            enabled: Cell::new(false),
            schedule: Cell::new(schedule::NEVER),
            custom_start: Cell::new(DEFAULT_START),
            custom_end: Cell::new(DEFAULT_END),
            sunset: Cell::new(DEFAULT_START),
            sunrise: Cell::new(DEFAULT_END),
            zone: RefCell::new(String::new()),
            coordinates: RefCell::new(None),
            _prepare_for_sleep: RefCell::new(Match::default()),
            _time_date_changed: RefCell::new(Match::default()),
            show_enabled: RefCell::new(None),
            enabled_changed: Signal::new(),
            schedule_changed: Signal::new(),
            custom_start_changed: Signal::new(),
            custom_end_changed: Signal::new(),
            sunset_changed: Signal::new(),
            sunrise_changed: Signal::new(),
        });
        feature.enabled.set(feature.settings.bool_value(&feature.key(feature.keys.enabled), false));
        let highest = if feature.has_custom_schedule() { schedule::CUSTOM } else { schedule::SUNSET_TO_SUNRISE };
        let saved = feature.settings.int_value(&feature.key(feature.keys.schedule), i64::from(schedule::NEVER));
        feature.schedule.set(saved.clamp(i64::from(schedule::NEVER), i64::from(highest)) as i32);
        if feature.has_custom_schedule() {
            let start = feature.settings.int_value(&feature.key(feature.keys.custom_start), i64::from(DEFAULT_START));
            let end = feature.settings.int_value(&feature.key(feature.keys.custom_end), i64::from(DEFAULT_END));
            feature.custom_start.set(minutes_of_day(start as i32));
            feature.custom_end.set(minutes_of_day(end as i32));
        }

        feature.timer.set_single_shot(true);
        let weak = feature.this.clone();
        feature.timer.set_callback(move || {
            if let Some(feature) = weak.upgrade() {
                feature.advance(Reason::Scheduled);
            }
        });

        // Timers do not run while the system sleeps, and the time zone moves
        // every turn.
        if let Some(system) = Bus::system() {
            let logind = Target::new("org.freedesktop.login1", "/org/freedesktop/login1", "org.freedesktop.login1.Manager");
            let weak = feature.this.clone();
            *feature._prepare_for_sleep.borrow_mut() = system.on_signal(&logind, "PrepareForSleep", move |message| {
                let Some(feature) = weak.upgrade() else { return };
                if let Ok((sleeping,)) = message.body().deserialize::<(bool,)>() {
                    feature.on_prepare_for_sleep(sleeping);
                }
            });
            let timedate = Target::new("org.freedesktop.timedate1", "/org/freedesktop/timedate1", "org.freedesktop.timedate1");
            let weak = feature.this.clone();
            *feature._time_date_changed.borrow_mut() = system.on_properties_changed(&timedate, move |changed, invalidated| {
                let Some(feature) = weak.upgrade() else { return };
                if !changed.contains_key("Timezone") && !invalidated.iter().any(|name| name == "Timezone") {
                    return;
                }
                feature.zone.borrow_mut().clear();
                feature.refresh(Reason::SettingsChanged);
            });
        }
        feature
    }

    /// What shows a change of enabled() over a duration: a second when the
    /// person or a change of settings made it, a minute on a scheduled turn.
    pub fn set_show_enabled(&self, show: impl Fn(Duration) + 'static) {
        *self.show_enabled.borrow_mut() = Some(Rc::new(show));
    }

    fn has_custom_schedule(&self) -> bool {
        !self.keys.custom_start.is_empty()
    }

    fn key(&self, name: &str) -> String {
        format!("{}/{name}", self.keys.group)
    }

    pub fn settings(&self) -> &Settings {
        &self.settings
    }

    /// Reads the saved state and takes the schedule's position. Called once,
    /// after the show hook is set.
    pub fn start(&self) {
        // The schedule decides how a session starts, unless a manual toggle
        // from an earlier session still waits for its turn.
        let hold = self.key(self.keys.hold_until);
        let held = self.schedule.get() != schedule::NEVER
            && self.settings.contains(&hold)
            && (self.clock)().to_msecs_since_epoch() < self.settings.int_value(&hold, 0);
        if held {
            self.update_sun_times();
            let until = from_msecs_since_epoch(self.settings.int_value(&hold, 0), (self.clock)().zone);
            self.arm(until);
        } else {
            self.refresh(Reason::SettingsChanged);
        }
    }

    pub fn enabled(&self) -> bool {
        self.enabled.get()
    }

    pub fn schedule(&self) -> i32 {
        self.schedule.get()
    }

    /// Minutes after midnight.
    pub fn custom_start(&self) -> i32 {
        self.custom_start.get()
    }

    pub fn custom_end(&self) -> i32 {
        self.custom_end.get()
    }

    /// The next sunset and sunrise the schedule turns at, in minutes after
    /// midnight; shown by Settings for the sunset to sunrise schedule.
    pub fn sunset(&self) -> i32 {
        self.sunset.get()
    }

    pub fn sunrise(&self) -> i32 {
        self.sunrise.get()
    }

    /// The schedule's next turn; invalid without a schedule.
    pub fn next_checkpoint(&self) -> DateTime {
        self.next.borrow().clone()
    }

    pub fn enabled_changed(&self) -> &Signal<bool> {
        &self.enabled_changed
    }

    pub fn schedule_changed(&self) -> &Signal<i32> {
        &self.schedule_changed
    }

    pub fn custom_start_changed(&self) -> &Signal<i32> {
        &self.custom_start_changed
    }

    pub fn custom_end_changed(&self) -> &Signal<i32> {
        &self.custom_end_changed
    }

    pub fn sunset_changed(&self) -> &Signal<i32> {
        &self.sunset_changed
    }

    pub fn sunrise_changed(&self) -> &Signal<i32> {
        &self.sunrise_changed
    }

    /// What the schedule timer runs, for tests that drive the clock.
    pub fn checkpoint_for_testing(&self) {
        self.advance(Reason::Scheduled);
    }

    /// What a resume runs.
    pub fn resume_for_testing(&self) {
        self.advance(Reason::Reset);
    }

    fn write_int(&self, key: &str, value: i64) {
        self.settings.set_int(&self.key(key), value);
        self.settings.sync();
    }

    pub fn set_enabled(&self, enabled: bool) {
        // The schedule keeps its turn: a manual toggle holds until then,
        // across sessions too.
        let next = self.next.borrow().clone();
        if next.is_valid() && enabled != self.enabled.get() {
            self.write_int(self.keys.hold_until, next.to_msecs_since_epoch());
        }
        self.set_enabled_internal(enabled, MANUAL_DURATION);
    }

    pub fn set_schedule(&self, value: i32) {
        let highest = if self.has_custom_schedule() { schedule::CUSTOM } else { schedule::SUNSET_TO_SUNRISE };
        if value < schedule::NEVER || value > highest || value == self.schedule.get() {
            return;
        }
        self.schedule.set(value);
        self.write_int(self.keys.schedule, i64::from(value));
        self.schedule_changed.emit(&value);
        self.refresh(Reason::SettingsChanged);
    }

    pub fn set_custom_start(&self, minutes: i32) {
        let minutes = minutes_of_day(minutes);
        if !self.has_custom_schedule() || minutes == self.custom_start.get() {
            return;
        }
        self.custom_start.set(minutes);
        self.write_int(self.keys.custom_start, i64::from(minutes));
        self.custom_start_changed.emit(&minutes);
        if self.schedule.get() == schedule::CUSTOM {
            self.refresh(Reason::SettingsChanged);
        }
    }

    pub fn set_custom_end(&self, minutes: i32) {
        let minutes = minutes_of_day(minutes);
        if !self.has_custom_schedule() || minutes == self.custom_end.get() {
            return;
        }
        self.custom_end.set(minutes);
        self.write_int(self.keys.custom_end, i64::from(minutes));
        self.custom_end_changed.emit(&minutes);
        if self.schedule.get() == schedule::CUSTOM {
            self.refresh(Reason::SettingsChanged);
        }
    }

    fn on_prepare_for_sleep(&self, sleeping: bool) {
        if !sleeping {
            self.advance(Reason::Reset);
        }
    }

    // Where the schedule says otherwise, it wins; a change of settings takes
    // a second to show, a scheduled turn a minute.
    fn refresh(&self, reason: Reason) {
        let hold = self.key(self.keys.hold_until);
        if self.settings.contains(&hold) {
            self.settings.remove(&hold);
            self.settings.sync();
        }
        self.update_sun_times();
        if self.schedule.get() == schedule::NEVER {
            self.arm(DateTime::default());
            return;
        }
        let position = position(&(self.clock)(), &|date| self.times_for(date));
        let duration = if reason == Reason::Scheduled { SCHEDULED_DURATION } else { MANUAL_DURATION };
        self.set_enabled_internal(position.enabled, duration);
        self.arm(position.next);
    }

    // A manual toggle holds through a sleep unless the turn it waited for
    // passed meanwhile. A timer that fires before its turn, the clock having
    // been set back, waits for it the same way.
    fn advance(&self, reason: Reason) {
        let next = self.next.borrow().clone();
        if next.is_valid() && (self.clock)() < next {
            self.arm(next);
            return;
        }
        self.refresh(reason);
    }

    fn arm(&self, next: DateTime) {
        *self.next.borrow_mut() = next.clone();
        if !next.is_valid() {
            self.timer.stop();
            return;
        }
        let wait = (self.clock)().msecs_to(&next).max(0);
        self.timer.start_with(Duration::from_millis(wait as u64));
    }

    fn set_enabled_internal(&self, enabled: bool, duration: Duration) {
        if enabled == self.enabled.get() {
            return;
        }
        self.enabled.set(enabled);
        self.settings.set_bool(&self.key(self.keys.enabled), enabled);
        self.settings.sync();
        let show = self.show_enabled.borrow().clone();
        if let Some(show) = show {
            show(duration);
        }
        self.enabled_changed.emit(&enabled);
    }

    fn update_sun_times(&self) {
        let now = (self.clock)();
        let date = now.date();
        let today = self.sun_times_for(date);
        let tomorrow = self.sun_times_for(date.next());
        let time = now.time_of_day();
        let sunset = minutes_of_time(if today.start > time { today.start } else { tomorrow.start });
        let sunrise = minutes_of_time(if today.end > time { today.end } else { tomorrow.end });
        if sunset != self.sunset.get() {
            self.sunset.set(sunset);
            self.sunset_changed.emit(&sunset);
        }
        if sunrise != self.sunrise.get() {
            self.sunrise.set(sunrise);
            self.sunrise_changed.emit(&sunrise);
        }
    }

    fn times_for(&self, date: Date) -> Times {
        if self.schedule.get() == schedule::CUSTOM {
            return Times {
                start: i64::from(self.custom_start.get()) * 60_000,
                end: i64::from(self.custom_end.get()) * 60_000,
            };
        }
        self.sun_times_for(date)
    }

    fn sun_times_for(&self, date: Date) -> Times {
        let zone = system_zone();
        if *self.zone.borrow() != zone.name() {
            *self.zone.borrow_mut() = zone.name().to_owned();
            *self.coordinates.borrow_mut() = zone_coordinates(zone.name(), &zone_tables());
        }
        let coordinates = *self.coordinates.borrow();
        if let Some(coordinates) = coordinates {
            if let Some(sun) = sun_times(date, coordinates.latitude, coordinates.longitude, &zone) {
                return Times { start: sun.sunset.time_of_day(), end: sun.sunrise.time_of_day() };
            }
        }
        Times { start: i64::from(DEFAULT_START) * 60_000, end: i64::from(DEFAULT_END) * 60_000 }
    }
}
