// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The system's time zone database: which zone names it knows (the zones
//! and links of tzdata.zi), and each zone's offset, daylight saving and
//! abbreviation at a moment, from its TZif file and the rule at its end.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

const ZONEINFO: &str = "/usr/share/zoneinfo";

/// What a zone's clocks show at a moment.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ZoneInfo {
    /// Seconds east of UTC, daylight saving time included.
    pub offset: i32,
    pub daylight_saving: bool,
    pub abbreviation: String,
}

#[derive(Clone, Debug)]
struct LocalType {
    offset: i32,
    dst: bool,
    abbreviation: String,
}

#[derive(Clone, Debug)]
struct Zone {
    transitions: Vec<i64>,
    // The type after each transition.
    indices: Vec<u8>,
    types: Vec<LocalType>,
    rule: Option<PosixRule>,
}

thread_local! {
    static NAMES: RefCell<Option<Rc<HashSet<String>>>> = const { RefCell::new(None) };
    static ZONES: RefCell<HashMap<String, Option<Rc<Zone>>>> = RefCell::new(HashMap::new());
}

fn names() -> Rc<HashSet<String>> {
    NAMES.with(|cell| {
        cell.borrow_mut()
            .get_or_insert_with(|| {
                let mut names = HashSet::new();
                if let Ok(text) = std::fs::read_to_string(format!("{ZONEINFO}/tzdata.zi")) {
                    for line in text.lines() {
                        let mut fields = line.split_whitespace();
                        match fields.next() {
                            Some("Z") => {
                                if let Some(name) = fields.next() {
                                    names.insert(name.to_owned());
                                }
                            }
                            Some("L") => {
                                if let Some(name) = fields.nth(1) {
                                    names.insert(name.to_owned());
                                }
                            }
                            _ => {}
                        }
                    }
                }
                Rc::new(names)
            })
            .clone()
    })
}

/// Whether the database knows the zone, by name or as a link to one.
pub fn is_known(id: &str) -> bool {
    if id.is_empty() {
        return false;
    }
    let names = names();
    if !names.is_empty() {
        return names.contains(id);
    }
    // Without tzdata.zi, a TZif file of that name.
    !id.starts_with('/') && !id.contains("..") && zone(id).is_some()
}

fn zone(id: &str) -> Option<Rc<Zone>> {
    ZONES.with(|zones| {
        zones
            .borrow_mut()
            .entry(id.to_owned())
            .or_insert_with(|| {
                if id.is_empty() || id.starts_with('/') || id.contains("..") {
                    return None;
                }
                let bytes = std::fs::read(format!("{ZONEINFO}/{id}")).ok()?;
                parse_tzif(&bytes).map(Rc::new)
            })
            .clone()
    })
}

/// The zone's clocks at a Unix second; nothing for an unknown zone.
pub fn info(id: &str, at: i64) -> Option<ZoneInfo> {
    if !is_known(id) {
        return None;
    }
    let zone = zone(id)?;
    Some(zone.info(at))
}

impl Zone {
    fn info(&self, at: i64) -> ZoneInfo {
        let from_type = |local: &LocalType| ZoneInfo {
            offset: local.offset,
            daylight_saving: local.dst,
            abbreviation: local.abbreviation.clone(),
        };
        if self.transitions.is_empty() || at < self.transitions[0] {
            if self.transitions.is_empty() {
                if let Some(rule) = &self.rule {
                    return rule.info(at);
                }
            }
            return self.types.first().map(from_type).unwrap_or(ZoneInfo {
                offset: 0,
                daylight_saving: false,
                abbreviation: "UTC".into(),
            });
        }
        let last = *self.transitions.last().unwrap();
        if at >= last {
            if let Some(rule) = &self.rule {
                return rule.info(at);
            }
        }
        // The last transition at or before the moment.
        let index = self.transitions.partition_point(|&t| t <= at) - 1;
        from_type(&self.types[self.indices[index] as usize])
    }
}

