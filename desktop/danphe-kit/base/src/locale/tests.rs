// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

use super::*;

// Reference results for these locales, keyed "<function>.<form>.<argument>"
// as the C++ test has them.
const REFERENCE: &[(&str, &str, &str)] = &[
    ("C", "name", "C"),
    ("C", "dateFormat.long", "dddd, d MMMM yyyy"),
    ("C", "dateFormat.short", "d MMM yyyy"),
    ("C", "timeFormat.long", "HH:mm:ss t"),
    ("C", "timeFormat.short", "HH:mm:ss"),
    ("C", "monthName.long.10", "October"),
    ("C", "monthName.short.10", "Oct"),
    ("C", "standaloneMonthName.long.10", "October"),
    ("C", "standaloneMonthName.narrow.10", "O"),
    ("C", "dayName.long.3", "Wednesday"),
    ("C", "dayName.short.3", "Wed"),
    ("C", "standaloneDayName.narrow.3", "W"),
    ("C", "amText", "AM"),
    ("C", "pmText", "PM"),
    ("C", "firstDayOfWeek", "1"),
    ("C", "weekdays", "1,2,3,4,5"),
    ("C", "decimalPoint", "."),
    ("C", "groupSeparator", ","),
    ("C", "zeroDigit", "0"),
    ("C", "double.1234567.8910000001.2", "1234567.89"),
    ("C", "double.-0.040000000000000001.1", "-0.0"),
    ("C", "double.2.5.0", "3"),
    ("C", "double.0.125.2", "0.13"),
    ("C", "double.999.95000000000005.1", "1000.0"),
    ("C", "int.1234567", "1234567"),
    ("C", "int.-7", "-7"),
    ("C", "dataSize.iec.0", "0 bytes"),
    ("C", "dataSize.iec.1536", "1.50 KiB"),
    ("C", "dataSize.si.123456789", "123.46 MB"),
    ("C", "dataSize.trad.1048575", "1024.00 kB"),
    ("C", "date.long.2026-10-14", "Wednesday, 14 October 2026"),
    ("C", "date.short.2026-01-03", "3 Jan 2026"),
    ("C", "time.short.16:00:00.000", "16:00:00"),
    ("C", "time.short.00:00:00.000", "00:00:00"),
    ("C", "dateTime.short.2026-10-03T14:21:00Z", "3 Oct 2026 14:21:00"),
    ("C", "dateFmt.ddd.2026-10-14", "Wed"),
    ("C", "dateFmt.dddd, d MMMM yyyy.2026-10-14", "Wednesday, 14 October 2026"),
    ("C", "timeFmt.h:mm AP.13:05:07.042", "1:05 PM"),
    ("C", "timeFmt.h:mm ap.13:05:07.042", "1:05 pm"),
    ("C", "timeFmt.h:mm aP.00:05:09.000", "12:05 AM"),
    ("C", "timeFmt.hap.12:00:00.000", "12pm"),
    ("C", "timeFmt.h:mm:ss z.13:05:07.042", "13:05:07 042"),
    ("C", "timeFmt.h:mm:ss z.00:00:00.000", "0:00:00 0"),
    ("C", "timeFmt.hh:mm:ss.zzz.23:59:59.999", "23:59:59.999"),
    ("C", "timeFmt.HH 'h' mm.09:30:00.000", "09 h 30"),
    ("C", "dateFmt.'It''s' d.2026-10-14", "It's 14"),
    ("C", "dateFmt.y yyy yyyyy.1999-12-31", "y 99y 1999y"),
    ("C", "dateFmt.yy-M-d.2000-02-29", "00-2-29"),
    ("C", "dateFmt.dd.MM.yyyy.0005-06-07", "07.06.0005"),
    ("en_US", "name", "en_US"),
    ("en_US", "dateFormat.long", "dddd, MMMM d, yyyy"),
    ("en_US", "dateFormat.short", "M/d/yy"),
    ("en_US", "timeFormat.long", "h:mm:ss\u{202f}Ap tttt"),
    ("en_US", "timeFormat.short", "h:mm\u{202f}Ap"),
    ("en_US", "monthName.long.10", "October"),
    ("en_US", "monthName.short.10", "Oct"),
    ("en_US", "standaloneMonthName.long.10", "October"),
    ("en_US", "standaloneMonthName.narrow.10", "O"),
    ("en_US", "dayName.long.3", "Wednesday"),
    ("en_US", "dayName.short.3", "Wed"),
    ("en_US", "standaloneDayName.narrow.3", "W"),
    ("en_US", "amText", "AM"),
    ("en_US", "pmText", "PM"),
    ("en_US", "firstDayOfWeek", "7"),
    ("en_US", "weekdays", "1,2,3,4,5"),
    ("en_US", "decimalPoint", "."),
    ("en_US", "groupSeparator", ","),
    ("en_US", "zeroDigit", "0"),
    ("en_US", "double.1234567.8910000001.2", "1,234,567.89"),
    ("en_US", "double.-0.040000000000000001.1", "-0.0"),
    ("en_US", "double.2.5.0", "3"),
    ("en_US", "double.0.125.2", "0.13"),
    ("en_US", "double.999.95000000000005.1", "1,000.0"),
    ("en_US", "int.1234567", "1,234,567"),
    ("en_US", "int.-7", "-7"),
    ("en_US", "dataSize.iec.0", "0 bytes"),
    ("en_US", "dataSize.iec.1536", "1.50 KiB"),
    ("en_US", "dataSize.si.123456789", "123.46 MB"),
    ("en_US", "dataSize.trad.1048575", "1,024.00 kB"),
    ("en_US", "date.long.2026-10-14", "Wednesday, October 14, 2026"),
    ("en_US", "date.short.2026-01-03", "1/3/26"),
    ("en_US", "time.short.16:00:00.000", "4:00\u{202f}PM"),
    ("en_US", "time.short.00:00:00.000", "12:00\u{202f}AM"),
    ("en_US", "dateTime.short.2026-10-03T14:21:00Z", "10/3/26 2:21\u{202f}PM"),
    ("en_US", "dateFmt.ddd.2026-10-14", "Wed"),
    ("en_US", "dateFmt.dddd, d MMMM yyyy.2026-10-14", "Wednesday, 14 October 2026"),
    ("en_SG", "name", "en_SG"),
    ("en_SG", "dateFormat.long", "dddd, d MMMM yyyy"),
    ("en_SG", "dateFormat.short", "d/M/yy"),
    ("en_SG", "timeFormat.long", "h:mm:ss\u{202f}Ap tttt"),
    ("en_SG", "timeFormat.short", "h:mm\u{202f}Ap"),
    ("en_SG", "monthName.long.10", "October"),
    ("en_SG", "monthName.short.10", "Oct"),
    ("en_SG", "standaloneMonthName.long.10", "October"),
    ("en_SG", "standaloneMonthName.narrow.10", "O"),
    ("en_SG", "dayName.long.3", "Wednesday"),
    ("en_SG", "dayName.short.3", "Wed"),
    ("en_SG", "standaloneDayName.narrow.3", "W"),
    ("en_SG", "amText", "am"),
    ("en_SG", "pmText", "pm"),
    ("en_SG", "firstDayOfWeek", "7"),
    ("en_SG", "weekdays", "1,2,3,4,5"),
    ("en_SG", "decimalPoint", "."),
    ("en_SG", "groupSeparator", ","),
    ("en_SG", "zeroDigit", "0"),
    ("en_SG", "double.1234567.8910000001.2", "1,234,567.89"),
    ("en_SG", "double.-0.040000000000000001.1", "-0.0"),
    ("en_SG", "double.2.5.0", "3"),
    ("en_SG", "double.0.125.2", "0.13"),
    ("en_SG", "double.999.95000000000005.1", "1,000.0"),
    ("en_SG", "int.1234567", "1,234,567"),
    ("en_SG", "int.-7", "-7"),
    ("en_SG", "dataSize.iec.0", "0 bytes"),
    ("en_SG", "dataSize.iec.1536", "1.50 KiB"),
    ("en_SG", "dataSize.si.123456789", "123.46 MB"),
    ("en_SG", "dataSize.trad.1048575", "1,024.00 kB"),
    ("en_SG", "date.long.2026-10-14", "Wednesday, 14 October 2026"),
    ("en_SG", "date.short.2026-01-03", "3/1/26"),
    ("en_SG", "time.short.16:00:00.000", "4:00\u{202f}pm"),
    ("en_SG", "time.short.00:00:00.000", "12:00\u{202f}am"),
    ("en_SG", "dateTime.short.2026-10-03T14:21:00Z", "3/10/26 2:21\u{202f}pm"),
    ("en_SG", "dateFmt.ddd.2026-10-14", "Wed"),
    ("en_SG", "dateFmt.dddd, d MMMM yyyy.2026-10-14", "Wednesday, 14 October 2026"),
    ("en_SG", "timeFmt.h:mm AP.13:05:07.042", "1:05 PM"),
    ("en_SG", "timeFmt.h:mm ap.13:05:07.042", "1:05 pm"),
    ("en_SG", "timeFmt.h:mm aP.00:05:09.000", "12:05 am"),
    ("en_SG", "timeFmt.hap.12:00:00.000", "12pm"),
    ("en_SG", "timeFmt.h:mm:ss z.13:05:07.042", "13:05:07 042"),
    ("en_SG", "timeFmt.h:mm:ss z.00:00:00.000", "0:00:00 0"),
    ("en_SG", "timeFmt.hh:mm:ss.zzz.23:59:59.999", "23:59:59.999"),
    ("en_SG", "timeFmt.HH 'h' mm.09:30:00.000", "09 h 30"),
    ("en_SG", "dateFmt.'It''s' d.2026-10-14", "It's 14"),
    ("en_SG", "dateFmt.y yyy yyyyy.1999-12-31", "y 99y 1999y"),
    ("en_SG", "dateFmt.yy-M-d.2000-02-29", "00-2-29"),
    ("en_SG", "dateFmt.dd.MM.yyyy.0005-06-07", "07.06.0005"),
    ("de_DE", "name", "de_DE"),
    ("de_DE", "dateFormat.long", "dddd, d. MMMM yyyy"),
    ("de_DE", "dateFormat.short", "dd.MM.yy"),
    ("de_DE", "timeFormat.long", "HH:mm:ss tttt"),
    ("de_DE", "timeFormat.short", "HH:mm"),
    ("de_DE", "monthName.long.10", "Oktober"),
    ("de_DE", "monthName.short.10", "Okt."),
    ("de_DE", "standaloneMonthName.long.10", "Oktober"),
    ("de_DE", "standaloneMonthName.narrow.10", "O"),
    ("de_DE", "dayName.long.3", "Mittwoch"),
    ("de_DE", "dayName.short.3", "Mi."),
    ("de_DE", "standaloneDayName.narrow.3", "M"),
    ("de_DE", "amText", "AM"),
    ("de_DE", "pmText", "PM"),
    ("de_DE", "firstDayOfWeek", "1"),
    ("de_DE", "weekdays", "1,2,3,4,5"),
    ("de_DE", "decimalPoint", ","),
    ("de_DE", "groupSeparator", "."),
    ("de_DE", "zeroDigit", "0"),
    ("de_DE", "double.1234567.8910000001.2", "1.234.567,89"),
    ("de_DE", "double.-0.040000000000000001.1", "-0,0"),
    ("de_DE", "double.2.5.0", "3"),
    ("de_DE", "double.0.125.2", "0,13"),
    ("de_DE", "double.999.95000000000005.1", "1.000,0"),
    ("de_DE", "int.1234567", "1.234.567"),
    ("de_DE", "int.-7", "-7"),
    ("de_DE", "dataSize.iec.0", "0 Bytes"),
    ("de_DE", "dataSize.iec.1536", "1,50 KiB"),
    ("de_DE", "dataSize.si.123456789", "123,46 MB"),
    ("de_DE", "dataSize.trad.1048575", "1.024,00 kB"),
    ("de_DE", "date.long.2026-10-14", "Mittwoch, 14. Oktober 2026"),
    ("de_DE", "date.short.2026-01-03", "03.01.26"),
    ("de_DE", "time.short.16:00:00.000", "16:00"),
    ("de_DE", "time.short.00:00:00.000", "00:00"),
    ("de_DE", "dateTime.short.2026-10-03T14:21:00Z", "03.10.26 14:21"),
    ("de_DE", "dateFmt.ddd.2026-10-14", "Mi."),
    ("de_DE", "dateFmt.dddd, d MMMM yyyy.2026-10-14", "Mittwoch, 14 Oktober 2026"),
    ("fr_FR", "name", "fr_FR"),
    ("fr_FR", "dateFormat.long", "dddd d MMMM yyyy"),
    ("fr_FR", "dateFormat.short", "dd/MM/yyyy"),
    ("fr_FR", "timeFormat.long", "HH:mm:ss tttt"),
    ("fr_FR", "timeFormat.short", "HH:mm"),
    ("fr_FR", "monthName.long.10", "octobre"),
    ("fr_FR", "monthName.short.10", "oct."),
    ("fr_FR", "standaloneMonthName.long.10", "octobre"),
    ("fr_FR", "standaloneMonthName.narrow.10", "O"),
    ("fr_FR", "dayName.long.3", "mercredi"),
    ("fr_FR", "dayName.short.3", "mer."),
    ("fr_FR", "standaloneDayName.narrow.3", "M"),
    ("fr_FR", "amText", "AM"),
    ("fr_FR", "pmText", "PM"),
    ("fr_FR", "firstDayOfWeek", "1"),
    ("fr_FR", "weekdays", "1,2,3,4,5"),
    ("fr_FR", "decimalPoint", ","),
    ("fr_FR", "groupSeparator", "\u{202f}"),
    ("fr_FR", "zeroDigit", "0"),
    ("fr_FR", "double.1234567.8910000001.2", "1\u{202f}234\u{202f}567,89"),
    ("fr_FR", "double.-0.040000000000000001.1", "-0,0"),
    ("fr_FR", "double.2.5.0", "3"),
    ("fr_FR", "double.0.125.2", "0,13"),
    ("fr_FR", "double.999.95000000000005.1", "1\u{202f}000,0"),
    ("fr_FR", "int.1234567", "1\u{202f}234\u{202f}567"),
    ("fr_FR", "int.-7", "-7"),
    ("fr_FR", "dataSize.iec.0", "0 octets"),
    ("fr_FR", "dataSize.iec.1536", "1,50 Kio"),
    ("fr_FR", "dataSize.si.123456789", "123,46 Mo"),
    ("fr_FR", "dataSize.trad.1048575", "1\u{202f}024,00 ko"),
    ("fr_FR", "date.long.2026-10-14", "mercredi 14 octobre 2026"),
    ("fr_FR", "date.short.2026-01-03", "03/01/2026"),
    ("fr_FR", "time.short.16:00:00.000", "16:00"),
    ("fr_FR", "time.short.00:00:00.000", "00:00"),
    ("fr_FR", "dateTime.short.2026-10-03T14:21:00Z", "03/10/2026 14:21"),
    ("fr_FR", "dateFmt.ddd.2026-10-14", "mer."),
    ("fr_FR", "dateFmt.dddd, d MMMM yyyy.2026-10-14", "mercredi, 14 octobre 2026"),
];

