//! What the Danphe Share app and the Control Center see and can ask for: a
//! D-Bus interface on the session bus, `org.danphe.Share1` at
//! `/org/danphe/Share`, owned by the name `org.danphe.Share`.
//!
//! The whole state travels as one JSON string (`GetState`), and
//! `StateChanged` says when to read it again. The main loop owns the real
//! state; this side only copies it out and passes requests in.

use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;
use zbus::fdo;
use zbus::object_server::SignalEmitter;

pub const BUS_NAME: &str = "org.danphe.Share";
pub const PATH: &str = "/org/danphe/Share";

/// Who can see this computer: the setting. Whatever it says, every transfer
/// asks first.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    /// Everyone nearby, while this person is signed in
    Everyone,
    /// Everyone nearby for ten minutes at a time: when this is chosen, when
    /// the app or its Control Center panel opens, or when a phone nearby is
    /// sharing and the person says yes to showing this computer
    #[default]
    TenMinutes,
    /// No one, though this computer can still send
    NoOne,
}

impl Mode {
    pub fn as_str(self) -> &'static str {
        match self {
            Mode::Everyone => "everyone",
            Mode::TenMinutes => "ten-minutes",
            Mode::NoOne => "no-one",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text.trim() {
            "everyone" => Some(Mode::Everyone),
            "ten-minutes" => Some(Mode::TenMinutes),
            "no-one" => Some(Mode::NoOne),
            _ => None,
        }
    }
}

/// One transfer, as the app shows it. Finished ones are kept as history.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TransferView {
    /// Unique for the app. The library's own id isn't: every transfer over
    /// Bluetooth is "ble-l2cap", and a send's is the device's.
    pub id: String,
    /// The library's id, which its messages use
    #[serde(skip)]
    pub lib_id: String,
    /// "in" or "out"
    pub direction: String,
    /// The other device's name
    pub peer: String,
    /// What's shared, for people: "“photo.jpg”", "“a.jpg” and 2 more", "A link"
    pub what: String,
    /// files, link, text or wifi
    pub kind: String,
    /// How many files
    pub count: usize,
    /// asking (waiting for us to accept), waiting (for the other device to
    /// accept), transferring, done, declined, cancelled or failed
    pub state: String,
    /// The PIN both devices show, to check it's the right one
    pub pin: Option<String>,
    pub total_bytes: u64,
    pub done_bytes: u64,
    /// Files received or sent
    pub paths: Vec<String>,
    /// A link received
    pub url: Option<String>,
    /// Text received
    pub text: Option<String>,
    /// Seconds since 1970 of the last change
    pub updated: u64,
}

impl TransferView {
    pub fn active(&self) -> bool {
        matches!(self.state.as_str(), "asking" | "waiting" | "transferring")
    }
}

/// A device to send to: a phone with its Receive screen open, or another
/// computer that's visible
#[derive(Clone, Debug, Serialize)]
pub struct DeviceView {
    pub id: String,
    pub name: String,
    /// phone, tablet, laptop or unknown
    pub kind: &'static str,
    /// wifi or bluetooth
    pub via: &'static str,
}

/// The settings people change in the app
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SettingsView {
    pub save_folder: String,
    pub open_links: bool,
    pub copy_text: bool,
}

#[derive(Debug, Default)]
pub struct State {
    pub device_name: String,
    pub mode: Mode,
    /// Whether phones can see this computer right now
    pub visible: bool,
    /// When the current ten minutes end, in seconds since 1970 (0 otherwise)
    pub visible_until: u64,
    /// Newest first, the active ones and the history
    pub transfers: Vec<TransferView>,
    pub devices: Vec<DeviceView>,
    pub discovering: bool,
    pub settings: Option<SettingsView>,
    /// The name changed and takes effect once nothing is moving
    pub restart_pending: bool,
}

/// What the app asks the service to do
#[derive(Debug)]
pub enum Command {
    SetMode(Mode),
    ShowForTenMinutes,
    SetDeviceName(String),
    SetSaveFolder(String),
    SetOpenLinks(bool),
    SetCopyText(bool),
    Answer { id: String, accept: bool },
    Cancel(String),
    Open(String),
    ShowInFolder(String),
    CopyText(String),
    ClearHistory(String),
    Discover(bool),
    SendFiles { device: String, paths: Vec<String> },
}

pub struct Share {
    pub state: Arc<Mutex<State>>,
    pub commands: mpsc::UnboundedSender<Command>,
}

impl Share {
    fn command(&self, command: Command) -> fdo::Result<()> {
        self.commands
            .send(command)
            .map_err(|_| fdo::Error::Failed("Danphe Share is stopping".into()))
    }