fn be_i32(bytes: &[u8], at: usize) -> Option<i32> {
    Some(i32::from_be_bytes(bytes.get(at..at + 4)?.try_into().ok()?))
}

fn be_i64(bytes: &[u8], at: usize) -> Option<i64> {
    Some(i64::from_be_bytes(bytes.get(at..at + 8)?.try_into().ok()?))
}

fn parse_tzif(bytes: &[u8]) -> Option<Zone> {
    if bytes.get(0..4)? != b"TZif" {
        return None;
    }
    let version = *bytes.get(4)?;
    let counts = |at: usize| -> Option<[usize; 6]> {
        let mut counts = [0usize; 6];
        for (i, count) in counts.iter_mut().enumerate() {
            *count = be_i32(bytes, at + 20 + 4 * i)? as usize;
        }
        Some(counts)
    };
    // isutcnt, isstdcnt, leapcnt, timecnt, typecnt, charcnt
    let [isut, isstd, leap, time, types, chars] = counts(0)?;
    let v1_length = time * 4 + time + types * 6 + chars + leap * 8 + isstd + isut;
    let (header, wide) = if version >= b'2' { (44 + v1_length, true) } else { (0, false) };
    let [isut, isstd, leap, time, types, chars] = if wide { counts(header)? } else { [isut, isstd, leap, time, types, chars] };
    let size = if wide { 8 } else { 4 };
    let mut at = header + 44;
    let mut transitions = Vec::with_capacity(time);
    for i in 0..time {
        transitions.push(if wide { be_i64(bytes, at + i * 8)? } else { be_i32(bytes, at + i * 4)? as i64 });
    }
    at += time * size;
    let indices = bytes.get(at..at + time)?.to_vec();
    at += time;
    let mut raw_types = Vec::with_capacity(types);
    for i in 0..types {
        let offset = be_i32(bytes, at + i * 6)?;
        let dst = *bytes.get(at + i * 6 + 4)? != 0;
        let index = *bytes.get(at + i * 6 + 5)? as usize;
        raw_types.push((offset, dst, index));
    }
    at += types * 6;
    let designations = bytes.get(at..at + chars)?;
    at += chars + leap * (size + 4) + isstd + isut;
    let local_types = raw_types
        .into_iter()
        .map(|(offset, dst, index)| {
            let name = designations.get(index..).unwrap_or_default();
            let end = name.iter().position(|&c| c == 0).unwrap_or(name.len());
            LocalType { offset, dst, abbreviation: String::from_utf8_lossy(&name[..end]).into_owned() }
        })
        .collect::<Vec<_>>();
    if indices.iter().any(|&index| index as usize >= local_types.len()) || local_types.is_empty() {
        return None;
    }
    let rule = if wide {
        let footer = bytes.get(at..)?;
        let text = std::str::from_utf8(footer).ok()?.trim_start_matches('\n');
        let line = text.split('\n').next().unwrap_or_default();
        PosixRule::parse(line)
    } else {
        None
    };
    Some(Zone { transitions, indices, types: local_types, rule })
}

/// A POSIX TZ string's rule, as at the end of a TZif file: "CET-1CEST,M3.5.0,M10.5.0/3".
#[derive(Clone, Debug, PartialEq)]
struct PosixRule {
    standard: String,
    // Seconds east of UTC.
    standard_offset: i32,
    daylight: Option<(String, i32, Change, Change)>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Day {
    // Jn: day 1 to 365, February 29 never counted.
    Julian(i32),
    // n: day 0 to 365, February 29 counted in leap years.
    Zero(i32),
    // Mm.w.d
    Month(i32, i32, i32),
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Change {
    day: Day,
    // Seconds after local midnight, in the time in force before the change.
    time: i32,
}

struct Reader<'a> {
    text: &'a [u8],
    at: usize,
}

impl Reader<'_> {
    fn peek(&self) -> Option<u8> {
        self.text.get(self.at).copied()
    }

