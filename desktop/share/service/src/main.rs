//! Danphe Share's background service.
//!
//! Makes this computer show up in the share screens of phones nearby, the way
//! another computer would, with nothing to install on the phone, and sends
//! files to them. Runs for the signed-in person from login (an autostart
//! entry) or when the app or the Control Center asks for it (D-Bus
//! activation).
//!
//! - Incoming transfers ask first, with a notification (and in the app):
//!   Accept / Decline. Nothing is ever accepted without asking.
//! - Files go to Downloads (or the folder chosen in Settings), with Open and
//!   Show in Folder. Links open in the browser; text goes onto the clipboard.
//! - Phones find this computer over Bluetooth LE (the library's receiver) and
//!   over the shared Wi-Fi (mDNS). While a phone nearby is looking, the Wi-Fi
//!   announcement repeats often, to reach a phone that's only briefly on Wi-Fi.
//! - The app and the Control Center read and change everything over D-Bus
//!   (see api.rs).
//! - The network side restarts after sleep and Wi-Fi changes.
//!
//! The protocol comes from rqs_lib, with its Bluetooth receiver (see
//! Cargo.toml).

mod api;
mod bluetooth;
mod network;
mod store;
mod web;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use futures_util::StreamExt;
use rqs_lib::channel::{ChannelMessage, Message, TransferAction, TransferKind};
use rqs_lib::hdl::info::{TransferMetadata, TransferPayload, TransferPayloadKind};
use rqs_lib::{DeviceType, EndpointInfo, OutboundPayload, RQS, SendInfo, TransferState, Visibility};
use tokio::sync::{broadcast, mpsc};
use tracing::{info, warn};
use zbus::fdo::{RequestNameFlags, RequestNameReply};
use zbus::object_server::InterfaceRef;
use zbus::zvariant::Value;

use api::{Command, DeviceView, Mode, OfferedView, SettingsView, Share, State, TransferView, WebReceivedView, WebView};
use store::Settings;

const APP_NAME: &str = "Danphe Share";
const DESKTOP_ENTRY: &str = "danphe-share";
const ICON: &str = "danphe-share";
/// The TCP port phones connect to. Fixed, so the firewall can open just this
/// one, for the local network only.
const PORT: u32 = 47120;
const NM_CONNECTED_GLOBAL: u32 = 70;
/// A phone sharing nearby beacons over Bluetooth about every 10 seconds; this
/// long after its last beacon it counts as still looking
const STILL_SHARING: Duration = Duration::from_secs(15);
/// How often to repeat our Wi-Fi announcement while a phone is looking. Each
/// announcement is repeated once a second later, so this is about one a second.
const ANNOUNCE_WHILE_SHARING: Duration = Duration::from_secs(2);
/// How often to tidy up: Bluetooth links, timers
const HOUSEKEEPING: Duration = Duration::from_secs(2);
const TEN_MINUTES: Duration = Duration::from_secs(10 * 60);
/// Looking for devices to send to stops by itself after this
const DISCOVERY_LIMIT: Duration = Duration::from_secs(5 * 60);
/// Asking "show this computer?" again after this, at most
const NUDGE_AGAIN_AFTER: Duration = Duration::from_secs(2 * 60);
/// Progress updates reach the app at most this often
const PROGRESS_EVERY: Duration = Duration::from_millis(500);
/// A closed question counts as "no" only if no button press follows this soon
const CLOSE_MEANS_NO_AFTER: Duration = Duration::from_millis(1500);
/// A question nobody answered (or a send the phone never answered) expires
const UNANSWERED_AFTER: Duration = Duration::from_secs(120);
/// A transfer with no progress for this long has died
const STALLED_AFTER: Duration = Duration::from_secs(90);
/// Received text kept for "Copy" in the history, at most
const KEEP_TEXT: usize = 20_000;
/// Why the QR page is off, for people: on a Wi-Fi without a password...
const QR_OFF_OPEN_WIFI: &str = "This Wi-Fi has no password, so the QR code is off to keep your files private. \
                                Use Nearby, or connect to your own Wi-Fi.";
/// ...or when the network's security can't be told
const QR_OFF_UNKNOWN: &str = "Couldn't check whether this network has a password, so the QR code is off to keep \
                              your files private. Use Nearby, or connect to your own Wi-Fi.";
/// A transfer's progress card is updated at most this often
const CARD_EVERY: Duration = Duration::from_secs(1);

#[zbus::proxy(
    interface = "org.freedesktop.Notifications",
    default_service = "org.freedesktop.Notifications",
    default_path = "/org/freedesktop/Notifications"
)]
trait Notifications {
    #[allow(clippy::too_many_arguments)]
    fn notify(
        &self,
        app_name: &str,
        replaces_id: u32,
        app_icon: &str,
        summary: &str,
        body: &str,
        actions: &[&str],
        hints: HashMap<&str, Value<'_>>,
        expire_timeout: i32,
    ) -> zbus::Result<u32>;
    fn close_notification(&self, id: u32) -> zbus::Result<()>;
    #[zbus(signal)]
    fn action_invoked(&self, id: u32, action_key: String) -> zbus::Result<()>;
    #[zbus(signal)]
    fn notification_closed(&self, id: u32, reason: u32) -> zbus::Result<()>;
}

#[zbus::proxy(
    interface = "org.freedesktop.login1.Manager",
    default_service = "org.freedesktop.login1",
    default_path = "/org/freedesktop/login1"
)]
trait LoginManager {
    #[zbus(signal)]
    fn prepare_for_sleep(&self, start: bool) -> zbus::Result<()>;
}

#[zbus::proxy(
    interface = "org.freedesktop.NetworkManager",
    default_service = "org.freedesktop.NetworkManager",
    default_path = "/org/freedesktop/NetworkManager"
)]
trait NetworkManager {
    #[zbus(signal)]
    fn state_changed(&self, state: u32) -> zbus::Result<()>;
}

/// The desktop's clipboard: write-only, text only
#[zbus::proxy(
    interface = "org.danphe.Clipboard1",
    default_service = "org.danphe.Clipboard",
    default_path = "/org/danphe/Clipboard"
)]
trait Clipboard {
    fn set_text(&self, text: &str) -> zbus::Result<()>;
}

#[zbus::proxy(
    interface = "org.freedesktop.FileManager1",
    default_service = "org.freedesktop.FileManager1",
    default_path = "/org/freedesktop/FileManager1"
)]
trait FileManager {
    fn show_items(&self, uris: &[&str], startup_id: &str) -> zbus::Result<()>;
}

/// Everything the main loop reacts to, besides the app's commands
enum Event {
    Transfer(ChannelMessage),
    Action(u32, String),
    Closed(u32),
    Sleep(bool),
    Network(u32),
    /// A phone nearby is looking for someone to share with (Bluetooth beacon)
    NearbySharing,
    /// A device to send to appeared, changed or left
    Endpoint(EndpointInfo),
    /// A question closed a moment ago (see App::on_closed)
    QuestionClosed(u32),
}

/// What a notification's buttons act on
enum NotificationFor {
    Consent(String),
    Received(Vec<PathBuf>),
    MakeVisible,
    OpenLink(String),
    CopyText(String),
    /// A transfer under way, by the library's id: its Cancel button
    Progress(String),
}

/// The notification that shows a transfer's progress, updated in place
struct ProgressCard {
    notification: u32,
    shown: Instant,
}

/// An incoming transfer's answer, kept apart from what the app shows
#[derive(Default)]
struct Incoming {
    consent_notification: Option<u32>,
    answered: bool,
    accepted: bool,
    finished: bool,
}

fn main() -> Result<()> {
    // Before the runtime starts any threads (see bluetooth::use_short_adverts)
    let short_adverts = bluetooth::use_short_adverts();
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?
        .block_on(run(short_adverts))
}

