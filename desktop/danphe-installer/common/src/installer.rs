// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The service's name, what Install takes, and the rules for the names the
//! person types: the user, the computer, the time zone, the language.

use std::path::Path;

use zbus::zvariant::Value;

use crate::text;
use crate::variant::{self, FromVariant, VariantMap};

pub const SERVICE: &str = "org.danphe.Installer";
pub const PATH: &str = "/org/danphe/Installer";
pub const INTERFACE: &str = "org.danphe.Installer";

/// The stages Progress names, in order.
pub const STAGE_PREPARE: &str = "prepare";
pub const STAGE_COPY: &str = "copy";
pub const STAGE_CONFIGURE: &str = "configure";
pub const STAGE_BOOTLOADER: &str = "bootloader";
pub const STAGE_FINISH: &str = "finish";

/// The disk size below which there is no room for the system and its
/// updates.
pub const MINIMUM_DISK_SIZE: u64 = 16_000_000_000;

/// What Install takes. Without a partition plan the whole disk is erased.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Options {
    pub disk: String,
    pub full_name: String,
    pub user_name: String,
    pub password: String,
    pub host_name: String,
    pub time_zone: String,
    /// The locale the installed system starts in, such as "de_DE.UTF-8";
    /// empty keeps the live system's.
    pub language: String,
    /// The file name of the preset the account's picture is; empty leaves
    /// the choice to the service.
    pub picture: String,
    /// A partition plan's map, empty to erase the disk.
    pub partitioning: VariantMap,
}

impl Options {
    /// The map Install takes; the optional entries only when set.
    pub fn to_map(&self) -> VariantMap {
        let mut map = variant::map([
            ("disk", Value::from(self.disk.as_str())),
            ("fullName", Value::from(self.full_name.as_str())),
            ("userName", Value::from(self.user_name.as_str())),
            ("password", Value::from(self.password.as_str())),
            ("hostName", Value::from(self.host_name.as_str())),
            ("timeZone", Value::from(self.time_zone.as_str())),
        ]);
        if !self.language.is_empty() {
            map.insert("language".into(), variant::owned(&Value::from(self.language.as_str())));
        }
        if !self.picture.is_empty() {
            map.insert("picture".into(), variant::owned(&Value::from(self.picture.as_str())));
        }
        if !self.partitioning.is_empty() {
            map.insert("partitioning".into(), variant::owned(&variant::map_value(&self.partitioning)));
        }
        map
    }

    /// The options in Install's map: none when one of the six it must have
    /// is missing, or anything is of the wrong type.
    pub fn from_map(map: &VariantMap) -> Option<Options> {
        let required = |key: &str| -> Option<String> { String::from_variant(map.get(key)?) };
        let optional = |key: &str| -> Option<Option<String>> {
            match map.get(key) {
                None => Some(None),
                Some(value) => String::from_variant(value).map(Some),
            }
        };
        let mut options = Options {
            disk: required("disk")?,
            full_name: required("fullName")?,
            user_name: required("userName")?,
            password: required("password")?,
            host_name: required("hostName")?,
            time_zone: required("timeZone")?,
            ..Options::default()
        };
        options.language = optional("language")?.unwrap_or_default();
        options.picture = optional("picture")?.unwrap_or_default();
        if let Some(value) = map.get("partitioning") {
            options.partitioning = VariantMap::from_variant(value)?;
        }
        Some(options)
    }
}

fn is_lower_alnum(c: u8) -> bool {
    c.is_ascii_lowercase() || c.is_ascii_digit()
}

/// A login name useradd takes with its default rules, lower case only.
pub fn is_valid_user_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    let Some(&first) = bytes.first() else { return false };
    if bytes.len() > 32 || !(first.is_ascii_lowercase() || first == b'_') {
        return false;
    }
    bytes.iter().all(|&c| is_lower_alnum(c) || c == b'_' || c == b'-')
}

/// One label of a host name: letters, digits and inner hyphens.
pub fn is_valid_host_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    let (Some(&first), Some(&last)) = (bytes.first(), bytes.last()) else { return false };
    if bytes.len() > 63 || first == b'-' || last == b'-' {
        return false;
    }
    bytes.iter().all(|&c| is_lower_alnum(c.to_ascii_lowercase()) || c == b'-')
}