fn format_type(name: &str) -> FormatType {
    match name {
        "long" => FormatType::Long,
        "short" => FormatType::Short,
        _ => FormatType::Narrow,
    }
}

fn iso_date(text: &str) -> CalendarDate {
    CalendarDate::new(text[0..4].parse().unwrap(), text[5..7].parse().unwrap(), text[8..10].parse().unwrap())
}

fn iso_time(text: &str) -> ClockTime {
    ClockTime::new(
        text[0..2].parse().unwrap(),
        text[3..5].parse().unwrap(),
        text[6..8].parse().unwrap(),
        text[9..12].parse().unwrap(),
    )
}

// The function the key names, applied to the locale.
fn evaluate(locale: &Locale, key: &str) -> String {
    let (function, rest) = key.split_once('.').unwrap_or((key, ""));
    let split = |text: &str| -> (String, String) {
        let (a, b) = text.split_once('.').unwrap_or((text, ""));
        (a.to_owned(), b.to_owned())
    };
    match function {
        "name" => locale.name(),
        "dateFormat" => locale.date_format(format_type(rest)),
        "timeFormat" => locale.time_format(format_type(rest)),
        "amText" => locale.am_text(),
        "pmText" => locale.pm_text(),
        "firstDayOfWeek" => locale.first_day_of_week().to_string(),
        "weekdays" => locale.weekdays().iter().map(|d| d.to_string()).collect::<Vec<_>>().join(","),
        "decimalPoint" => locale.decimal_point(),
        "groupSeparator" => locale.group_separator(),
        "zeroDigit" => locale.zero_digit(),
        "monthName" | "standaloneMonthName" | "dayName" | "standaloneDayName" => {
            let (form, index) = split(rest);
            let number: i32 = index.parse().unwrap();
            match function {
                "monthName" => locale.month_name(number, format_type(&form)),
                "standaloneMonthName" => locale.standalone_month_name(number, format_type(&form)),
                "dayName" => locale.day_name(number, format_type(&form)),
                _ => locale.standalone_day_name(number, format_type(&form)),
            }
        }
        "double" => {
            let last = rest.rfind('.').unwrap();
            locale.to_string_double(rest[..last].parse().unwrap(), rest[last + 1..].parse().unwrap())
        }
        "int" => locale.to_string_int(rest.parse().unwrap()),
        "dataSize" => {
            let (form, bytes) = split(rest);
            let value: i64 = bytes.parse().unwrap();
            match form.as_str() {
                "si" => locale.formatted_data_size(value, 2, DataSizeFormat::Si),
                "trad" => locale.formatted_data_size(value, 2, DataSizeFormat::Traditional),
                _ => locale.formatted_data_size(value, 2, DataSizeFormat::Iec),
            }
        }
        "date" => {
            let (form, date) = split(rest);
            locale.to_string_date(&iso_date(&date), format_type(&form))
        }
        "time" => {
            let (form, time) = split(rest);
            locale.to_string_time(&iso_time(&time), format_type(&form))
        }
        "dateTime" => {
            let (form, value) = split(rest);
            let time = format!("{}.000", &value[11..19]);
            locale.to_string_date_time(&DateTime::utc(iso_date(&value), iso_time(&time)), format_type(&form))
        }
        // The format may hold dots itself; the date or time is the last field.
        "dateFmt" => {
            let last = rest.rfind('.').unwrap();
            locale.format_date(&iso_date(&rest[last + 1..]), &rest[..last])
        }
        "timeFmt" => {
            let last = rest[..rest.len() - 5].rfind('.').unwrap();
            locale.format_time(&iso_time(&rest[last + 1..]), &rest[..last])
        }
        _ => "<unknown key>".to_owned(),
    }
}