async fn run(short_adverts: bool) -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "info,mdns_sd=warn,polling=warn,neli=warn,bluez_async=warn".into()),
        )
        .without_time() // the journal adds its own
        .init();
    // One journal line per panic, including the ones the patched mDNS parser
    // catches and survives (see the [patch] note in Cargo.toml)
    std::panic::set_hook(Box::new(|panic| warn!("{}", panic.to_string().replace('\n', " "))));

    let settings_path = store::settings_path();
    let history_path = store::history_path();
    let settings = store::load_settings(&settings_path);
    let name = if settings.device_name.is_empty() { default_name() } else { settings.device_name.clone() };
    let downloads = save_folder(&settings);
    std::fs::create_dir_all(&downloads).ok();

    // The D-Bus side first: the autostart entry and D-Bus activation can both
    // start this, and only the one that gets the name may go on.
    let session = zbus::Connection::session().await?;
    let state = Arc::new(Mutex::new(State {
        device_name: name.clone(),
        mode: settings.mode,
        transfers: store::load_history(&history_path),
        settings: Some(settings_view(&settings, &downloads)),
        ..Default::default()
    }));
    let (commands_tx, mut commands) = mpsc::unbounded_channel();
    session
        .object_server()
        .at(api::PATH, Share { state: state.clone(), commands: commands_tx })
        .await?;
    if !take_name(&session).await {
        info!("Danphe Share is already running");
        return Ok(());
    }
    let share = session.object_server().interface::<_, Share>(api::PATH).await?;
    if short_adverts {
        info!("Bluetooth: this chip sends only short advertisements, so phones read our details over Bluetooth");
    }
    info!("Danphe Share as {name:?}, saving to {}, mode {}", downloads.display(), settings.mode.as_str());

    let mut rqs = RQS::new(Visibility::Invisible, Some(PORT), Some(downloads.clone()), Some(name));
    let to_library = rqs.message_sender.clone();
    let from_library = rqs.message_sender.subscribe();
    // The Bluetooth "someone nearby is sharing" receiver outlives restarts:
    // its sender belongs to `rqs`, not to one run.
    let (send, nearby) = rqs.run().await.context("starting the sharing service")?;
    let (endpoints_tx, endpoints) = broadcast::channel(64);

    let system = zbus::Connection::system().await.ok();
    let notifications = NotificationsProxy::new(&session).await?;
    let (web_events, mut web_queue) = mpsc::unbounded_channel();
    let (events, mut queue) = mpsc::unbounded_channel();
    forward_events(&notifications, system.as_ref(), from_library, nearby, endpoints, events.clone()).await?;
    let mut terminate = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    // New transfers get ids after the ones in the history
    let next_key = {
        let state = state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        state.transfers.iter().filter_map(|view| view.id.parse::<u64>().ok()).max().unwrap_or(0)
    };

    let mut app = App {
        rqs,
        events,
        send: Some(send),
        endpoints_tx,
        session,
        system,
        notifications,
        to_library,
        downloads,
        settings,
        settings_path,
        history_path,
        incoming: HashMap::new(),
        notification_targets: HashMap::new(),
        progress_cards: HashMap::new(),
        web: None,
        web_events,
        web_notification: None,
        web_published: Instant::now(),
        links: bluetooth::LinkKeeper::default(),
        state,
        share,
        visible_until: None,
        announced: false,
        endpoints: HashMap::new(),
        discovering_since: None,
        discovery_paused: false,
        library_restart_pending: false,
        reexec_pending: false,
        network_connected: true,
        last_nearby_beacon: None,
        nudged_at: None,
        last_progress: Instant::now(),
        next_key,
    };
    // "Ten minutes" starts hidden: the app or the Control Center shows this
    // computer when it opens
    app.apply_visibility().await;
    app.publish().await;

    let mut housekeeping = tokio::time::interval(HOUSEKEEPING);
    housekeeping.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut announce = tokio::time::interval(ANNOUNCE_WHILE_SHARING);
    announce.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

    loop {
        tokio::select! {
            _ = tokio::signal::ctrl_c() => break,
            _ = terminate.recv() => break,
            _ = housekeeping.tick() => app.housekeeping().await,
            _ = announce.tick() => app.announce_while_sharing(),
            Some(command) = commands.recv() => app.on_command(command).await,
            Some(event) = web_queue.recv() => app.on_web(event).await,
            event = queue.recv() => match event {
                None => break,
                Some(event) => app.on_event(event).await,
            },
        }
        if app.reexec_pending && !app.transferring() {
            app.reexec().await;
        }
    }
    app.close_notifications(|target| matches!(target, NotificationFor::Consent(_) | NotificationFor::MakeVisible))
        .await;
    if let Some(web) = app.web.take() {
        web.stop();
    }
    app.rqs.stop().await;
    Ok(())
}

/// Takes the bus name, unless another copy of the service has it
async fn take_name(session: &zbus::Connection) -> bool {
    let dbus = match zbus::fdo::DBusProxy::new(session).await {
        Ok(dbus) => dbus,
        Err(err) => {
            warn!("no D-Bus: {err}");
            return false;
        }
    };
    // Just after a restart (see App::reexec) the old copy may still be
    // letting go of the name
    for _ in 0..10 {
        let name = api::BUS_NAME.try_into().expect("a valid bus name");
        match dbus.request_name(name, RequestNameFlags::DoNotQueue.into()).await {
            Ok(RequestNameReply::PrimaryOwner | RequestNameReply::AlreadyOwner) => return true,
            Ok(_) if std::env::var_os("DANPHE_SHARE_RESTARTED").is_some() => {
                tokio::time::sleep(Duration::from_millis(300)).await;
            }
            Ok(_) => return false,
            Err(err) => {
                warn!("couldn't take the name {}: {err}", api::BUS_NAME);
                return false;
            }
        }
    }
    false
}

struct App {
    rqs: RQS,
    /// For events the app sends itself later (see on_closed)
    events: mpsc::UnboundedSender<Event>,
    /// Where to hand files to send; replaced each time the library starts
    send: Option<mpsc::Sender<SendInfo>>,
    endpoints_tx: broadcast::Sender<EndpointInfo>,
    session: zbus::Connection,
    system: Option<zbus::Connection>,
    notifications: NotificationsProxy<'static>,
    to_library: broadcast::Sender<ChannelMessage>,
    downloads: PathBuf,
    settings: Settings,
    settings_path: PathBuf,
    history_path: PathBuf,
    incoming: HashMap<String, Incoming>,
    notification_targets: HashMap<u32, NotificationFor>,
    /// Progress cards of transfers under way, by the library's id
    progress_cards: HashMap<String, ProgressCard>,
    /// The QR page, while it runs
    web: Option<web::WebShare>,
    web_events: mpsc::UnboundedSender<web::WebEvent>,
    /// The notification about files the QR page received, updated in place
    web_notification: Option<u32>,
    /// The QR page's state went to the app this recently
    web_published: Instant,
    links: bluetooth::LinkKeeper,
    state: Arc<Mutex<State>>,
    share: InterfaceRef<Share>,
    /// When the current ten minutes of being visible end
    visible_until: Option<SystemTime>,
    /// Whether the library is announcing this computer
    announced: bool,
    /// Devices to send to, by endpoint id
    endpoints: HashMap<String, EndpointInfo>,
    discovering_since: Option<Instant>,
    /// The search is on but waiting while a phone nearby is sharing
    discovery_paused: bool,
    /// Visibility changed during a transfer: restart the library once it's over
    library_restart_pending: bool,
    /// The name or the folder changed: restart the service once nothing moves
    reexec_pending: bool,
    network_connected: bool,
    last_nearby_beacon: Option<Instant>,
    nudged_at: Option<Instant>,
    last_progress: Instant,
    /// The last id given to a transfer the app shows
    next_key: u64,
}

impl App {
    async fn on_event(&mut self, event: Event) {
        match event {
            Event::Transfer(message) => self.on_transfer(message).await,
            Event::Action(id, action) => self.on_action(id, &action).await,
            Event::Closed(id) => self.on_closed(id).await,
            Event::Sleep(true) => {
                info!("going to sleep: pausing");
                self.rqs.stop().await;
            }
            Event::Sleep(false) => {
                info!("woke up: restarting");
                self.restart(Duration::from_secs(3)).await;
            }
            Event::Network(state) => {
                // A move to a Wi-Fi without a password ends the QR page at once
                if self.web.is_some() {
                    if let Some(reason) = self.qr_page_unsafe().await {
                        self.stop_web_share_for(reason).await;
                    }
                }
                let connected = state == NM_CONNECTED_GLOBAL;
                if connected && !self.network_connected && !self.transferring() {
                    info!("network is back: restarting");
                    self.restart(Duration::from_secs(3)).await;
                }
                self.network_connected = connected;
            }
            // Not a restart: that would also drop a phone that is connecting
            // over Bluetooth at that moment.
            Event::NearbySharing => {
                self.last_nearby_beacon = Some(Instant::now());
                self.pause_search_while_sharing();
                if !self.announced && self.settings.mode == Mode::TenMinutes {
                    self.nudge().await;
                }
            }
            Event::Endpoint(endpoint) => self.on_endpoint(endpoint).await,
            Event::QuestionClosed(notification) => self.on_question_closed(notification).await,
        }
    }