/// The SUPPORTED file of the locales the system can generate.
pub const SUPPORTED_LOCALES: &str = "/usr/share/i18n/SUPPORTED";

/// A locale the system can generate in UTF-8, as the file of supported
/// locales lists it, such as "de_DE.UTF-8".
pub fn is_valid_locale(locale: &str, supported: impl AsRef<Path>) -> bool {
    let list = std::fs::read(supported).unwrap_or_default();
    let wanted: [&[u8]; 2] = [locale.as_bytes(), b"UTF-8"];
    text::split(&list, b'\n').into_iter().any(|line| text::split_whitespace(line) == wanted)
}

/// A plain file name, as an account picture's is.
pub fn is_valid_picture_name(name: &str) -> bool {
    !name.is_empty() && name.len() <= 255 && !name.starts_with('.') && !name.contains('/') && !name.contains('\0')
}

/// The folder of the time zones' files.
pub const ZONEINFO: &str = "/usr/share/zoneinfo";

/// An Area/Location name below `zoneinfo` that names a zone file.
pub fn is_valid_time_zone(zone: &str, zoneinfo: impl AsRef<Path>) -> bool {
    if zone.is_empty() || zone.starts_with('/') || !zone.contains('/') {
        return false;
    }
    for part in zone.split('/') {
        if part.is_empty() || part == "." || part == ".." {
            return false;
        }
        let plain = |c: u8| is_lower_alnum(c.to_ascii_lowercase()) || matches!(c, b'_' | b'-' | b'+');
        if !part.bytes().all(plain) {
            return false;
        }
    }
    let mut file = zoneinfo.as_ref().as_os_str().to_owned();
    file.push("/");
    file.push(zone);
    std::fs::metadata(file).is_ok_and(|metadata| metadata.is_file())
}

/// The first word of the full name in lower case, when it is plain ASCII;
/// empty otherwise.
pub fn suggested_user_name(full_name: &str) -> String {
    let words = text::split_whitespace(full_name.as_bytes());
    let Some(first) = words.first() else { return String::new() };
    let mut name = String::new();
    for &c in *first {
        let lower = c.to_ascii_lowercase();
        if !is_lower_alnum(lower) {
            return String::new();
        }
        name.push(char::from(lower));
    }
    if is_valid_user_name(&name) { name } else { String::new() }
}

