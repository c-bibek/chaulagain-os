// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The session's languages and region: what is kept, what is handed on,
//! the notice a new primary language posts, and the locales generated for
//! it.

mod support;

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use danphe_base::EventLoop;
use danphe_base::settings_file::SettingsFile;
use danphe_services::bus::PendingCall;
use danphe_services::language::{Generated, Language, Variables, system_region};
use zbus::interface;
use zbus::zvariant::OwnedValue;

use support::*;

struct Notifications {
    count: Arc<Mutex<u32>>,
}

#[interface(name = "org.freedesktop.Notifications")]
impl Notifications {
    #[allow(clippy::too_many_arguments)]
    #[zbus(name = "Notify")]
    fn notify(
        &self,
        app_name: String,
        replaces_id: u32,
        app_icon: String,
        summary: String,
        body: String,
        actions: Vec<String>,
        hints: HashMap<String, OwnedValue>,
        expire_timeout: i32,
    ) -> u32 {
        let _ = (app_name, replaces_id, app_icon, summary, body, actions, hints, expire_timeout);
        let mut count = self.count.lock().unwrap();
        *count += 1;
        *count
    }
}

fn settings_in(directory: &tempfile::TempDir) -> danphe_services::settings::Settings {
    let path = directory.path().join("services.conf").to_string_lossy().into_owned();
    let settings = danphe_services::settings::open(&path);
    settings.set_string("Language/language", "en_US");
    settings.sync();
    settings
}

fn codes(list: &[&str]) -> Vec<String> {
    list.iter().map(|code| code.to_string()).collect()
}

#[test]
fn notifications_only_for_primary_changes() {
    let _guard = serial();
    let directory = tempfile::tempdir().unwrap();
    let Some(bus) = TestBus::start(directory.path()) else {
        eprintln!("skipped: no dbus-daemon to run a bus");
        return;
    };
    let count = Arc::new(Mutex::new(0));
    let fakes = bus.connect();
    fakes.object_server().at("/org/freedesktop/Notifications", Notifications { count: count.clone() }).unwrap();
    fakes.request_name("org.freedesktop.Notifications").unwrap();
    let event_loop = EventLoop::new().unwrap();
    let session = bus.services(&event_loop);
    let settings = settings_in(&directory);
    let font_configs = Rc::new(RefCell::new(0));
    let counter = font_configs.clone();
    let language = Language::new(settings, Some(session), Some(Box::new(move || *counter.borrow_mut() += 1)));
    let notices = || *count.lock().unwrap();
    let wait = |milliseconds| settle(&event_loop, Duration::from_millis(milliseconds));

    language.set_preferred_languages(&codes(&["en_US", "ja_JP", "de_DE"]), true);
    wait(30);
    assert_eq!(notices(), 0);
    assert_eq!(*font_configs.borrow(), 1);

    language.set_preferred_languages(&codes(&["en_US", "de_DE", "ja_JP"]), true);
    wait(30);
    assert_eq!(notices(), 0);
    assert_eq!(language.preferred_languages(), ["en_US", "de_DE", "ja_JP"]);

    language.set_preferred_languages(&codes(&["ja_JP", "en_US", "de_DE"]), true);
    assert!(wait_for(&event_loop, || notices() == 1));
    assert_eq!(language.language_code(), "ja_JP");

    language.set_preferred_languages(&codes(&["ja_JP", "de_DE"]), true);
    wait(30);
    assert_eq!(notices(), 1);

    language.set_preferred_languages(&codes(&["de_DE"]), true);
    assert!(wait_for(&event_loop, || notices() == 2));

    language.set_preferred_languages(&codes(&["de_DE"]), true);
    wait(30);
    assert_eq!(notices(), 2);

    // A program that relabels itself, such as the installer, asks for no notice.
    language.set_preferred_languages(&codes(&["fr_FR"]), false);
    wait(30);
    assert_eq!(notices(), 2);
    assert_eq!(language.language_code(), "fr_FR");
    language.set_preferred_languages(&codes(&["de_DE"]), true);
    assert!(wait_for(&event_loop, || notices() == 3));

    // Kept where the session reads it.
    let saved = SettingsFile::new(directory.path().join("services.conf").to_string_lossy().into_owned());
    assert_eq!(saved.string_value("Language/language", ""), "de_DE");
    assert_eq!(saved.string_list_value("Language/preferredLanguages", &[]), ["de_DE"]);
}

#[test]
fn a_missing_locale_is_generated_then_published_again() {
    let _guard = serial();
    let _event_loop = EventLoop::new().unwrap();
    let directory = tempfile::tempdir().unwrap();
    let language = Language::new(settings_in(&directory), None, None);
    let published = Rc::new(RefCell::new(0));
    let counter = published.clone();
    language.set_apply_environment(move |_| *counter.borrow_mut() += 1);
    let requested = Rc::new(RefCell::new(Vec::new()));
    let finish: Rc<RefCell<Option<Generated>>> = Rc::new(RefCell::new(None));
    let (asked, slot) = (requested.clone(), finish.clone());
    language.set_generate_locale(move |locale, done| {
        asked.borrow_mut().push(locale.to_owned());
        *slot.borrow_mut() = Some(done);
        PendingCall::default()
    });

    // Kalaallisut: a locale no test system has generated.
    language.set_preferred_languages(&codes(&["kl_GL", "en_US"]), true);
    assert_eq!(*published.borrow(), 1);
    assert_eq!(*requested.borrow(), ["kl_GL.UTF-8"]);

    let done = finish.borrow().clone().unwrap();
    done(false);
    assert_eq!(*published.borrow(), 1);
    done(true);
    assert_eq!(*published.borrow(), 2);
}

