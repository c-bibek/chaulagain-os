// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Dates, times and numbers written by format strings and CLDR's data
//! through the system's ICU. The system locale is read per category:
//! dates, times, day and month names and the first day of the week come
//! from LC_TIME, number symbols from LC_NUMERIC, sorting from LC_COLLATE,
//! and the name, the weekend and the digit grouping from LC_MESSAGES. The
//! categories are read through the C library's locale setup, so a locale
//! that is not installed counts as "C".
//!
//! A process that follows the session ([`Locale::set_system_preferences`])
//! formats dates, times and numbers in the language of LC_MESSAGES and the
//! session's region instead, with its choices.

use std::cell::RefCell;
use std::cmp::Ordering;
use std::collections::HashMap;
use std::ffi::{CStr, c_char, c_int};
use std::sync::{Arc, Mutex, OnceLock, RwLock};

use crate::icu::{self, Handle, Resource, c_string, failed, ffi};
use crate::paths;
use crate::settings::Settings;

/// A day of the proleptic Gregorian calendar; months 1 to 12.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct CalendarDate {
    pub year: i32,
    pub month: i32,
    pub day: i32,
}

fn days_from_civil(year: i32, month: i32, day: i32) -> i64 {
    let year = year - i32::from(month <= 2);
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let year_of_era = year - era * 400;
    let day_of_year = (153 * if month > 2 { month - 3 } else { month + 9 } + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    i64::from(era) * 146097 + i64::from(day_of_era) - 719468
}

impl CalendarDate {
    pub const fn new(year: i32, month: i32, day: i32) -> Self {
        CalendarDate { year, month, day }
    }

    pub fn is_valid(&self) -> bool {
        if self.month < 1 || self.month > 12 || self.day < 1 {
            return false;
        }
        const LENGTHS: [i32; 12] = [31, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
        let leap = (self.year % 4 == 0 && self.year % 100 != 0) || self.year % 400 == 0;
        self.day <= LENGTHS[(self.month - 1) as usize] + i32::from(self.month == 2 && leap)
    }

    /// 1 for Monday to 7 for Sunday.
    pub fn day_of_week(&self) -> i32 {
        // 1970-01-01 was a Thursday.
        let days = days_from_civil(self.year, self.month, self.day);
        (((days % 7) + 7 + 3) % 7) as i32 + 1
    }
}

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct ClockTime {
    pub hour: i32,
    pub minute: i32,
    pub second: i32,
    pub millisecond: i32,
}

impl ClockTime {
    pub const fn new(hour: i32, minute: i32, second: i32, millisecond: i32) -> Self {
        ClockTime { hour, minute, second, millisecond }
    }

    pub fn is_valid(&self) -> bool {
        (0..24).contains(&self.hour)
            && (0..60).contains(&self.minute)
            && (0..60).contains(&self.second)
            && (0..1000).contains(&self.millisecond)
    }
}

/// A wall-clock date and time with the zone it was read in, which the "t"
/// format letters show.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DateTime {
    pub date: CalendarDate,
    pub time: ClockTime,
    /// Seconds east of UTC.
    pub utc_offset: i32,
    /// As the system's time zone database abbreviates it, e.g. "+08" or "CEST".
    pub zone_abbreviation: String,
    /// The IANA id, such as "Asia/Singapore", for the zone's long name.
    pub zone_id: String,
}

fn system_zone_id() -> String {
    static ID: OnceLock<String> = OnceLock::new();
    ID.get_or_init(|| {
        // SAFETY: a buffer of the capacity given.
        icu::utf16_result(128, |buffer, capacity, status| unsafe { ffi::ucal_getDefaultTimeZone(buffer, capacity, status) })
            .unwrap_or_default()
    })
    .clone()
}

impl DateTime {
    /// The local date and time at that moment, in the system's time zone.
    pub fn from_seconds_since_epoch(seconds: i64) -> DateTime {
        let time = seconds as libc::time_t;
        // SAFETY: a zeroed tm is valid; localtime_r fills it.
        let mut tm: libc::tm = unsafe { std::mem::zeroed() };
        unsafe { libc::localtime_r(&time, &mut tm) };
        let zone = if tm.tm_zone.is_null() {
            String::new()
        } else {
            // SAFETY: the C library's static zone name.
            unsafe { CStr::from_ptr(tm.tm_zone) }.to_string_lossy().into_owned()
        };
        DateTime {
            date: CalendarDate::new(tm.tm_year + 1900, tm.tm_mon + 1, tm.tm_mday),
            time: ClockTime::new(tm.tm_hour, tm.tm_min, tm.tm_sec, 0),
            utc_offset: tm.tm_gmtoff as i32,
            zone_abbreviation: zone,
            zone_id: system_zone_id(),
        }
    }

    /// The same wall clock in UTC.
    pub fn utc(date: CalendarDate, time: ClockTime) -> DateTime {
        DateTime { date, time, utc_offset: 0, zone_abbreviation: "UTC".to_owned(), zone_id: "UTC".to_owned() }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum MeasurementSystem {
    Metric,
    US,
    /// Metric, with miles and pints.
    UK,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum TemperatureUnit {
    Celsius,
    Fahrenheit,
}

/// The region and the format choices of Settings' Language & Region page,
/// as danphe-services keeps them in services.conf [Region]; what is not
/// set follows the region.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RegionalPreferences {
    /// ISO 3166, such as "SG"; empty for the territory the formats have
    /// otherwise.
    pub region: String,
    /// 1 for Monday to 7 for Sunday; 0 for the region's.
    pub first_day_of_week: i32,
    pub twenty_four_hour: Option<bool>,
    pub measurement_system: Option<MeasurementSystem>,
    pub temperature_unit: Option<TemperatureUnit>,
}

impl RegionalPreferences {
    /// From [Region] of the settings file at the path.
    pub fn read(path: &str) -> RegionalPreferences {
        let settings = Settings::read(path);
        let mut preferences = RegionalPreferences {
            region: settings.string_value("Region/region", "").to_ascii_uppercase(),
            ..Default::default()
        };
        let day = int_value(&settings, "Region/firstWeekday").unwrap_or(0);
        preferences.first_day_of_week = if (1..=7).contains(&day) { day as i32 } else { 0 };
        if settings.contains("Region/twentyFourHour") {
            preferences.twenty_four_hour = Some(bool_value(&settings, "Region/twentyFourHour"));
        }
        preferences.measurement_system = match settings.string_value("Region/measurement", "").as_str() {
            "metric" => Some(MeasurementSystem::Metric),
            "us" => Some(MeasurementSystem::US),
            "uk" => Some(MeasurementSystem::UK),
            _ => None,
        };
        preferences.temperature_unit = match settings.string_value("Region/temperature", "").as_str() {
            "celsius" => Some(TemperatureUnit::Celsius),
            "fahrenheit" => Some(TemperatureUnit::Fahrenheit),
            _ => None,
        };
        preferences
    }

    /// danphe-services' settings file.
    pub fn session_path() -> String {
        paths::danphe_config("services")
    }
}

// A text value as a boolean, as the settings files take one: anything but
// empty, "0" and "false" is true; false when there is none.
fn bool_value(settings: &Settings, key: &str) -> bool {
    const MISSING: &str = "\u{0}";
    let value = settings.string_value(key, MISSING);
    !(value == MISSING || value.is_empty() || value == "0" || value.eq_ignore_ascii_case("false"))
}

// A whole number with nothing around it but white space.
fn int_value(settings: &Settings, key: &str) -> Option<i64> {
    const MISSING: &str = "\u{0}";
    let value = settings.string_value(key, MISSING);
    let text = crate::strings::trimmed(&value);
    if text.starts_with('+') {
        return None;
    }
    text.parse().ok()
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum FormatType {
    Long,
    Short,
    Narrow,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum LanguageNames {
    /// "Chinese (Simplified)", "English (United States)"
    Standard,
    /// "Simplified Chinese", "American English"
    Dialect,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum DataSizeFormat {
    /// 1024-based with KiB, MiB, ...
    Iec,
    /// 1024-based with kB, MB, ...
    Traditional,
    /// 1000-based with kB, MB, ...
    Si,
}

struct LocaleData {
    // Language and territory, such as "en_US", or "C".
    name: String,
    language: String,
    territory: String,
    icu_id: String,
    is_c: bool,

    // Format strings as format_date() takes them, long and short.
    date_formats: [String; 2],
    time_formats: [String; 2],
    // By FormatType, then the same three standalone.
    months: [[String; 12]; 6],
    // Monday to Sunday.
    days: [[String; 7]; 6],
    am: String,
    pm: String,
    first_day_of_week: i32,
    weekdays: Vec<i32>,

    decimal: String,
    group: String,
    minus: String,
    plus: String,
    zero: char,
    // Digits after the last separator, between separators, and the fewest
    // before the first one.
    group_least: i64,
    group_higher: i64,
    group_top: i64,

    measurement: MeasurementSystem,
    temperature: TemperatureUnit,

    byte_unit: String,
    si_units: [String; 6],
    iec_units: [String; 6],
}

impl Default for LocaleData {
    fn default() -> Self {
        let units = |list: [&str; 6]| list.map(str::to_owned);
        LocaleData {
            name: "C".to_owned(),
            language: "C".to_owned(),
            territory: String::new(),
            icu_id: "en_US_POSIX".to_owned(),
            is_c: true,
            date_formats: ["dddd, d MMMM yyyy".to_owned(), "d MMM yyyy".to_owned()],
            time_formats: ["HH:mm:ss t".to_owned(), "HH:mm:ss".to_owned()],
            months: Default::default(),
            days: Default::default(),
            am: "AM".to_owned(),
            pm: "PM".to_owned(),
            first_day_of_week: 1,
            weekdays: vec![1, 2, 3, 4, 5],
            decimal: ".".to_owned(),
            group: ",".to_owned(),
            minus: "-".to_owned(),
            plus: "+".to_owned(),
            zero: '0',
            group_least: 3,
            group_higher: 3,
            group_top: 1,
            measurement: MeasurementSystem::Metric,
            temperature: TemperatureUnit::Celsius,
            byte_unit: "bytes".to_owned(),
            si_units: units(["kB", "MB", "GB", "TB", "PB", "EB"]),
            iec_units: units(["KiB", "MiB", "GiB", "TiB", "PiB", "EiB"]),
        }
    }
}

// "en_SG.UTF-8@euro" or "en-SG" to "en_SG"; empty for the C locale.
fn locale_id(name: &str) -> String {
    let id = name[..name.find(['.', '@']).unwrap_or(name.len())].replace('-', "_");
    if id.is_empty() || id == "C" || id == "POSIX" { String::new() } else { id }
}

// A CLDR date or time pattern as a format string as format_date() takes it.
fn format_from_cldr_pattern(pattern: &str) -> String {
    let mut text = pattern.as_bytes();
    let mut result: Vec<u8> = Vec::new();
    let mut separator: Vec<u8> = Vec::new();
    while !text.is_empty() {
        let c = text[0];
        if c == b'\'' {
            let length = text[1..].iter().position(|&b| b == b'\'').map_or(text.len(), |close| close + 2);
            separator.extend_from_slice(&text[..length]);
            text = &text[length..];
            continue;
        }
        let n = text.iter().take_while(|&&b| b == c).count();
        let form: String = match c {
            b'a' | b'b' | b'B' => "Ap".to_owned(),
            b'c' | b'e' | b'E' => if n == 4 { "dddd" } else { "ddd" }.to_owned(),
            b'd' | b'h' | b'H' | b'm' | b's' => (c as char).to_string().repeat(n),
            b'k' => "H".repeat(n),
            b'K' => "h".repeat(n),
            b'L' | b'M' => if n > 4 { "MMM".to_owned() } else { "M".repeat(n) },
            b'O' => "t".to_owned(),
            b'S' => if n < 3 { "z" } else { "zzz" }.to_owned(),
            b'u' => "yyyy".to_owned(),
            b'v' | b'V' | b'z' => "tttt".to_owned(),
            b'x' | b'X' => if n > 1 && n & 1 == 1 { "ttt" } else { "tt" }.to_owned(),
            b'y' => if n == 2 { "yy" } else { "yyyy" }.to_owned(),
            b'Z' => if n < 4 { "tt" } else if n > 4 { "ttt" } else { "t" }.to_owned(),
            _ => String::new(),
        };
        if !form.is_empty() {
            result.append(&mut separator);
            result.extend_from_slice(form.as_bytes());
            text = &text[n..];
        } else if c.is_ascii_alphabetic() {
            // A field the format strings have no form for, with the
            // separator only it needed.
            text = &text[n..];
            while matches!(separator.last(), Some(b' ' | b'-')) {
                separator.pop();
            }
        } else {
            separator.push(c);
            text = &text[1..];
        }
    }
    result.append(&mut separator);
    String::from_utf8_lossy(&result).into_owned()
}

// Names and formats are always the Gregorian calendar's, also where
// another one is the default (fa_IR, th_TH).
fn gregorian(id: &str) -> String {
    icu::with_keyword(id, "calendar", "gregorian")
}

const UTC: [u16; 4] = [b'U' as u16, b'T' as u16, b'C' as u16, 0];

fn open_date_format(id: &str, time: i32, date: i32) -> (Option<Handle>, i32) {
    let locale = c_string(&gregorian(id));
    let mut status = 0;
    // SAFETY: a terminated locale and zone, no pattern.
    let format = unsafe {
        ffi::udat_open(time, date, locale.as_ptr(), UTC.as_ptr(), -1, std::ptr::null(), -1, &mut status)
    };
    let handle = Handle::new(format, ffi::udat_close);
    if failed(status) { (None, status) } else { (handle, status) }
}

fn date_pattern(id: &str, time: i32, date: i32) -> String {
    let (Some(format), mut status) = open_date_format(id, time, date) else { return String::new() };
    let mut buffer = [0u16; 256];
    // SAFETY: a live format and a buffer of the capacity given.
    let length = unsafe { ffi::udat_toPattern(format.as_ptr(), 0, buffer.as_mut_ptr(), 256, &mut status) };
    if failed(status) || length < 0 {
        return String::new();
    }
    icu::from_utf16(&buffer[..(length as usize).min(256)])
}

fn date_symbol(format: &Handle, kind: i32, index: i32) -> String {
    // SAFETY: a live format and a buffer of the capacity given.
    icu::utf16_result(128, |buffer, capacity, status| unsafe {
        ffi::udat_getSymbols(format.as_ptr(), kind, index, buffer, capacity, status)
    })
    .unwrap_or_default()
}

fn number_symbol(format: &Handle, symbol: i32, fallback: &str) -> String {
    let text = icu::utf16_result(32, |buffer, capacity, status| unsafe {
        // SAFETY: a live format and a buffer of the capacity given.
        ffi::unum_getSymbol(format.as_ptr(), symbol, buffer, capacity, status)
    });
    match text {
        Some(text) if !text.is_empty() => text,
        _ => fallback.to_owned(),
    }
}

// Without leading white space, Unicode's included (U+00A0, U+202F).
fn without_leading_space(text: &str) -> &str {
    text.trim_start_matches(char::is_whitespace)
}

// How a unit is written after a number: its short form, else its narrow
// one.
fn unit_text(units: &Resource, unit: &str) -> String {
    for length in ["unitsShort", "unitsNarrow"] {
        let Some(table) = units.find(&[length, "digital", unit]) else { continue };
        for count in ["many", "few", "two", "other", "zero", "one"] {
            let mut text = table.string_at(&[count]);
            if let Some(rest) = text.strip_prefix("{0}") {
                text = without_leading_space(rest).to_owned();
            }
            if !text.is_empty() {
                return text;
            }
        }
        let name = table.string_at(&["dnam"]);
        if !name.is_empty() {
            return name;
        }
    }
    String::new()
}

fn read_units(data: &mut LocaleData) {
    let package = format!("{}-unit", icu::DATA_NAME);
    let Some(units) = Resource::open(Some(&package), &icu::base_name(&data.icu_id)) else { return };
    // CLDR's root makes long units an alias of the short ones, which ICU's
    // lookup does not follow from a locale with long units of its own.
    let mut byte = units.string_at(&["units", "digital", "byte", "dnam"]);
    if byte.is_empty() {
        byte = units.string_at(&["unitsShort", "digital", "byte", "dnam"]);
    }
    data.byte_unit = if byte.is_empty() { "bytes".to_owned() } else { byte };

    // The SI units as CLDR has them, extrapolated past what it has from the
    // localized byte, which also gives the IEC units.
    const QUANTIFIERS: [&str; 6] = ["kilo", "mega", "giga", "tera", "peta", "exa"];
    let mut cache: Vec<String> = Vec::new();
    let mut tail = "B".to_owned();
    for (i, q) in QUANTIFIERS.iter().enumerate() {
        let mut text = unit_text(&units, &format!("{q}byte"));
        let prefix = if *q == "kilo" { "k".to_owned() } else { q[..1].to_ascii_uppercase() };
        if text.is_empty() {
            text = format!("{prefix}{tail}");
        } else if text.starts_with(&prefix) {
            let rest = text[1..].to_owned();
            tail = if cache.iter().all(|k| *k == rest) { rest.clone() } else { "B".to_owned() };
            cache.push(rest);
        }
        data.si_units[i] = text;
    }
    let mut suffix = "iB".to_owned();
    if let Some(byte_text) = cache.pop() {
        if cache.iter().all(|k| *k == byte_text) {
            suffix = format!("i{byte_text}");
        }
    }
    for (i, q) in QUANTIFIERS.iter().enumerate() {
        data.iec_units[i] = format!("{}{suffix}", q[..1].to_ascii_uppercase());
    }
}

// C's atoi: leading white space, a sign and digits; 0 for none.
fn atoi(text: &str) -> i64 {
    let text = text.trim_start_matches(|c: char| c.is_ascii() && crate::strings::is_ascii_whitespace(c as u8));
    let (negative, digits) = match text.as_bytes().first() {
        Some(b'-') => (true, &text[1..]),
        Some(b'+') => (false, &text[1..]),
        _ => (false, text),
    };
    let digits: String = digits.chars().take_while(char::is_ascii_digit).collect();
    let value: i64 = digits.parse().unwrap_or(0);
    if negative { -value } else { value }
}

// Digit grouping from the default numbering system's decimal pattern.
fn read_grouping(data: &mut LocaleData, bundle: &Resource) {
    let mut system = bundle.string_at(&["NumberElements", "default"]);
    if system.is_empty() {
        system = "latn".to_owned();
    }
    let mut pattern = bundle.string_at(&["NumberElements", &system, "patterns", "decimalFormat"]);
    if pattern.is_empty() {
        pattern = bundle.string_at(&["NumberElements", "latn", "patterns", "decimalFormat"]);
    }
    let top = bundle.string_at(&["NumberElements", "minimumGroupingDigits"]);
    data.group_top = if top.is_empty() { 1 } else { atoi(&top) };

    let integer = &pattern[..pattern.find('.').unwrap_or(pattern.len())];
    let mut groups: Vec<&str> = integer.split(',').collect();
    if groups.len() > 3 {
        groups.drain(..groups.len() - 3);
    }
    if groups.len() > 2 {
        data.group_least = groups[groups.len() - 1].len() as i64;
        data.group_higher = groups[groups.len() - 2].len() as i64;
    } else {
        let size = if groups.len() == 2 { groups[1].len() as i64 } else { 3 };
        data.group_least = size;
        data.group_higher = size;
    }
}

// The output unit of a temperature for the weather, by the formatter's
// unit preferences: 20 °C comes out as 68 where Fahrenheit is preferred.
fn weather_temperature(id: &str) -> TemperatureUnit {
    let skeleton = icu::to_utf16("measure-unit/temperature-celsius usage/weather numbering-system/latn group-off");
    let locale = c_string(id);
    let mut status = 0;
    // SAFETY: a skeleton of the length given and a terminated locale.
    let formatter = unsafe {
        ffi::unumf_openForSkeletonAndLocale(skeleton.as_ptr(), skeleton.len() as i32, locale.as_ptr(), &mut status)
    };
    let Some(formatter) = Handle::new(formatter, ffi::unumf_close) else { return TemperatureUnit::Celsius };
    // SAFETY: as above.
    let result = Handle::new(unsafe { ffi::unumf_openResult(&mut status) }, ffi::unumf_closeResult);
    let Some(result) = result else { return TemperatureUnit::Celsius };
    if failed(status) {
        return TemperatureUnit::Celsius;
    }
    // SAFETY: live handles.
    unsafe { ffi::unumf_formatDouble(formatter.as_ptr(), 20.0, result.as_ptr(), &mut status) };
    if failed(status) {
        return TemperatureUnit::Celsius;
    }
    // SAFETY: a live result and a buffer of the capacity given.
    let text = icu::utf16_result(64, |buffer, capacity, status| unsafe {
        ffi::unumf_resultToString(result.as_ptr(), buffer, capacity, status)
    })
    .unwrap_or_default();
    // The first run of digits: Latin, ungrouped, whatever the unit around it.
    let digits: String = text.chars().skip_while(|c| !c.is_ascii_digit()).take_while(char::is_ascii_digit).collect();
    if digits == "68" { TemperatureUnit::Fahrenheit } else { TemperatureUnit::Celsius }
}

fn c_locale_data() -> LocaleData {
    const MONTHS: [&str; 12] = [
        "January", "February", "March", "April", "May", "June", "July", "August", "September", "October",
        "November", "December",
    ];
    const DAYS: [&str; 7] = ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"];
    let mut data = LocaleData::default();
    for (i, name) in MONTHS.iter().enumerate() {
        data.months[0][i] = name.to_string();
        data.months[3][i] = name.to_string();
        data.months[1][i] = name[..3].to_owned();
        data.months[4][i] = name[..3].to_owned();
        data.months[2][i] = (i + 1).to_string();
        data.months[5][i] = name[..1].to_owned();
    }
    for (i, name) in DAYS.iter().enumerate() {
        data.days[0][i] = name.to_string();
        data.days[3][i] = name.to_string();
        data.days[1][i] = name[..3].to_owned();
        data.days[4][i] = name[..3].to_owned();
        data.days[2][i] = (i + 1).to_string();
        data.days[5][i] = name[..1].to_owned();
    }
    data
}

fn create_data(id: &str) -> LocaleData {
    if id.is_empty() {
        return c_locale_data();
    }
    let mut data = LocaleData { is_c: false, icu_id: id.to_owned(), ..LocaleData::default() };
    let base = icu::base_name(id);
    let likely = icu::likely_subtags(&base);
    data.language = icu::language_of(&likely);
    data.territory = icu::country_of(&likely);
    data.name = if data.territory.is_empty() { data.language.clone() } else { format!("{}_{}", data.language, data.territory) };

    data.date_formats = [
        format_from_cldr_pattern(&date_pattern(id, icu::UDAT_NONE, icu::UDAT_FULL)),
        format_from_cldr_pattern(&date_pattern(id, icu::UDAT_NONE, icu::UDAT_SHORT)),
    ];
    data.time_formats = [
        format_from_cldr_pattern(&date_pattern(id, icu::UDAT_FULL, icu::UDAT_NONE)),
        format_from_cldr_pattern(&date_pattern(id, icu::UDAT_SHORT, icu::UDAT_NONE)),
    ];

    if let (Some(symbols), _) = open_date_format(id, icu::UDAT_NONE, icu::UDAT_FULL) {
        const MONTH_TYPES: [i32; 6] = [
            icu::UDAT_MONTHS,
            icu::UDAT_SHORT_MONTHS,
            icu::UDAT_NARROW_MONTHS,
            icu::UDAT_STANDALONE_MONTHS,
            icu::UDAT_STANDALONE_SHORT_MONTHS,
            icu::UDAT_STANDALONE_NARROW_MONTHS,
        ];
        const DAY_TYPES: [i32; 6] = [
            icu::UDAT_WEEKDAYS,
            icu::UDAT_SHORT_WEEKDAYS,
            icu::UDAT_NARROW_WEEKDAYS,
            icu::UDAT_STANDALONE_WEEKDAYS,
            icu::UDAT_STANDALONE_SHORT_WEEKDAYS,
            icu::UDAT_STANDALONE_NARROW_WEEKDAYS,
        ];
        for form in 0..6 {
            for month in 0..12 {
                data.months[form][month] = date_symbol(&symbols, MONTH_TYPES[form], month as i32);
            }
            // ICU counts from Sunday = 1.
            for day in 0..7 {
                data.days[form][day] = date_symbol(&symbols, DAY_TYPES[form], (day as i32 + 1) % 7 + 1);
            }
        }
        data.am = date_symbol(&symbols, icu::UDAT_AM_PMS, 0);
        data.pm = date_symbol(&symbols, icu::UDAT_AM_PMS, 1);
    }

    let bundle = Resource::open(None, &base);
    // AM and PM are the wide format day periods.
    if let Some(markers) = bundle.as_ref().and_then(|bundle| bundle.find(&["calendar", "gregorian", "AmPmMarkers"])) {
        if let Some(am) = markers.string_by_index(0) {
            data.am = am;
        }
        if let Some(pm) = markers.string_by_index(1) {
            data.pm = pm;
        }
    }

    let icu_id = c_string(id);
    let mut status = 0;
    // SAFETY: the default zone, a terminated locale.
    let calendar = unsafe { ffi::ucal_open(std::ptr::null(), 0, icu_id.as_ptr(), icu::UCAL_GREGORIAN, &mut status) };
    let calendar = Handle::new(calendar, ffi::ucal_close);
    if let (Some(calendar), false) = (&calendar, failed(status)) {
        // SAFETY: a live calendar.
        let first = unsafe { ffi::ucal_getAttribute(calendar.as_ptr(), icu::UCAL_FIRST_DAY_OF_WEEK) };
        data.first_day_of_week = if first == icu::UCAL_SUNDAY { 7 } else { first - 1 };
        data.weekdays.clear();
        for day in 1..=7 {
            let mut type_status = 0;
            // SAFETY: as above.
            let kind = unsafe { ffi::ucal_getDayOfWeekType(calendar.as_ptr(), day % 7 + 1, &mut type_status) };
            if failed(type_status) || kind == icu::UCAL_WEEKDAY {
                data.weekdays.push(day);
            }
        }
    }

    let mut status = 0;
    // SAFETY: no pattern, a terminated locale.
    let number = unsafe {
        ffi::unum_open(icu::UNUM_DECIMAL, std::ptr::null(), 0, icu_id.as_ptr(), std::ptr::null_mut(), &mut status)
    };
    let number = Handle::new(number, ffi::unum_close);
    if let (Some(number), false) = (&number, failed(status)) {
        data.decimal = number_symbol(number, icu::UNUM_DECIMAL_SEPARATOR_SYMBOL, ".");
        data.group = number_symbol(number, icu::UNUM_GROUPING_SEPARATOR_SYMBOL, ",");
        data.minus = number_symbol(number, icu::UNUM_MINUS_SIGN_SYMBOL, "-");
        data.plus = number_symbol(number, icu::UNUM_PLUS_SIGN_SYMBOL, "+");
        data.zero = number_symbol(number, icu::UNUM_ZERO_DIGIT_SYMBOL, "0").chars().next().unwrap_or('0');
    }
    if let Some(bundle) = &bundle {
        read_grouping(&mut data, bundle);
    }
    read_units(&mut data);

    // ICU answers the measurement system from the territory alone.
    data.measurement = match icu::keyword_value(id, "measure").as_str() {
        "metric" => MeasurementSystem::Metric,
        "ussystem" => MeasurementSystem::US,
        "uksystem" => MeasurementSystem::UK,
        _ => {
            let base = c_string(&base);
            let mut status = 0;
            // SAFETY: a terminated id.
            let system = unsafe { ffi::ulocdata_getMeasurementSystem(base.as_ptr(), &mut status) };
            match (failed(status), system) {
                (true, _) => MeasurementSystem::Metric,
                (false, icu::UMS_US) => MeasurementSystem::US,
                (false, icu::UMS_UK) => MeasurementSystem::UK,
                _ => MeasurementSystem::Metric,
            }
        }
    };
    data.temperature = weather_temperature(id);
    data
}

// By ICU id, keywords included.
fn cached_data(id: &str) -> Arc<LocaleData> {
    static CACHE: OnceLock<Mutex<HashMap<String, Arc<LocaleData>>>> = OnceLock::new();
    let mut cache = CACHE.get_or_init(Default::default).lock().unwrap_or_else(|e| e.into_inner());
    cache.entry(id.to_owned()).or_insert_with(|| Arc::new(create_data(id))).clone()
}

fn data_for(name: &str) -> Arc<LocaleData> {
    cached_data(&locale_id(name))
}

const WEEKDAY_KEYWORDS: [&str; 7] = ["mon", "tue", "wed", "thu", "fri", "sat", "sun"];

// The language of `language` (an id without codeset) in the region, with a
// script where the region writes the language in another one by default
// ("zh_Hant_SG" for Taiwanese Chinese in Singapore), and the choices as
// keywords.
fn regional_id(language: &str, region: &str, preferences: &RegionalPreferences) -> String {
    let full = icu::likely_subtags(if language.is_empty() { "en" } else { language });
    let code = icu::language_of(&full);
    let mut id = if code.is_empty() { "en".to_owned() } else { code };
    let territory = if region.is_empty() { icu::country_of(&full) } else { region.to_owned() };
    let script = icu::script_of(&full);
    if !territory.is_empty() {
        if !script.is_empty() && icu::script_of(&icu::likely_subtags(&format!("{id}_{territory}"))) != script {
            id = format!("{id}_{script}");
        }
        id = format!("{id}_{territory}");
    }
    if (1..=7).contains(&preferences.first_day_of_week) {
        id = icu::with_keyword(&id, "fw", WEEKDAY_KEYWORDS[(preferences.first_day_of_week - 1) as usize]);
    }
    if let Some(twenty_four) = preferences.twenty_four_hour {
        id = icu::with_keyword(&id, "hours", if twenty_four { "h23" } else { "h12" });
    }
    if let Some(system) = preferences.measurement_system {
        let value = match system {
            MeasurementSystem::Metric => "metric",
            MeasurementSystem::US => "ussystem",
            MeasurementSystem::UK => "uksystem",
        };
        id = icu::with_keyword(&id, "measure", value);
    }
    if let Some(unit) = preferences.temperature_unit {
        id = icu::with_keyword(&id, "mu", if unit == TemperatureUnit::Fahrenheit { "fahrenhe" } else { "celsius" });
    }
    id
}

unsafe extern "C" {
    fn nl_langinfo_l(item: c_int, locale: libc::locale_t) -> *const c_char;
}

// What the C library's locale setup names for the category: LC_ALL, the
// category's own variable, then LANG.
fn category_name(mask: c_int, category: c_int) -> String {
    // SAFETY: "" asks for the environment's locale; the result is freed below.
    let locale = unsafe { libc::newlocale(mask, c"".as_ptr(), std::ptr::null_mut()) };
    if locale.is_null() {
        return "C".to_owned();
    }
    // _NL_LOCALE_NAME(category): the category's item with index 0xffff.
    // SAFETY: a live locale; the name stays with it until it is freed.
    let name = unsafe { nl_langinfo_l((category << 16) | 0xffff, locale) };
    let result = if name.is_null() {
        String::new()
    } else {
        unsafe { CStr::from_ptr(name) }.to_string_lossy().into_owned()
    };
    // SAFETY: made by newlocale above.
    unsafe { libc::freelocale(locale) };
    if result.is_empty() { "C".to_owned() } else { result }
}

/// Formats and names of a language and region; cheap to clone.
#[derive(Clone)]
pub struct Locale {
    messages: Arc<LocaleData>,
    time: Arc<LocaleData>,
    numeric: Arc<LocaleData>,
    collation: String,
    // Off for an explicit C locale, which writes numbers without separators.
    group_digits: bool,
}

fn system_slot() -> &'static RwLock<Option<Locale>> {
    static SYSTEM: RwLock<Option<Locale>> = RwLock::new(None);
    &SYSTEM
}

fn preferences_slot() -> &'static Mutex<Option<RegionalPreferences>> {
    static PREFERENCES: Mutex<Option<RegionalPreferences>> = Mutex::new(None);
    &PREFERENCES
}

impl Locale {
    /// Every category from one locale, such as "en_SG", "zh_CN" or "C"; a
    /// codeset or modifier ("en_SG.UTF-8@euro") is ignored.
    pub fn new(name: &str) -> Locale {
        let messages = data_for(name);
        Locale {
            time: messages.clone(),
            numeric: messages.clone(),
            group_digits: !messages.is_c,
            messages,
            collation: locale_id(name),
        }
    }

    fn read_system() -> Locale {
        let preferences = preferences_slot().lock().unwrap_or_else(|e| e.into_inner()).clone();
        let messages = category_name(libc::LC_MESSAGES_MASK, libc::LC_MESSAGES);
        let messages_data = data_for(&messages);
        let region = match &preferences {
            Some(preferences) if preferences.region.is_empty() => {
                icu::country_of(&locale_id(&category_name(libc::LC_TIME_MASK, libc::LC_TIME)))
            }
            Some(preferences) => preferences.region.clone(),
            None => String::new(),
        };
        // Formats of the C locale stay as they are without a region.
        let (time, numeric) = match (&preferences, region.is_empty()) {
            (Some(preferences), false) => {
                let data = cached_data(&regional_id(&locale_id(&messages), &region, preferences));
                (data.clone(), data)
            }
            _ => (
                data_for(&category_name(libc::LC_TIME_MASK, libc::LC_TIME)),
                data_for(&category_name(libc::LC_NUMERIC_MASK, libc::LC_NUMERIC)),
            ),
        };
        Locale {
            messages: messages_data,
            time,
            numeric,
            collation: locale_id(&category_name(libc::LC_COLLATE_MASK, libc::LC_COLLATE)),
            group_digits: true,
        }
    }

    /// The session's locale, as the process's locale categories name it.
    pub fn system() -> Locale {
        if let Some(locale) = system_slot().read().unwrap_or_else(|e| e.into_inner()).as_ref() {
            return locale.clone();
        }
        let mut slot = system_slot().write().unwrap_or_else(|e| e.into_inner());
        slot.get_or_insert_with(Locale::read_system).clone()
    }

    /// Reads [`Locale::system`] again, after the process's locale changed.
    pub fn reload_system() {
        let locale = Locale::read_system();
        *system_slot().write().unwrap_or_else(|e| e.into_inner()) = Some(locale);
    }

    /// setlocale(LC_ALL, "") with LC_NUMERIC kept at "C", as strtod() and
    /// the SVG parser expect a '.' decimal point; [`Locale::system`] reads
    /// LC_NUMERIC itself.
    pub fn set_process_locale() {
        // SAFETY: plain C library calls with terminated strings.
        unsafe {
            libc::setlocale(libc::LC_ALL, c"".as_ptr());
            libc::setlocale(libc::LC_NUMERIC, c"C".as_ptr());
        }
    }

    /// The system's default language for sessions, such as "en_SG" or
    /// "sr_RS@latin", from LANG in /etc/default/locale or
    /// /etc/locale.conf; "en_US" without one.
    pub fn system_language() -> String {
        crate::language::system_language()
    }

    /// The system's default region, such as "SG": the territory of
    /// LC_TIME, else of LANG, in the same files; empty without one.
    pub fn system_region() -> String {
        for name in ["LC_TIME", "LANG"] {
            let territory = icu::country_of(&locale_id(&crate::language::system_locale_variable(name)));
            if !territory.is_empty() {
                return territory;
            }
        }
        String::new()
    }

    /// [`Locale::system`] formats in the region with these choices from now
    /// on, until `None` goes back to the categories alone; then
    /// [`Locale::reload_system`].
    pub fn set_system_preferences(preferences: Option<RegionalPreferences>) {
        *preferences_slot().lock().unwrap_or_else(|e| e.into_inner()) = preferences;
    }

    /// The formats of a language, such as "zh_CN", in the preferences'
    /// region (else the language's own) with their choices: the names in
    /// the language, order and conventions of the region, also for pairs
    /// the C library has no locale for ("ja_SG"). Text and sorting follow
    /// the language.
    pub fn regional(language: &str, preferences: &RegionalPreferences) -> Locale {
        let mut locale = Locale::new(language);
        locale.time = cached_data(&regional_id(&locale_id(language), &preferences.region, preferences));
        locale.numeric = locale.time.clone();
        locale.group_digits = true;
        locale
    }

    // The LC_COLLATE id a collator opens; empty for byte order.
    pub(crate) fn collation_id(&self) -> &str {
        &self.collation
    }

    /// Language and territory, such as "en_US", or "C".
    pub fn name(&self) -> String {
        self.messages.name.clone()
    }

    /// The language's code, such as "en"; "C" for the C locale.
    pub fn language(&self) -> String {
        self.messages.language.clone()
    }

    /// The territory of the dates and numbers, such as "SG"; empty for C.
    pub fn territory(&self) -> String {
        self.time.territory.clone()
    }

    /// ICU's id for the dates and numbers, with the choices as keywords,
    /// such as "zh_Hans_SG@fw=mon;hours=h23".
    pub fn formats_id(&self) -> String {
        self.time.icu_id.clone()
    }

    pub fn uses_twenty_four_hour_time(&self) -> bool {
        let mut quoted = false;
        for c in self.time.time_formats[1].chars() {
            if c == '\'' {
                quoted = !quoted;
            } else if !quoted && (c == 'h' || c == 'H') {
                return c == 'H';
            }
        }
        true
    }

    pub fn measurement_system(&self) -> MeasurementSystem {
        self.time.measurement
    }

    /// For the weather, as CLDR prefers it in the region.
    pub fn temperature_unit(&self) -> TemperatureUnit {
        self.time.temperature
    }

    /// Format strings, such as "dddd, d MMMM yyyy" or "h:mm Ap".
    pub fn date_format(&self, kind: FormatType) -> String {
        self.time.date_formats[usize::from(kind != FormatType::Long)].clone()
    }

    pub fn time_format(&self, kind: FormatType) -> String {
        self.time.time_formats[usize::from(kind != FormatType::Long)].clone()
    }

    pub fn date_time_format(&self, kind: FormatType) -> String {
        format!("{} {}", self.date_format(kind), self.time_format(kind))
    }

    /// Months 1 to 12, within a date.
    pub fn month_name(&self, month: i32, kind: FormatType) -> String {
        month_name_in(&self.time, month, kind, false)
    }

    /// A month named on its own.
    pub fn standalone_month_name(&self, month: i32, kind: FormatType) -> String {
        month_name_in(&self.time, month, kind, true)
    }

    /// Days 1 for Monday to 7 for Sunday, within a date.
    pub fn day_name(&self, day: i32, kind: FormatType) -> String {
        day_name_in(&self.time, day, kind, false)
    }

    pub fn standalone_day_name(&self, day: i32, kind: FormatType) -> String {
        day_name_in(&self.time, day, kind, true)
    }

    pub fn am_text(&self) -> String {
        self.time.am.clone()
    }

    pub fn pm_text(&self) -> String {
        self.time.pm.clone()
    }

    /// 1 for Monday to 7 for Sunday.
    pub fn first_day_of_week(&self) -> i32 {
        self.time.first_day_of_week
    }

    /// The working days, 1 for Monday to 7 for Sunday, in that order.
    pub fn weekdays(&self) -> Vec<i32> {
        self.messages.weekdays.clone()
    }

    pub fn to_string_date(&self, date: &CalendarDate, kind: FormatType) -> String {
        format_date_time(&self.date_format(kind), Some(date), None, None, &self.time, &self.time)
    }

    pub fn to_string_time(&self, time: &ClockTime, kind: FormatType) -> String {
        format_date_time(&self.time_format(kind), None, Some(time), None, &self.time, &self.time)
    }

    pub fn to_string_date_time(&self, date_time: &DateTime, kind: FormatType) -> String {
        format_date_time(
            &self.date_time_format(kind),
            Some(&date_time.date),
            Some(&date_time.time),
            Some(date_time),
            &self.time,
            &self.time,
        )
    }

    /// With a format string: d dd ddd dddd, M MM MMM MMMM, yy yyyy, h hh
    /// H HH, m mm, s ss, z zzz, AP ap Ap aP, t tt ttt tttt and 'quoted
    /// text'.
    pub fn format_date(&self, date: &CalendarDate, format: &str) -> String {
        format_date_time(format, Some(date), None, None, &self.time, &self.numeric)
    }

    pub fn format_time(&self, time: &ClockTime, format: &str) -> String {
        format_date_time(format, None, Some(time), None, &self.time, &self.numeric)
    }

    pub fn format_date_time(&self, date_time: &DateTime, format: &str) -> String {
        format_date_time(format, Some(&date_time.date), Some(&date_time.time), Some(date_time), &self.time, &self.numeric)
    }

    pub fn decimal_point(&self) -> String {
        self.numeric.decimal.clone()
    }

    pub fn group_separator(&self) -> String {
        self.numeric.group.clone()
    }

    pub fn negative_sign(&self) -> String {
        self.numeric.minus.clone()
    }

    pub fn positive_sign(&self) -> String {
        self.numeric.plus.clone()
    }

    pub fn zero_digit(&self) -> String {
        self.numeric.zero.to_string()
    }

    /// Fixed-point with exactly that many decimals, halfway values rounded
    /// away from zero, digits grouped.
    pub fn to_string_double(&self, value: f64, decimals: i32) -> String {
        if value.is_nan() {
            return "nan".to_owned();
        }
        if value.is_infinite() {
            return if value < 0.0 { format!("{}inf", self.numeric.minus) } else { "inf".to_owned() };
        }
        let decimals = decimals.max(0) as usize;
        // The exact decimal expansion of the double, rounded half away from
        // zero.
        let digits = format!("{:.*}", decimals + 40, value.abs());
        let point = digits.find('.').unwrap_or(digits.len());
        let mut integer = digits[..point].to_owned();
        let mut fraction = digits[point + 1..].to_owned();
        let round_up = fraction.as_bytes()[decimals] >= b'5';
        fraction.truncate(decimals);
        if round_up {
            let mut whole: Vec<u8> = format!("{integer}{fraction}").into_bytes();
            let mut i = whole.len() as isize - 1;
            while i >= 0 && whole[i as usize] == b'9' {
                whole[i as usize] = b'0';
                i -= 1;
            }
            if i < 0 {
                whole.insert(0, b'1');
            } else {
                whole[i as usize] += 1;
            }
            let whole = String::from_utf8(whole).expect("digits");
            integer = whole[..whole.len() - decimals].to_owned();
            fraction = whole[whole.len() - decimals..].to_owned();
        }
        // The system locale groups as its messages locale does.
        let mut result = if value < 0.0 { self.numeric.minus.clone() } else { String::new() };
        let integer = if self.group_digits { grouped(&integer, &self.messages) } else { integer };
        result.push_str(&localized_number(&integer, &self.numeric));
        if decimals > 0 {
            result.push_str(&self.numeric.decimal);
            result.push_str(&localized_number(&fraction, &self.numeric));
        }
        result
    }

    pub fn to_string_int(&self, value: i64) -> String {
        let integer = value.unsigned_abs().to_string();
        let mut result = if value < 0 { self.numeric.minus.clone() } else { String::new() };
        let integer = if self.group_digits { grouped(&integer, &self.messages) } else { integer };
        result.push_str(&localized_number(&integer, &self.numeric));
        result
    }

    /// A byte count in the largest unit it reaches, at most `precision`
    /// decimals, e.g. "1.50 KiB" or "999 bytes".
    pub fn formatted_data_size(&self, bytes: i64, precision: i32, format: DataSizeFormat) -> String {
        let magnitude = bytes.unsigned_abs();
        let (mut power, mut base) = (0i32, 1000.0f64);
        if bytes != 0 {
            if format == DataSizeFormat::Si {
                power = ((magnitude as f64).log10() / 3.0) as i32;
            } else {
                power = (63 - magnitude.leading_zeros() as i32) / 10;
                base = 1024.0;
            }
        }
        let number = if power != 0 {
            self.to_string_double(bytes as f64 / base.powf(f64::from(power)), precision.min(3 * power))
        } else {
            self.to_string_int(bytes)
        };
        let unit = if power > 0 {
            let units = if format == DataSizeFormat::Iec { &self.messages.iec_units } else { &self.messages.si_units };
            units[(power - 1) as usize].clone()
        } else {
            self.messages.byte_unit.clone()
        };
        format!("{number} {unit}")
    }

    /// By LC_COLLATE.
    pub fn compare(&self, a: &str, b: &str) -> Ordering {
        if self.collation.is_empty() {
            return a.cmp(b);
        }
        thread_local! {
            static COLLATORS: RefCell<HashMap<String, Option<Handle>>> = RefCell::new(HashMap::new());
        }
        COLLATORS.with(|collators| {
            let mut collators = collators.borrow_mut();
            let collator = collators.entry(self.collation.clone()).or_insert_with(|| {
                let id = c_string(&self.collation);
                let mut status = 0;
                // SAFETY: a terminated id.
                let collator = unsafe { ffi::ucol_open(id.as_ptr(), &mut status) };
                let handle = Handle::new(collator, ffi::ucol_close);
                if failed(status) { None } else { handle }
            });
            let Some(collator) = collator else { return a.cmp(b) };
            let mut status = 0;
            // SAFETY: a live collator and the strings' own lengths.
            let order = unsafe {
                ffi::ucol_strcollUTF8(
                    collator.as_ptr(),
                    a.as_ptr().cast(),
                    a.len() as i32,
                    b.as_ptr().cast(),
                    b.len() as i32,
                    &mut status,
                )
            };
            match order {
                icu::UCOL_LESS => Ordering::Less,
                icu::UCOL_GREATER => Ordering::Greater,
                _ => Ordering::Equal,
            }
        })
    }

    /// The English name of an ISO 3166 code, such as "Singapore" for "SG".
    pub fn territory_name(code: &str) -> String {
        let (id, english) = (c_string(&format!("_{code}")), c_string("en"));
        // SAFETY: terminated ids and a buffer of the capacity given.
        icu::utf16_result(128, |buffer, capacity, status| unsafe {
            ffi::uloc_getDisplayCountry(id.as_ptr(), english.as_ptr(), buffer, capacity, status)
        })
        .unwrap_or_default()
    }

    /// A language's name as a list or menu shows it, in the language `in`
    /// and starting with a capital letter: "pl" in "pl" is "Polski".
    pub fn language_name(language: &str, in_language: &str, names: LanguageNames) -> String {
        let (id, display) = (c_string(language), c_string(in_language));
        let mut contexts = [
            if names == LanguageNames::Dialect { icu::UDISPCTX_DIALECT_NAMES } else { icu::UDISPCTX_STANDARD_NAMES },
            icu::UDISPCTX_CAPITALIZATION_FOR_UI_LIST_OR_MENU,
        ];
        let mut status = 0;
        // SAFETY: a terminated id and two contexts.
        let display_names = unsafe { ffi::uldn_openForContext(display.as_ptr(), contexts.as_mut_ptr(), 2, &mut status) };
        let display_names = Handle::new(display_names, ffi::uldn_close);
        let mut buffer = [0u16; 256];
        let mut length = 0;
        if !failed(status) {
            if let Some(names) = &display_names {
                // SAFETY: live names and a buffer of the capacity given.
                length = unsafe {
                    ffi::uldn_localeDisplayName(names.as_ptr(), id.as_ptr(), buffer.as_mut_ptr(), 256, &mut status)
                };
            }
        }
        if failed(status) || length <= 0 {
            return language.to_owned();
        }
        let name = icu::from_utf16(&buffer[..(length as usize).min(256)]);
        // CLDR leaves some languages, Polish among them, lower case in UI
        // lists.
        let mut chars = name.chars();
        let Some(first) = chars.next() else { return name };
        // SAFETY: a plain function of a code point.
        let title = unsafe { ffi::u_totitle(first as i32) };
        let title = char::from_u32(title as u32).map(String::from).unwrap_or_default();
        format!("{title}{}", chars.as_str())
    }
}

fn month_name_in(data: &LocaleData, index: i32, kind: FormatType, standalone: bool) -> String {
    if !(1..=12).contains(&index) {
        return String::new();
    }
    data.months[kind as usize + if standalone { 3 } else { 0 }][(index - 1) as usize].clone()
}

fn day_name_in(data: &LocaleData, index: i32, kind: FormatType, standalone: bool) -> String {
    if !(1..=7).contains(&index) {
        return String::new();
    }
    data.days[kind as usize + if standalone { 3 } else { 0 }][(index - 1) as usize].clone()
}

// The ASCII digits in the locale's digits.
fn localized_digits(digits: &str, zero: char) -> String {
    if zero == '0' {
        return digits.to_owned();
    }
    digits
        .chars()
        .map(|c| match c.to_digit(10) {
            Some(d) if c.is_ascii_digit() => char::from_u32(zero as u32 + d).unwrap_or(c),
            _ => c,
        })
        .collect()
}

fn integer_text(value: i64, width: usize, digits: &LocaleData) -> String {
    let negative = value < 0;
    let mut text = value.unsigned_abs().to_string();
    let used = text.len() + usize::from(negative);
    if used < width {
        text.insert_str(0, &"0".repeat(width - used));
    }
    format!("{}{}", if negative { digits.minus.as_str() } else { "" }, localized_digits(&text, digits.zero))
}

// Copies quoted text, with '' as a literal quote; `i` is at the opening
// quote.
fn read_quoted(format: &[u8], i: &mut usize) -> Vec<u8> {
    *i += 1;
    if *i == format.len() {
        return Vec::new();
    }
    if format[*i] == b'\'' {
        *i += 1;
        return b"'".to_vec();
    }
    let mut result = Vec::new();
    while *i < format.len() {
        if format[*i] == b'\'' {
            if *i + 1 < format.len() && format[*i + 1] == b'\'' {
                result.push(b'\'');
                *i += 2;
            } else {
                break;
            }
        } else {
            result.push(format[*i]);
            *i += 1;
        }
    }
    if *i < format.len() {
        *i += 1;
    }
    result
}

fn contains_am_pm(format: &[u8]) -> bool {
    let mut i = 0;
    while i < format.len() {
        if format[i] == b'\'' {
            read_quoted(format, &mut i);
            continue;
        }
        if format[i] == b'a' || format[i] == b'A' {
            return true;
        }
        i += 1;
    }
    false
}

fn offset_text(seconds: i32, colon: bool) -> String {
    let minutes = seconds.unsigned_abs() / 60;
    let sign = if seconds < 0 { '-' } else { '+' };
    if colon {
        format!("{sign}{:02}:{:02}", minutes / 60, minutes % 60)
    } else {
        format!("{sign}{:02}{:02}", minutes / 60, minutes % 60)
    }
}

fn zone_name(when: &DateTime, names: &LocaleData) -> String {
    if when.zone_id.is_empty() {
        return when.zone_abbreviation.clone();
    }
    let zone = icu::to_utf16(&when.zone_id);
    let locale = c_string(&names.icu_id);
    let mut status = 0;
    // SAFETY: a zone of the length given and a terminated locale.
    let calendar =
        unsafe { ffi::ucal_open(zone.as_ptr(), zone.len() as i32, locale.as_ptr(), icu::UCAL_GREGORIAN, &mut status) };
    let calendar = Handle::new(calendar, ffi::ucal_close);
    let Some(calendar) = calendar.filter(|_| !failed(status)) else { return when.zone_abbreviation.clone() };
    let (date, time) = (&when.date, &when.time);
    // SAFETY: a live calendar.
    let daylight = unsafe {
        ffi::ucal_setDateTime(
            calendar.as_ptr(),
            date.year,
            date.month - 1,
            date.day,
            time.hour,
            time.minute,
            time.second,
            &mut status,
        );
        ffi::ucal_inDaylightTime(calendar.as_ptr(), &mut status) != 0
    };
    let kind = if daylight { icu::UCAL_DST } else { icu::UCAL_STANDARD };
    // SAFETY: a live calendar and a buffer of the capacity given.
    icu::utf16_result(128, |buffer, capacity, status| unsafe {
        ffi::ucal_getTimeZoneDisplayName(calendar.as_ptr(), kind, locale.as_ptr(), buffer, capacity, status)
    })
    .unwrap_or_else(|| when.zone_abbreviation.clone())
}

// Writes a date and time by a format string: names from one locale, digits
// from another, as the system locale does with LC_TIME and LC_NUMERIC.
fn format_date_time(
    format: &str,
    date: Option<&CalendarDate>,
    time: Option<&ClockTime>,
    when: Option<&DateTime>,
    names: &LocaleData,
    digits: &LocaleData,
) -> String {
    let date = date.filter(|date| date.is_valid());
    let time = time.filter(|time| time.is_valid());
    if date.is_none() && time.is_none() {
        return String::new();
    }
    let format = format.as_bytes();
    let mut result: Vec<u8> = Vec::new();
    let number = |result: &mut Vec<u8>, value: i32, repeat: usize| {
        result.extend_from_slice(integer_text(i64::from(value), if repeat > 1 { repeat } else { 0 }, digits).as_bytes());
    };
    let mut i = 0;
    while i < format.len() {
        if format[i] == b'\'' {
            let quoted = read_quoted(format, &mut i);
            result.extend_from_slice(&quoted);
            continue;
        }
        let c = format[i];
        let mut repeat = 1;
        while i + repeat < format.len() && format[i + repeat] == c {
            repeat += 1;
        }
        let mut used = false;
        if let Some(date) = date {
            match c {
                b'y' => {
                    used = true;
                    repeat = if repeat >= 4 { 4 } else if repeat >= 2 { 2 } else { 1 };
                    match repeat {
                        4 => number(&mut result, date.year, if date.year < 0 { 5 } else { 4 }),
                        2 => number(&mut result, date.year % 100, 2),
                        _ => result.push(c),
                    }
                }
                b'M' => {
                    used = true;
                    repeat = repeat.min(4);
                    if repeat <= 2 {
                        number(&mut result, date.month, repeat);
                    } else {
                        let kind = if repeat == 3 { FormatType::Short } else { FormatType::Long };
                        result.extend_from_slice(month_name_in(names, date.month, kind, false).as_bytes());
                    }
                }
                b'd' => {
                    used = true;
                    repeat = repeat.min(4);
                    if repeat <= 2 {
                        number(&mut result, date.day, repeat);
                    } else {
                        let kind = if repeat == 3 { FormatType::Short } else { FormatType::Long };
                        result.extend_from_slice(day_name_in(names, date.day_of_week(), kind, false).as_bytes());
                    }
                }
                _ => {}
            }
        }
        if let (false, Some(time)) = (used, time) {
            match c {
                b'h' => {
                    used = true;
                    repeat = repeat.min(2);
                    let mut hour = time.hour;
                    if contains_am_pm(format) {
                        if hour > 12 {
                            hour -= 12;
                        } else if hour == 0 {
                            hour = 12;
                        }
                    }
                    number(&mut result, hour, repeat);
                }
                b'H' => {
                    used = true;
                    repeat = repeat.min(2);
                    number(&mut result, time.hour, repeat);
                }
                b'm' => {
                    used = true;
                    repeat = repeat.min(2);
                    number(&mut result, time.minute, repeat);
                }
                b's' => {
                    used = true;
                    repeat = repeat.min(2);
                    number(&mut result, time.second, repeat);
                }
                b'A' | b'a' => {
                    used = true;
                    let mut text = if time.hour < 12 { names.am.clone() } else { names.pm.clone() };
                    repeat = 1;
                    let next = format.get(i + 1).copied().unwrap_or(0);
                    if next == b'p' || next == b'P' {
                        repeat += 1;
                    }
                    if c == b'A' && (repeat == 1 || next == b'P') {
                        text = text.to_uppercase();
                    } else if c == b'a' && (repeat == 1 || next == b'p') {
                        text = text.to_lowercase();
                    }
                    // "Ap" and "aP" keep CLDR's own case.
                    result.extend_from_slice(text.as_bytes());
                }
                b'z' => {
                    used = true;
                    repeat = repeat.min(3);
                    let mut text = integer_text(i64::from(time.millisecond), 3, digits);
                    if repeat != 3 {
                        let zero = digits.zero.to_string();
                        for _ in 0..2 {
                            if !text.ends_with(&zero) {
                                break;
                            }
                            text.truncate(text.len() - zero.len());
                        }
                    }
                    result.extend_from_slice(text.as_bytes());
                }
                b't' => {
                    used = true;
                    repeat = repeat.min(4);
                    let now;
                    let when = match when {
                        Some(when) => when,
                        None => {
                            // SAFETY: time(NULL) only reads the clock.
                            now = DateTime::from_seconds_since_epoch(unsafe { libc::time(std::ptr::null_mut()) });
                            &now
                        }
                    };
                    if repeat == 4 {
                        result.extend_from_slice(zone_name(when, names).as_bytes());
                    } else if repeat >= 2 {
                        result.extend_from_slice(offset_text(when.utc_offset, repeat == 3).as_bytes());
                    } else {
                        let mut text = when.zone_abbreviation.clone();
                        if text.starts_with("UTC") && text.len() == 6 {
                            text.push_str(":00");
                        }
                        result.extend_from_slice(text.as_bytes());
                    }
                }
                _ => {}
            }
        }
        if !used {
            result.extend(std::iter::repeat_n(c, repeat));
        }
        i += repeat;
    }
    String::from_utf8_lossy(&result).into_owned()
}

// Marks where separators go in a run of ASCII integer digits.
fn grouped(integer: &str, sizes: &LocaleData) -> String {
    let mut result = integer.to_owned();
    let mut i = integer.len() as i64 - sizes.group_least;
    if i >= sizes.group_top {
        result.insert(i as usize, ',');
        loop {
            i -= sizes.group_higher;
            if i <= 0 {
                break;
            }
            result.insert(i as usize, ',');
        }
    }
    result
}

// ASCII digits and ',' marks in the locale's digits and separator.
fn localized_number(text: &str, numeric: &LocaleData) -> String {
    let mut result = String::with_capacity(text.len());
    for c in text.chars() {
        if c == ',' {
            result.push_str(&numeric.group);
        } else if numeric.zero != '0' && c.is_ascii_digit() {
            result.push(char::from_u32(numeric.zero as u32 + (c as u32 - '0' as u32)).unwrap_or(c));
        } else {
            result.push(c);
        }
    }
    result
}

#[cfg(test)]
mod tests;

// Tests that change the system locale or its preferences, one at a time.
#[cfg(test)]
pub(crate) static SYSTEM_TEST_LOCK: Mutex<()> = Mutex::new(());
