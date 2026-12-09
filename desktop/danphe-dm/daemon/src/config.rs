// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! /etc/danphe-dm.conf: the defaults, and whatever the file sets.

use std::ffi::CString;

use danphe_base::settings_file::SettingsFile;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Config {
    // Separate VTs keep a session's end off the screen; VT1 has the boot splash.
    pub greeter_vt: i32,
    pub session_vt: i32,
    pub greeter_user: String,
    pub greeter_command: Vec<String>,
    pub greeter_service: String,
    pub session_service: String,
    pub session_directories: Vec<String>,
    pub default_session: String,
    /// Logged in without a password once per boot, to `autologin_session`
    /// or the default; nobody when empty.
    pub autologin_user: String,
    pub autologin_session: String,
    /// The automatic login again whenever its session ends, rather than the
    /// login screen; for the live medium, whose user knows no password.
    pub autologin_relogin: bool,
    pub state_path: String,
    pub background_directory: String,
    pub runtime_directory: String,
}

impl Default for Config {
    fn default() -> Config {
        Config {
            greeter_vt: 1,
            session_vt: 2,
            greeter_user: "danphe-greeter".into(),
            greeter_command: vec!["/usr/bin/danphe-compositor".into(), "--login".into()],
            greeter_service: "danphe-dm-greeter".into(),
            session_service: "danphe-dm".into(),
            session_directories: vec!["/usr/local/share/wayland-sessions".into(), "/usr/share/wayland-sessions".into()],
            default_session: "danphe-wayland".into(),
            autologin_user: String::new(),
            autologin_session: String::new(),
            autologin_relogin: false,
            state_path: "/var/lib/danphe-dm/state.conf".into(),
            background_directory: "/var/lib/danphe-dm/backgrounds".into(),
            runtime_directory: "/run/danphe-dm".into(),
        }
    }
}

pub const DEFAULT_PATH: &str = "/etc/danphe-dm.conf";

impl Config {
    /// The defaults, overridden by whatever `path` sets.
    pub fn load(path: &str) -> Config {
        let mut config = Config::default();
        let exists = CString::new(path).is_ok_and(|path| {
            // SAFETY: a NUL-terminated path.
            unsafe { libc::access(path.as_ptr(), libc::F_OK) == 0 }
        });
        if !exists {
            return config;
        }

        let settings = SettingsFile::new(path);
        let int = |key: &str, fallback: i32| settings.int_value(key, i64::from(fallback)) as i32;
        let string = |key: &str, fallback: &str| settings.string_value(key, fallback);

        config.greeter_vt = int("Greeter/Vt", config.greeter_vt);
        config.greeter_user = string("Greeter/User", &config.greeter_user);
        if settings.contains("Greeter/Command") {
            config.greeter_command = split_command(&string("Greeter/Command", ""));
        }
        config.greeter_service = string("Greeter/Service", &config.greeter_service);

        config.session_vt = int("Session/Vt", config.session_vt);
        config.session_service = string("Session/Service", &config.session_service);
        if settings.contains("Session/Directories") {
            config.session_directories = string("Session/Directories", "")
                .split(':')
                .filter(|directory| !directory.is_empty())
                .map(str::to_owned)
                .collect();
        }
        config.default_session = string("Session/Default", &config.default_session);

        config.autologin_user = string("Autologin/User", &config.autologin_user);
        config.autologin_session = string("Autologin/Session", &config.autologin_session);
        config.autologin_relogin = settings.bool_value("Autologin/Relogin", config.autologin_relogin);

        config.runtime_directory = string("Daemon/RuntimeDirectory", &config.runtime_directory);
        config.state_path = string("Daemon/StatePath", &config.state_path);
        config
    }
}

fn is_ascii_space(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\x0B' | '\x0C' | '\r')
}

