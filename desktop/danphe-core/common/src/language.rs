// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The locale variables an application is started with, from the languages
//! and the region the person picked in danphe-services' settings.

use std::ffi::{CStr, CString, OsStr, OsString};
use std::os::unix::ffi::OsStrExt;
use std::process::{Command, Stdio};
use std::sync::OnceLock;

use danphe_base::paths;
use danphe_base::settings::Settings;

use crate::environment::Environment;
use crate::icu::Locale;

// What a region decides; LC_MESSAGES, LC_COLLATE and LC_CTYPE follow the
// language, LC_IDENTIFICATION describes the locale itself.
const REGIONAL_CATEGORIES: [&str; 8] =
    ["LC_TIME", "LC_NUMERIC", "LC_MONETARY", "LC_MEASUREMENT", "LC_PAPER", "LC_ADDRESS", "LC_TELEPHONE", "LC_NAME"];

// Languages whose catalogs are named for one territory, which gettext never
// reaches from the language's other territories; a territory listed before
// its language picks the catalog of its script.
const TERRITORY_CATALOGS: [(&str, &str); 5] =
    [("pt", "pt_BR"), ("zh_TW", "zh_TW"), ("zh_HK", "zh_TW"), ("zh_MO", "zh_HK"), ("zh", "zh_CN")];

fn is_space(c: u8) -> bool {
    matches!(c, b' ' | b'\t' | b'\n' | b'\x0b' | b'\x0c' | b'\r')
}

fn trimmed(text: &[u8]) -> &[u8] {
    let start = text.iter().position(|&c| !is_space(c)).unwrap_or(text.len());
    let end = text.iter().rposition(|&c| !is_space(c)).map_or(start, |end| end + 1);
    &text[start..end.max(start)]
}

fn replace_all(text: &[u8], from: &[u8], to: &[u8]) -> Vec<u8> {
    let mut result = Vec::with_capacity(text.len());
    let mut at = 0;
    while at < text.len() {
        if text[at..].starts_with(from) {
            result.extend_from_slice(to);
            at += from.len();
        } else {
            result.push(text[at]);
            at += 1;
        }
    }
    result
}

fn remove_duplicates(list: &mut Vec<String>) {
    let mut unique: Vec<String> = Vec::with_capacity(list.len());
    for item in list.drain(..) {
        if !unique.contains(&item) {
            unique.push(item);
        }
    }
    *list = unique;
}

/// ll_CC for a language code, with a script modifier where the code's
/// script is not the one the territory uses by default: "sr_Latn" is
/// "sr_RS@latin". A code that names no language comes back as it is.
pub fn posix_language(code: &str) -> String {
    let Some(locale) = Locale::new(code).filter(|locale| !locale.language.is_empty()) else {
        return code.to_owned();
    };
    let Some(full) = locale.with_likely_subtags().filter(|full| !full.country.is_empty()) else {
        return code.to_owned();
    };
    let mut name = format!("{}_{}", full.language, full.country);
    let regional = Locale::new(&name).and_then(|regional| regional.with_likely_subtags());
    if regional.is_some_and(|regional| regional.script != full.script) {
        match full.script.as_str() {
            "Latn" => name.push_str("@latin"),
            "Cyrl" => name.push_str("@cyrillic"),
            "Deva" => name.push_str("@devanagari"),
            _ => {}
        }
    }
    name
}

fn utf8_locale(name: &str) -> String {
    let at = name.find('@').unwrap_or(name.len());
    format!("{}.UTF-8{}", &name[..at], &name[at..])
}

// A locale the C library loaded, freed when dropped.
struct LoadedLocale(libc::locale_t);

impl LoadedLocale {
    fn new(name: &[u8]) -> Option<Self> {
        let name = CString::new(name).ok()?;
        // SAFETY: a NUL-terminated name and no base locale.
        let locale = unsafe { libc::newlocale(libc::LC_ALL_MASK, name.as_ptr(), std::ptr::null_mut()) };
        // Made only for a locale: dropping one frees it.
        (!locale.is_null()).then(|| LoadedLocale(locale))
    }
}

impl Drop for LoadedLocale {
    fn drop(&mut self) {
        // SAFETY: a locale newlocale made, freed once.
        unsafe { libc::freelocale(self.0) };
    }
}

