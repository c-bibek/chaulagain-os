// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Time zones from the system's time zone database (tzdata): the offset
//! from UTC at a moment, and the moments a wall-clock time stands for.
//!
//! A zone is read from its TZif file in /usr/share/zoneinfo, with the
//! POSIX TZ rule at the file's end for the years after its last listed
//! transition. The system's zone is the one /etc/localtime links to (or
//! /etc/timezone names), links resolved to their zone through tzdata.zi,
//! as the C++ standard library finds it.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

const ZONEINFO: &str = "/usr/share/zoneinfo";

/// A time zone.
#[derive(Debug)]
pub struct Zone {
    name: String,
    // UTC seconds of each transition and the type it leads to.
    transitions: Vec<(i64, usize)>,
    // Each type's offset east of UTC, in seconds.
    offsets: Vec<i32>,
    // For the moments after the last transition.
    rule: Option<PosixRule>,
}

/// What a wall-clock time stands for in a zone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LocalInfo {
    /// One moment, at this offset.
    Unique(i32),
    /// None: the clocks skip it; the offsets before and after the change.
    Nonexistent(i32, i32),
    /// Two: the clocks repeat it; the offsets of the earlier and the later.
    Ambiguous(i32, i32),
}

impl Zone {
    pub fn name(&self) -> &str {
        &self.name
    }

    /// UTC, without the database.
    pub fn utc() -> Zone {
        Zone { name: "UTC".into(), transitions: Vec::new(), offsets: vec![0], rule: None }
    }

    /// The offset east of UTC, in seconds, at `utc` seconds since the epoch.
    pub fn offset_at(&self, utc: i64) -> i32 {
        let after_last = self.transitions.last().is_none_or(|(last, _)| utc >= *last);
        if after_last {
            if let Some(rule) = &self.rule {
                return rule.offset_at(utc);
            }
        }
        match self.transitions.partition_point(|(at, _)| *at <= utc) {
            0 => self.offsets.first().copied().unwrap_or(0),
            index => self.offsets.get(self.transitions[index - 1].1).copied().unwrap_or(0),
        }
    }

    /// What the wall-clock time `local` (seconds since the epoch, as if in
    /// UTC) stands for.
    pub fn local_info(&self, local: i64) -> LocalInfo {
        const DAY: i64 = 86_400;
        let before = self.offset_at(local - DAY);
        let after = self.offset_at(local + DAY);
        let mut valid: Vec<i32> = [before, after, self.offset_at(local)]
            .into_iter()
            .filter(|offset| self.offset_at(local - i64::from(*offset)) == *offset)
            .collect();
        valid.sort_unstable_by(|a, b| b.cmp(a));
        valid.dedup();
        match valid.as_slice() {
            [] => LocalInfo::Nonexistent(before, after),
            [offset] => LocalInfo::Unique(*offset),
            // The larger offset is the earlier moment.
            [first, second, ..] => LocalInfo::Ambiguous(*first, *second),
        }
    }
}

thread_local! {
    static ZONES: RefCell<HashMap<String, Option<Rc<Zone>>>> = RefCell::new(HashMap::new());
    static LINKS: RefCell<Option<Links>> = const { RefCell::new(None) };
}

// tzdata.zi's zones and links.
struct Links {
    zones: std::collections::HashSet<String>,
    links: HashMap<String, String>,
}

fn links() -> Option<()> {
    LINKS.with(|links| {
        if links.borrow().is_none() {
            let text = std::fs::read_to_string(format!("{ZONEINFO}/tzdata.zi")).ok()?;
            let mut zones = std::collections::HashSet::new();
            let mut map = HashMap::new();
            for line in text.lines() {
                let mut fields = line.split_whitespace();
                match fields.next() {
                    Some("Z") => {
                        if let Some(name) = fields.next() {
                            zones.insert(name.to_owned());
                        }
                    }
                    Some("L") => {
                        if let (Some(target), Some(name)) = (fields.next(), fields.next()) {
                            map.insert(name.to_owned(), target.to_owned());
                        }
                    }
                    _ => {}
                }
            }
            *links.borrow_mut() = Some(Links { zones, links: map });
        }
        Some(())
    })
}

