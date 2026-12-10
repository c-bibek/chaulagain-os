// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The monitor's choices in ~/.config/danphe/system-monitor.conf.

use danphe_base::paths;
use danphe_base::settings_file::SettingsFile;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Preferences {
    /// Milliseconds.
    pub interval: i32,
    pub scope: i32,
    pub sort_column: String,
    pub sort_ascending: bool,
}

impl Default for Preferences {
    fn default() -> Self {
        Preferences { interval: 1000, scope: 1, sort_column: "cpu".to_owned(), sort_ascending: false }
    }
}

impl Preferences {
    /// Defaults for what the file does not hold.
    pub fn load(path: &str) -> Preferences {
        let defaults = Preferences::default();
        let settings = SettingsFile::new(path);
        let interval = settings.int_value("UpdateInterval", 1000);
        Preferences {
            interval: if interval == 2000 || interval == 5000 { interval as i32 } else { 1000 },
            scope: settings.int_value("Processes/Scope", i64::from(defaults.scope)).clamp(0, 2) as i32,
            sort_column: settings.string_value("Processes/SortColumn", &defaults.sort_column),
            sort_ascending: settings.bool_value("Processes/SortAscending", defaults.sort_ascending),
        }
    }

    /// Keeps whatever else the file holds.
    pub fn save(&self, path: &str) {
        let mut settings = SettingsFile::new(path);
        settings.set_int("UpdateInterval", i64::from(self.interval));
        settings.set_int("Processes/Scope", i64::from(self.scope));
        settings.set_string("Processes/SortColumn", &self.sort_column);
        settings.set_bool("Processes/SortAscending", self.sort_ascending);
        settings.sync();
    }

    pub fn default_path() -> String {
        paths::danphe_config("system-monitor")
    }
}
