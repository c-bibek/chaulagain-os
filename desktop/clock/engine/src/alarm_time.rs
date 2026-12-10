// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! When alarms ring, by the wall clock of the machine's time zone (the C
//! library's, as TZ or /etc/localtime sets it), and how that reads.

use danphe_base::i18n::{format, tr, trn};
use danphe_base::locale::{FormatType, Locale};

use crate::store::Alarm;

/// A snoozed alarm rings again this long after.
pub const SNOOZE_MINUTES: i64 = 9;

pub const WEEKDAYS: u8 = 0b0111110;
pub const WEEKENDS: u8 = 0b1000001;
pub const EVERY_DAY: u8 = 0b1111111;

/// The local wall clock at a Unix second.
pub fn local_time(t: i64) -> libc::tm {
    // SAFETY: a zeroed tm is a valid value to be filled in.
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    let value = t as libc::time_t;
    // SAFETY: both pointers are to values we own.
    unsafe { libc::localtime_r(&value, &mut tm) };
    tm
}

/// The C library's mktime: normalises `tm` and returns the Unix second,
/// or -1.
pub fn make_time(tm: &mut libc::tm) -> i64 {
    // SAFETY: a valid tm we own.
    unsafe { libc::mktime(tm) as i64 }
}

fn minute_of_day(tm: &libc::tm) -> i32 {
    tm.tm_hour * 60 + tm.tm_min
}

fn same_day(a: &libc::tm, b: &libc::tm) -> bool {
    a.tm_year == b.tm_year && a.tm_mon == b.tm_mon && a.tm_mday == b.tm_mday
}

/// The Unix second the wall clock first shows hour:minute on the local day
/// `days_ahead` after the one `around` falls on. In an hour skipped by a
/// daylight saving change, the moment the clock jumps past it; in an hour
/// shown twice, its first showing.
pub fn wall_time(around: i64, days_ahead: i32, hour: i32, minute: i32) -> i64 {
    let mut day = local_time(around);
    // Noon keeps the day arithmetic clear of any daylight saving change.
    day.tm_mday += days_ahead;
    day.tm_hour = 12;
    day.tm_min = 0;
    day.tm_sec = 0;
    day.tm_isdst = -1;
    make_time(&mut day);

    let mut best: Option<i64> = None;
    for isdst in [1, 0] {
        let mut wanted = day;
        wanted.tm_hour = hour;
        wanted.tm_min = minute;
        wanted.tm_sec = 0;
        wanted.tm_isdst = isdst;
        let t = make_time(&mut wanted);
        if t == -1 {
            continue;
        }
        let shown = local_time(t);
        if same_day(&shown, &day) && shown.tm_hour == hour && shown.tm_min == minute && best.is_none_or(|b| t < b) {
            best = Some(t);
        }
    }
    if let Some(best) = best {
        return best;
    }

    // Skipped: the clock went from before the time straight to after it.
    let mut wanted = day;
    wanted.tm_hour = hour;
    wanted.tm_min = minute;
    wanted.tm_sec = 0;
    wanted.tm_isdst = -1;
    let mut t = make_time(&mut wanted);
    let target = hour * 60 + minute;
    for _ in 0..24 * 60 {
        let earlier = t - 60;
        let shown = local_time(earlier);
        if !same_day(&shown, &day) || minute_of_day(&shown) < target {
            break;
        }
        t = earlier;
    }
    t
}

/// When a one-time alarm rings: the first hour:minute after it was armed.
pub fn one_time_ring(alarm: &Alarm) -> i64 {
    for days in 0..3 {
        let t = wall_time(alarm.armed_at, days, alarm.hour, alarm.minute);
        if t > alarm.armed_at {
            return t;
        }
    }
    alarm.armed_at
}

/// A one-time alarm whose ring time has come: it shows as off from then on.
pub fn is_over(alarm: &Alarm, now: i64) -> bool {
    alarm.is_one_time() && one_time_ring(alarm) <= now
}

/// Switched on and not over.
pub fn is_active(alarm: &Alarm, now: i64) -> bool {
    alarm.enabled && !is_over(alarm, now)
}

/// The first ring strictly after `after`; nothing for an alarm that is off
/// or over by then.
pub fn next_ring(alarm: &Alarm, after: i64) -> Option<i64> {
    if !alarm.enabled {
        return None;
    }
    if alarm.is_one_time() {
        let t = one_time_ring(alarm);
        return (t > after).then_some(t);
    }
    for days in 0..=7 {
        let t = wall_time(after, days, alarm.hour, alarm.minute);
        let shown = local_time(t);
        if alarm.repeat & (1 << shown.tm_wday) != 0 && t > after {
            return Some(t);
        }
    }
    None
}

/// "Every Day", "Weekdays", "Weekends", or the days' short names in the
/// locale's week order; empty for a one-time alarm.
pub fn repeat_summary(repeat: u8) -> String {
    let repeat = repeat & EVERY_DAY;
    if repeat == 0 {
        return String::new();
    }
    if repeat == EVERY_DAY {
        return tr("Every Day");
    }
    if repeat == WEEKDAYS {
        return tr("Weekdays");
    }
    if repeat == WEEKENDS {
        return tr("Weekends");
    }
    let locale = Locale::system();
    let first = locale.first_day_of_week();
    let mut text = String::new();
    for i in 0..7 {
        // 1 for Monday to 7 for Sunday, as the locale counts.
        let day = (first - 1 + i) % 7 + 1;
        if repeat & (1 << (day % 7)) == 0 {
            continue;
        }
        if !text.is_empty() {
            text.push(' ');
        }
        text += &locale.standalone_day_name(day, FormatType::Short);
    }
    text
}

/// "in 7 hours 20 minutes", "in 5 minutes", "in less than a minute": how
/// long until a ring that many seconds ahead.
pub fn until_text(seconds: i64) -> String {
    // Rounded up: a ring 59 seconds away is a minute away.
    let minutes = (seconds.max(0) + 59) / 60;
    if minutes < 1 {
        return tr("in less than a minute");
    }
    let days = minutes / (24 * 60);
    let hours = (minutes / 60 % 24) as u64;
    let rest = (minutes % 60) as u64;
    if days > 0 {
        if hours == 0 {
            return trn("in {n} day", "in {n} days", days as u64);
        }
        // TRANSLATORS: "in 1 day 3 hours"; {days} and {hours} as below.
        return format(
            &tr("in {days} {hours}"),
            &[
                ("days", &trn("{n} day", "{n} days", days as u64)),
                ("hours", &trn("{n} hour", "{n} hours", hours)),
            ],
        );
    }
    if hours == 0 {
        return trn("in {n} minute", "in {n} minutes", rest);
    }
    if rest == 0 {
        return trn("in {n} hour", "in {n} hours", hours);
    }
    // TRANSLATORS: "in 7 hours 20 minutes".
    format(
        &tr("in {hours} {minutes}"),
        &[("hours", &trn("{n} hour", "{n} hours", hours)), ("minutes", &trn("{n} minute", "{n} minutes", rest))],
    )
}