/// Splits a command line at white space; double quotes group, and three
/// in a row stand for a quote character.
pub fn split_command(command: &str) -> Vec<String> {
    let mut arguments = Vec::new();
    let mut argument = String::new();
    let mut quotes = 0;
    let mut in_quote = false;

    for c in command.chars() {
        if c == '"' {
            // The third quote in a row is a literal one.
            quotes += 1;
            if quotes == 3 {
                quotes = 0;
                argument.push(c);
            }
            continue;
        }
        if quotes != 0 {
            if quotes == 1 {
                in_quote = !in_quote;
            }
            quotes = 0;
        }
        if !in_quote && is_ascii_space(c) {
            if !argument.is_empty() {
                arguments.push(std::mem::take(&mut argument));
            }
        } else {
            argument.push(c);
        }
    }
    if !argument.is_empty() {
        arguments.push(argument);
    }
    arguments
}

#[cfg(test)]
mod tests {
    use super::*;
    use danphe_base::file::{TemporaryDirectory, write_atomically};

    #[test]
    fn config_falls_back_to_defaults() {
        let defaults = Config::load("/nonexistent/dm.conf");
        assert_eq!(defaults.greeter_vt, 1);
        assert_eq!(defaults.session_vt, 2);
        assert_eq!(defaults.greeter_user, "danphe-greeter");
        assert_eq!(defaults.greeter_command, ["/usr/bin/danphe-compositor", "--login"]);
        assert!(defaults.autologin_user.is_empty());
        assert!(!defaults.autologin_relogin);

        let directory = TemporaryDirectory::new("/tmp", "dm-test").unwrap();
        let path = directory.path().join("dm.conf");
        write_atomically(
            &path,
            "[Greeter]\nVt=8\nCommand=/usr/bin/danphe-compositor --login --no-xwayland\n\
             [Session]\nVt=9\nDirectories=/a::/b\n[Daemon]\nRuntimeDirectory=/run/test\n\
             [Autologin]\nUser=live\nSession=other\nRelogin=true\n",
        )
        .unwrap();
        let config = Config::load(path.to_str().unwrap());
        assert_eq!(config.greeter_vt, 8);
        assert_eq!(config.session_vt, 9);
        assert_eq!(config.greeter_command.last().unwrap(), "--no-xwayland");
        assert_eq!(config.session_directories, ["/a", "/b"]);
        assert_eq!(config.runtime_directory, "/run/test");
        assert_eq!(config.greeter_user, "danphe-greeter");
        assert_eq!(config.autologin_user, "live");
        assert_eq!(config.autologin_session, "other");
        assert!(config.autologin_relogin);
        // The background folder is not configurable.
        assert_eq!(config.background_directory, "/var/lib/danphe-dm/backgrounds");
    }

    #[test]
    fn values_read_as_the_configuration_always_has() {
        let directory = TemporaryDirectory::new("/tmp", "dm-test").unwrap();
        let path = directory.path().join("dm.conf");
        // Any text but "", "0" and "false" is true; a number with a sign or
        // a list is no number; a key that is a list empties the command.
        write_atomically(
            &path,
            "[Greeter]\nVt=+3\nCommand=a,b\n[Session]\nVt= 4 \n[Autologin]\nRelogin=no\n",
        )
        .unwrap();
        let config = Config::load(path.to_str().unwrap());
        assert_eq!(config.greeter_vt, 1);
        assert_eq!(config.session_vt, 4);
        assert!(config.greeter_command.is_empty());
        assert!(config.autologin_relogin);
    }

    #[test]
    fn commands_split_as_the_configuration_always_has() {
        assert_eq!(split_command("a  b\tc"), ["a", "b", "c"]);
        assert_eq!(split_command("a \"b c\" d"), ["a", "b c", "d"]);
        assert_eq!(split_command("say \"\"\"hi\"\"\""), ["say", "\"hi\""]);
        assert_eq!(split_command("x\"y z\"w"), ["xy zw"]);
        assert_eq!(split_command("\"\" a"), ["a"]);
        assert!(split_command("   ").is_empty());
    }
}
