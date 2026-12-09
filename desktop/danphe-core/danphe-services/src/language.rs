// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The session's languages and region, at /org/danphe/Services/Language:
//! kept in services.conf, handed to the programs the session's bus and
//! systemd start and to the login screen, and taken by this process too.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap};
use std::rc::{Rc, Weak};

use danphe_base::i18n::tr;
use danphe_core_common::language;

use crate::bus::{Bus, PendingCall, Target};
use crate::notification::Notification;
use crate::settings::Settings;

pub const PATH: &str = "/org/danphe/Services/Language";
pub const INTERFACE: &str = "org.danphe.Services.Language";

/// Variables by name.
pub type Variables = BTreeMap<String, String>;

type ApplyEnvironment = Rc<dyn Fn(&Variables)>;
/// What a locale request answers: whether the locale is there now.
pub type Generated = Rc<dyn Fn(bool)>;
type GenerateLocale = Rc<dyn Fn(&str, Generated) -> PendingCall>;

fn remove_duplicates(list: &mut Vec<String>) {
    let mut unique: Vec<String> = Vec::new();
    for entry in list.drain(..) {
        if !unique.contains(&entry) {
            unique.push(entry);
        }
    }
    *list = unique;
}

fn is_region_code(code: &str) -> bool {
    match code.len() {
        2 => code.bytes().all(|c| c.is_ascii_uppercase()),
        3 => code.bytes().all(|c| c.is_ascii_digit()),
        _ => false,
    }
}

// A variable of the system's locale configuration, its codeset left out.
fn system_locale_variable(name: &str) -> String {
    let prefix = format!("{name}=");
    for path in ["/etc/default/locale", "/etc/locale.conf"] {
        let Ok(contents) = std::fs::read(path) else { continue };
        let contents = String::from_utf8_lossy(&contents);
        for line in contents.split('\n') {
            let Some(value) = line.trim().strip_prefix(&prefix) else { continue };
            let mut value = value.to_owned();
            if value.len() >= 2 && (value.starts_with('"') || value.starts_with('\'')) && value.ends_with(&value[..1]) {
                value = value[1..value.len() - 1].to_owned();
            }
            if let Some(codeset) = value.find('.') {
                let end = value[codeset..].find('@').map_or(value.len(), |at| codeset + at);
                value.replace_range(codeset..end, "");
            }
            if !value.is_empty() && value != "C" && value != "POSIX" {
                return value;
            }
        }
    }
    String::new()
}

fn locale_id(name: &str) -> String {
    let id: String = name[..name.find(['.', '@']).unwrap_or(name.len())].replace('-', "_");
    if id.is_empty() || id == "C" || id == "POSIX" { String::new() } else { id }
}

/// The system's region, from its time or else its language locale, such as "SG".
pub fn system_region() -> String {
    for name in ["LC_TIME", "LANG"] {
        let id = locale_id(&system_locale_variable(name));
        if id.is_empty() {
            continue;
        }
        if let Some(locale) = danphe_core_common::icu::Locale::new(&id) {
            if !locale.country.is_empty() {
                return locale.country;
            }
        }
    }
    String::new()
}

/// Gives this process the language variables (an empty value removes one)
/// and sets its locale again; false when nothing differed.
pub fn apply_environment(variables: &Variables) -> bool {
    let differs = variables.iter().any(|(name, value)| {
        let current = std::env::var(name).ok();
        if value.is_empty() { current.is_some() } else { current.as_deref() != Some(value) }
    });
    if !differs {
        return false;
    }
    for (name, value) in variables {
        // SAFETY: on the main thread; other threads only read the
        // environment, and the C library keeps replaced strings alive.
        unsafe {
            if value.is_empty() {
                std::env::remove_var(name);
            } else {
                std::env::set_var(name, value);
            }
        }
    }
    // SAFETY: as above; the locale is read again from the variables.
    unsafe {
        libc::setlocale(libc::LC_ALL, c"".as_ptr());
    }
    true
}

pub struct Language {
    this: Weak<Language>,
    settings: Settings,
    session: Option<Bus>,
    update_font_config: Option<Box<dyn Fn()>>,
    published: Cell<bool>,
    notification: RefCell<Option<Notification>>,
    locale_call: RefCell<PendingCall>,
    formats_call: RefCell<PendingCall>,
    apply_environment: RefCell<Option<ApplyEnvironment>>,
    update_login_language: RefCell<Option<ApplyEnvironment>>,
    generate_locale: RefCell<Option<GenerateLocale>>,
}