// The zone an id names, links followed; None for one the database lacks.
fn canonical(id: &str) -> Option<String> {
    if links().is_some() {
        return LINKS.with(|links| {
            let links = links.borrow();
            let links = links.as_ref()?;
            if links.zones.contains(id) {
                return Some(id.to_owned());
            }
            let mut name = links.links.get(id)?.clone();
            // A link may lead to another link, in older databases.
            for _ in 0..8 {
                if links.zones.contains(&name) {
                    return Some(name);
                }
                name = links.links.get(&name)?.clone();
            }
            None
        });
    }
    // Without tzdata.zi: any file there, by the name it was asked by.
    let valid = !id.is_empty() && !id.starts_with('/') && !id.split('/').any(|part| part == ".." || part.is_empty());
    (valid && std::path::Path::new(&format!("{ZONEINFO}/{id}")).is_file()).then(|| id.to_owned())
}

/// A zone by its IANA id; None when the database doesn't know it.
pub fn locate(id: &str) -> Option<Rc<Zone>> {
    let name = canonical(id)?;
    ZONES.with(|zones| {
        if let Some(zone) = zones.borrow().get(&name) {
            return zone.clone();
        }
        let zone = std::fs::read(format!("{ZONEINFO}/{name}")).ok().and_then(|data| parse(&name, &data)).map(Rc::new);
        zones.borrow_mut().insert(name, zone.clone());
        zone
    })
}

/// The system's zone: the one /etc/localtime links to, else the one
/// /etc/timezone names; None when neither leads to one.
pub fn current() -> Option<Rc<Zone>> {
    if let Ok(target) = std::fs::read_link("/etc/localtime") {
        let parts: Vec<String> =
            target.components().map(|part| part.as_os_str().to_string_lossy().into_owned()).collect();
        if parts.len() > 2 {
            let last = &parts[parts.len() - 1];
            if let Some(zone) = locate(last) {
                return Some(zone);
            }
            if let Some(zone) = locate(&format!("{}/{last}", parts[parts.len() - 2])) {
                return Some(zone);
            }
        }
    }
    let name = std::fs::read_to_string("/etc/timezone").ok()?;
    locate(name.lines().next()?)
}

fn be32(data: &[u8], at: usize) -> Option<i32> {
    Some(i32::from_be_bytes(data.get(at..at + 4)?.try_into().ok()?))
}

fn be64(data: &[u8], at: usize) -> Option<i64> {
    Some(i64::from_be_bytes(data.get(at..at + 8)?.try_into().ok()?))
}

// A TZif file (RFC 8536): the 64-bit data of version 2 and later, else
// the 32-bit data, and the footer's rule.
fn parse(name: &str, data: &[u8]) -> Option<Zone> {
    if data.get(..4)? != b"TZif" {
        return None;
    }
    let version = *data.get(4)?;
    let header = |at: usize| -> Option<[usize; 6]> {
        let mut counts = [0usize; 6];
        for (i, count) in counts.iter_mut().enumerate() {
            *count = be32(data, at + 20 + i * 4)? as usize;
        }
        Some(counts)
    };
    // isutcnt, isstdcnt, leapcnt, timecnt, typecnt, charcnt
    let [isut, isstd, leap, time, types, chars] = header(0)?;
    let v1_size = time * 4 + time + types * 6 + chars + leap * 8 + isstd + isut;
    let (start, wide) = if version >= b'2' { (44 + v1_size, true) } else { (0, false) };
    let [isut, isstd, leap, time, types, chars] = header(start)?;
    let time_size = if wide { 8 } else { 4 };
    let mut at = start + 44;
    let mut times = Vec::with_capacity(time);
    for i in 0..time {
        times.push(if wide { be64(data, at + i * 8)? } else { i64::from(be32(data, at + i * 4)?) });
    }
    at += time * time_size;
    let indices = data.get(at..at + time)?.to_vec();
    at += time;
    let mut offsets = Vec::with_capacity(types);
    for i in 0..types {
        offsets.push(be32(data, at + i * 6)?);
    }
    at += types * 6 + chars + leap * (time_size + 4) + isstd + isut;
    let transitions = times.into_iter().zip(indices).map(|(time, index)| (time, usize::from(index))).collect();
    let rule = if wide {
        let footer = data.get(at..)?;
        let text = std::str::from_utf8(footer).ok()?.trim_matches('\n');
        PosixRule::parse(text)
    } else {
        None
    };
    Some(Zone { name: name.to_owned(), transitions, offsets, rule })
}

// A POSIX TZ rule: a standard offset, and a daylight one between two
// changes a year.
#[derive(Clone, Debug)]
struct PosixRule {
    standard: i32,
    daylight: Option<(i32, Change, Change)>,
}