    async fn on_command(&mut self, command: Command) {
        match command {
            Command::SetMode(mode) => self.set_mode(mode).await,
            Command::ShowForTenMinutes => self.show_for_ten_minutes().await,
            Command::SetDeviceName(name) => {
                if name != self.lock().device_name {
                    self.settings.device_name = name;
                    self.save_settings();
                    self.restart_service_soon().await;
                }
            }
            Command::SetSaveFolder(folder) => {
                if Path::new(&folder) != self.downloads {
                    self.settings.save_folder = folder;
                    self.save_settings();
                    self.restart_service_soon().await;
                }
            }
            Command::SetOpenLinks(on) => {
                self.settings.open_links = on;
                self.save_settings();
                self.publish().await;
            }
            Command::SetCopyText(on) => {
                self.settings.copy_text = on;
                self.save_settings();
                self.publish().await;
            }
            Command::Answer { id, accept } => {
                if let Some(view) = self.view(&id).filter(|view| view.state == "asking") {
                    self.answer(&view.lib_id, accept).await;
                }
            }
            Command::Cancel(id) => {
                let Some(view) = self.view(&id).filter(TransferView::active) else { return };
                if view.state == "asking" {
                    self.answer(&view.lib_id, false).await;
                } else {
                    let action = TransferAction::TransferCancel;
                    let message = ChannelMessage { id: view.lib_id, msg: Message::Lib { action } };
                    let _ = self.to_library.send(message);
                }
            }
            Command::Open(id) => {
                if let Some(view) = self.view(&id) {
                    match (&view.url, &view.text, view.paths.as_slice()) {
                        (Some(url), _, _) => open(Path::new(url)),
                        (None, Some(text), _) => {
                            self.copy_to_clipboard(text).await;
                        }
                        (None, None, [one]) => open(Path::new(one)),
                        (None, None, _) => open(&self.downloads),
                    }
                }
            }
            Command::ShowInFolder(id) => {
                if let Some(view) = self.view(&id) {
                    let paths: Vec<PathBuf> = view.paths.iter().map(PathBuf::from).collect();
                    self.show_in_folder(&paths).await;
                }
            }
            Command::CopyText(id) => {
                if let Some(text) = self.view(&id).and_then(|view| view.text) {
                    self.copy_to_clipboard(&text).await;
                }
            }
            Command::ClearHistory(direction) => {
                self.lock()
                    .transfers
                    .retain(|view| view.active() || (direction != "all" && view.direction != direction));
                self.save_history();
                self.publish().await;
            }
            Command::Discover(on) => self.set_discovering(on).await,
            Command::SendFiles { device, paths } => self.send_files(&device, paths).await,
            Command::StartWebShare => self.start_web_share().await,
            Command::StopWebShare => {
                if let Some(web) = self.web.take() {
                    web.stop();
                }
                self.web_notification = None;
                self.publish().await;
            }
            Command::OfferFiles(paths) => {
                if let Some(web) = &self.web {
                    let paths: Vec<String> = paths.iter().map(|path| local_path(path)).collect();
                    web.offer(&paths);
                }
                self.publish().await;
            }
            Command::RemoveOffered(id) => {
                if let Some(web) = &self.web {
                    web.remove(&id);
                }
                self.publish().await;
            }
        }
    }

    // ---- The QR page ----

    async fn start_web_share(&mut self) {
        let unsafe_network = if self.web.is_none() { self.qr_page_unsafe().await } else { None };
        match (&mut self.web, unsafe_network) {
            (Some(web), _) => web.last_activity = Instant::now(),
            (None, Some(reason)) => {
                info!("not starting the QR page: {reason}");
                self.lock().web_error = Some(reason.into());
            }
            (None, None) => {
                let name = self.lock().device_name.clone();
                match web::WebShare::start(name, self.downloads.clone(), self.web_events.clone()).await {
                    Ok(web) => {
                        self.web = Some(web);
                        self.lock().web_error = None;
                    }
                    Err(err) => {
                        warn!("couldn't start the QR page: {err}");
                        self.lock().web_error = Some(err);
                    }
                }
            }
        }
        self.publish().await;
    }