impl Language {
    /// `update_font_config` follows a change of order: the fallback
    /// families follow the languages.
    pub fn new(settings: Settings, session: Option<Bus>, update_font_config: Option<Box<dyn Fn()>>) -> Rc<Language> {
        Rc::new_cyclic(|this| Language {
            this: this.clone(),
            settings,
            session,
            update_font_config,
            published: Cell::new(false),
            notification: RefCell::new(None),
            locale_call: RefCell::new(PendingCall::default()),
            formats_call: RefCell::new(PendingCall::default()),
            apply_environment: RefCell::new(None),
            update_login_language: RefCell::new(None),
            generate_locale: RefCell::new(None),
        })
    }

    /// Gives this process the new language variables, before its own text
    /// follows; apply_environment() unless set.
    pub fn set_apply_environment(&self, apply: impl Fn(&Variables) + 'static) {
        *self.apply_environment.borrow_mut() = Some(Rc::new(apply));
    }

    /// Hands the person's language environment to the display manager for
    /// the login screen.
    pub fn set_update_login_language(&self, update: impl Fn(&Variables) + 'static) {
        *self.update_login_language.borrow_mut() = Some(Rc::new(update));
    }

    /// Asks danphe-locales for a locale the system lacks; the callback
    /// tells whether it is there now.
    pub fn set_generate_locale(&self, generate: impl Fn(&str, Generated) -> PendingCall + 'static) {
        *self.generate_locale.borrow_mut() = Some(Rc::new(generate));
    }

    /// Its object is served on the session bus; from now on it says what
    /// changes there, and the login screen and the locales follow.
    pub fn publish(&self) -> bool {
        if self.session.is_none() {
            return false;
        }
        self.published.set(true);
        let update = self.update_login_language.borrow().clone();
        if let Some(update) = update {
            update(&self.environment());
        }
        // A language picked before its locale was there, or on another system.
        self.prepare_locale();
        true
    }

    pub fn language_code(&self) -> String {
        let code = self.settings.string_value("Language/language", "");
        if code.is_empty() { language::system_language() } else { code }
    }

    pub fn preferred_languages(&self) -> Vec<String> {
        let primary = self.language_code();
        let mut codes = self.settings.string_list_value("Language/preferredLanguages", &[]);
        codes.retain(|code| *code != primary);
        codes.insert(0, primary);
        remove_duplicates(&mut codes);
        codes
    }

    fn saved_region(&self) -> String {
        self.settings.string_value("Region/region", "").to_ascii_uppercase()
    }

    /// LANG, LANGUAGE and the LC_ variables for the preferred languages, as
    /// programs started now get them; LC_ALL is empty.
    pub fn environment(&self) -> Variables {
        let mut environment = danphe_core_common::process_environment();
        language::apply_languages(&mut environment, &self.preferred_languages(), &self.saved_region());
        let mut variables = Variables::new();
        for (name, value) in environment {
            let name = name.to_string_lossy().into_owned();
            if name == "LANG" || name == "LANGUAGE" || name.starts_with("LC_") {
                variables.insert(name, value.to_string_lossy().into_owned());
            }
        }
        // D-Bus cannot remove variables; an empty LC_ALL lets the categories
        // take effect.
        variables.insert("LC_ALL".into(), String::new());
        variables
    }

    pub fn set_language(&self, code: &str) {
        let mut codes = self.preferred_languages();
        codes.retain(|known| known != code);
        codes.insert(0, code.to_owned());
        self.set_preferred_languages(&codes, true);
    }

    /// A locale's language and territory, such as "en_US" for "en", as the
    /// session names it.
    pub fn locale_name(code: &str) -> String {
        let Some(likely) = danphe_core_common::icu::Locale::new(code).and_then(|locale| locale.with_likely_subtags()) else {
            return "C".into();
        };
        if likely.language.is_empty() || likely.language == "c" {
            return "C".into();
        }
        if likely.country.is_empty() { likely.language } else { format!("{}_{}", likely.language, likely.country) }
    }