#[derive(Clone, Copy, Debug)]
enum Day {
    // Jn: 1 to 365, February 29th never counted.
    Julian(i32),
    // n: 0 to 365, counting February 29th.
    Zero(i32),
    // Mm.w.d: day d of week w (5 the last) of month m.
    Month(i32, i32, i32),
}

#[derive(Clone, Copy, Debug)]
struct Change {
    day: Day,
    // Seconds after local midnight, in the offset in effect before.
    time: i64,
}

impl PosixRule {
    fn parse(text: &str) -> Option<PosixRule> {
        let mut rest = text;
        skip_name(&mut rest)?;
        // POSIX offsets are west of UTC.
        let standard = -parse_offset(&mut rest)?;
        if rest.is_empty() {
            return Some(PosixRule { standard: standard as i32, daylight: None });
        }
        skip_name(&mut rest)?;
        let daylight = if rest.starts_with(',') || rest.is_empty() { standard + 3600 } else { -parse_offset(&mut rest)? };
        // Without a rule, the United States' as POSIX says.
        let (start, end) = if let Some(rules) = rest.strip_prefix(',') {
            let (start, end) = rules.split_once(',')?;
            (parse_change(start)?, parse_change(end)?)
        } else {
            (parse_change("M3.2.0")?, parse_change("M11.1.0")?)
        };
        Some(PosixRule { standard: standard as i32, daylight: Some((daylight as i32, start, end)) })
    }

    fn offset_at(&self, utc: i64) -> i32 {
        let Some((daylight, start, end)) = self.daylight else { return self.standard };
        let year = civil_from_days((utc + i64::from(self.standard)).div_euclid(86_400)).0;
        // The changes of this year and the ones around it, as UTC moments.
        let mut changes = Vec::new();
        for year in [year - 1, year, year + 1] {
            changes.push((change_utc(year, start, self.standard), true));
            changes.push((change_utc(year, end, daylight), false));
        }
        changes.sort_by_key(|(at, _)| *at);
        let last = changes.iter().rev().find(|(at, _)| *at <= utc);
        match last {
            Some((_, true)) => daylight,
            _ => self.standard,
        }
    }
}

// The change's moment in UTC, for a year, from the offset before it.
fn change_utc(year: i64, change: Change, offset: i32) -> i64 {
    let day = match change.day {
        Day::Julian(n) => {
            let mut day = days_from_civil(year, 1, 1) + i64::from(n) - 1;
            if is_leap(year) && n >= 60 {
                day += 1;
            }
            day
        }
        Day::Zero(n) => days_from_civil(year, 1, 1) + i64::from(n),
        Day::Month(month, week, weekday) => {
            let first = days_from_civil(year, month as u32, 1);
            // 1970-01-01 was a Thursday, day 4.
            let first_weekday = (first + 4).rem_euclid(7);
            let mut day = first + (i64::from(weekday) - first_weekday).rem_euclid(7) + (i64::from(week) - 1) * 7;
            let next_month = if month == 12 { days_from_civil(year + 1, 1, 1) } else { days_from_civil(year, month as u32 + 1, 1) };
            while day >= next_month {
                day -= 7;
            }
            day
        }
    };
    day * 86_400 + change.time - i64::from(offset)
}

fn skip_name(rest: &mut &str) -> Option<()> {
    if let Some(quoted) = rest.strip_prefix('<') {
        let end = quoted.find('>')?;
        *rest = &quoted[end + 1..];
        return Some(());
    }
    let end = rest.find(|c: char| !c.is_ascii_alphabetic()).unwrap_or(rest.len());
    if end < 3 {
        return None;
    }
    *rest = &rest[end..];
    Some(())
}

// [+-]hh[:mm[:ss]], in seconds.
fn parse_offset(rest: &mut &str) -> Option<i64> {
    let (sign, body) = match rest.as_bytes().first()? {
        b'-' => (-1, &rest[1..]),
        b'+' => (1, &rest[1..]),
        _ => (1, *rest),
    };
    let end = body.find(|c: char| !(c.is_ascii_digit() || c == ':')).unwrap_or(body.len());
    let mut seconds = 0i64;
    let mut parts = body[..end].split(':');
    for multiplier in [3600, 60, 1] {
        let Some(part) = parts.next() else { break };
        seconds += part.parse::<i64>().ok()? * multiplier;
    }
    *rest = &body[end..];
    Some(sign * seconds)
}

