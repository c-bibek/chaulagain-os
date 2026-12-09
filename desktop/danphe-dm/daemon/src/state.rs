// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Who logged in last and with which session, for the login screen to
//! preselect. The file is world-readable: the login screen reads it as its
//! own user.

use danphe_base::settings_file::SettingsFile;

pub struct State {
    path: String,
}

impl State {
    pub fn new(path: &str) -> State {
        State { path: path.to_owned() }
    }

    pub fn remember(&self, user: &str, session: &str) {
        // Writing makes the folder as well.
        let mut settings = SettingsFile::new(self.path.as_str());
        settings.set_string("Last/User", user);
        settings.set_string(&format!("Sessions/{user}"), session);
        settings.sync();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use danphe_base::file::TemporaryDirectory;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn state_remembers_the_last_login() {
        let directory = TemporaryDirectory::new("/tmp", "dm-test").unwrap();
        let path = directory.path().join("state/state.conf");
        let path = path.to_str().unwrap();
        let state = State::new(path);
        assert!(!std::path::Path::new(path).exists());
        state.remember("alice", "other");
        state.remember("bob", "danphe-wayland");
        // The keys the login screen reads.
        let reread = danphe_base::settings::Settings::read(path);
        assert_eq!(reread.string_value("Last/User", ""), "bob");
        assert_eq!(reread.string_value("Sessions/alice", ""), "other");
        assert_eq!(reread.string_value("Sessions/bob", ""), "danphe-wayland");
        assert_eq!(
            std::fs::read_to_string(path).unwrap(),
            "[Last]\nUser=bob\n\n[Sessions]\nalice=other\nbob=danphe-wayland\n"
        );
        // The login screen reads it as its own user.
        let mode = std::fs::metadata(path).unwrap().permissions().mode();
        assert_ne!(mode & 0o004, 0);
    }
}