    fn read<T>(&self, read: impl FnOnce(&State) -> T) -> T {
        read(&self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner()))
    }
}

#[zbus::interface(name = "org.danphe.Share1")]
impl Share {
    /// "everyone", "ten-minutes" or "no-one"
    fn set_mode(&self, mode: &str) -> fdo::Result<()> {
        let mode = Mode::parse(mode).ok_or_else(|| fdo::Error::InvalidArgs(format!("unknown mode {mode:?}")))?;
        self.command(Command::SetMode(mode))
    }

    /// Makes this computer visible for the next ten minutes. The app and the
    /// Control Center panel call it when they open, if the mode is
    /// "ten-minutes".
    fn show_for_ten_minutes(&self) -> fdo::Result<()> {
        self.command(Command::ShowForTenMinutes)
    }

    /// The name phones see. It takes effect once nothing is being sent or
    /// received (the service restarts itself).
    fn set_device_name(&self, name: &str) -> fdo::Result<()> {
        let name = name.trim();
        if name.is_empty() || name.chars().count() > 60 {
            return Err(fdo::Error::InvalidArgs("a name needs 1 to 60 characters".into()));
        }
        self.command(Command::SetDeviceName(name.to_owned()))
    }

    /// Where received files go: an existing folder
    fn set_save_folder(&self, folder: &str) -> fdo::Result<()> {
        if !std::path::Path::new(folder).is_dir() {
            return Err(fdo::Error::InvalidArgs(format!("{folder:?} isn't a folder")));
        }
        self.command(Command::SetSaveFolder(folder.to_owned()))
    }

    fn set_open_links(&self, on: bool) -> fdo::Result<()> {
        self.command(Command::SetOpenLinks(on))
    }

    fn set_copy_text(&self, on: bool) -> fdo::Result<()> {
        self.command(Command::SetCopyText(on))
    }

    fn accept(&self, id: String) -> fdo::Result<()> {
        self.command(Command::Answer { id, accept: true })
    }

    fn decline(&self, id: String) -> fdo::Result<()> {
        self.command(Command::Answer { id, accept: false })
    }

    fn cancel(&self, id: String) -> fdo::Result<()> {
        self.command(Command::Cancel(id))
    }

    /// Opens what a finished transfer brought: the file, or the link
    fn open(&self, id: String) -> fdo::Result<()> {
        self.command(Command::Open(id))
    }

    fn show_in_folder(&self, id: String) -> fdo::Result<()> {
        self.command(Command::ShowInFolder(id))
    }

    /// Puts a received text on the clipboard again
    fn copy_text(&self, id: String) -> fdo::Result<()> {
        self.command(Command::CopyText(id))
    }

    /// Forgets finished transfers: "in", "out" or "all"
    fn clear_history(&self, direction: String) -> fdo::Result<()> {
        if !matches!(direction.as_str(), "in" | "out" | "all") {
            return Err(fdo::Error::InvalidArgs(format!("unknown direction {direction:?}")));
        }
        self.command(Command::ClearHistory(direction))
    }

    /// Looks for devices to send to while something shows them. It stops by
    /// itself after a few minutes, in case nobody says so.
    fn start_discovery(&self) -> fdo::Result<()> {
        self.command(Command::Discover(true))
    }

    fn stop_discovery(&self) -> fdo::Result<()> {
        self.command(Command::Discover(false))
    }

    /// Sends files (absolute paths or file:// URLs) to a device from the
    /// state's `devices`
    fn send_files(&self, device: String, paths: Vec<String>) -> fdo::Result<()> {
        if paths.is_empty() {
            return Err(fdo::Error::InvalidArgs("no files to send".into()));
        }
        self.command(Command::SendFiles { device, paths })
    }

    /// Everything the app shows, as one JSON object: deviceName, mode,
    /// visible, visibleUntil, now (this computer's clock, for countdowns),
    /// transfers, devices, discovering, settings.
    fn get_state(&self) -> String {
        self.read(|state| {
            serde_json::json!({
                "deviceName": state.device_name,
                "mode": state.mode.as_str(),
                "visible": state.visible,
                "visibleUntil": state.visible_until,
                "now": std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |since| since.as_secs()),
                "transfers": state.transfers,
                "devices": state.devices,
                "discovering": state.discovering,
                "settings": state.settings,
                "restartPending": state.restart_pending,
            })
            .to_string()
        })
    }

    /// Read the state again
    #[zbus(signal)]
    pub async fn state_changed(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;
}
