// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Times as the file manager writes them.

use std::time::{SystemTime, UNIX_EPOCH};

use danphe_base::i18n::{format, tr, trn};
use danphe_base::locale::{CalendarDate, DateTime, FormatType, Locale};

fn now_milliseconds() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

fn short_date_time(milliseconds: i64) -> String {
    let locale = Locale::system();
    locale.to_string_date_time(&DateTime::from_seconds_since_epoch(milliseconds / 1000), FormatType::Short)
}

/// "Now", "5 minutes ago", … up to ten days, then the short date and time.
pub fn friendly_time(milliseconds: i64) -> String {
    friendly_time_at(milliseconds, now_milliseconds())
}

/// [`friendly_time`] as of `now` (milliseconds since the epoch).
pub fn friendly_time_at(milliseconds: i64, now: i64) -> String {
    let minutes = (((now - milliseconds) / 1000) as f64 / 60.0).round() as i64;
    if minutes < 1 {
        return tr("Now");
    }
    if minutes < 60 {
        return trn("{n} minute ago", "{n} minutes ago", minutes as u64);
    }

    let hours = (minutes as f64 / 60.0).round() as i64;
    if hours < 24 {
        return trn("{n} hour ago", "{n} hours ago", hours as u64);
    }

    let days = (hours as f64 / 24.0).round() as i64;
    if days <= 10 {
        return trn("{n} day ago", "{n} days ago", days as u64);
    }

    short_date_time(milliseconds)
}

// Days since 1970-01-01 for the proleptic Gregorian calendar.
fn day_number(date: &CalendarDate) -> i64 {
    let y = date.year - i32::from(date.month <= 2);
    let era = (if y >= 0 { y } else { y - 399 }) / 400;
    let yoe = y - era * 400;
    let doy = (153 * (date.month + if date.month > 2 { -3 } else { 9 }) + 2) / 5 + date.day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    i64::from(era) * 146097 + i64::from(doe) - 719468
}

/// "Today at 9:41", "Yesterday at 9:41", else the short date and time; empty
/// for no time.
pub fn column_time(milliseconds: i64) -> String {
    column_time_at(milliseconds, now_milliseconds())
}

/// [`column_time`] as of `now` (milliseconds since the epoch).
pub fn column_time_at(milliseconds: i64, now: i64) -> String {
    if milliseconds <= 0 {
        return String::new();
    }
    let locale = Locale::system();
    let time = DateTime::from_seconds_since_epoch(milliseconds / 1000);
    let now = DateTime::from_seconds_since_epoch(now / 1000);
    let clock = locale.to_string_time(&time.time, FormatType::Short);
    let days = day_number(&now.date) - day_number(&time.date);
    if days == 0 {
        return format(&tr("Today at {time}"), &[("time", &clock)]);
    }
    if days == 1 {
        return format(&tr("Yesterday at {time}"), &[("time", &clock)]);
    }
    locale.to_string_date_time(&time, FormatType::Short)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn friendly_times_step_through_the_units() {
        let now = 1_700_000_000_000;
        assert_eq!(friendly_time_at(now - 10_000, now), "Now");
        assert_eq!(friendly_time_at(now - 5 * 60_000, now), "5 minutes ago");
        assert_eq!(friendly_time_at(now - 60_000, now), "1 minute ago");
        assert_eq!(friendly_time_at(now - 3 * 3_600_000, now), "3 hours ago");
        assert_eq!(friendly_time_at(now - 2 * 86_400_000, now), "2 days ago");
        assert_ne!(friendly_time_at(now - 40 * 86_400_000, now), "40 days ago");
    }

    #[test]
    fn column_time_is_empty_without_a_time() {
        assert_eq!(column_time(0), "");
        assert_eq!(column_time(-5), "");
    }
}