    /// Why the QR page can't run on this network, if it can't. On a Wi-Fi
    /// without a password anyone nearby could read its plain web traffic and
    /// reuse its key; when the network can't be told, it stays off too.
    async fn qr_page_unsafe(&self) -> Option<&'static str> {
        match network::check(self.system.as_ref()).await {
            network::Network::Safe => None,
            network::Network::OpenWifi => Some(QR_OFF_OPEN_WIFI),
            network::Network::Unknown => Some(QR_OFF_UNKNOWN),
        }
    }

    async fn stop_web_share_for(&mut self, reason: &'static str) {
        info!("stopping the QR page: {reason}");
        if let Some(web) = self.web.take() {
            web.stop();
        }
        self.web_notification = None;
        self.lock().web_error = Some(reason.into());
        self.publish().await;
    }

    async fn on_web(&mut self, event: web::WebEvent) {
        let Some(web) = &mut self.web else { return };
        web.last_activity = Instant::now();
        match event {
            web::WebEvent::Activity => {
                // The app counts down from the last use: tell it now and then
                if self.web_published.elapsed() >= Duration::from_secs(30) {
                    self.publish().await;
                }
            }
            web::WebEvent::Received { name, path, size } => {
                web.received.push((name.clone(), path.clone(), size));
                let count = web.received.len();
                let paths: Vec<PathBuf> = web.received.iter().map(|(_, path, _)| path.clone()).collect();
                self.add_view(TransferView {
                    id: String::new(),
                    lib_id: String::new(),
                    direction: "in".into(),
                    peer: "A phone, through the QR code".into(),
                    what: format!("“{name}”"),
                    kind: "files".into(),
                    count: 1,
                    state: "done".into(),
                    pin: None,
                    total_bytes: size,
                    done_bytes: size,
                    paths: vec![path.display().to_string()],
                    url: None,
                    text: None,
                    updated: now(),
                });
                self.save_history();
                let folder = folder_label(&self.downloads);
                let summary = if count == 1 {
                    format!("“{name}” saved to {folder}")
                } else {
                    format!("{count} files saved to {folder}")
                };
                let replaces = self.web_notification.take().unwrap_or(0);
                if replaces != 0 {
                    self.notification_targets.remove(&replaces);
                }
                if let Some(notification) = self
                    .notify_card(
                        replaces,
                        &summary,
                        "From a phone, through the QR code",
                        &["show", "Show in Folder", "open", "Open"],
                        -1,
                        None,
                    )
                    .await
                {
                    self.notification_targets.insert(notification, NotificationFor::Received(paths));
                    self.web_notification = Some(notification);
                }
                self.publish().await;
            }
        }
    }

    /// Every couple of seconds: Bluetooth links, and timers
    async fn housekeeping(&mut self) {
        self.expire_stale_transfers().await;
        if self.announced {
            if let Some(system) = self.system.clone() {
                // A phone reuses its link when someone taps this computer:
                // never close one while a Bluetooth session is open on it
                let sessions_open = rqs_lib::hdl::active_ble_sessions() > 0;
                self.links.check(&system, self.transferring(), sessions_open).await;
            }
        }
        if self.visible_until.is_some_and(|until| SystemTime::now() >= until) {
            info!("ten minutes are up");
            self.visible_until = None;
            self.apply_visibility().await;
            self.publish().await;
        }
        if self.web.as_ref().is_some_and(|web| web.last_activity.elapsed() >= web::IDLE_LIMIT) {
            info!("the QR page went unused: stopping it");
            if let Some(web) = self.web.take() {
                web.stop();
            }
            self.web_notification = None;
            self.publish().await;
        }
        // Checked on every tick while it runs, too: a Wi-Fi can join beside a
        // cable without the overall network state changing
        if self.web.is_some() {
            if let Some(reason) = self.qr_page_unsafe().await {
                self.stop_web_share_for(reason).await;
            }
        }
        if self.discovering_since.is_some_and(|since| since.elapsed() >= DISCOVERY_LIMIT) {
            self.set_discovering(false).await;
        }
        self.pause_search_while_sharing();
        if self.library_restart_pending && !self.transferring() {
            self.library_restart_pending = false;
            self.restart(Duration::from_millis(300)).await;
        }
    }

    /// Some phones with their share screen open spend most of the time off the
    /// home Wi-Fi: their own peer-to-peer search takes the radio for ~30
    /// seconds at a time and hands it back for a few. It finds us over
    /// Bluetooth meanwhile; repeating the Wi-Fi announcement as well catches
    /// those windows. Re-registering the same service just announces it
    /// again; the library's Bluetooth receiver doesn't react to this.
    fn announce_while_sharing(&mut self) {
        if self.phone_sharing() && self.announced {
            self.rqs.change_visibility(Visibility::Visible);
        }
    }

    /// Whether a phone nearby has its share screen open
    fn phone_sharing(&self) -> bool {
        self.last_nearby_beacon.is_some_and(|beacon| beacon.elapsed() < STILL_SHARING)
    }

    /// A phone nearby that is sending isn't somewhere to send to, and on a
    /// Bluetooth 4 chip our search (a beacon of its own, plus scanning) takes
    /// turns on the radio with the advertisement that phone needs to find us:
    /// with the search on, phones sometimes never saw this computer. So the
    /// search waits while a phone nearby is sharing, and resumes after.
    fn pause_search_while_sharing(&mut self) {
        if self.discovering_since.is_none() {
            return;
        }
        let sharing = self.phone_sharing();
        if sharing && !self.discovery_paused {
            info!("a phone nearby is sharing: pausing the search for devices to send to");
            self.rqs.stop_discovery();
            self.discovery_paused = true;
            // A paused search can't notice phones leaving their Receive screen
            self.endpoints.clear();
        } else if !sharing && self.discovery_paused {
            info!("resuming the search for devices to send to");
            self.discovery_paused = false;
            self.begin_discovery();
        }
    }

    /// Whether anything is waiting for an answer or moving (stale transfers
    /// expire, see expire_stale_transfers, so this can't stay true for ever)
    fn transferring(&self) -> bool {
        self.lock().transfers.iter().any(TransferView::active)
    }

    /// A transfer whose connection died without the library saying so would
    /// sit "asking" or "transferring" for ever, and while one does, idle
    /// Bluetooth links are kept open, which keeps this computer from
    /// advertising. Phones give up long before these limits anyway.
    async fn expire_stale_transfers(&mut self) {
        let now = now();
        let stale: Vec<TransferView> = self
            .lock()
            .transfers
            .iter()
            .filter(|view| {
                let limit = if view.state == "transferring" { STALLED_AFTER } else { UNANSWERED_AFTER };
                view.active() && now.saturating_sub(view.updated) >= limit.as_secs()
            })
            .cloned()
            .collect();
        for view in stale {
            info!("{} {} went quiet: marking it as not finished", view.direction, view.what);
            if let Some(transfer) = self.incoming.remove(&view.lib_id) {
                if let Some(notification) = transfer.consent_notification {
                    self.notification_targets.remove(&notification);
                    let _ = self.notifications.close_notification(notification).await;
                }
            }
            self.close_progress_card(&view.lib_id).await;
            self.set_state(&view.lib_id, "failed");
            self.publish().await;
        }
    }

    /// Stops and starts the library, which also starts or stops its Bluetooth
    /// receiver to match the visibility.
    async fn restart(&mut self, pause: Duration) {
        self.rqs.stop().await;
        tokio::time::sleep(pause).await;
        match self.rqs.run().await {
            Ok((send, _)) => {
                self.send = Some(send);
                self.rqs.change_visibility(if self.announced { Visibility::Visible } else { Visibility::Invisible });
                if self.discovering_since.is_some() && !self.discovery_paused {
                    self.begin_discovery();
                }
            }
            Err(err) => warn!("couldn't restart: {err:#}"),
        }
    }

    /// The name and the folder are fixed when the library starts: the service
    /// starts again as a new process, once nothing is moving.
    async fn restart_service_soon(&mut self) {
        self.reexec_pending = true;
        self.lock().restart_pending = true;
        self.publish().await;
    }

    async fn reexec(&mut self) {
        use std::os::unix::process::CommandExt;
        info!("restarting with the new settings");
        self.close_notifications(|target| matches!(target, NotificationFor::Consent(_) | NotificationFor::MakeVisible))
            .await;
        self.rqs.stop().await;
        // Let go of the name first, so the new copy can take it at once
        if let Ok(dbus) = zbus::fdo::DBusProxy::new(&self.session).await {
            if let Ok(name) = api::BUS_NAME.try_into() {
                let _ = dbus.release_name(name).await;
            }
        }
        let err = std::process::Command::new("/proc/self/exe").env("DANPHE_SHARE_RESTARTED", "1").exec();
        warn!("couldn't restart: {err}");
        self.reexec_pending = false;
        self.lock().restart_pending = false;
        self.restart(Duration::from_millis(300)).await;
    }

    // ---- Who can see this computer ----

    async fn set_mode(&mut self, mode: Mode) {
        self.settings.mode = mode;
        self.save_settings();
        self.visible_until = (mode == Mode::TenMinutes).then(|| SystemTime::now() + TEN_MINUTES);
        info!("mode {}", mode.as_str());
        self.apply_visibility().await;
        self.publish().await;
    }

    /// Ten minutes of being visible, from now. In "everyone" it changes
    /// nothing; in "no-one" it's the one-off the person just asked for.
    async fn show_for_ten_minutes(&mut self) {
        if self.settings.mode != Mode::Everyone {
            self.visible_until = Some(SystemTime::now() + TEN_MINUTES);
            self.apply_visibility().await;
        }
        self.publish().await;
    }

    fn should_announce(&self) -> bool {
        self.settings.mode == Mode::Everyone
            || self.visible_until.is_some_and(|until| SystemTime::now() < until)
    }

    /// Tells the library whether to announce this computer
    async fn apply_visibility(&mut self) {
        let announce = self.should_announce();
        if announce {
            // Already shown: the offer to show this computer is moot
            self.close_notifications(|target| matches!(target, NotificationFor::MakeVisible)).await;
        }
        let changed = announce != self.announced;
        self.announced = announce;
        self.rqs.change_visibility(if announce { Visibility::Visible } else { Visibility::Invisible });
        // The Bluetooth receiver only starts or stops with the library
        if changed {
            info!("{}", if announce { "visible to everyone nearby" } else { "hidden" });
            if self.transferring() {
                self.library_restart_pending = true;
            } else {
                self.restart(Duration::from_millis(300)).await;
            }
        }
    }

    /// Hidden, and a phone nearby has just started sharing: offer to show
    /// this computer, the way a phone offers to make itself visible.
    async fn nudge(&mut self) {
        if self.nudged_at.is_some_and(|at| at.elapsed() < NUDGE_AGAIN_AFTER) {
            return;
        }
        self.nudged_at = Some(Instant::now());
        info!("hidden, and a phone nearby is sharing: offering to show this computer");
        let name = self.lock().device_name.clone();
        let body = format!("Let phones nearby see “{name}” for 10 minutes?");
        // Up for 30 s: long enough to answer while the phone is still looking
        if let Some(notification) = self
            .notify("A phone nearby is sharing", &body, &["show", "Show This Computer"], 30_000)
            .await
        {
            self.notification_targets.insert(notification, NotificationFor::MakeVisible);
        }
    }

    // ---- Sending ----

    async fn set_discovering(&mut self, on: bool) {
        if on {
            if self.discovering_since.is_none() {
                info!("looking for devices to send to");
                if self.phone_sharing() {
                    info!("a phone nearby is sharing: the search waits until it's done");
                    self.discovery_paused = true;
                } else {
                    self.begin_discovery();
                }
            }
            self.discovering_since = Some(Instant::now());
        } else if self.discovering_since.take().is_some() {
            info!("stopped looking for devices to send to");
            if !self.discovery_paused {
                self.rqs.stop_discovery();
            }
            self.discovery_paused = false;
            self.endpoints.clear();
        }
        self.publish().await;
    }

    fn begin_discovery(&mut self) {
        if let Err(err) = self.rqs.discovery(self.endpoints_tx.clone()) {
            warn!("couldn't look for devices to send to: {err:#}");
        }
    }

    async fn on_endpoint(&mut self, endpoint: EndpointInfo) {
        if self.discovering_since.is_none() {
            return;
        }
        // The library says a device left with just its id (or present = false)
        let gone = endpoint.present == Some(false)
            || (endpoint.name.is_none() && endpoint.ip.is_none() && endpoint.ble_addr.is_none());
        if gone {
            self.endpoints.remove(&endpoint.id);
        } else {
            self.endpoints.insert(endpoint.id.clone(), endpoint);
        }
        self.publish().await;
    }

    async fn send_files(&mut self, device: &str, paths: Vec<String>) {
        let Some(endpoint) = self.endpoints.get(device).cloned() else {
            self.notify("Couldn't send", "That device isn't nearby any more.", &[], -1).await;
            return;
        };
        let paths: Vec<String> = paths.iter().map(|path| local_path(path)).collect();
        let peer = endpoint.name.clone().filter(|n| !n.trim().is_empty()).unwrap_or_else(|| "the phone".into());
        let addr = match (&endpoint.ip, &endpoint.port) {
            (Some(ip), Some(port)) => format!("{ip}:{port}"),
            _ => String::new(),
        };
        // Over the shared Wi-Fi when the phone was found there, else Bluetooth
        let ble = addr.is_empty() && endpoint.ble_addr.is_some();
        let info = SendInfo {
            id: endpoint.id.clone(),
            name: peer.clone(),
            addr,
            ob: OutboundPayload::Files(paths.clone()),
            ble,
        };
        let Some(send) = self.send.clone() else {
            warn!("can't send: the sharing service isn't running");
            return;
        };
        info!("sending {} file(s) to {peer} over {}", paths.len(), if ble { "Bluetooth" } else { "Wi-Fi" });
        let total_bytes = paths.iter().filter_map(|p| std::fs::metadata(p).ok()).map(|m| m.len()).sum();
        self.add_view(TransferView {
            id: String::new(),
            lib_id: endpoint.id.clone(),
            direction: "out".into(),
            peer,
            what: describe_names(&paths.iter().map(|p| file_name(p)).collect::<Vec<_>>()),
            kind: "files".into(),
            count: paths.len(),
            state: "waiting".into(),
            pin: None,
            total_bytes,
            done_bytes: 0,
            paths,
            url: None,
            text: None,
            updated: now(),
        });
        if send.send(info).await.is_err() {
            warn!("couldn't hand the files over to send");
            self.set_state(&endpoint.id, "failed");
        }
        self.publish().await;
    }

    // ---- Transfers ----

    async fn on_transfer(&mut self, message: ChannelMessage) {
        let Message::Client(client) = message.msg else { return };
        let Some(state) = client.state else { return };
        let id = message.id;
        match (client.kind, client.metadata) {
            (TransferKind::Inbound, Some(metadata)) => self.on_incoming(&id, state, &metadata).await,
            (TransferKind::Outbound, Some(metadata)) => self.on_outgoing(&id, state, &metadata).await,
            // The library reports a dropped connection without any details
            (TransferKind::Inbound, None) if state == TransferState::Disconnected => {
                self.incoming_ended(&id, state, None).await
            }
            (TransferKind::Outbound, None) if state == TransferState::Disconnected => {
                if self.current(&id).is_some_and(|view| view.active()) {
                    self.set_state(&id, "failed");
                    self.publish().await;
                }
            }
            _ => {}
        }
    }

    async fn on_incoming(&mut self, id: &str, state: TransferState, metadata: &TransferMetadata) {
        match state {
            TransferState::WaitingForUserConsent => {
                let already_asking = self.current(id).is_some_and(|view| view.active());
                if already_asking || self.incoming.get(id).is_some_and(|t| t.answered) {
                    return;
                }
                let count = match &metadata.payload {
                    Some(TransferPayload::Files(names)) => names.len(),
                    _ => 0,
                };
                self.add_view(TransferView {
                    id: String::new(),
                    lib_id: id.to_owned(),
                    direction: "in".into(),
                    peer: sender(metadata),
                    what: describe(metadata),
                    kind: payload_kind(metadata).into(),
                    count,
                    state: "asking".into(),
                    pin: metadata.pin_code.clone(),
                    total_bytes: metadata.total_bytes,
                    done_bytes: 0,
                    paths: Vec::new(),
                    url: None,
                    text: None,
                    updated: now(),
                });
                self.ask_consent(id, metadata).await;
                self.publish().await;
            }
            TransferState::ReceivingFiles => self.progress(id, metadata).await,
            TransferState::Finished => {
                let transfer = self.incoming.entry(id.to_owned()).or_default();
                if transfer.finished {
                    return;
                }
                transfer.finished = true;
                if let Some(notification) = transfer.consent_notification.take() {
                    self.notification_targets.remove(&notification);
                    let _ = self.notifications.close_notification(notification).await;
                }
                let replaces = self.take_progress_card(id);
                let (paths, url, text) = self.received(metadata, replaces).await;
                self.update(id, |view| {
                    view.state = "done".into();
                    view.done_bytes = view.total_bytes.max(metadata.ack_bytes);
                    view.paths = paths.iter().map(|path| path.display().to_string()).collect();
                    view.url = url;
                    view.text = text;
                });
                self.incoming.remove(id);
                self.save_history();
                self.publish().await;
            }
            TransferState::Rejected | TransferState::Cancelled | TransferState::Disconnected => {
                self.incoming_ended(id, state, Some(metadata)).await
            }
            _ => {}
        }
    }

    /// An incoming transfer stopped without finishing
    async fn incoming_ended(&mut self, id: &str, state: TransferState, metadata: Option<&TransferMetadata>) {
        let Some(transfer) = self.incoming.remove(id) else { return };
        if let Some(notification) = transfer.consent_notification {
            self.notification_targets.remove(&notification);
            let _ = self.notifications.close_notification(notification).await;
        }
        let failed = transfer.accepted && !transfer.finished;
        if failed {
            let replaces = self.take_progress_card(id);
            let from = metadata.map(sender).or_else(|| self.current(id).map(|view| view.peer));
            let summary = format!("Couldn't receive from {}", from.unwrap_or_else(|| "the phone".into()));
            self.notify_card(replaces, &summary, "The transfer stopped before it finished.", &[], -1, None).await;
        } else {
            self.close_progress_card(id).await;
        }
        let state = match state {
            _ if failed => "failed",
            TransferState::Rejected => "declined",
            _ => "cancelled",
        };
        self.set_state(id, state);
        self.save_history();
        self.publish().await;
    }

    async fn on_outgoing(&mut self, id: &str, state: TransferState, metadata: &TransferMetadata) {
        let Some(view) = self.current(id) else { return };
        if !view.active() {
            return;
        }
        // The phone shows this PIN too: the app shows it so they can be compared
        if view.pin.is_none() && metadata.pin_code.is_some() {
            self.update(id, |view| view.pin = metadata.pin_code.clone());
            self.publish().await;
        }
        match state {
            TransferState::SendingFiles => self.progress(id, metadata).await,
            TransferState::Finished => {
                self.update(id, |view| {
                    view.state = "done".into();
                    view.done_bytes = view.total_bytes;
                });
                info!("sent {} to {}", view.what, view.peer);
                let replaces = self.take_progress_card(id);
                self.notify_card(replaces, &format!("Sent to {}", view.peer), &view.what, &[], -1, None).await;
                self.save_history();
                self.publish().await;
            }
            TransferState::Rejected => {
                self.set_state(id, "declined");
                let replaces = self.take_progress_card(id);
                self.notify_card(replaces, &format!("{} declined", view.peer), &view.what, &[], -1, None).await;
                self.save_history();
                self.publish().await;
            }
            TransferState::Cancelled => {
                self.set_state(id, "cancelled");
                self.close_progress_card(id).await;
                self.save_history();
                self.publish().await;
            }
            TransferState::Disconnected => {
                self.set_state(id, "failed");
                let replaces = self.take_progress_card(id);
                let summary = format!("Couldn't send to {}", view.peer);
                self.notify_card(replaces, &summary, "The connection closed before it finished.", &[], -1, None)
                    .await;
                self.save_history();
                self.publish().await;
            }
            _ => {}
        }
    }

    async fn progress(&mut self, id: &str, metadata: &TransferMetadata) {
        self.update(id, |view| {
            view.state = "transferring".into();
            view.total_bytes = metadata.total_bytes.max(view.total_bytes);
            view.done_bytes = metadata.ack_bytes;
        });
        if self.last_progress.elapsed() >= PROGRESS_EVERY {
            self.last_progress = Instant::now();
            self.publish().await;
        }
        self.show_progress(id, false).await;
    }

    /// Shows or updates a transfer's progress card: what, with whom, how far,
    /// and Cancel. At most once a second, unless `now`.
    async fn show_progress(&mut self, lib_id: &str, now: bool) {
        let Some(view) = self.current(lib_id).filter(TransferView::active) else { return };
        let existing = self.progress_cards.get(lib_id).map(|card| (card.notification, card.shown));
        if let Some((_, shown)) = existing {
            if !now && shown.elapsed() < CARD_EVERY {
                return;
            }
        }
        let summary = if view.direction == "in" {
            format!("Receiving {} from {}", view.what, view.peer)
        } else {
            format!("Sending {} to {}", view.what, view.peer)
        };
        let percent = if view.total_bytes > 0 {
            ((view.done_bytes.min(view.total_bytes) as f64 / view.total_bytes as f64) * 100.0).round() as i32
        } else {
            0
        };
        let body = if view.total_bytes > 0 {
            format!("{} of {}", size_text(view.done_bytes), size_text(view.total_bytes))
        } else {
            "Starting…".to_owned()
        };
        let replaces = existing.map_or(0, |(notification, _)| notification);
        if let Some(notification) =
            self.notify_card(replaces, &summary, &body, &["cancel", "Cancel"], 0, Some(percent)).await
        {
            self.notification_targets.insert(notification, NotificationFor::Progress(lib_id.to_owned()));
            self.progress_cards.insert(lib_id.to_owned(), ProgressCard { notification, shown: Instant::now() });
        }
    }

    /// Takes a transfer's progress card back, for the notification that says
    /// how it ended to take its place; 0 when there was none.
    fn take_progress_card(&mut self, lib_id: &str) -> u32 {
        match self.progress_cards.remove(lib_id) {
            Some(card) => {
                self.notification_targets.remove(&card.notification);
                card.notification
            }
            None => 0,
        }
    }

    /// The transfer ended with nothing to say: its progress card goes away
    async fn close_progress_card(&mut self, lib_id: &str) {
        let notification = self.take_progress_card(lib_id);
        if notification != 0 {
            let _ = self.notifications.close_notification(notification).await;
        }
    }

    async fn ask_consent(&mut self, id: &str, metadata: &TransferMetadata) {
        let summary = format!("{} wants to send {}", sender(metadata), describe_short(metadata));
        let mut body = describe(metadata);
        if let Some(pin) = &metadata.pin_code {
            body.push_str(&format!("\nPIN {pin} should match the phone"));
        }
        match self
            .notify(&summary, &body, &["decline", "Decline", "accept", "Accept"], 0)
            .await
        {
            Some(notification) => {
                info!("asking to accept {} from {}", payload_kind(metadata), sender(metadata));
                self.incoming.entry(id.to_owned()).or_default().consent_notification = Some(notification);
                self.notification_targets
                    .insert(notification, NotificationFor::Consent(id.to_owned()));
            }
            None => {
                // Never accept anything without asking: the app can still answer
                self.incoming.entry(id.to_owned()).or_default();
                warn!("couldn't show the question as a notification; waiting for the app to answer");
            }
        }
    }

    async fn answer(&mut self, id: &str, accept: bool) {
        let Some(transfer) = self.incoming.get_mut(id) else { return };
        if transfer.answered {
            return;
        }
        transfer.answered = true;
        transfer.accepted = accept;
        let notification = transfer.consent_notification.take();
        let action = if accept { TransferAction::ConsentAccept } else { TransferAction::ConsentDecline };
        let _ = self.to_library.send(ChannelMessage { id: id.to_owned(), msg: Message::Lib { action } });
        info!("{} {id}", if accept { "accepted" } else { "declined" });
        if let Some(notification) = notification {
            // Forget it first, so its closing isn't taken as a decline
            self.notification_targets.remove(&notification);
            let _ = self.notifications.close_notification(notification).await;
        }
        if accept {
            self.show_progress(id, true).await;
        } else {
            self.set_state(id, "declined");
            // Nothing more to follow: the library doesn't always say the
            // transfer ended, and a leftover entry counted as one in progress
            self.incoming.remove(id);
            self.save_history();
        }
        self.publish().await;
    }

    async fn on_action(&mut self, notification: u32, action: &str) {
        match self.notification_targets.get(&notification) {
            Some(NotificationFor::Consent(id)) => {
                let id = id.clone();
                self.answer(&id, action == "accept").await;
            }
            Some(NotificationFor::Received(paths)) => {
                let paths = paths.clone();
                match action {
                    "open" => open(paths.first().filter(|_| paths.len() == 1).unwrap_or(&self.downloads)),
                    "show" => self.show_in_folder(&paths).await,
                    _ => {}
                }
            }
            Some(NotificationFor::MakeVisible) => {
                if action == "show" {
                    self.show_for_ten_minutes().await;
                }
            }
            Some(NotificationFor::OpenLink(url)) => {
                if action == "open" {
                    open(Path::new(&url.clone()));
                }
            }
            Some(NotificationFor::Progress(lib_id)) => {
                if action == "cancel" {
                    let action = TransferAction::TransferCancel;
                    let message = ChannelMessage { id: lib_id.clone(), msg: Message::Lib { action } };
                    let _ = self.to_library.send(message);
                }
            }
            Some(NotificationFor::CopyText(text)) => {
                if action == "copy" {
                    let text = text.clone();
                    self.copy_to_clipboard(&text).await;
                }
            }
            None => {}
        }
    }

    /// Takes down our notifications whose buttons no longer mean anything,
    /// e.g. on the way out, where they'd outlive us with buttons nobody
    /// listens to any more
    async fn close_notifications(&mut self, which: impl Fn(&NotificationFor) -> bool) {
        let open: Vec<u32> = self
            .notification_targets
            .iter()
            .filter(|(_, target)| which(target))
            .map(|(id, _)| *id)
            .collect();
        for id in open {
            self.notification_targets.remove(&id);
            let _ = self.notifications.close_notification(id).await;
        }
    }

    async fn on_closed(&mut self, notification: u32) {
        // Closing the question without answering it means no. But clicking
        // Accept also closes it, and the "closed" signal can reach us before
        // the "Accept" one (they come in on separate streams): answering at
        // once declined transfers people had accepted. So wait a moment for
        // the button press before taking the close as a no.
        if matches!(self.notification_targets.get(&notification), Some(NotificationFor::Consent(_))) {
            let events = self.events.clone();
            tokio::spawn(async move {
                tokio::time::sleep(CLOSE_MEANS_NO_AFTER).await;
                let _ = events.send(Event::QuestionClosed(notification));
            });
        }
    }

    /// The question closed a moment ago and no button press came with it
    async fn on_question_closed(&mut self, notification: u32) {
        if let Some(NotificationFor::Consent(id)) = self.notification_targets.remove(&notification) {
            let unanswered = match self.incoming.get_mut(&id) {
                Some(transfer) => {
                    transfer.consent_notification = None;
                    !transfer.answered
                }
                None => false,
            };
            if unanswered {
                info!("the question was closed without an answer: declining");
                self.answer(&id, false).await;
            }
        }
    }

    /// Does what a finished transfer calls for; returns the files saved, the
    /// link and the text, for the app.
    async fn received(
        &mut self,
        metadata: &TransferMetadata,
        replaces: u32,
    ) -> (Vec<PathBuf>, Option<String>, Option<String>) {
        let from = sender(metadata);
        let folder = folder_label(&self.downloads);
        match &metadata.payload {
            Some(TransferPayload::Files(names)) => {
                let paths: Vec<PathBuf> = names.iter().map(|n| received_path(&self.downloads, n)).collect();
                let summary = match names.as_slice() {
                    [one] => format!("“{one}” saved to {folder}"),
                    many => format!("{} files saved to {folder}", many.len()),
                };
                info!("received {} file(s) from {from}", names.len());
                if let Some(notification) = self
                    .notify_card(
                        replaces,
                        &summary,
                        &format!("From {from}"),
                        &["show", "Show in Folder", "open", "Open"],
                        -1,
                        None,
                    )
                    .await
                {
                    self.notification_targets.insert(notification, NotificationFor::Received(paths.clone()));
                }
                (paths, None, None)
            }
            Some(TransferPayload::Url(url)) => {
                let url = url.trim().to_owned();
                info!("received a link from {from}");
                if self.settings.open_links {
                    open(Path::new(&url));
                    self.notify(&format!("Opened a link from {from}"), &url, &[], -1).await;
                } else if let Some(notification) =
                    self.notify(&format!("A link from {from}"), &url, &["open", "Open"], -1).await
                {
                    self.notification_targets.insert(notification, NotificationFor::OpenLink(url.clone()));
                }
                (Vec::new(), Some(url), None)
            }
            Some(TransferPayload::Text(text)) => {
                info!("received text from {from}");
                let kept: String = text.chars().take(KEEP_TEXT).collect();
                if self.settings.copy_text && self.copy_to_clipboard(text).await {
                    self.notify(&format!("Copied text from {from}"), &preview(text), &[], -1).await;
                } else if let Some(notification) =
                    self.notify(&format!("Text from {from}"), &preview(text), &["copy", "Copy"], -1).await
                {
                    self.notification_targets.insert(notification, NotificationFor::CopyText(kept.clone()));
                }
                (Vec::new(), None, Some(kept))
            }
            Some(TransferPayload::Wifi { ssid, .. }) => {
                self.notify(&format!("{from} shared a Wi-Fi network"), ssid, &[], -1).await;
                (Vec::new(), None, None)
            }
            None => (Vec::new(), None, None),
        }
    }

    // ---- What the app sees ----

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// A transfer by the app's id
    fn view(&self, id: &str) -> Option<TransferView> {
        self.lock().transfers.iter().find(|view| view.id == id).cloned()
    }

    /// The transfer the library means by its id: the newest one with it
    fn current(&self, lib_id: &str) -> Option<TransferView> {
        self.lock().transfers.iter().find(|view| !view.lib_id.is_empty() && view.lib_id == lib_id).cloned()
    }

    /// Changes the transfer the library means by its id
    fn update(&self, lib_id: &str, change: impl FnOnce(&mut TransferView)) {
        if let Some(view) = self.lock().transfers.iter_mut().find(|view| !view.lib_id.is_empty() && view.lib_id == lib_id) {
            change(view);
            view.updated = now();
        }
    }

    fn add_view(&mut self, mut view: TransferView) {
        self.next_key += 1;
        view.id = self.next_key.to_string();
        let mut state = self.lock();
        state.transfers.insert(0, view);
        state.transfers.truncate(store::KEEP_HISTORY);
    }

    fn set_state(&self, lib_id: &str, new_state: &str) {
        self.update(lib_id, |view| view.state = new_state.into());
    }

    fn save_history(&self) {
        let transfers = self.lock().transfers.clone();
        store::save_history(&self.history_path, &transfers);
    }

    fn save_settings(&self) {
        store::save_settings(&self.settings_path, &self.settings);
    }

    /// Copies our state to the D-Bus side and tells listeners it changed
    async fn publish(&mut self) {
        self.web_published = Instant::now();
        let web = self.web.as_ref().map(|web| {
            let left = web::IDLE_LIMIT.saturating_sub(web.last_activity.elapsed());
            WebView {
                url: web.url.clone(),
                qr: web.qr.clone(),
                until: now() + left.as_secs(),
                offered: web
                    .offered()
                    .into_iter()
                    .map(|item| OfferedView { id: item.id, name: item.name, size: item.size })
                    .collect(),
                received: web
                    .received
                    .iter()
                    .map(|(name, _, size)| WebReceivedView { name: name.clone(), size: *size })
                    .collect(),
            }
        });
        {
            let visible_until = self
                .visible_until
                .filter(|_| self.settings.mode != Mode::Everyone)
                .and_then(|until| until.duration_since(UNIX_EPOCH).ok())
                .map_or(0, |until| until.as_secs());
            let mut state = self.lock();
            state.mode = self.settings.mode;
            state.visible = self.announced;
            state.visible_until = visible_until;
            state.discovering = self.discovering_since.is_some();
            state.devices = device_views(&self.endpoints);
            state.settings = Some(settings_view(&self.settings, &self.downloads));
            state.web = web;
        }
        let _ = Share::state_changed(self.share.signal_emitter()).await;
    }

    // ---- Desktop helpers ----

    async fn copy_to_clipboard(&self, text: &str) -> bool {
        if let Ok(clipboard) = ClipboardProxy::new(&self.session).await {
            match clipboard.set_text(text).await {
                Ok(()) => return true,
                Err(err) => warn!("couldn't put the text on the clipboard: {err}"),
            }
        }
        false
    }

    async fn show_in_folder(&self, paths: &[PathBuf]) {
        let uris: Vec<String> = paths
            .iter()
            .filter(|p| p.exists())
            .map(|p| format!("file://{}", p.display()))
            .collect();
        let uris: Vec<&str> = uris.iter().map(String::as_str).collect();
        let shown = match FileManagerProxy::new(&self.session).await {
            Ok(fm) if !uris.is_empty() => fm.show_items(&uris, "").await.is_ok(),
            _ => false,
        };
        if !shown {
            open(&self.downloads);
        }
    }

    async fn notify(&self, summary: &str, body: &str, actions: &[&str], timeout: i32) -> Option<u32> {
        self.notify_card(0, summary, body, actions, timeout, None).await
    }

    /// A notification, in place of `replaces` (0 for a new one), with a
    /// progress bar when `percent` is given
    async fn notify_card(
        &self,
        replaces: u32,
        summary: &str,
        body: &str,
        actions: &[&str],
        timeout: i32,
        percent: Option<i32>,
    ) -> Option<u32> {
        let mut hints = HashMap::new();
        hints.insert("desktop-entry", Value::from(DESKTOP_ENTRY));
        if let Some(percent) = percent {
            hints.insert("value", Value::from(percent.clamp(0, 100)));
        }
        match self
            .notifications
            .notify(APP_NAME, replaces, ICON, summary, body, actions, hints, timeout)
            .await
        {
            Ok(id) => Some(id),
            Err(err) => {
                warn!("couldn't show a notification: {err}");
                None
            }
        }
    }
}

