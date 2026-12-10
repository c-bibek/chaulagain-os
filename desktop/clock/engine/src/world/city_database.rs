// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The cities of the system's time zone database, one per zone of
//! zone.tab, named in a language through ICU's exemplar city names.

use std::cell::RefCell;
use std::ffi::{CString, c_char, c_void};
use std::rc::Rc;

use danphe_base::locale::Locale;

use super::tzdb;

#[allow(non_snake_case, dead_code)]
mod ffi {
    use std::ffi::{c_char, c_void};
    include!(concat!(env!("OUT_DIR"), "/icu_functions.rs"));
}

// ICU's UCharCategory and UResType, as its headers number them.
const U_NON_SPACING_MARK: i8 = 6;
const URES_STRING: i32 = 0;
const U_FOLD_CASE_DEFAULT: u32 = 0;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct City {
    /// The IANA zone, such as "Asia/Singapore".
    pub zone_id: String,
    /// In the language the database was read in: "Ho Chi Minh City".
    pub name: String,
    /// ISO 3166, such as "VN".
    pub country_code: String,
    pub country: String,
    /// Degrees, north and east positive; both 0 for a zone without a place.
    pub latitude: f64,
    pub longitude: f64,
    pub has_location: bool,
}

struct Entry {
    name: String,
    id: String,
    country: String,
}

pub struct CityDatabase {
    language: String,
    cities: Vec<Rc<City>>,
    // folded() forms, by index into cities.
    folded: Vec<Entry>,
    // Zones outside the table that were asked for.
    extra: RefCell<Vec<Rc<City>>>,
}

fn failed(status: i32) -> bool {
    status > 0
}

fn utf16(text: &str) -> Vec<u16> {
    text.encode_utf16().collect()
}

// Calls `call` with a buffer, once more with a larger one when it says the
// text did not fit.
fn utf16_result(call: impl Fn(*mut u16, i32, &mut i32) -> i32) -> Option<String> {
    let mut capacity = 256usize;
    loop {
        let mut buffer = vec![0u16; capacity];
        let mut status = 0;
        let length = call(buffer.as_mut_ptr(), capacity as i32, &mut status);
        // U_BUFFER_OVERFLOW_ERROR
        if status == 15 && (length as usize) >= capacity {
            capacity = length as usize + 1;
            continue;
        }
        if failed(status) {
            return None;
        }
        return Some(String::from_utf16_lossy(&buffer[..(length as usize).min(capacity)]));
    }
}

// A resource bundle, closed when it goes.
struct Resource(*mut c_void);

impl Resource {
    fn open(package: &str, id: &str) -> Option<Resource> {
        let (package, id) = (CString::new(package).ok()?, CString::new(id).ok()?);
        let mut status = 0;
        // SAFETY: terminated strings.
        let bundle = unsafe { ffi::ures_open(package.as_ptr(), id.as_ptr(), &mut status) };
        let resource = (!bundle.is_null()).then_some(Resource(bundle));
        if failed(status) { None } else { resource }
    }

    // A nested resource, inherited from parent locales as CLDR does.
    fn find(&self, key: &str) -> Option<Resource> {
        let key = CString::new(key).ok()?;
        let mut status = 0;
        // SAFETY: a live bundle and a terminated key; a fresh child is
        // returned, ours to close.
        let child = unsafe { ffi::ures_getByKeyWithFallback(self.0, key.as_ptr(), std::ptr::null_mut(), &mut status) };
        let resource = (!child.is_null()).then_some(Resource(child));
        if failed(status) { None } else { resource }
    }

    fn string(&self) -> Option<String> {
        // SAFETY: a live bundle; the string stays with it.
        unsafe {
            if ffi::ures_getType(self.0) != URES_STRING {
                return None;
            }
            let (mut length, mut status) = (0, 0);
            let text = ffi::ures_getString(self.0, &mut length, &mut status);
            if failed(status) || text.is_null() {
                return None;
            }
            Some(String::from_utf16_lossy(std::slice::from_raw_parts(text, length.max(0) as usize)))
        }
    }
}

impl Drop for Resource {
    fn drop(&mut self) {
        // SAFETY: opened by ICU, closed once.
        unsafe { ffi::ures_close(self.0) };
    }
}