    /// A new primary language posts a notice that applications may need a
    /// restart, unless `notify` is off, as for a program that relabels itself.
    pub fn set_preferred_languages(&self, languages: &[String], notify: bool) {
        let mut codes: Vec<String> = languages.iter().filter(|code| !code.is_empty()).cloned().collect();
        remove_duplicates(&mut codes);
        if codes.is_empty() || codes == self.preferred_languages() {
            return;
        }
        let code = codes[0].clone();
        let primary_changed = code != self.language_code();
        self.settings.set_string_list("Language/preferredLanguages", &codes);
        self.settings.set_string("Language/language", &code);
        self.settings.sync();
        // The CJK fallback follows the order of the languages, so it is
        // written again after the sync.
        if let Some(update) = &self.update_font_config {
            update();
        }
        self.publish_environment();
        self.prepare_locale();
        if !primary_changed || !notify {
            return;
        }
        let notification = Notification::new(self.session.clone());
        notification.set_desktop_entry("danphe-settings");
        notification.set_icon_name("preferences-system");
        notification.set_body(&tr("Some applications may need to be restarted for the change to take effect."));
        notification.set_timeout(10);
        notification.show();
        *self.notification.borrow_mut() = Some(notification);
    }

    /// The region chosen in [Region], else the system's, such as "SG".
    pub fn region(&self) -> String {
        let code = self.saved_region();
        if code.is_empty() { system_region() } else { code }
    }

    /// [Region] as stored: region, firstWeekday, measurement, temperature
    /// and twentyFourHour, each only while set.
    pub fn regional_preferences(&self) -> BTreeMap<String, String> {
        let mut values = BTreeMap::new();
        for key in ["region", "firstWeekday", "measurement", "temperature", "twentyFourHour"] {
            let path = format!("Region/{key}");
            if self.settings.contains(&path) {
                values.insert(key.to_owned(), self.settings.string_value(&path, ""));
            }
        }
        values
    }

    // Writes the [Region] key, or removes it for an empty value, then tells
    // the session.
    fn set_regional_value(&self, key: &str, value: &str) {
        let path = format!("Region/{key}");
        let unchanged =
            if value.is_empty() { !self.settings.contains(&path) } else { self.settings.string_value(&path, "") == value };
        if unchanged {
            return;
        }
        if value.is_empty() {
            self.settings.remove(&path);
        } else {
            self.settings.set_string(&path, value);
        }
        self.settings.sync();
        self.publish_environment();
        self.prepare_locale();
    }

    /// An ISO 3166 code; empty goes back to the system's.
    pub fn set_region(&self, code: &str) {
        let region = code.to_ascii_uppercase();
        if !region.is_empty() && !is_region_code(&region) {
            return;
        }
        self.set_regional_value("region", &region);
    }

    /// 1 for Monday to 7 for Sunday; 0 for the region's.
    pub fn set_first_weekday(&self, day: i32) {
        if !(0..=7).contains(&day) {
            return;
        }
        self.set_regional_value("firstWeekday", &if day != 0 { day.to_string() } else { String::new() });
    }

    /// "metric", "us" or "uk"; empty for the region's.
    pub fn set_measurement_system(&self, system: &str) {
        if !system.is_empty() && !matches!(system, "metric" | "us" | "uk") {
            return;
        }
        self.set_regional_value("measurement", system);
    }

    /// "celsius" or "fahrenheit"; empty for the region's.
    pub fn set_temperature_unit(&self, unit: &str) {
        if !unit.is_empty() && unit != "celsius" && unit != "fahrenheit" {
            return;
        }
        self.set_regional_value("temperature", unit);
    }

    /// 0 for the region's clock, 1 for 12-hour, 2 for 24-hour time.
    pub fn set_twenty_four_hour(&self, value: i32) {
        if !(0..=2).contains(&value) {
            return;
        }
        let text = match value {
            0 => "",
            2 => "true",
            _ => "false",
        };
        self.set_regional_value("twentyFourHour", text);
    }

    fn publish_environment(&self) {
        let variables = self.environment();
        if let Some(session) = &self.session {
            let activation: HashMap<&str, &str> = variables.iter().map(|(name, value)| (name.as_str(), value.as_str())).collect();
            let dbus = Target::new("org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus");
            session.send(&dbus, "UpdateActivationEnvironment", &(activation,));
            let assignments: Vec<String> =
                variables.iter().filter(|(name, _)| *name != "LC_ALL").map(|(name, value)| format!("{name}={value}")).collect();
            let systemd = Target::new("org.freedesktop.systemd1", "/org/freedesktop/systemd1", "org.freedesktop.systemd1.Manager");
            session.send_with(&systemd, "UnsetAndSetEnvironment", &(vec!["LC_ALL"], assignments), true);
        }
        // This process takes the new language itself, before its own text
        // below; the signal reaches it only later, if at all.
        let apply = self.apply_environment.borrow().clone();
        match apply {
            Some(apply) => apply(&variables),
            None => {
                apply_environment(&variables);
            }
        }
        let update = self.update_login_language.borrow().clone();
        if let Some(update) = update {
            update(&variables);
        }
        if let (true, Some(session)) = (self.published.get(), &self.session) {
            session.emit_signal(PATH, INTERFACE, "languageChanged", &());
        }
    }

