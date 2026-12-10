// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The languages a session reads in: the one the person picked, which
//! danphe-services keeps in its settings, or else the system's.

use crate::paths;
use crate::settings::Settings;

/// The system's language from /etc/default/locale or /etc/locale.conf, as
/// a POSIX name without its codeset, such as "de_DE" or "sr_RS@latin";
/// "en_US" when neither names one.
pub fn system_language() -> String {
    let language = system_locale_variable("LANG");
    if language.is_empty() { "en_US".to_owned() } else { language }
}

/// The person's first language as a POSIX name, such as "zh_CN": the one
/// picked in danphe-services' settings, or the system's.
pub fn display_language() -> String {
    let settings = Settings::read(&paths::danphe_config("services"));
    let language = settings.string_value("Language/language", "");
    if language.is_empty() { system_language() } else { language.replace('-', "_") }
}

// The first value of NAME in the system's locale files that names a
// language, quotes and codeset removed.
pub(crate) fn system_locale_variable(name: &str) -> String {
    let prefix = format!("{name}=");
    for path in ["/etc/default/locale", "/etc/locale.conf"] {
        let Ok(contents) = std::fs::read(path) else { continue };
        let contents = String::from_utf8_lossy(&contents);
        for line in contents.split('\n') {
            let Some(value) = line.trim_matches(is_ascii_space).strip_prefix(&prefix) else { continue };
            let mut value = value.to_owned();
            let bytes = value.as_bytes();
            if bytes.len() >= 2 && (bytes[0] == b'"' || bytes[0] == b'\'') && bytes[bytes.len() - 1] == bytes[0] {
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

fn is_ascii_space(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\x0b' | '\x0c' | '\r')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_system_language_is_a_posix_name() {
        let language = system_language();
        assert!(!language.is_empty());
        assert!(!language.contains('.'), "{language}");
        assert_ne!(language, "C");
    }
}