    fn name(&mut self) -> Option<String> {
        if self.peek() == Some(b'<') {
            let start = self.at + 1;
            let end = start + self.text[start..].iter().position(|&c| c == b'>')?;
            self.at = end + 1;
            return Some(String::from_utf8_lossy(&self.text[start..end]).into_owned());
        }
        let start = self.at;
        while self.peek().is_some_and(|c| c.is_ascii_alphabetic()) {
            self.at += 1;
        }
        (self.at - start >= 3).then(|| String::from_utf8_lossy(&self.text[start..self.at]).into_owned())
    }

    fn number(&mut self) -> Option<i32> {
        let start = self.at;
        while self.peek().is_some_and(|c| c.is_ascii_digit()) {
            self.at += 1;
        }
        std::str::from_utf8(&self.text[start..self.at]).ok()?.parse().ok()
    }

    // [+-]hh[:mm[:ss]], in seconds.
    fn time(&mut self) -> Option<i32> {
        let sign = match self.peek() {
            Some(b'-') => {
                self.at += 1;
                -1
            }
            Some(b'+') => {
                self.at += 1;
                1
            }
            _ => 1,
        };
        let mut seconds = self.number()? * 3600;
        for unit in [60, 1] {
            if self.peek() != Some(b':') {
                break;
            }
            self.at += 1;
            seconds += self.number()? * unit;
        }
        Some(sign * seconds)
    }

    fn change(&mut self) -> Option<Change> {
        let day = match self.peek()? {
            b'J' => {
                self.at += 1;
                Day::Julian(self.number()?)
            }
            b'M' => {
                self.at += 1;
                let month = self.number()?;
                (self.peek()? == b'.').then_some(())?;
                self.at += 1;
                let week = self.number()?;
                (self.peek()? == b'.').then_some(())?;
                self.at += 1;
                Day::Month(month, week, self.number()?)
            }
            _ => Day::Zero(self.number()?),
        };
        let mut time = 7200;
        if self.peek() == Some(b'/') {
            self.at += 1;
            time = self.time()?;
        }
        Some(Change { day, time })
    }
}

impl PosixRule {
    fn parse(text: &str) -> Option<PosixRule> {
        let mut reader = Reader { text: text.as_bytes(), at: 0 };
        let standard = reader.name()?;
        // POSIX offsets are west of UTC.
        let standard_offset = -reader.time()?;
        if reader.peek().is_none() {
            return Some(PosixRule { standard, standard_offset, daylight: None });
        }
        let daylight = reader.name()?;
        let mut daylight_offset = standard_offset + 3600;
        if reader.peek().is_some_and(|c| c != b',') {
            daylight_offset = -reader.time()?;
        }
        let (start, end) = if reader.peek() == Some(b',') {
            reader.at += 1;
            let start = reader.change()?;
            (reader.peek()? == b',').then_some(())?;
            reader.at += 1;
            (start, reader.change()?)
        } else {
            // The United States' rule, POSIX's default.
            (Change { day: Day::Month(3, 2, 0), time: 7200 }, Change { day: Day::Month(11, 1, 0), time: 7200 })
        };
        Some(PosixRule { standard, standard_offset, daylight: Some((daylight, daylight_offset, start, end)) })
    }

    fn info(&self, at: i64) -> ZoneInfo {
        let standard = ZoneInfo { offset: self.standard_offset, daylight_saving: false, abbreviation: self.standard.clone() };
        let Some((name, daylight_offset, start, end)) = &self.daylight else { return standard };
        let daylight = ZoneInfo { offset: *daylight_offset, daylight_saving: true, abbreviation: name.clone() };
        let year = civil_from_days((at + self.standard_offset as i64).div_euclid(86400)).0;
        // The changes of the year before, this year and the next, in UTC:
        // the one last passed decides.
        let mut changes: Vec<(i64, bool)> = Vec::new();
        for y in [year - 1, year, year + 1] {
            changes.push((change_utc(y, start, self.standard_offset), true));
            changes.push((change_utc(y, end, *daylight_offset), false));
        }
        changes.sort_by_key(|change| change.0);
        let mut in_daylight = None;
        for (when, to_daylight) in changes {
            if when <= at {
                in_daylight = Some(to_daylight);
            }
        }
        if in_daylight.unwrap_or(false) { daylight } else { standard }
    }
}