/// Turns the library's messages and the D-Bus signals we care about into
/// one stream of events for the main loop.
async fn forward_events(
    notifications: &NotificationsProxy<'static>,
    system: Option<&zbus::Connection>,
    from_library: broadcast::Receiver<ChannelMessage>,
    nearby: broadcast::Receiver<()>,
    endpoints: broadcast::Receiver<EndpointInfo>,
    events: mpsc::UnboundedSender<Event>,
) -> Result<()> {
    forward(from_library, events.clone(), Event::Transfer);
    forward(nearby, events.clone(), |()| Event::NearbySharing);
    forward(endpoints, events.clone(), Event::Endpoint);

    let mut actions = notifications.receive_action_invoked().await?;
    let tx = events.clone();
    tokio::spawn(async move {
        while let Some(signal) = actions.next().await {
            if let Ok(args) = signal.args() {
                let _ = tx.send(Event::Action(args.id, args.action_key));
            }
        }
    });

    let mut closed = notifications.receive_notification_closed().await?;
    let tx = events.clone();
    tokio::spawn(async move {
        while let Some(signal) = closed.next().await {
            if let Ok(args) = signal.args() {
                let _ = tx.send(Event::Closed(args.id));
            }
        }
    });

    // Sleep and network changes are on the system bus. Sharing works without
    // them, it just won't recover by itself after sleep.
    let Some(system) = system else {
        warn!("no system bus, so no recovery after sleep");
        return Ok(());
    };
    if let Ok(login) = LoginManagerProxy::new(system).await {
        if let Ok(mut sleeps) = login.receive_prepare_for_sleep().await {
            let tx = events.clone();
            tokio::spawn(async move {
                while let Some(signal) = sleeps.next().await {
                    if let Ok(args) = signal.args() {
                        let _ = tx.send(Event::Sleep(args.start));
                    }
                }
            });
        }
    }
    if let Ok(network) = NetworkManagerProxy::new(system).await {
        if let Ok(mut changes) = network.receive_state_changed().await {
            let tx = events.clone();
            tokio::spawn(async move {
                while let Some(signal) = changes.next().await {
                    if let Ok(args) = signal.args() {
                        let _ = tx.send(Event::Network(args.state));
                    }
                }
            });
        }
    }
    Ok(())
}