/// The time zone names of a language: what ICU's TimeZoneNames gives as a
/// zone's exemplar location, from the CLDR zone strings of the language
/// and its parents, keyed by the zone id as given.
struct ZoneNames {
    strings: Option<Resource>,
}

impl ZoneNames {
    fn new(language: &str) -> ZoneNames {
        let package = format!("{}-zone", ffi::DATA_NAME);
        let strings = Resource::open(&package, language).and_then(|bundle| bundle.find("zoneStrings"));
        ZoneNames { strings }
    }

    fn exemplar_location(&self, zone_id: &str) -> Option<String> {
        let key = zone_id.replace('/', ":");
        let name = self.strings.as_ref()?.find(&key)?.find("ec")?.string()?;
        // CLDR's no-inheritance marker stands for no name.
        (name != "\u{2205}\u{2205}\u{2205}" && !name.is_empty()).then_some(name)
    }
}

fn display_country(code: &str, language: &str) -> String {
    let (Ok(id), Ok(display)) = (CString::new(format!("_{code}")), CString::new(language)) else {
        return String::new();
    };
    utf16_result(|buffer, capacity, status| {
        // SAFETY: terminated ids and a buffer of the capacity given.
        unsafe { ffi::uloc_getDisplayCountry(id.as_ptr(), display.as_ptr() as *const c_char, buffer, capacity, status) }
    })
    .unwrap_or_default()
}

thread_local! {
    static SYSTEM: RefCell<Option<Rc<CityDatabase>>> = const { RefCell::new(None) };
}

impl CityDatabase {
    /// The zones of the system, named in the session's language.
    pub fn system() -> Rc<CityDatabase> {
        SYSTEM.with(|system| {
            system
                .borrow_mut()
                .get_or_insert_with(|| {
                    let mut language = Locale::system().name();
                    if language.is_empty() || language == "C" || language == "POSIX" {
                        language = "en".into();
                    }
                    let table = if std::fs::File::open("/usr/share/zoneinfo/zone.tab").is_ok() {
                        "/usr/share/zoneinfo/zone.tab"
                    } else {
                        "/usr/share/zoneinfo/zone1970.tab"
                    };
                    let text = std::fs::read(table).map(|bytes| String::from_utf8_lossy(&bytes).into_owned());
                    Rc::new(CityDatabase::new(&text.unwrap_or_default(), &language))
                })
                .clone()
        })
    }

    /// `zone_tab` in zone.tab's format (zone1970.tab's lists of country
    /// codes are taken by their first code); `language` an ICU locale id,
    /// such as "de" or "zh_Hans".
    pub fn new(zone_tab: &str, language: &str) -> CityDatabase {
        let names = ZoneNames::new(language);
        let mut database =
            CityDatabase { language: language.to_owned(), cities: Vec::new(), folded: Vec::new(), extra: RefCell::new(Vec::new()) };
        let mut cities = Vec::new();
        for line in zone_tab.split('\n') {
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let parts: Vec<&str> = line.split('\t').collect();
            if parts.len() < 3 || !tzdb::is_known(parts[2]) {
                continue;
            }
            let code = parts[0].split(',').next().unwrap_or_default();
            let mut city = database.make(parts[2], code);
            let coordinate = parts[1];
            if let Some(split) = coordinate.get(1..).and_then(|rest| rest.find(['+', '-'])).map(|at| at + 1) {
                city.latitude = Self::iso6709_degrees(&coordinate[..split], 2);
                city.longitude = Self::iso6709_degrees(&coordinate[split..], 3);
                city.has_location = true;
            }
            if let Some(exemplar) = names.exemplar_location(&city.zone_id) {
                city.name = exemplar;
            }
            cities.push(city);
        }
        cities.sort_by(|a: &City, b: &City| a.zone_id.cmp(&b.zone_id));
        database.folded = cities
            .iter()
            .map(|city| Entry { name: Self::folded(&city.name), id: Self::folded(&city.zone_id), country: Self::folded(&city.country) })
            .collect();
        database.cities = cities.into_iter().map(Rc::new).collect();
        database
    }

    pub fn cities(&self) -> &[Rc<City>] {
        &self.cities
    }

    pub fn language(&self) -> &str {
        &self.language
    }