/// Whether the C library can use the locale. One generated while this
/// process runs is not in the archive it mapped, and the C library
/// remembers a failed lookup; danphe-locales generates folders, which name
/// it either way.
pub fn is_available(name: &[u8]) -> bool {
    if LoadedLocale::new(name).is_some() {
        return true;
    }
    let mut path = b"/usr/lib/locale/".to_vec();
    path.extend(replace_all(name, b".UTF-8", b".utf8"));
    path.extend_from_slice(b"/LC_CTYPE");
    let Ok(path) = CString::new(path) else { return false };
    // SAFETY: a NUL-terminated path.
    unsafe { libc::access(path.as_ptr(), libc::F_OK) == 0 }
}

fn is_utf8_locale(name: &[u8]) -> bool {
    let Some(locale) = LoadedLocale::new(name) else { return false };
    // SAFETY: a live locale; the codeset's name stays valid while it does.
    let codeset = unsafe { CStr::from_ptr(libc::nl_langinfo_l(libc::CODESET, locale.0)) };
    let codeset = codeset.to_bytes().to_ascii_uppercase();
    codeset == b"UTF-8" || codeset == b"UTF8"
}

// The first UTF-8 locale `locale -a` lists that is not C's.
fn installed_utf8_locale() -> String {
    let output = Command::new("/bin/sh")
        .args(["-c", "locale -a 2>/dev/null"])
        .stdin(Stdio::inherit())
        .stderr(Stdio::inherit())
        .output();
    let Ok(output) = output else { return "C.UTF-8".to_owned() };
    for line in output.stdout.split(|&c| c == b'\n') {
        let name = trimmed(line);
        let normalized = replace_all(name, b"-", b"").to_ascii_lowercase();
        if !normalized.starts_with(b"c.") && normalized.windows(4).any(|part| part == b"utf8") && is_available(name) {
            return String::from_utf8_lossy(name).into_owned();
        }
    }
    "C.UTF-8".to_owned()
}

fn fallback_locale() -> String {
    if is_available(b"en_US.UTF-8") {
        return "en_US.UTF-8".to_owned();
    }
    static INSTALLED: OnceLock<String> = OnceLock::new();
    INSTALLED.get_or_init(installed_utf8_locale).clone()
}

/// The system's default language, until the person picks one.
pub fn system_language() -> String {
    danphe_base::language::system_language()
}

/// The languages picked in danphe-services' settings, the first one first;
/// the system's language until one is.
pub fn preferred_languages() -> Vec<String> {
    let settings = Settings::read(&paths::danphe_config("services"));
    let primary = settings.string_value("Language/language", "");
    if primary.is_empty() {
        return vec![system_language()];
    }
    let mut codes = vec![primary.clone()];
    for code in settings.string_list_value("Language/preferredLanguages", &[]) {
        if !code.is_empty() && code != primary {
            codes.push(code);
        }
    }
    remove_duplicates(&mut codes);
    codes
}

/// The UTF-8 locale a language code's dates and numbers need, such as
/// "ja_JP.UTF-8" for "ja".
pub fn locale_for(code: &str) -> String {
    utf8_locale(&posix_language(code))
}

/// The session's region (services' [Region] region), such as "SG"; empty
/// while the system's stands.
pub fn region() -> String {
    Settings::read(&paths::danphe_config("services")).string_value("Region/region", "").to_ascii_uppercase()
}

// The UTF-8 locales /usr/share/i18n/SUPPORTED lists, which danphe-locales
// can generate.
fn supported_locales() -> &'static [Vec<u8>] {
    static NAMES: OnceLock<Vec<Vec<u8>>> = OnceLock::new();
    NAMES.get_or_init(|| {
        let contents = std::fs::read("/usr/share/i18n/SUPPORTED").unwrap_or_default();
        contents
            .split(|&c| c == b'\n')
            .filter_map(|line| {
                let fields: Vec<&[u8]> = line.split(|&c| is_space(c)).filter(|field| !field.is_empty()).collect();
                (fields.len() == 2 && fields[1] == b"UTF-8").then(|| fields[0].to_vec())
            })
            .collect()
    })
}

fn is_supported(name: &str) -> bool {
    supported_locales().iter().any(|supported| supported == name.as_bytes()) || is_available(name.as_bytes())
}