/// The user name's letters, digits and hyphens, without leading hyphens, cut
/// to 60 and followed by "-pc"; empty when none are left.
pub fn suggested_host_name(user_name: &str) -> String {
    let kept: String =
        user_name.bytes().filter(|&c| is_lower_alnum(c) || c == b'-').map(char::from).collect();
    let name = kept.trim_start_matches('-');
    if name.is_empty() {
        return String::new();
    }
    format!("{}-pc", &name[..name.len().min(60)])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sita() -> Options {
        Options {
            disk: "/dev/sda".into(),
            full_name: "Sita Rai".into(),
            user_name: "sita".into(),
            password: "secret".into(),
            host_name: "sita-pc".into(),
            time_zone: "Asia/Singapore".into(),
            ..Options::default()
        }
    }

    // installer_test.cpp's Installer.userNames.
    #[test]
    fn user_names() {
        assert!(is_valid_user_name("sita"));
        assert!(is_valid_user_name("_build-2"));
        assert!(!is_valid_user_name(""));
        assert!(!is_valid_user_name("Sita"));
        assert!(!is_valid_user_name("2sita"));
        assert!(!is_valid_user_name("re ion"));
        assert!(!is_valid_user_name(&"a".repeat(33)));
        assert!(is_valid_user_name(&"a".repeat(32)));
    }

    // Installer.hostNames.
    #[test]
    fn host_names() {
        assert!(is_valid_host_name("sita-pc"));
        assert!(is_valid_host_name("Laptop2"));
        assert!(!is_valid_host_name("-pc"));
        assert!(!is_valid_host_name("pc-"));
        assert!(!is_valid_host_name("my.pc"));
        assert!(!is_valid_host_name(&"a".repeat(64)));
        assert!(is_valid_host_name(&"a".repeat(63)));
    }

    // Installer.suggestions.
    #[test]
    fn suggestions() {
        assert_eq!(suggested_user_name("Sita Rai"), "sita");
        assert_eq!(suggested_user_name("  Ada  "), "ada");
        assert_eq!(suggested_user_name("Zoë Smith"), "");
        assert_eq!(suggested_user_name("3D Artist"), "");
        assert_eq!(suggested_host_name("sita"), "sita-pc");
        assert_eq!(suggested_host_name("_x"), "x-pc");
        assert_eq!(suggested_host_name(""), "");
        assert_eq!(suggested_host_name(&"b".repeat(70)), format!("{}-pc", "b".repeat(60)));
    }

    // Installer.timeZones, against the system's zone files.
    #[test]
    fn time_zones() {
        assert!(is_valid_time_zone("Europe/Berlin", ZONEINFO));
        assert!(is_valid_time_zone("America/Argentina/Cordoba", ZONEINFO));
        assert!(is_valid_time_zone("Etc/UTC", ZONEINFO));
        assert!(!is_valid_time_zone("UTC", ZONEINFO));
        assert!(!is_valid_time_zone("../../etc/passwd", ZONEINFO));
        assert!(!is_valid_time_zone("Europe/../Europe/Berlin", ZONEINFO));
        assert!(!is_valid_time_zone("Europe/Nowhere", ZONEINFO));
    }

    // Installer.optionsRoundTrip.
    #[test]
    fn options_round_trip() {
        let options = sita();
        let back = Options::from_map(&options.to_map()).unwrap();
        assert_eq!(back, options);

        let mut partial = options.to_map();
        partial.remove("hostName");
        assert!(Options::from_map(&partial).is_none());
        let mut partial = options.to_map();
        partial.insert("disk".into(), variant::owned(&Value::U32(1)));
        assert!(Options::from_map(&partial).is_none());
    }

    // Installer.languageOption.
    #[test]
    fn language_option() {
        let mut options = sita();
        assert!(!options.to_map().contains_key("language"));
        assert_eq!(Options::from_map(&options.to_map()).unwrap().language, "");

        options.language = "de_DE.UTF-8".into();
        let mut map = options.to_map();
        assert_eq!(Options::from_map(&map).unwrap().language, "de_DE.UTF-8");
        map.insert("language".into(), variant::owned(&Value::Bool(true)));
        assert!(Options::from_map(&map).is_none());
    }

    // Installer.pictureOption.
    #[test]
    fn picture_option() {
        let mut options = sita();
        assert!(!options.to_map().contains_key("picture"));
        assert_eq!(Options::from_map(&options.to_map()).unwrap().picture, "");

        options.picture = "city-night.jpg".into();
        let mut map = options.to_map();
        assert_eq!(Options::from_map(&map).unwrap().picture, "city-night.jpg");
        map.insert("picture".into(), variant::owned(&Value::Bool(true)));
        assert!(Options::from_map(&map).is_none());

        assert!(is_valid_picture_name("city-night.jpg"));
        assert!(!is_valid_picture_name(""));
        assert!(!is_valid_picture_name(".."));
        assert!(!is_valid_picture_name(".hidden.jpg"));
        assert!(!is_valid_picture_name("../../etc/shadow"));
        assert!(!is_valid_picture_name("a/b.jpg"));
    }

    // Installer.locales.
    #[test]
    fn locales() {
        let directory = danphe_base::file::TemporaryDirectory::new(std::env::temp_dir(), "installer-locales-").unwrap();
        let supported = directory.path().join("SUPPORTED");
        std::fs::write(&supported, "de_DE.UTF-8 UTF-8\nde_DE ISO-8859-1\nzh_TW.UTF-8 UTF-8\nsr_RS@latin UTF-8\n").unwrap();

        assert!(is_valid_locale("de_DE.UTF-8", &supported));
        assert!(is_valid_locale("zh_TW.UTF-8", &supported));
        assert!(is_valid_locale("sr_RS@latin", &supported));
        assert!(!is_valid_locale("de_DE", &supported));
        assert!(!is_valid_locale("fr_FR.UTF-8", &supported));
        assert!(!is_valid_locale("", &supported));
        assert!(!is_valid_locale("de_DE.UTF-8 UTF-8", &supported));
        assert!(!is_valid_locale("de_DE.UTF-8", directory.path().join("missing")));
        assert!(is_valid_locale("ja_JP.UTF-8", SUPPORTED_LOCALES));
    }
}