/// Forwards everything a library channel says into the main loop's events
fn forward<T: Clone + Send + 'static>(
    mut receiver: broadcast::Receiver<T>,
    events: mpsc::UnboundedSender<Event>,
    wrap: impl Fn(T) -> Event + Send + 'static,
) {
    tokio::spawn(async move {
        loop {
            match receiver.recv().await {
                Ok(item) => {
                    if events.send(wrap(item)).is_err() {
                        break;
                    }
                }
                Err(broadcast::error::RecvError::Lagged(skipped)) => warn!("missed {skipped} updates"),
                Err(broadcast::error::RecvError::Closed) => break,
            }
        }
    });
}

/// The name phones see when the person hasn't picked one: "Danphe laptop",
/// "Danphe desktop" and so on, never the network name (which carries the
/// first name of whoever installed the computer).
fn default_name() -> String {
    let chassis = std::process::Command::new("hostnamectl")
        .arg("chassis")
        .output()
        .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_owned())
        .unwrap_or_default();
    match chassis.as_str() {
        "laptop" | "convertible" => "Danphe laptop".into(),
        "desktop" | "server" => "Danphe desktop".into(),
        "tablet" => "Danphe tablet".into(),
        _ => "Danphe computer".into(),
    }
}

/// Received files go here: the folder chosen in Settings if it still exists,
/// else Downloads
fn save_folder(settings: &Settings) -> PathBuf {
    let chosen = PathBuf::from(&settings.save_folder);
    if !settings.save_folder.is_empty() && chosen.is_dir() {
        return chosen;
    }
    dirs::download_dir()
        .or_else(|| dirs::home_dir().map(|home| home.join("Downloads")))
        .unwrap_or_else(|| PathBuf::from("."))
}