/// The UTF-8 locale for dates and numbers of a language in a region: the
/// language's own there when the system can make it ("zh_SG.UTF-8"), else
/// the region's likely one ("en_SG.UTF-8" for Japanese in Singapore);
/// empty for a region without one.
pub fn formats_locale(code: &str, region: &str) -> String {
    if region.is_empty() {
        return String::new();
    }
    if let Some(language) = Locale::new(code).filter(|language| !language.language.is_empty()) {
        let full = language.with_likely_subtags().unwrap_or(language);
        let name = utf8_locale(&posix_language(&format!("{}_{}_{region}", full.language, full.script)));
        if is_supported(&name) {
            return name;
        }
    }
    let Some(likely) = Locale::new(&format!("und_{region}")).and_then(|likely| likely.with_likely_subtags()) else {
        return String::new();
    };
    if likely.language.is_empty() || likely.country != region {
        return String::new();
    }
    let name = utf8_locale(&posix_language(&format!("{}_{}_{}", likely.language, likely.script, likely.country)));
    if is_supported(&name) { name } else { String::new() }
}

/// POSIX names (ll_CC[@script]) for language codes such as zh_Hans_CN,
/// without the empty codes and repeats.
pub fn translation_languages(codes: &[String]) -> Vec<String> {
    let mut languages: Vec<String> =
        codes.iter().filter(|code| !code.is_empty()).map(|code| posix_language(code)).collect();
    remove_duplicates(&mut languages);
    languages
}

fn value_of<'a>(environment: &'a Environment, name: &str) -> &'a [u8] {
    environment.get(OsStr::new(name)).map_or(&[], |value| value.as_bytes())
}

fn set(environment: &mut Environment, name: &str, value: &str) {
    environment.insert(name.into(), value.into());
}

/// The locale variables for the languages, the first one first. With a
/// region, its formats locale names the regional categories (LC_TIME,
/// LC_NUMERIC, ...) once it is available; without one they stay. Nothing
/// changes without a language.
pub fn apply_languages(environment: &mut Environment, codes: &[String], region: &str) {
    let languages = translation_languages(codes);
    let Some(first) = languages.first() else { return };

    let mut locale_name = utf8_locale(first);
    if !is_available(locale_name.as_bytes()) {
        // Gettext needs a valid non-C message locale even when its language
        // packs are installed.
        locale_name = fallback_locale();
    }
    environment.remove(OsStr::new("LC_ALL"));
    for (name, value) in environment.iter_mut() {
        if name.as_bytes().starts_with(b"LC_") && !value.is_empty() && !is_available(value.as_bytes()) {
            *value = OsString::from(&locale_name);
        }
    }
    let primary = codes.iter().find(|code| !code.is_empty()).map_or("", String::as_str);
    let formats = formats_locale(primary, region);
    if !formats.is_empty() && is_available(formats.as_bytes()) {
        for category in REGIONAL_CATEGORIES {
            set(environment, category, &formats);
        }
    }
    // LC_CTYPE overrides LANG for toolkits and Fontconfig, including valid
    // but non-UTF-8 values like C.
    let ctype = value_of(environment, "LC_CTYPE");
    if !ctype.is_empty() && !is_utf8_locale(ctype) {
        set(environment, "LC_CTYPE", &locale_name);
    }
    set(environment, "LANG", &locale_name);
    set(environment, "LC_MESSAGES", &locale_name);

    // Gettext has no English catalogs to stop at, so languages after
    // English would replace the source strings.
    let mut message_languages = Vec::new();
    for language in &languages {
        message_languages.push(language.clone());
        if language == "en" || language.starts_with("en_") || language.starts_with("en@") {
            break;
        }
        let family = &language[..language.find(['_', '@']).unwrap_or(language.len())];
        let territory = &language[..language.find('@').unwrap_or(language.len())];
        if let Some((_, catalog)) = TERRITORY_CATALOGS.iter().find(|(name, _)| *name == family || *name == territory) {
            if language != catalog {
                message_languages.push((*catalog).to_owned());
            }
        }
    }
    remove_duplicates(&mut message_languages);
    set(environment, "LANGUAGE", &message_languages.join(":"));
}

/// The locale variables for the session's languages and region, read from
/// danphe-services' settings now.
pub fn apply(environment: &mut Environment) {
    apply_languages(environment, &preferred_languages(), &region());
}