// Unix seconds of a change in a year, its local time given in the offset
// in force before it.
fn change_utc(year: i64, change: &Change, offset_before: i32) -> i64 {
    let leap = (year % 4 == 0 && year % 100 != 0) || year % 400 == 0;
    let day_of_year = match change.day {
        Day::Julian(n) => {
            let n = n as i64 - 1;
            if leap && n >= 59 { n + 1 } else { n }
        }
        Day::Zero(n) => n as i64,
        Day::Month(month, week, weekday) => {
            let first = days_from_civil(year, month as i64, 1);
            // 1970-01-01 was a Thursday (4).
            let first_weekday = (first + 4).rem_euclid(7);
            let mut day = 1 + (weekday as i64 - first_weekday).rem_euclid(7) + 7 * (week as i64 - 1);
            let month_length = [31, if leap { 29 } else { 28 }, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31][month as usize - 1];
            while day > month_length {
                day -= 7;
            }
            days_from_civil(year, month as i64, day) - days_from_civil(year, 1, 1)
        }
    };
    (days_from_civil(year, 1, 1) + day_of_year) * 86400 + change.time as i64 - offset_before as i64
}

/// Days since 1970-01-01 of a civil date, after Howard Hinnant's algorithm.
pub fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = year - (month <= 2) as i64;
    let era = year.div_euclid(400);
    let year_of_era = year - era * 400;
    let day_of_year = (153 * (if month > 2 { month - 3 } else { month + 9 }) + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146097 + day_of_era - 719468
}

/// The civil date of a count of days since 1970-01-01: year, month, day.
pub fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let days = days + 719468;
    let era = days.div_euclid(146097);
    let day_of_era = days - era * 146097;
    let year_of_era = (day_of_era - day_of_era / 1460 + day_of_era / 36524 - day_of_era / 146096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_part = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_part + 2) / 5 + 1;
    let month = if month_part < 10 { month_part + 3 } else { month_part - 9 };
    (year_of_era + era * 400 + (month <= 2) as i64, month, day)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rules_read_as_posix_writes_them() {
        let rule = PosixRule::parse("CET-1CEST,M3.5.0,M10.5.0/3").unwrap();
        assert_eq!(rule.standard_offset, 3600);
        // 2026-03-29 01:00 UTC: summer time begins in Paris.
        assert_eq!(rule.info(1774746000 - 1).offset, 3600);
        assert_eq!(rule.info(1774746000).offset, 7200);
        assert_eq!(rule.info(1774746000).abbreviation, "CEST");
        let plain = PosixRule::parse("<+08>-8").unwrap();
        assert_eq!(plain.info(0), ZoneInfo { offset: 8 * 3600, daylight_saving: false, abbreviation: "+08".into() });
        // Daylight time over the turn of the year, as in the south.
        let sydney = PosixRule::parse("AEST-10AEDT,M10.1.0,M4.1.0/3").unwrap();
        assert_eq!(sydney.info(1795132800).offset, 11 * 3600);
        assert_eq!(sydney.info(1782000000).offset, 10 * 3600);
    }

    #[test]
    fn civil_days_round_trip() {
        for days in [-1000000, -1, 0, 1, 20412, 1000000] {
            let (y, m, d) = civil_from_days(days);
            assert_eq!(days_from_civil(y, m, d), days);
        }
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(civil_from_days(-1), (1969, 12, 31));
    }
}