fn settings_view(settings: &Settings, downloads: &Path) -> SettingsView {
    SettingsView {
        save_folder: downloads.display().to_string(),
        open_links: settings.open_links,
        copy_text: settings.copy_text,
    }
}

/// "Downloads", or the folder's own name
fn folder_label(folder: &Path) -> String {
    folder.file_name().map_or_else(|| folder.display().to_string(), |name| name.to_string_lossy().into_owned())
}

/// Devices to send to, one per name: a phone found over both Wi-Fi and
/// Bluetooth is listed once, preferring Wi-Fi (faster)
fn device_views(endpoints: &HashMap<String, EndpointInfo>) -> Vec<DeviceView> {
    let mut by_name: HashMap<String, DeviceView> = HashMap::new();
    for endpoint in endpoints.values() {
        let name = endpoint.name.clone().filter(|n| !n.trim().is_empty()).unwrap_or_else(|| "Unknown device".into());
        let via = if endpoint.ip.is_some() { "wifi" } else { "bluetooth" };
        let kind = match endpoint.rtype {
            Some(DeviceType::Phone) => "phone",
            Some(DeviceType::Tablet) => "tablet",
            Some(DeviceType::Laptop) => "laptop",
            _ => "unknown",
        };
        let view = DeviceView { id: endpoint.id.clone(), name: name.clone(), kind, via };
        match by_name.get(&name) {
            Some(existing) if existing.via == "wifi" => {}
            _ => {
                by_name.insert(name, view);
            }
        }
    }
    let mut views: Vec<DeviceView> = by_name.into_values().collect();
    views.sort_by(|a, b| a.name.cmp(&b.name));
    views
}

