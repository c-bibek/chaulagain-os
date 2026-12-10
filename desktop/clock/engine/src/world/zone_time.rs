// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The wall clock in a zone at one moment, and how the cards put it.

use danphe_base::i18n::{format, tr, trn};
use danphe_base::locale::{CalendarDate, ClockTime, FormatType, Locale};

use super::tzdb;

/// The wall clock in a zone at one moment.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ZoneTime {
    /// Seconds east of UTC, daylight saving time included.
    pub offset_seconds: i32,
    pub daylight_saving: bool,
    /// As the database abbreviates it, such as "CEST" or "+08".
    pub abbreviation: String,
    pub date: CalendarDate,
    pub time: ClockTime,
}

impl ZoneTime {
    /// UTC for an unknown zone.
    pub fn at(zone_id: &str, utc_milliseconds: i64) -> ZoneTime {
        let mut result = ZoneTime::default();
        match tzdb::info(zone_id, utc_milliseconds.div_euclid(1000)) {
            Some(info) => {
                result.offset_seconds = info.offset;
                result.daylight_saving = info.daylight_saving;
                result.abbreviation = info.abbreviation;
            }
            None => result.abbreviation = "UTC".into(),
        }
        let local = utc_milliseconds + result.offset_seconds as i64 * 1000;
        let day = local.div_euclid(86_400_000);
        let in_day = local - day * 86_400_000;
        let (year, month, day_of_month) = tzdb::civil_from_days(day);
        result.date = CalendarDate { year: year as i32, month: month as i32, day: day_of_month as i32 };
        result.time = ClockTime {
            hour: (in_day / 3_600_000) as i32,
            minute: (in_day / 60_000 % 60) as i32,
            second: (in_day / 1000 % 60) as i32,
            millisecond: (in_day % 1000) as i32,
        };
        result
    }
}

/// Days from the date `here` to the date `there`: 1 when it is already
/// tomorrow there.
pub fn day_difference(here: &CalendarDate, there: &CalendarDate) -> i32 {
    let days = |date: &CalendarDate| tzdb::days_from_civil(date.year as i64, date.month as i64, date.day as i64);
    (days(there) - days(here)) as i32
}

/// "Today", "Tomorrow", "Yesterday"; further days by count.
pub fn relative_day_text(days: i32) -> String {
    match days {
        0 => tr("Today"),
        1 => tr("Tomorrow"),
        -1 => tr("Yesterday"),
        _ if days > 0 => trn("In {n} day", "In {n} days", days as u64),
        _ => trn("{n} day ago", "{n} days ago", (-days) as u64),
    }
}

/// The gap to the time here, as the card's caption puts it: "+8HRS",
/// "-1HR", "+5:30HRS", "+0HRS".
pub fn offset_text(gap_seconds: i32) -> String {
    let sign = if gap_seconds < 0 { "-" } else { "+" };
    let hours = gap_seconds.abs() / 3600;
    let minutes = gap_seconds.abs() % 3600 / 60;
    if minutes == 0 {
        // The count goes in unsigned, the sign in front of it.
        return format!("{sign}{}", trn("{n}HR", "{n}HRS", hours as u64));
    }
    let minutes = format!("{}{minutes}", if minutes < 10 { "0" } else { "" });
    format!("{sign}{}", format(&tr("{hours}:{minutes}HRS"), &[("hours", &hours.to_string()), ("minutes", &minutes)]))
}

/// "Today, +8HRS".
pub fn caption_text(days: i32, gap_seconds: i32) -> String {
    format(&tr("{day}, {offset}"), &[("day", &relative_day_text(days)), ("offset", &offset_text(gap_seconds))])
}

/// The clock face is light from 6:00 to 17:59 there.
pub fn is_daytime(time: &ClockTime) -> bool {
    time.hour >= 6 && time.hour < 18
}