fn parse_change(text: &str) -> Option<Change> {
    let (day, time) = match text.split_once('/') {
        Some((day, time)) => {
            let mut time = time;
            (day, parse_offset(&mut time)?)
        }
        None => (text, 7200),
    };
    let day = if let Some(n) = day.strip_prefix('J') {
        Day::Julian(n.parse().ok()?)
    } else if let Some(fields) = day.strip_prefix('M') {
        let mut fields = fields.split('.').map(|field| field.parse::<i32>().ok());
        Day::Month(fields.next()??, fields.next()??, fields.next()??)
    } else {
        Day::Zero(day.parse().ok()?)
    };
    Some(Change { day, time })
}

pub fn is_leap(year: i64) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

/// Days since 1970-01-01 of a date in the proleptic Gregorian calendar.
pub fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year - era * 400;
    let month = i64::from(month);
    let day_of_year = (153 * (if month > 2 { month - 3 } else { month + 9 }) + 2) / 5 + i64::from(day) - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

/// The date of a day since 1970-01-01.
pub fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let days = days + 719_468;
    let era = days.div_euclid(146_097);
    let day_of_era = days - era * 146_097;
    let year_of_era = (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_index = (5 * day_of_year + 2) / 153;
    let day = (day_of_year - (153 * month_index + 2) / 5 + 1) as u32;
    let month = if month_index < 10 { month_index + 3 } else { month_index - 9 } as u32;
    (year_of_era + era * 400 + i64::from(month <= 2), month, day)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn days_and_dates_go_both_ways() {
        assert_eq!(days_from_civil(1970, 1, 1), 0);
        assert_eq!(days_from_civil(2026, 10, 25), 20_751);
        assert_eq!(civil_from_days(20_751), (2026, 10, 25));
        assert_eq!(civil_from_days(-1), (1969, 12, 31));
        assert_eq!(civil_from_days(days_from_civil(2024, 2, 29)), (2024, 2, 29));
    }

    #[test]
    fn posix_rules_change_on_their_sundays() {
        let berlin = PosixRule::parse("CET-1CEST,M3.5.0,M10.5.0/3").unwrap();
        // 2026-10-25 00:59:59 UTC is still summer time; 01:00 UTC is not.
        let change = days_from_civil(2026, 10, 25) * 86_400 + 3600;
        assert_eq!(berlin.offset_at(change - 1), 7200);
        assert_eq!(berlin.offset_at(change), 3600);
        let york = PosixRule::parse("EST5EDT,M3.2.0,M11.1.0").unwrap();
        assert_eq!(york.offset_at(days_from_civil(2026, 7, 4) * 86_400), -4 * 3600);
        assert_eq!(york.offset_at(days_from_civil(2026, 12, 4) * 86_400), -5 * 3600);
        let kathmandu = PosixRule::parse("<+0545>-5:45").unwrap();
        assert_eq!(kathmandu.offset_at(0), 5 * 3600 + 45 * 60);
        // Dublin's winter time is its daylight saving time.
        let dublin = PosixRule::parse("IST-1GMT0,M10.5.0,M3.5.0/1").unwrap();
        assert_eq!(dublin.offset_at(days_from_civil(2026, 7, 1) * 86_400), 3600);
        assert_eq!(dublin.offset_at(days_from_civil(2026, 12, 1) * 86_400), 0);
    }

    #[test]
    fn a_repeated_hour_has_two_moments_and_a_skipped_one_none() {
        let Some(berlin) = locate("Europe/Berlin") else {
            eprintln!("skipped: no time zone database");
            return;
        };
        let repeated = days_from_civil(2026, 10, 25) * 86_400 + 2 * 3600 + 30 * 60;
        assert_eq!(berlin.local_info(repeated), LocalInfo::Ambiguous(7200, 3600));
        let skipped = days_from_civil(2026, 3, 29) * 86_400 + 2 * 3600 + 30 * 60;
        assert_eq!(berlin.local_info(skipped), LocalInfo::Nonexistent(3600, 7200));
        assert_eq!(berlin.local_info(days_from_civil(2026, 7, 1) * 86_400), LocalInfo::Unique(7200));
        assert_eq!(locate("UTC").map(|zone| zone.offset_at(0)), Some(0));
        assert!(locate("Nowhere/Atlantis").is_none());
    }
}
