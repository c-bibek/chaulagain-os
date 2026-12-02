//! What Danphe Share remembers between runs: the settings
//! (`~/.config/danphe-share/settings`, one `key=value` per line) and the
//! history of finished transfers (`~/.local/share/danphe-share/history.json`).

use std::path::{Path, PathBuf};

use tracing::warn;

use crate::api::{Mode, TransferView};

/// Finished transfers kept as history
pub const KEEP_HISTORY: usize = 200;

#[derive(Clone, Debug)]
pub struct Settings {
    /// The name phones see; empty means the default
    pub device_name: String,
    pub mode: Mode,
    /// Where received files go; empty means Downloads
    pub save_folder: String,
    /// Open a received link straight away, or offer to
    pub open_links: bool,
    /// Put received text on the clipboard straight away, or offer to
    pub copy_text: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            device_name: String::new(),
            mode: Mode::TenMinutes,
            save_folder: String::new(),
            open_links: true,
            copy_text: true,
        }
    }
}

pub fn settings_path() -> PathBuf {
    dirs::config_dir().unwrap_or_else(|| PathBuf::from(".")).join("danphe-share/settings")
}

pub fn history_path() -> PathBuf {
    dirs::data_dir().unwrap_or_else(|| PathBuf::from(".")).join("danphe-share/history.json")
}

pub fn load_settings(path: &Path) -> Settings {
    let mut settings = Settings::default();
    let text = std::fs::read_to_string(path).unwrap_or_default();
    for line in text.lines() {
        let Some((key, value)) = line.split_once('=') else { continue };
        let value = value.trim();
        match key.trim() {
            "name" => settings.device_name = value.chars().take(60).collect(),
            "mode" => settings.mode = Mode::parse(value).unwrap_or_default(),
            "save-folder" => settings.save_folder = value.to_owned(),
            "open-links" => settings.open_links = value != "false",
            "copy-text" => settings.copy_text = value != "false",
            _ => {}
        }
    }
    settings
}

pub fn save_settings(path: &Path, settings: &Settings) {
    let text = format!(
        "name={}\nmode={}\nsave-folder={}\nopen-links={}\ncopy-text={}\n",
        settings.device_name.replace('\n', " "),
        settings.mode.as_str(),
        settings.save_folder.replace('\n', ""),
        settings.open_links,
        settings.copy_text,
    );
    write(path, &text, "settings");
}

/// Finished transfers from earlier runs, newest first
pub fn load_history(path: &Path) -> Vec<TransferView> {
    let Ok(text) = std::fs::read_to_string(path) else { return Vec::new() };
    match serde_json::from_str::<Vec<TransferView>>(&text) {
        Ok(mut history) => {
            history.retain(|view| !view.active());
            history.truncate(KEEP_HISTORY);
            history
        }
        Err(err) => {
            warn!("couldn't read the history, starting a new one: {err}");
            Vec::new()
        }
    }
}

pub fn save_history(path: &Path, transfers: &[TransferView]) {
    let finished: Vec<&TransferView> = transfers.iter().filter(|view| !view.active()).take(KEEP_HISTORY).collect();
    match serde_json::to_string(&finished) {
        Ok(text) => write(path, &text, "history"),
        Err(err) => warn!("couldn't save the history: {err}"),
    }
}

/// Writes a file whole: to a temporary file first, then renamed over it
fn write(path: &Path, text: &str, what: &str) {
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let temporary = path.with_extension("new");
    let result = std::fs::write(&temporary, text).and_then(|()| std::fs::rename(&temporary, path));
    if let Err(err) = result {
        warn!("couldn't save the {what}: {err}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_round_trip() {
        let dir = std::env::temp_dir().join(format!("danphe-share-test-{}", std::process::id()));
        let path = dir.join("settings");
        let settings = Settings {
            device_name: "Studio".into(),
            mode: Mode::Everyone,
            save_folder: "/tmp".into(),
            open_links: false,
            copy_text: true,
        };
        save_settings(&path, &settings);
        let loaded = load_settings(&path);
        assert_eq!(loaded.device_name, "Studio");
        assert_eq!(loaded.mode, Mode::Everyone);
        assert_eq!(loaded.save_folder, "/tmp");
        assert!(!loaded.open_links);
        assert!(loaded.copy_text);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn missing_settings_are_the_defaults() {
        let loaded = load_settings(Path::new("/nonexistent/danphe-share/settings"));
        assert_eq!(loaded.mode, Mode::TenMinutes);
        assert!(loaded.open_links && loaded.copy_text);
        assert!(loaded.device_name.is_empty());
    }
}