#[test]
fn matches_reference_formats() {
    let mut failures = Vec::new();
    for (name, key, value) in REFERENCE {
        let got = evaluate(&Locale::new(name), key);
        if got != *value {
            failures.push(format!("{name} {key}: {got:?} != {value:?}"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn names_with_codeset_and_modifier() {
    assert_eq!(Locale::new("en_SG.UTF-8").name(), "en_SG");
    assert_eq!(Locale::new("de_DE.UTF-8@euro").name(), "de_DE");
    assert_eq!(Locale::new("de").name(), "de_DE");
    assert_eq!(Locale::new("C.UTF-8").name(), "C");
    assert_eq!(Locale::new("POSIX").language(), "C");
}

#[test]
fn day_of_week() {
    assert_eq!(CalendarDate::new(2026, 10, 14).day_of_week(), 3);
    assert_eq!(CalendarDate::new(1970, 1, 1).day_of_week(), 4);
    assert_eq!(CalendarDate::new(2000, 2, 29).day_of_week(), 2);
    assert_eq!(CalendarDate::new(1969, 12, 28).day_of_week(), 7);
    assert!(!CalendarDate::new(2026, 2, 29).is_valid());
    assert!(CalendarDate::new(2000, 2, 29).is_valid());
}

#[test]
fn explicit_c_locale_omits_separators() {
    assert_eq!(Locale::new("C").to_string_int(1234567), "1234567");
    assert_eq!(Locale::new("en_US").to_string_int(1234567), "1,234,567");
}

#[test]
fn compare() {
    let english = Locale::new("en_US");
    assert_eq!(english.compare("almond", "Banana"), Ordering::Less);
    assert_eq!(english.compare("item10", "item2"), Ordering::Less);
    assert_eq!(english.compare("same", "same"), Ordering::Equal);
    // Code point order without a collation.
    assert_eq!(Locale::new("C").compare("almond", "Banana"), Ordering::Greater);
}

#[test]
fn territory_name() {
    assert_eq!(Locale::territory_name("SG"), "Singapore");
    assert_eq!(Locale::territory_name("US"), "United States");
    assert_eq!(Locale::territory_name("CI"), "Côte d’Ivoire");
}

#[test]
fn language_name_starts_with_a_capital() {
    assert_eq!(Locale::language_name("pl_PL", "pl_PL", LanguageNames::Standard), "Polski (Polska)");
    assert_eq!(Locale::language_name("pl", "pl", LanguageNames::Standard), "Polski");
    assert_eq!(Locale::language_name("es_ES", "es_ES", LanguageNames::Standard), "Español (España)");
    assert_eq!(Locale::language_name("cs_CZ", "en_US", LanguageNames::Standard), "Czech (Czechia)");
    assert_eq!(Locale::language_name("zh_Hans", "zh_Hans", LanguageNames::Standard), "中文（简体）");
    assert_eq!(Locale::language_name("zh_Hans", "zh_Hans", LanguageNames::Dialect), "简体中文");
}

fn region(region: &str) -> RegionalPreferences {
    RegionalPreferences { region: region.to_owned(), ..Default::default() }
}

#[test]
fn regional_formats_pair_language_and_region() {
    let japanese = Locale::regional("ja_JP", &region("SG"));
    assert_eq!(japanese.formats_id(), "ja_SG");
    assert_eq!(japanese.territory(), "SG");
    assert_eq!(japanese.name(), "ja_JP");
    assert_eq!(japanese.month_name(10, FormatType::Long), "10\u{6708}");
    assert_eq!(japanese.first_day_of_week(), 7);
    assert_eq!(Locale::regional("en_US", &region("DE")).first_day_of_week(), 1);

    assert_eq!(Locale::regional("zh_TW", &region("SG")).formats_id(), "zh_Hant_SG");
    assert_eq!(Locale::regional("zh_CN", &region("SG")).formats_id(), "zh_SG");
    assert_eq!(Locale::regional("de_DE", &region("")).formats_id(), "de_DE");
    assert_eq!(
        Locale::regional("en_US", &region("GB")).to_string_date(&CalendarDate::new(2026, 10, 14), FormatType::Short),
        "14/10/2026"
    );
}

#[test]
fn regional_choices_override_the_region() {
    let us = Locale::regional("en_US", &region("US"));
    assert!(!us.uses_twenty_four_hour_time());
    assert_eq!(us.measurement_system(), MeasurementSystem::US);
    assert_eq!(us.temperature_unit(), TemperatureUnit::Fahrenheit);
    assert_eq!(us.first_day_of_week(), 7);

    let chosen = Locale::regional(
        "en_US",
        &RegionalPreferences {
            region: "US".to_owned(),
            first_day_of_week: 1,
            twenty_four_hour: Some(true),
            measurement_system: Some(MeasurementSystem::Metric),
            temperature_unit: Some(TemperatureUnit::Celsius),
        },
    );
    assert_eq!(chosen.formats_id(), "en_US@fw=mon;hours=h23;measure=metric;mu=celsius");
    assert_eq!(chosen.first_day_of_week(), 1);
    assert!(chosen.uses_twenty_four_hour_time());
    assert_eq!(chosen.to_string_time(&ClockTime::new(16, 5, 0, 0), FormatType::Short), "16:05");
    assert_eq!(chosen.measurement_system(), MeasurementSystem::Metric);
    assert_eq!(chosen.temperature_unit(), TemperatureUnit::Celsius);
    assert_eq!(chosen.to_string_date(&CalendarDate::new(2026, 10, 14), FormatType::Short), "10/14/26");

    let twelve = Locale::regional("de_DE", &RegionalPreferences { twenty_four_hour: Some(false), ..Default::default() });
    assert!(!twelve.uses_twenty_four_hour_time());
    assert_eq!(Locale::regional("en_GB", &region("")).measurement_system(), MeasurementSystem::UK);
    assert_eq!(
        Locale::regional(
            "en_GB",
            &RegionalPreferences { measurement_system: Some(MeasurementSystem::US), ..Default::default() }
        )
        .measurement_system(),
        MeasurementSystem::US
    );
}

#[test]
fn system_follows_the_preferences() {
    let _serial = SYSTEM_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let before = Locale::system().formats_id();
    Locale::set_system_preferences(Some(RegionalPreferences {
        region: "SG".to_owned(),
        first_day_of_week: 3,
        ..Default::default()
    }));
    Locale::reload_system();
    assert_eq!(Locale::system().territory(), "SG");
    assert_eq!(Locale::system().first_day_of_week(), 3);

    Locale::set_system_preferences(None);
    Locale::reload_system();
    assert_eq!(Locale::system().formats_id(), before);
}

#[test]
fn reads_preferences_from_the_services_settings() {
    let directory = crate::file::TemporaryDirectory::new(std::env::temp_dir(), "region-test-").unwrap();
    let path = directory.path().join("services.conf");
    std::fs::write(
        &path,
        "[Region]\nregion=sg\nfirstWeekday=1\ntwentyFourHour=true\nmeasurement=uk\ntemperature=fahrenheit\n",
    )
    .unwrap();
    let path = path.to_str().unwrap().to_owned();
    let preferences = RegionalPreferences::read(&path);
    assert_eq!(preferences.region, "SG");
    assert_eq!(preferences.first_day_of_week, 1);
    assert_eq!(preferences.twenty_four_hour, Some(true));
    assert_eq!(preferences.measurement_system, Some(MeasurementSystem::UK));
    assert_eq!(preferences.temperature_unit, Some(TemperatureUnit::Fahrenheit));
    std::fs::remove_file(&path).unwrap();
    assert_eq!(RegionalPreferences::read(&path), RegionalPreferences::default());
}