#[test]
fn the_region_is_stored_and_published() {
    let _guard = serial();
    let _event_loop = EventLoop::new().unwrap();
    let directory = tempfile::tempdir().unwrap();
    let language = Language::new(settings_in(&directory), None, None);
    let published: Rc<RefCell<Vec<Variables>>> = Rc::new(RefCell::new(Vec::new()));
    let list = published.clone();
    language.set_apply_environment(move |variables| list.borrow_mut().push(variables.clone()));
    let login: Rc<RefCell<Vec<Variables>>> = Rc::new(RefCell::new(Vec::new()));
    let list = login.clone();
    language.set_update_login_language(move |variables| list.borrow_mut().push(variables.clone()));
    let requested = Rc::new(RefCell::new(Vec::new()));
    let asked = requested.clone();
    language.set_generate_locale(move |locale, _| {
        asked.borrow_mut().push(locale.to_owned());
        PendingCall::default()
    });

    assert_eq!(language.region(), system_region());
    language.set_region("sg");
    assert_eq!(language.region(), "SG");
    assert_eq!(published.borrow().len(), 1);
    assert_eq!(login.borrow().len(), 1);
    assert_eq!(login.borrow().last(), published.borrow().last());
    if danphe_core_common::language::is_available(b"en_SG.UTF-8") {
        assert_eq!(published.borrow().last().unwrap()["LC_TIME"], "en_SG.UTF-8");
    }
    let path = directory.path().join("services.conf").to_string_lossy().into_owned();
    assert_eq!(SettingsFile::new(path.as_str()).string_value("Region/region", ""), "SG");

    // Not a region, or no change: nothing happens.
    language.set_region("Singapore");
    language.set_region("SG");
    language.set_first_weekday(9);
    language.set_measurement_system("imperial");
    assert_eq!(published.borrow().len(), 1);

    language.set_first_weekday(1);
    language.set_measurement_system("uk");
    language.set_temperature_unit("fahrenheit");
    language.set_twenty_four_hour(2);
    assert_eq!(published.borrow().len(), 5);
    let expected: Variables = [("firstWeekday", "1"), ("measurement", "uk"), ("region", "SG"), ("temperature", "fahrenheit"), ("twentyFourHour", "true")]
        .into_iter()
        .map(|(key, value)| (key.to_owned(), value.to_owned()))
        .collect();
    assert_eq!(language.regional_preferences(), expected);
    // As every program reads the preferences back.
    let saved = SettingsFile::new(path.as_str());
    assert_eq!(saved.string_value("Region/twentyFourHour", ""), "true");
    assert_eq!(saved.string_value("Region/measurement", ""), "uk");

    language.set_twenty_four_hour(1);
    assert_eq!(language.regional_preferences()["twentyFourHour"], "false");
    language.set_twenty_four_hour(0);
    language.set_first_weekday(0);
    language.set_region("");
    assert_eq!(language.region(), system_region());
    let expected: Variables =
        [("measurement", "uk"), ("temperature", "fahrenheit")].into_iter().map(|(key, value)| (key.to_owned(), value.to_owned())).collect();
    assert_eq!(language.regional_preferences(), expected);

    // Greenland has no English locale: Kalaallisut's is generated, after
    // the primary language's when this system lacks that too. Which
    // locales can be generated comes from the list the locales package
    // installs; without it there is nothing to check.
    if !std::path::Path::new("/usr/share/i18n/SUPPORTED").exists() {
        eprintln!("skipped the Greenland check: /usr/share/i18n/SUPPORTED is not installed");
        return;
    }
    requested.borrow_mut().clear();
    language.set_region("GL");
    let expected: Vec<String> = [danphe_core_common::language::locale_for(&language.language_code()), "kl_GL.UTF-8".to_owned()]
        .into_iter()
        .filter(|locale| !danphe_core_common::language::is_available(locale.as_bytes()))
        .collect();
    // A system with every locale built (locales-all) has nothing to generate.
    if danphe_core_common::language::is_available(b"kl_GL.UTF-8") {
        eprintln!("kl_GL.UTF-8 is already available here; only checking that nothing it has is generated again");
    } else {
        assert_eq!(expected.last().map(String::as_str), Some("kl_GL.UTF-8"));
    }
    assert_eq!(*requested.borrow(), expected);
}

#[test]
fn names_locales_as_the_session_does() {
    assert_eq!(Language::locale_name("ja_JP"), "ja_JP");
    assert_eq!(Language::locale_name("zh_CN"), "zh_CN");
    assert_eq!(Language::locale_name("zh_TW"), "zh_TW");
    assert_eq!(Language::locale_name("en"), "en_US");
    assert_eq!(Language::locale_name("de"), "de_DE");
}