    fn make(&self, zone_id: &str, country_code: &str) -> City {
        let mut city = City {
            zone_id: zone_id.to_owned(),
            name: Self::name_from_zone_id(zone_id),
            country_code: country_code.to_owned(),
            ..City::default()
        };
        if !country_code.is_empty() {
            city.country = display_country(country_code, &self.language);
            if city.country.is_empty() {
                city.country = Locale::territory_name(country_code);
            }
        }
        city
    }

    /// A zone the table does not list but the time zone database knows,
    /// such as "Etc/UTC", is named from its id; nothing only for unknown
    /// ones.
    pub fn find(&self, zone_id: &str) -> Option<Rc<City>> {
        if let Ok(index) = self.cities.binary_search_by(|city| city.zone_id.as_str().cmp(zone_id)) {
            return Some(self.cities[index].clone());
        }
        if let Some(city) = self.extra.borrow().iter().find(|city| city.zone_id == zone_id) {
            return Some(city.clone());
        }
        if zone_id.is_empty() || !tzdb::is_known(zone_id) {
            return None;
        }
        let city = Rc::new(self.make(zone_id, ""));
        self.extra.borrow_mut().push(city.clone());
        Some(city)
    }

    /// Cities whose name, zone id or country matches the text, case and
    /// accents ignored: names starting with it first, then ids, then names
    /// containing it, then countries; alphabetical within each.
    pub fn search(&self, text: &str, limit: usize) -> Vec<Rc<City>> {
        let folded = Self::folded(text);
        let needle = folded.trim_matches(' ');
        if needle.is_empty() {
            return Vec::new();
        }
        let slash = format!("/{needle}");
        let mut matches: Vec<(i32, usize)> = Vec::new();
        for (i, entry) in self.folded.iter().enumerate() {
            let rank = if entry.name.starts_with(needle) {
                0
            } else if entry.id.contains(&slash) {
                1
            } else if entry.name.contains(needle) {
                2
            } else if entry.country.starts_with(needle) || Self::folded(&self.cities[i].country_code) == needle {
                3
            } else if entry.country.contains(needle) {
                4
            } else {
                continue;
            };
            matches.push((rank, i));
        }
        matches.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| self.folded[a.1].name.as_bytes().cmp(self.folded[b.1].name.as_bytes())));
        matches.into_iter().take(limit).map(|(_, index)| self.cities[index].clone()).collect()
    }

    /// The zone this machine is set to.
    pub fn local_zone_id() -> String {
        if let Ok(target) = std::fs::read_link("/etc/localtime") {
            let path = target.to_string_lossy();
            if let Some(at) = path.find("zoneinfo/") {
                let id = &path[at + 9..];
                if tzdb::is_known(id) {
                    return id.to_owned();
                }
            }
        }
        // As the C++ library finds the current zone without the link: the
        // name in /etc/timezone.
        if let Ok(text) = std::fs::read_to_string("/etc/timezone") {
            let id = text.trim();
            if tzdb::is_known(id) {
                return id.to_owned();
            }
        }
        "Etc/UTC".into()
    }

    /// Lower case, accents and other combining marks removed: "São Paulo"
    /// reads "sao paulo".
    pub fn folded(text: &str) -> String {
        let source = utf16(text);
        let decomposed = (|| {
            let mut status = 0;
            // SAFETY: ICU's own instance, never freed.
            let nfd = unsafe { ffi::unorm2_getNFDInstance(&mut status) };
            if failed(status) || nfd.is_null() {
                return None;
            }
            let mut capacity = source.len() * 4 + 16;
            loop {
                let mut out = vec![0u16; capacity];
                let mut status = 0;
                // SAFETY: a buffer of the capacity given.
                let length = unsafe {
                    ffi::unorm2_normalize(nfd, source.as_ptr(), source.len() as i32, out.as_mut_ptr(), capacity as i32, &mut status)
                };
                if status == 15 && length as usize >= capacity {
                    capacity = length as usize + 1;
                    continue;
                }
                if failed(status) {
                    return None;
                }
                out.truncate(length as usize);
                return Some(out);
            }
        })()
        .unwrap_or_else(|| source.clone());

        let mut result: Vec<u16> = Vec::with_capacity(decomposed.len());
        for c in char::decode_utf16(decomposed.iter().copied()) {
            let c = c.unwrap_or('\u{FFFD}');
            // SAFETY: a plain lookup of a code point.
            if unsafe { ffi::u_charType(c as i32) } == U_NON_SPACING_MARK {
                continue;
            }
            // Letters with a stroke have no decomposition.
            let replaced = match c {
                '_' => ' ',
                'ø' | 'Ø' => 'o',
                'ł' | 'Ł' => 'l',
                'đ' | 'Đ' => 'd',
                other => other,
            };
            let mut units = [0u16; 2];
            result.extend_from_slice(replaced.encode_utf16(&mut units));
        }
        let folded = utf16_result(|buffer, capacity, status| {
            // SAFETY: the source slice and a buffer of the capacity given.
            unsafe { ffi::u_strFoldCase(buffer, capacity, result.as_ptr(), result.len() as i32, U_FOLD_CASE_DEFAULT, status) }
        });
        folded.unwrap_or_else(|| String::from_utf16_lossy(&result))
    }

    /// "America/Argentina/Buenos_Aires" reads "Buenos Aires".
    pub fn name_from_zone_id(zone_id: &str) -> String {
        let city = match zone_id.rfind('/') {
            Some(slash) => &zone_id[slash + 1..],
            None => zone_id,
        };
        city.replace('_', " ")
    }

    /// One ISO 6709 coordinate of zone.tab, "+0117" or "-0583506":
    /// `degree_digits` is 2 for a latitude and 3 for a longitude.
    pub fn iso6709_degrees(text: &str, degree_digits: usize) -> f64 {
        let bytes = text.as_bytes();
        if bytes.is_empty() || (bytes[0] != b'+' && bytes[0] != b'-') {
            return 0.0;
        }
        let digits = bytes.len() - 1;
        if digits != degree_digits + 2 && digits != degree_digits + 4 {
            return 0.0;
        }
        let field = |at: usize, length: usize| {
            let mut value = 0i32;
            for &c in &bytes[at..at + length] {
                value = value * 10 + if c.is_ascii_digit() { (c - b'0') as i32 } else { 0 };
            }
            value
        };
        let minutes = field(1 + degree_digits, 2) as f64;
        let seconds = if digits == degree_digits + 4 { field(3 + degree_digits, 2) as f64 } else { 0.0 };
        let degrees = field(1, degree_digits) as f64 + minutes / 60.0 + seconds / 3600.0;
        if bytes[0] == b'-' { -degrees } else { degrees }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ZONE_TAB: &str = "# comment\n\
        SG\t+0117+10351\tAsia/Singapore\n\
        BR\t-2332-04637\tAmerica/Sao_Paulo\tS & SE Brazil\n\
        AT\t+4813+01620\tEurope/Vienna\n\
        VN\t+1045+10640\tAsia/Ho_Chi_Minh\n\
        US\t+404251-0740023\tAmerica/New_York\tEastern (most areas)\n\
        US\t+340308-1181434\tAmerica/Los_Angeles\tPacific\n\
        CH,DE,LI\t+4723+00832\tEurope/Zurich\n\
        XX\t+0000+00000\tNowhere/Atlantis\n";

    fn ids(cities: &[Rc<City>]) -> Vec<String> {
        cities.iter().map(|city| city.zone_id.clone()).collect()
    }

    // CityDatabase.ReadsTheTable
    #[test]
    fn reads_the_table() {
        let database = CityDatabase::new(ZONE_TAB, "en");
        // The unknown zone is left out.
        assert_eq!(database.cities().len(), 7);
        let singapore = database.find("Asia/Singapore").unwrap();
        assert_eq!(singapore.name, "Singapore");
        assert_eq!(singapore.country_code, "SG");
        assert_eq!(singapore.country, "Singapore");
        assert!(singapore.has_location);
        assert!((singapore.latitude - (1.0 + 17.0 / 60.0)).abs() < 1e-9);
        assert!((singapore.longitude - (103.0 + 51.0 / 60.0)).abs() < 1e-9);
        let new_york = database.find("America/New_York").unwrap();
        assert_eq!(new_york.name, "New York");
        assert!((new_york.latitude - (40.0 + 42.0 / 60.0 + 51.0 / 3600.0)).abs() < 1e-9);
        assert!((new_york.longitude + (74.0 + 0.0 / 60.0 + 23.0 / 3600.0)).abs() < 1e-9);
        assert_eq!(database.find("Europe/Zurich").unwrap().country_code, "CH");
        assert_eq!(database.find("America/Sao_Paulo").unwrap().name, "Sao Paulo");
    }

    // CityDatabase.FindsZonesOutsideTheTable
    #[test]
    fn finds_zones_outside_the_table() {
        let database = CityDatabase::new(ZONE_TAB, "en");
        let utc = database.find("Etc/UTC").unwrap();
        assert_eq!(utc.name, "UTC");
        assert!(!utc.has_location);
        assert!(Rc::ptr_eq(&database.find("Etc/UTC").unwrap(), &utc));
        assert!(database.find("Nowhere/Atlantis").is_none());
        assert!(database.find("").is_none());
    }

    // CityDatabase.NamesInTheLanguage
    #[test]
    fn names_in_the_language() {
        let database = CityDatabase::new(ZONE_TAB, "de");
        assert_eq!(database.find("Europe/Vienna").unwrap().name, "Wien");
        assert_eq!(database.find("Europe/Vienna").unwrap().country, "Österreich");
    }

    // CityDatabase.SearchIgnoresCaseAndAccents
    #[test]
    fn search_ignores_case_and_accents() {
        let database = CityDatabase::new(ZONE_TAB, "en");
        assert_eq!(ids(&database.search("sao paulo", 50)), vec!["America/Sao_Paulo"]);
        assert_eq!(ids(&database.search("SÃO", 50)), vec!["America/Sao_Paulo"]);
        assert_eq!(ids(&database.search("  vienna ", 50)), vec!["Europe/Vienna"]);
        assert!(database.search("", 50).is_empty());
        assert!(database.search("   ", 50).is_empty());
        let german = CityDatabase::new(ZONE_TAB, "de");
        assert_eq!(ids(&german.search("osterreich", 50)), vec!["Europe/Vienna"]);
        assert_eq!(german.find("Europe/Zurich").unwrap().name, "Z\u{fc}rich");
        assert_eq!(ids(&german.search("zurich", 50)), vec!["Europe/Zurich"]);
        // The zone id still finds it in another language.
        assert_eq!(ids(&german.search("vienna", 50)), vec!["Europe/Vienna"]);
    }

    // CityDatabase.SearchRanksNamesBeforeCountries
    #[test]
    fn search_ranks_names_before_countries() {
        let database = CityDatabase::new(ZONE_TAB, "en");
        // Both US cities by country, Ho Chi Minh by a word inside its name.
        assert_eq!(ids(&database.search("united states", 50)), vec!["America/Los_Angeles", "America/New_York"]);
        let us = ids(&database.search("us", 50));
        assert!(us.len() >= 2);
        assert_eq!(us[0], "America/Los_Angeles");
        assert_eq!(us[1], "America/New_York");
        assert_eq!(ids(&database.search("minh", 50)), vec!["Asia/Ho_Chi_Minh"]);
        // Vienna by its name before Ho Chi Minh by its country.
        assert_eq!(ids(&database.search("vi", 50)), vec!["Europe/Vienna", "Asia/Ho_Chi_Minh"]);
        assert_eq!(database.search("a", 2).len(), 2);
    }

    // CityDatabase.Folded
    #[test]
    fn folded() {
        assert_eq!(CityDatabase::folded("São Paulo"), "sao paulo");
        assert_eq!(CityDatabase::folded("Zürich"), "zurich");
        assert_eq!(CityDatabase::folded("Łódź"), "lodz");
        assert_eq!(CityDatabase::folded("Los_Angeles"), "los angeles");
    }

    // CityDatabase.NameFromZoneId
    #[test]
    fn name_from_zone_id() {
        assert_eq!(CityDatabase::name_from_zone_id("America/Argentina/Buenos_Aires"), "Buenos Aires");
        assert_eq!(CityDatabase::name_from_zone_id("UTC"), "UTC");
    }

    // CityDatabase.SystemDatabase
    #[test]
    fn system_database() {
        let database = CityDatabase::system();
        assert!(database.cities().len() > 300);
        assert!(database.find("Asia/Tokyo").is_some());
        assert!(database.find(&CityDatabase::local_zone_id()).is_some());
    }
}
