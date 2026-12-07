// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! org.danphe.Privacy: the camera and microphone switches.
//!
//! Turning a device off is an action the active session may take freely;
//! turning it back on is another, which asks for the person's password, so
//! that a program in the background cannot quietly undo the switch.

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use async_io::Async;
use danphe_base::polkit::{self, Interaction};
use event_listener::Event;
use futures_lite::FutureExt;
use futures_lite::future;
use zbus::fdo;
use zbus::message::Header;
use zbus::object_server::SignalEmitter;
use zbus::{Connection, connection, interface};

use crate::capture_switches::CaptureSwitches;
use crate::files::{child, create, exists};
use danphe_base::idle::IdleTimer;
use danphe_base::file::error_text;
use crate::usb_cameras::UsbCameras;

pub const BUS_NAME: &str = "org.danphe.Privacy";
pub const OBJECT_PATH: &str = "/org/danphe/Privacy";
/// How long the service stays without a call, when no lock needs it.
pub const IDLE_TIMEOUT: Duration = Duration::from_secs(60);

const TURN_OFF_ACTION: &str = "org.danphe.privacy.switch-devices";
const TURN_ON_ACTION: &str = "org.danphe.privacy.turn-on-devices";
// Someone may take a while over the password.
const POLKIT_TIMEOUT: Duration = Duration::from_secs(24 * 60 * 60);
const CAMERA: &str = "camera";
const MICROPHONE: &str = "microphone";

/// Where the service keeps its state and finds the devices.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Config {
    /// The flags of the devices turned off, which the udev rules test.
    pub state_directory: PathBuf,
    pub sysfs: PathBuf,
    /// The sound cards' control nodes.
    pub sound_devices: PathBuf,
    pub idle_timeout: Duration,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            // systemd's StateDirectory makes it.
            state_directory: "/var/lib/danphe-privacy".into(),
            sysfs: "/sys".into(),
            sound_devices: "/dev/snd".into(),
            idle_timeout: IDLE_TIMEOUT,
        }
    }
}

// A file in the state directory for each device turned off.
struct Flags {
    directory: PathBuf,
}

impl Flags {
    fn path(&self, device: &str) -> PathBuf {
        child(&self.directory, format!("{device}-off"))
    }

    fn is_off(&self, device: &str) -> bool {
        exists(&self.path(device))
    }

    fn set(&self, device: &str, off: bool) {
        let path = self.path(device);
        if !off {
            let _ = std::fs::remove_file(&path);
            return;
        }
        if let Err(error) = create(&path, 0o666) {
            warning!("danphe-privacy: cannot write {} {}", path.display(), error_text(&error));
        }
    }
}

struct Devices {
    cameras: UsbCameras,
    capture_switches: CaptureSwitches,
}

struct Shared {
    flags: Flags,
    // Held from applying a switch until its signal is out, so signals come
    // in the order the switches changed.
    devices: async_lock::Mutex<Devices>,
    idle: IdleTimer,
    pending_authorizations: AtomicUsize,
    // Rung when the capture switches may have started watching for cards.
    watch_started: Event,
}

/// The service: export it on a bus, then run it until it has been idle.
pub struct PrivacyService {
    shared: Arc<Shared>,
}

impl PrivacyService {
    /// Applies the switches as the flags have them, for devices that were
    /// there before the udev rules ran.
    pub fn new(config: Config) -> Self {
        let _ = std::fs::create_dir_all(&config.state_directory);
        let flags = Flags { directory: config.state_directory };

        let cameras = UsbCameras::new(config.sysfs);
        if flags.is_off(CAMERA) {
            cameras.set_authorized(false);
        }
        let mut capture_switches = CaptureSwitches::new(config.sound_devices);
        if flags.is_off(MICROPHONE) {
            capture_switches.set_locked(true);
        }

        let shared = Shared {
            flags,
            devices: async_lock::Mutex::new(Devices { cameras, capture_switches }),
            idle: IdleTimer::new(config.idle_timeout),
            pending_authorizations: AtomicUsize::new(0),
            watch_started: Event::new(),
        };
        PrivacyService { shared: Arc::new(shared) }
    }

    pub fn camera_enabled(&self) -> bool {
        !self.shared.flags.is_off(CAMERA)
    }

    pub fn microphone_enabled(&self) -> bool {
        !self.shared.flags.is_off(MICROPHONE)
    }

    pub fn state_directory(&self) -> &Path {
        &self.shared.flags.directory
    }

    /// Adds org.danphe.Privacy at /org/danphe/Privacy to a connection being
    /// built, which then takes calls from the moment it is up.
    pub fn serve_at<'a>(&self, connection: connection::Builder<'a>) -> zbus::Result<connection::Builder<'a>> {
        connection.serve_at(OBJECT_PATH, Privacy { shared: self.shared.clone() })
    }

    /// Keeps the switches until nothing has been called for a while, no
    /// call waits for polkit and no capture switch is locked.
    pub async fn run_until_idle(&self) {
        let idle = async {
            loop {
                self.shared.idle.expired().await;
                if self.shared.is_idle().await {
                    break;
                }
            }
        };
        self.shared.watch_sound_cards().or(idle).await
    }
}

/// Registers the service on the system bus and runs it until idle; the
/// process's exit status.
pub async fn serve_on_system_bus(service: PrivacyService) -> ExitCode {
    let connection = match register(&service).await {
        Ok(connection) => connection,
        Err(_) => {
            warning!("danphe-privacy: cannot register on the system bus");
            return ExitCode::FAILURE;
        }
    };
    service.run_until_idle().await;
    drop(connection);
    ExitCode::SUCCESS
}