    // A primary language or a region whose locale is missing has it
    // generated, then programs get the variables again, now with its dates
    // and numbers.
    fn prepare_locale(&self) {
        let code = self.language_code();
        self.prepare(&language::locale_for(&code), &self.locale_call);
        self.prepare(&language::formats_locale(&code, &self.saved_region()), &self.formats_call);
    }

    fn prepare(&self, locale: &str, call: &RefCell<PendingCall>) {
        let generate = self.generate_locale.borrow().clone();
        let Some(generate) = generate else { return };
        if locale.is_empty() || language::is_available(locale.as_bytes()) {
            return;
        }
        let weak = self.this.clone();
        let pending = generate(
            locale,
            Rc::new(move |generated| {
                if let (true, Some(language)) = (generated, weak.upgrade()) {
                    language.publish_environment();
                }
            }),
        );
        *call.borrow_mut() = pending;
    }
}

pub use interface::LanguageInterface;

mod interface {
    use std::collections::HashMap;

    use zbus::object_server::SignalEmitter;
    use zbus::{fdo, interface};

    use super::Language;
    use crate::served::Part;

    /// org.danphe.Services.Language.
    pub struct LanguageInterface {
        pub part: Part<Language>,
    }

    #[interface(name = "org.danphe.Services.Language")]
    impl LanguageInterface {
        #[zbus(name = "setLanguage")]
        async fn set_language(&self, value: String) -> fdo::Result<()> {
            self.part.run(move |language| language.set_language(&value)).await
        }

        #[zbus(name = "setPreferredLanguages")]
        async fn set_preferred_languages(&self, value: Vec<String>) -> fdo::Result<()> {
            self.part.run(move |language| language.set_preferred_languages(&value, true)).await
        }

        #[zbus(name = "setPreferredLanguagesQuietly")]
        async fn set_preferred_languages_quietly(&self, value: Vec<String>) -> fdo::Result<()> {
            self.part.run(move |language| language.set_preferred_languages(&value, false)).await
        }

        #[zbus(name = "setRegion")]
        async fn set_region(&self, value: String) -> fdo::Result<()> {
            self.part.run(move |language| language.set_region(&value)).await
        }

        #[zbus(name = "setFirstWeekday")]
        async fn set_first_weekday(&self, value: i32) -> fdo::Result<()> {
            self.part.run(move |language| language.set_first_weekday(value)).await
        }

        #[zbus(name = "setMeasurementSystem")]
        async fn set_measurement_system(&self, value: String) -> fdo::Result<()> {
            self.part.run(move |language| language.set_measurement_system(&value)).await
        }

        #[zbus(name = "setTemperatureUnit")]
        async fn set_temperature_unit(&self, value: String) -> fdo::Result<()> {
            self.part.run(move |language| language.set_temperature_unit(&value)).await
        }

        #[zbus(name = "setTwentyFourHour")]
        async fn set_twenty_four_hour(&self, value: i32) -> fdo::Result<()> {
            self.part.run(move |language| language.set_twenty_four_hour(value)).await
        }

        #[zbus(property, name = "preferredLanguages")]
        async fn preferred_languages(&self) -> fdo::Result<Vec<String>> {
            self.part.run(|language| language.preferred_languages()).await
        }

        #[zbus(property, name = "languageCode")]
        async fn language_code(&self) -> fdo::Result<String> {
            self.part.run(|language| language.language_code()).await
        }

        #[zbus(property, name = "environment")]
        async fn environment(&self) -> fdo::Result<HashMap<String, String>> {
            self.part.run(|language| language.environment().into_iter().collect()).await
        }

        #[zbus(property, name = "region")]
        async fn region(&self) -> fdo::Result<String> {
            self.part.run(|language| language.region()).await
        }

        #[zbus(property, name = "regionalPreferences")]
        async fn regional_preferences(&self) -> fdo::Result<HashMap<String, String>> {
            self.part.run(|language| language.regional_preferences().into_iter().collect()).await
        }

        #[zbus(signal, name = "languageChanged")]
        async fn signal_language_changed(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;
    }
}
