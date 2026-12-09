// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The locale variables applications are started with.

use std::ffi::OsStr;

use danphe_core_common::Environment;
use danphe_core_common::language::{apply_languages, formats_locale, is_available, translation_languages};

fn codes(list: &[&str]) -> Vec<String> {
    list.iter().map(|code| (*code).to_owned()).collect()
}

fn environment(pairs: &[(&str, &str)]) -> Environment {
    pairs.iter().map(|(name, value)| ((*name).into(), (*value).into())).collect()
}

fn get(environment: &Environment, name: &str) -> String {
    environment.get(OsStr::new(name)).map(|value| value.to_string_lossy().into_owned()).unwrap_or_default()
}

fn languages_of(list: &[&str]) -> String {
    let mut environment = Environment::new();
    apply_languages(&mut environment, &codes(list), "");
    get(&environment, "LANGUAGE")
}

#[test]
fn codes_become_posix_names() {
    assert_eq!(
        translation_languages(&codes(&[
            "zh_Hans_CN",
            "zh_Hant_TW",
            "zh_Hant_HK",
            "en_US",
            "ar",
            "es_419",
            "sr_Latn_RS",
            "",
            "en_US"
        ])),
        ["zh_CN", "zh_TW", "zh_HK", "en_US", "ar_EG", "es_419", "sr_RS@latin"]
    );
    assert_eq!(
        translation_languages(&codes(&["ja", "en", "uz_Cyrl_UZ", "hi_Latn_IN", "nb_NO"])),
        ["ja_JP", "en_US", "uz_UZ@cyrillic", "hi_IN@latin", "nb_NO"]
    );
    // Not a language: left as it is.
    assert_eq!(translation_languages(&codes(&["C"])), ["C"]);
}

#[test]
fn messages_stop_at_english() {
    let mut environment =
        environment(&[("LC_ALL", "de_DE.UTF-8"), ("LC_TIME", "xx_XX.UTF-8"), ("HOME", "/home/test")]);
    apply_languages(&mut environment, &codes(&["de_DE", "en_US", "fr_FR"]), "");

    assert!(!environment.contains_key(OsStr::new("LC_ALL")));
    assert_eq!(get(&environment, "LANGUAGE"), "de_DE:en_US");
    assert!(!get(&environment, "LANG").is_empty());
    assert_eq!(get(&environment, "LC_MESSAGES"), get(&environment, "LANG"));
    // A locale that is not installed is replaced.
    assert_eq!(get(&environment, "LC_TIME"), get(&environment, "LANG"));
    assert_eq!(get(&environment, "HOME"), "/home/test");
}

#[test]
fn portuguese_falls_back_to_brazilian_catalogs() {
    assert_eq!(languages_of(&["pt_PT"]), "pt_PT:pt_BR");
    assert_eq!(languages_of(&["pt_AO", "fr_FR", "pt_BR", "en_US", "pt_MZ"]), "pt_AO:pt_BR:fr_FR:en_US");
    assert_eq!(languages_of(&["pt_BR", "es_MX"]), "pt_BR:es_MX");
    assert_eq!(languages_of(&["es_MX", "fr_CA", "de_AT"]), "es_MX:fr_CA:de_AT");
}

#[test]
fn chinese_falls_back_to_the_catalog_of_its_script() {
    assert_eq!(languages_of(&["zh_Hant_TW"]), "zh_TW");
    assert_eq!(languages_of(&["zh_Hant_HK"]), "zh_HK:zh_TW");
    assert_eq!(languages_of(&["zh_Hant_MO"]), "zh_MO:zh_HK");
    assert_eq!(languages_of(&["zh_Hans_CN"]), "zh_CN");
    assert_eq!(languages_of(&["zh"]), "zh_CN");
    assert_eq!(languages_of(&["zh_Hans_SG", "en_US"]), "zh_SG:zh_CN:en_US");
    assert_eq!(languages_of(&["zh_Hans_MY"]), "zh_MY:zh_CN");
}

#[test]
fn regions_name_their_formats_locale() {
    // The locales the system can make are listed by the locales package.
    if !std::path::Path::new("/usr/share/i18n/SUPPORTED").exists() {
        eprintln!("skipped: /usr/share/i18n/SUPPORTED is not installed");
        return;
    }
    assert_eq!(formats_locale("zh_Hans_CN", "SG"), "zh_SG.UTF-8");
    assert_eq!(formats_locale("en_US", "SG"), "en_SG.UTF-8");
    assert_eq!(formats_locale("de_DE", "AT"), "de_AT.UTF-8");
    // No Japanese locale for Singapore: the region's own.
    assert_eq!(formats_locale("ja_JP", "SG"), "en_SG.UTF-8");
    assert_eq!(formats_locale("en_US", "JP"), "ja_JP.UTF-8");
    assert_eq!(formats_locale("en_US", ""), "");
    assert_eq!(formats_locale("en_US", "AQ"), "");
}

#[test]
fn a_region_names_the_regional_categories() {
    if !is_available(b"en_SG.UTF-8") {
        eprintln!("skipped: en_SG.UTF-8 is not generated");
        return;
    }
    let mut regional = environment(&[("LC_TIME", "C.UTF-8"), ("LC_COLLATE", "C.UTF-8")]);
    apply_languages(&mut regional, &codes(&["en_US"]), "SG");
    for category in
        ["LC_TIME", "LC_NUMERIC", "LC_MONETARY", "LC_MEASUREMENT", "LC_PAPER", "LC_ADDRESS", "LC_TELEPHONE", "LC_NAME"]
    {
        assert_eq!(get(&regional, category), "en_SG.UTF-8", "{category}");
    }
    assert_eq!(get(&regional, "LC_COLLATE"), "C.UTF-8");
    assert_ne!(get(&regional, "LC_MESSAGES"), "en_SG.UTF-8");

    // Without a region the system's categories stay.
    let mut kept = environment(&[("LC_TIME", "C.UTF-8")]);
    apply_languages(&mut kept, &codes(&["en_US"]), "");
    assert_eq!(get(&kept, "LC_TIME"), "C.UTF-8");
    assert!(!kept.contains_key(OsStr::new("LC_PAPER")));
}

#[test]
fn a_non_utf8_character_type_follows_the_language() {
    let mut environment = environment(&[("LC_CTYPE", "C")]);
    apply_languages(&mut environment, &codes(&["en_US"]), "");
    assert_eq!(get(&environment, "LC_CTYPE"), get(&environment, "LANG"));
    let mut untouched = Environment::new();
    apply_languages(&mut untouched, &codes(&["", ""]), "");
    assert!(untouched.is_empty());
}