/// "340 KB", "5.2 MB"
fn size_text(bytes: u64) -> String {
    match bytes {
        0..1_000 => format!("{bytes} bytes"),
        1_000..1_000_000 => format!("{:.0} KB", bytes as f64 / 1e3),
        1_000_000..1_000_000_000 => format!("{:.1} MB", bytes as f64 / 1e6),
        _ => format!("{:.1} GB", bytes as f64 / 1e9),
    }
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |since| since.as_secs())
}

/// A path from the app: plain, or a file:// URL with %-escapes
fn local_path(path: &str) -> String {
    let Some(rest) = path.strip_prefix("file://") else {
        return path.to_owned();
    };
    let bytes = rest.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let escaped = (bytes[i] == b'%')
            .then(|| bytes.get(i + 1..i + 3))
            .flatten()
            .and_then(|hex| std::str::from_utf8(hex).ok())
            .and_then(|hex| u8::from_str_radix(hex, 16).ok());
        match escaped {
            Some(byte) => {
                decoded.push(byte);
                i += 3;
            }
            None => {
                decoded.push(bytes[i]);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&decoded).into_owned()
}

fn file_name(path: &str) -> String {
    Path::new(path).file_name().map_or_else(|| path.to_owned(), |name| name.to_string_lossy().into_owned())
}

fn sender(metadata: &TransferMetadata) -> String {
    metadata
        .source
        .as_ref()
        .map(|s| s.name.trim().to_owned())
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| "A nearby device".into())
}

fn payload_kind(metadata: &TransferMetadata) -> &'static str {
    match metadata.payload_kind {
        TransferPayloadKind::Files => "files",
        TransferPayloadKind::Text => "text",
        TransferPayloadKind::Url => "link",
        TransferPayloadKind::WiFi => "wifi",
    }
}

/// For a question's title: "a file", "3 files", "a link"…
fn describe_short(metadata: &TransferMetadata) -> String {
    match (&metadata.payload_kind, &metadata.payload) {
        (TransferPayloadKind::Files, Some(TransferPayload::Files(names))) if names.len() > 1 => {
            format!("{} files", names.len())
        }
        (TransferPayloadKind::Files, _) => "a file".into(),
        (TransferPayloadKind::Url, _) => "a link".into(),
        (TransferPayloadKind::Text, _) => "some text".into(),
        (TransferPayloadKind::WiFi, _) => "a Wi-Fi network".into(),
    }
}

fn describe_names(names: &[String]) -> String {
    match names {
        [one] => format!("“{one}”"),
        [first, rest @ ..] => format!("“{first}” and {} more", rest.len()),
        [] => "Files".into(),
    }
}

fn describe(metadata: &TransferMetadata) -> String {
    match (&metadata.payload_kind, &metadata.payload) {
        (TransferPayloadKind::Files, Some(TransferPayload::Files(names))) => describe_names(names),
        (TransferPayloadKind::Url, _) => {
            format!("A link: {}", metadata.payload_preview.clone().unwrap_or_default())
        }
        (TransferPayloadKind::Text, _) => preview(&metadata.payload_preview.clone().unwrap_or_default()),
        (TransferPayloadKind::WiFi, _) => "A Wi-Fi network".into(),
        _ => "Files".into(),
    }
}

fn preview(text: &str) -> String {
    let flat: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() > 140 {
        format!("“{}…”", flat.chars().take(140).collect::<String>())
    } else {
        format!("“{flat}”")
    }
}

/// Where the library saved a file: "name.ext", or "name (2).ext" when that
/// name was already taken. Picks the newest of those.
fn received_path(dir: &Path, name: &str) -> PathBuf {
    let original = dir.join(name);
    let stem = Path::new(name).file_stem().and_then(|s| s.to_str()).unwrap_or(name).to_owned();
    let extension = Path::new(name).extension().and_then(|e| e.to_str()).map(str::to_owned);
    let mut seen = HashSet::new();
    let mut best: Option<(SystemTime, PathBuf)> = None;
    for counter in 0..200 {
        let candidate = if counter == 0 {
            original.clone()
        } else {
            let file = match &extension {
                Some(ext) => format!("{stem} ({counter}).{ext}"),
                None => format!("{stem} ({counter})"),
            };
            dir.join(file)
        };
        if !seen.insert(candidate.clone()) {
            continue;
        }
        let Ok(modified) = candidate.metadata().and_then(|m| m.modified()) else {
            if counter > 0 {
                break;
            }
            continue;
        };
        if best.as_ref().is_none_or(|(time, _)| modified > *time) {
            best = Some((modified, candidate));
        }
    }
    best.map(|(_, path)| path).unwrap_or(original)
}

fn open(target: &Path) {
    if let Err(err) = std::process::Command::new("xdg-open").arg(target).spawn() {
        warn!("couldn't open {}: {err}", target.display());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_urls_become_paths() {
        assert_eq!(local_path("file:///home/a/My%20Photo.jpg"), "/home/a/My Photo.jpg");
        assert_eq!(local_path("/home/a/b.txt"), "/home/a/b.txt");
        assert_eq!(local_path("file:///bad%zzescape"), "/bad%zzescape");
    }

    #[test]
    fn names_read_naturally() {
        assert_eq!(describe_names(&["a.jpg".into()]), "“a.jpg”");
        assert_eq!(describe_names(&["a.jpg".into(), "b.jpg".into(), "c.jpg".into()]), "“a.jpg” and 2 more");
        assert_eq!(describe_names(&[]), "Files");
    }

    #[test]
    fn sizes_read_naturally() {
        assert_eq!(size_text(512), "512 bytes");
        assert_eq!(size_text(340_000), "340 KB");
        assert_eq!(size_text(5_163_876), "5.2 MB");
    }

    #[test]
    fn long_text_is_shortened() {
        let long = "word ".repeat(100);
        let shown = preview(&long);
        assert!(shown.chars().count() <= 143);
        assert!(shown.ends_with("…”"));
        assert_eq!(preview("  two\n words "), "“two words”");
    }

    #[test]
    fn a_renamed_copy_is_found() {
        let dir = std::env::temp_dir().join(format!("danphe-share-received-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.txt"), "old").unwrap();
        std::thread::sleep(Duration::from_millis(20));
        std::fs::write(dir.join("a (1).txt"), "new").unwrap();
        assert_eq!(received_path(&dir, "a.txt"), dir.join("a (1).txt"));
        assert_eq!(received_path(&dir, "missing.txt"), dir.join("missing.txt"));
        let _ = std::fs::remove_dir_all(dir);
    }
}