// The name is asked for once the object takes calls, without replacing an
// owner or queueing behind one.
async fn register(service: &PrivacyService) -> zbus::Result<Connection> {
    let connection = service.serve_at(connection::Builder::system()?)?;
    connection.name(BUS_NAME)?.allow_name_replacements(false).replace_existing_names(false).build().await
}

// Counts a call as waiting for polkit until dropped, after its switch is
// applied, and starts the idle timer again then.
struct Authorizing<'a>(&'a Shared);

impl<'a> Authorizing<'a> {
    fn new(shared: &'a Shared) -> Self {
        shared.pending_authorizations.fetch_add(1, Ordering::SeqCst);
        Authorizing(shared)
    }
}

impl Drop for Authorizing<'_> {
    fn drop(&mut self) {
        self.0.pending_authorizations.fetch_sub(1, Ordering::SeqCst);
        self.0.idle.start();
    }
}

impl Shared {
    async fn is_idle(&self) -> bool {
        // Someone may still be typing a password for a call.
        self.pending_authorizations.load(Ordering::SeqCst) == 0
            && !self.devices.lock().await.capture_switches.is_locked()
    }

    // polkit's answer for the caller, which may ask for a password and take
    // its time.
    async fn authorize<'a>(&'a self, connection: &Connection, sender: &str, enabled: bool) -> fdo::Result<Authorizing<'a>> {
        self.idle.start();
        let authorizing = Authorizing::new(self);
        let action = if enabled { TURN_ON_ACTION } else { TURN_OFF_ACTION };
        let answer = polkit::check_with_timeout(connection, sender, action, Interaction::Allowed, POLKIT_TIMEOUT);
        let authorized = match answer.await {
            Ok(answer) => answer.authorized,
            Err(error) => {
                warning!("danphe-privacy: polkit check failed: {}", error_message(&error));
                false
            }
        };
        self.idle.start();
        if !authorized {
            return Err(fdo::Error::AccessDenied("Not authorized to turn the camera or microphone on or off".into()));
        }
        Ok(authorizing)
    }

    // True when the switch changed.
    fn apply_camera(&self, devices: &mut Devices, enabled: bool) -> bool {
        let changed = enabled == self.flags.is_off(CAMERA);
        // The flag first, so a camera plugged in meanwhile follows it.
        self.flags.set(CAMERA, !enabled);
        devices.cameras.set_authorized(enabled);
        changed
    }

    fn apply_microphone(&self, devices: &mut Devices, enabled: bool) -> bool {
        let changed = enabled == self.flags.is_off(MICROPHONE);
        self.flags.set(MICROPHONE, !enabled);
        devices.capture_switches.set_locked(!enabled);
        self.watch_started.notify(usize::MAX);
        changed
    }

    // Locks the capture switches of sound cards plugged in while locked.
    async fn watch_sound_cards(&self) {
        let inotify = loop {
            let started = self.watch_started.listen();
            if let Some(inotify) = self.devices.lock().await.capture_switches.watch() {
                break inotify;
            }
            started.await;
        };
        let Ok(inotify) = Async::new(inotify) else {
            return future::pending().await;
        };
        loop {
            if inotify.readable().await.is_err() {
                return future::pending().await;
            }
            self.devices.lock().await.capture_switches.read_events();
        }
    }
}

// What a failed call's error says, as polkit's error reply put it.
fn error_message(error: &zbus::Error) -> String {
    match error {
        zbus::Error::MethodError(_, message, _) => message.clone().unwrap_or_default(),
        other => other.to_string(),
    }
}

fn sender_of(header: &Header<'_>) -> String {
    header.sender().map(|sender| sender.to_string()).unwrap_or_default()
}

struct Privacy {
    shared: Arc<Shared>,
}

#[interface(name = "org.danphe.Privacy", introspection_docs = false)]
impl Privacy {
    #[zbus(property, name = "cameraEnabled")]
    fn camera_enabled(&self) -> bool {
        !self.shared.flags.is_off(CAMERA)
    }

    #[zbus(property, name = "microphoneEnabled")]
    fn microphone_enabled(&self) -> bool {
        !self.shared.flags.is_off(MICROPHONE)
    }

    #[zbus(name = "setCameraEnabled")]
    async fn set_camera_enabled(
        &self,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] connection: &Connection,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
        enabled: bool,
    ) -> fdo::Result<()> {
        let sender = sender_of(&header);
        let _authorizing = self.shared.authorize(connection, &sender, enabled).await?;
        let mut devices = self.shared.devices.lock().await;
        if self.shared.apply_camera(&mut devices, enabled) {
            let _ = Self::camera_switched(&emitter, enabled).await;
        }
        Ok(())
    }

    #[zbus(name = "setMicrophoneEnabled")]
    async fn set_microphone_enabled(
        &self,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] connection: &Connection,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
        enabled: bool,
    ) -> fdo::Result<()> {
        let sender = sender_of(&header);
        let _authorizing = self.shared.authorize(connection, &sender, enabled).await?;
        let mut devices = self.shared.devices.lock().await;
        if self.shared.apply_microphone(&mut devices, enabled) {
            let _ = Self::microphone_switched(&emitter, enabled).await;
        }
        Ok(())
    }

    #[zbus(signal, name = "cameraEnabledChanged")]
    async fn camera_switched(emitter: &SignalEmitter<'_>, enabled: bool) -> zbus::Result<()>;

    #[zbus(signal, name = "microphoneEnabledChanged")]
    async fn microphone_switched(emitter: &SignalEmitter<'_>, enabled: bool) -> zbus::Result<()>;
}