/// The time in the locale's short format, which follows the 12 or 24 hour
/// choice.
pub fn digital_text(time: &ClockTime, locale: &Locale) -> String {
    locale.to_string_time(&ClockTime { hour: time.hour, minute: time.minute, second: 0, millisecond: 0 }, FormatType::Short)
}

/// Clockwise from twelve, in degrees. The second hand steps; the minute
/// and hour hands move with the seconds.
#[derive(Copy, Clone, Debug, Default, PartialEq)]
pub struct HandAngles {
    pub hour: f64,
    pub minute: f64,
    pub second: f64,
}

pub fn hand_angles(time: &ClockTime) -> HandAngles {
    let minutes = time.minute as f64 + time.second as f64 / 60.0;
    HandAngles {
        hour: ((time.hour % 12) as f64 + minutes / 60.0) * 30.0,
        minute: minutes * 6.0,
        second: time.second as f64 * 6.0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use danphe_base::locale::RegionalPreferences;

    // 2026-11-20 00:00:00 UTC.
    const NOVEMBER_20: i64 = 1795132800000;

    fn utc(day_start: i64, hour: i64, minute: i64, second: i64) -> i64 {
        day_start + (hour * 3600 + minute * 60 + second) * 1000
    }

    fn date(year: i32, month: i32, day: i32) -> CalendarDate {
        CalendarDate { year, month, day }
    }

    fn time(hour: i32, minute: i32, second: i32) -> ClockTime {
        ClockTime { hour, minute, second, millisecond: 0 }
    }

    // ZoneTime.ReadsTheWallClockOfTheZone
    #[test]
    fn reads_the_wall_clock_of_the_zone() {
        let singapore = ZoneTime::at("Asia/Singapore", utc(NOVEMBER_20, 20, 15, 30));
        assert_eq!(singapore.offset_seconds, 8 * 3600);
        assert!(!singapore.daylight_saving);
        assert_eq!(singapore.date, date(2026, 11, 21));
        assert_eq!(singapore.time, time(4, 15, 30));
        let honolulu = ZoneTime::at("Pacific/Honolulu", utc(NOVEMBER_20, 5, 0, 0));
        assert_eq!(honolulu.offset_seconds, -10 * 3600);
        assert_eq!(honolulu.date, date(2026, 11, 19));
        assert_eq!(honolulu.time.hour, 19);
    }

    // ZoneTime.FollowsDaylightSavingAcrossTheChange
    #[test]
    fn follows_daylight_saving_across_the_change() {
        // London goes forward at 01:00 UTC on 2026-03-29.
        let march29 = NOVEMBER_20 - 236 * 86400000;
        let before = ZoneTime::at("Europe/London", utc(march29, 0, 59, 59));
        let after = ZoneTime::at("Europe/London", utc(march29, 1, 0, 0));
        assert_eq!(before.date, date(2026, 3, 29));
        assert_eq!(before.offset_seconds, 0);
        assert!(!before.daylight_saving);
        assert_eq!(before.time, time(0, 59, 59));
        assert_eq!(after.offset_seconds, 3600);
        assert!(after.daylight_saving);
        assert_eq!(after.abbreviation, "BST");
        assert_eq!(after.time, time(2, 0, 0));
        // New York goes back at 06:00 UTC on 2026-11-01.
        let november1 = NOVEMBER_20 - 19 * 86400000;
        assert_eq!(ZoneTime::at("America/New_York", utc(november1, 5, 59, 0)).offset_seconds, -4 * 3600);
        assert_eq!(ZoneTime::at("America/New_York", utc(november1, 6, 0, 0)).offset_seconds, -5 * 3600);
        // The southern summer.
        let sydney = ZoneTime::at("Australia/Sydney", NOVEMBER_20);
        assert_eq!(sydney.offset_seconds, 11 * 3600);
        assert!(sydney.daylight_saving);
    }

    // ZoneTime.UnknownZoneIsUtc
    #[test]
    fn unknown_zone_is_utc() {
        let unknown = ZoneTime::at("Nowhere/Atlantis", utc(NOVEMBER_20, 9, 30, 0));
        assert_eq!(unknown.offset_seconds, 0);
        assert_eq!(unknown.time.hour, 9);
    }

    // ZoneTime.BeforeTheEpochCountsDown
    #[test]
    fn before_the_epoch_counts_down() {
        let before = ZoneTime::at("Etc/UTC", -1000);
        assert_eq!(before.date, date(1969, 12, 31));
        assert_eq!(before.time, time(23, 59, 59));
    }

    // ZoneTime.DayDifference
    #[test]
    fn day_difference_counts_days() {
        assert_eq!(day_difference(&date(2026, 11, 20), &date(2026, 11, 20)), 0);
        assert_eq!(day_difference(&date(2026, 11, 20), &date(2026, 11, 21)), 1);
        assert_eq!(day_difference(&date(2026, 11, 20), &date(2026, 11, 19)), -1);
        assert_eq!(day_difference(&date(2026, 12, 31), &date(2027, 1, 1)), 1);
        assert_eq!(day_difference(&date(2028, 3, 1), &date(2028, 2, 29)), -1);
    }

    // ZoneTime.RelativeDayText
    #[test]
    fn relative_days() {
        assert_eq!(relative_day_text(0), "Today");
        assert_eq!(relative_day_text(1), "Tomorrow");
        assert_eq!(relative_day_text(-1), "Yesterday");
    }

    // ZoneTime.OffsetText
    #[test]
    fn offsets() {
        assert_eq!(offset_text(8 * 3600), "+8HRS");
        assert_eq!(offset_text(-3600), "-1HR");
        assert_eq!(offset_text(3600), "+1HR");
        assert_eq!(offset_text(0), "+0HRS");
        assert_eq!(offset_text(5 * 3600 + 1800), "+5:30HRS");
        assert_eq!(offset_text(-(2 * 3600 + 1800)), "-2:30HRS");
        assert_eq!(offset_text(-1800), "-0:30HRS");
        assert_eq!(offset_text(12 * 3600 + 45 * 60 - 13 * 3600), "-0:15HRS");
    }

    // ZoneTime.CaptionText
    #[test]
    fn captions() {
        assert_eq!(caption_text(0, 8 * 3600), "Today, +8HRS");
        assert_eq!(caption_text(-1, -16 * 3600), "Yesterday, -16HRS");
    }

    // ZoneTime.Daytime
    #[test]
    fn daytime() {
        assert!(!is_daytime(&time(5, 59, 0)));
        assert!(is_daytime(&time(6, 0, 0)));
        assert!(is_daytime(&time(17, 59, 0)));
        assert!(!is_daytime(&time(18, 0, 0)));
    }

    // ZoneTime.DigitalTextFollowsTheHourCycle
    #[test]
    fn digital_text_follows_the_hour_cycle() {
        let mut preferences = RegionalPreferences { region: "GB".into(), twenty_four_hour: Some(true), ..Default::default() };
        let twenty_four = Locale::regional("en", &preferences);
        assert_eq!(digital_text(&time(13, 5, 42), &twenty_four), "13:05");
        preferences.twenty_four_hour = Some(false);
        let twelve = Locale::regional("en", &preferences);
        let text = digital_text(&time(13, 5, 42), &twelve);
        assert!(!text.contains("13"), "{text}");
        assert!(text.contains("1:05"), "{text}");
    }

    // ZoneTime.HandAngles
    #[test]
    fn hand_angles_follow_the_time() {
        let noon = hand_angles(&time(12, 0, 0));
        assert_eq!(noon.hour, 0.0);
        assert_eq!(noon.minute, 0.0);
        let angles = hand_angles(&time(15, 30, 15));
        assert_eq!(angles.second, 90.0);
        assert_eq!(angles.minute, 30.25 * 6.0);
        assert_eq!(angles.hour, (3.0 + 30.25 / 60.0) * 30.0);
    }
}
