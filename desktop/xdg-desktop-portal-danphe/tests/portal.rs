// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The portals on a private session bus, a dbus-daemon each test starts,
//! with stand-ins for danphe-services, the file manager's chooser and the
//! screen saver that take exactly the types the real ones take; and with
//! the real xdg-desktop-portal frontend where it is installed.
//!
//! Like the portal itself, this runs as a session of its own: the program
//! sets private XDG folders before anything starts and no display is
//! reachable, so a screen cast Start can only fail cleanly; streaming is
//! checked against a live session.
//!
//! The portal runs in this process on a thread of its own, as the program
//! runs it but with the settings file a test gives it. With
//! PORTAL_UNDER_TEST naming a program, that program is started instead, so
//! the same tests run against another build of the portal; the tests that
//! need a settings file then write the user's own, and only run when
//! PORTAL_TEST_HOME_IS_SCRATCH=1 says that is harmless. PORTAL_PROGRAM names
//! the program the tests that need a process start, and PORTAL_DATA_DIR the
//! portal's data files for the frontend, where the build tree is not at hand.
//!
//!   cargo test --test portal [filter]

use std::collections::BTreeMap;
use std::fs;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use danphe_base::{EventLoop, LoopHandle};
use danphe_portal::bus::Bus as PortalBus;
use danphe_portal::{Portals, request_name};
use futures_lite::StreamExt;
use zbus::message::Type as MessageType;
use zbus::object_server::SignalEmitter;
use zbus::zvariant::{ObjectPath, OwnedObjectPath, OwnedValue, Value};
use zbus::{Connection, MatchRule, Message, MessageStream, connection, interface};

const SERVICE: &str = "org.freedesktop.impl.portal.desktop.danphe";
const PATH: &str = "/org/freedesktop/portal/desktop";
const SETTINGS: &str = "org.freedesktop.impl.portal.Settings";
const NAMESPACE: &str = "org.freedesktop.appearance";
const REQUEST: &str = "/org/freedesktop/portal/desktop/request/test/";
const SESSION: &str = "/org/freedesktop/portal/desktop/session/test/";
const SCREEN_CAST: &str = "org.freedesktop.impl.portal.ScreenCast";
const SESSION_INTERFACE: &str = "org.freedesktop.impl.portal.Session";
const FILE_CHOOSER: &str = "org.freedesktop.impl.portal.FileChooser";
const INHIBIT: &str = "org.freedesktop.impl.portal.Inhibit";
const REQUEST_INTERFACE: &str = "org.freedesktop.impl.portal.Request";
const FRONTEND: &str = "/usr/libexec/xdg-desktop-portal";

type Options = BTreeMap<String, Value<'static>>;
type Results = BTreeMap<String, OwnedValue>;
type Filter = (String, Vec<(u32, String)>);

fn block<T>(future: impl std::future::Future<Output = T>) -> T {
    async_io::block_on(future)
}

fn wait_until(timeout: Duration, mut condition: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        if condition() {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn path(text: &str) -> ObjectPath<'static> {
    ObjectPath::try_from(text.to_owned()).unwrap()
}

// A private bus, with the standard service folders, so the frontend's own
// helpers can be started on it as on a session bus; gone with the value.
struct Daemon {
    child: Child,
    address: String,
    folder: tempfile::TempDir,
}

impl Daemon {
    fn start() -> Daemon {
        let folder = tempfile::tempdir().unwrap();
        let config = folder.path().join("bus.conf");
        let socket = folder.path().join("bus");
        fs::write(
            &config,
            format!(
                "<!DOCTYPE busconfig PUBLIC \"-//freedesktop//DTD D-Bus Bus Configuration 1.0//EN\" \
                 \"http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd\">\n<busconfig>\n<type>session</type>\n\
                 <listen>unix:path={}</listen>\n<auth>EXTERNAL</auth>\n<standard_session_servicedirs/>\n\
                 <policy context=\"default\">\n<allow send_destination=\"*\" eavesdrop=\"true\"/>\n\
                 <allow eavesdrop=\"true\"/>\n<allow own=\"*\"/>\n</policy>\n</busconfig>\n",
                socket.display()
            ),
        )
        .unwrap();
        let mut child = Command::new("dbus-daemon")
            .arg(format!("--config-file={}", config.display()))
            .args(["--nofork", "--print-address"])
            .stdout(Stdio::piped())
            .spawn()
            .expect("dbus-daemon, for a private bus");
        let mut address = String::new();
        BufReader::new(child.stdout.take().unwrap()).read_line(&mut address).unwrap();
        Daemon { child, address: address.trim().to_owned(), folder }
    }

    fn connect(&self) -> Connection {
        block(connection::Builder::address(self.address.as_str()).unwrap().build()).unwrap()
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

// The portal under test.
enum Portal {
    InProcess { handle: LoopHandle, thread: Option<JoinHandle<()>> },
    Process { child: Child },
}

fn under_test() -> Option<String> {
    std::env::var("PORTAL_UNDER_TEST").ok().filter(|program| !program.is_empty())
}

// The program the tests that need a process start: the one under test,
// else PORTAL_PROGRAM, else this build's.
fn executable() -> String {
    under_test()
        .or_else(|| std::env::var("PORTAL_PROGRAM").ok().filter(|program| !program.is_empty()))
        .unwrap_or_else(|| env!("CARGO_BIN_EXE_xdg-desktop-portal-danphe").to_owned())
}

// The program under test reads the user's own settings file, which the
// tests write and remove only where PORTAL_TEST_HOME_IS_SCRATCH=1 says the
// home folder is a scratch one, as in a container.
fn home_is_scratch() -> bool {
    std::env::var("PORTAL_TEST_HOME_IS_SCRATCH").as_deref() == Ok("1")
}

/// Whether a test may give the portal a settings file of its own.
fn settings_file_possible() -> bool {
    under_test().is_none() || home_is_scratch()
}

// The portal's data files, for the frontend: PORTAL_DATA_DIR, else the
// source tree's.
fn data_dir() -> PathBuf {
    std::env::var_os("PORTAL_DATA_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("data"))
}

impl Portal {
    // `saved` writes danphe-services' settings file first.
    fn start(daemon: &Daemon, saved: Option<bool>) -> Portal {
        let config = match under_test() {
            Some(_) => PathBuf::from(danphe_base::paths::danphe_config("services")),
            None => daemon.folder.path().join("services.conf"),
        };
        match saved {
            Some(dark) => {
                assert!(settings_file_possible(), "the user's own settings file is not the tests' to write");
                fs::create_dir_all(config.parent().unwrap()).unwrap();
                fs::write(&config, format!("[Appearance]\nDarkMode={dark}\n")).unwrap();
            }
            None if under_test().is_some() && home_is_scratch() => {
                let _ = fs::remove_file(&config);
            }
            None => {}
        }
        let client = daemon.connect();
        let portal = match under_test() {
            Some(program) => {
                let child = Command::new(program)
                    .env("DBUS_SESSION_BUS_ADDRESS", &daemon.address)
                    .stderr(fs::File::create(daemon.folder.path().join("portal.log")).unwrap())
                    .spawn()
                    .unwrap();
                Portal::Process { child }
            }
            None => {
                let address = daemon.address.clone();
                let (sender, receiver) = std::sync::mpsc::channel();
                let thread = std::thread::spawn(move || {
                    let event_loop = EventLoop::new().unwrap();
                    let connection = block(connection::Builder::address(address.as_str()).unwrap().build()).unwrap();
                    let bus = PortalBus::new(connection, &event_loop);
                    let portals = Portals::new(&bus, &event_loop, config.to_str().unwrap());
                    assert!(portals.publish());
                    assert!(request_name(&bus, &event_loop));
                    sender.send(event_loop.handle()).unwrap();
                    event_loop.run();
                    drop(portals);
                    bus.flush(Duration::from_secs(1));
                });
                let handle = receiver.recv().unwrap();
                Portal::InProcess { handle, thread: Some(thread) }
            }
        };
        assert!(wait_until(Duration::from_secs(10), || owned(&client, SERVICE)), "the portal did not take its name");
        // As the portal's own subscriptions settle on the bus.
        std::thread::sleep(Duration::from_millis(20));
        portal
    }
}

impl Drop for Portal {
    fn drop(&mut self) {
        match self {
            Portal::InProcess { handle, thread } => {
                handle.post(|| {
                    if let Some(current) = EventLoop::current() {
                        current.quit(0);
                    }
                });
                if let Some(thread) = thread.take() {
                    let _ = thread.join();
                }
            }
            Portal::Process { child } => {
                // SAFETY: a signal to our own child.
                unsafe { libc::kill(child.id() as i32, libc::SIGTERM) };
                let _ = child.wait();
            }
        }
    }
}

fn owned(connection: &Connection, name: &str) -> bool {
    let reply = block(connection.call_method(
        Some("org.freedesktop.DBus"),
        "/org/freedesktop/DBus",
        Some("org.freedesktop.DBus"),
        "NameHasOwner",
        &(name,),
    ));
    reply.ok().and_then(|reply| reply.body().deserialize::<bool>().ok()).unwrap_or(false)
}

fn call<B>(connection: &Connection, path: &str, interface: &str, method: &str, body: &B) -> zbus::Result<Message>
where
    B: serde::Serialize + zbus::zvariant::DynamicType,
{
    block(connection.call_method(Some(SERVICE), path, Some(interface), method, body))
}

// The error's name and text.
fn error_of(result: zbus::Result<Message>) -> (String, String) {
    match result {
        Err(zbus::Error::MethodError(name, text, _)) => (name.to_string(), text.unwrap_or_default()),
        Err(other) => (format!("{other}"), String::new()),
        Ok(_) => (String::new(), String::new()),
    }
}

fn signature(message: &Message) -> String {
    message.body().signature().to_string_no_parens()
}

fn response(reply: zbus::Result<Message>) -> (u32, Results) {
    let reply = reply.expect("a reply");
    assert_eq!(signature(&reply), "ua{sv}");
    reply.body().deserialize().unwrap()
}

fn read(connection: &Connection, service: &str, interface: &str, method: &str) -> u32 {
    let reply =
        block(connection.call_method(Some(service), PATH, Some(interface), method, &(NAMESPACE, "color-scheme")))
            .expect("Read");
    assert_eq!(signature(&reply), "v");
    let value: OwnedValue = reply.body().deserialize().unwrap();
    match &*value {
        Value::U32(value) => *value,
        other => panic!("color-scheme as {other:?}"),
    }
}

fn read_scheme(connection: &Connection) -> u32 {
    read(connection, SERVICE, SETTINGS, "Read")
}

// Messages of a kind, as they arrive, gathered on a thread of their own.
struct Gathered {
    messages: Arc<Mutex<Vec<Message>>>,
}

impl Gathered {
    fn new(connection: &Connection, rule: MatchRule<'static>) -> Gathered {
        let messages = Arc::new(Mutex::new(Vec::new()));
        let stream = block(MessageStream::for_match_rule(rule, connection, Some(256))).unwrap();
        let sink = messages.clone();
        std::thread::spawn(move || {
            block(async move {
                let mut stream = stream;
                while let Some(Ok(message)) = stream.next().await {
                    sink.lock().unwrap().push(message);
                }
            })
        });
        Gathered { messages }
    }

    fn count(&self) -> usize {
        self.messages.lock().unwrap().len()
    }

    fn all(&self) -> Vec<Message> {
        self.messages.lock().unwrap().clone()
    }
}

fn signal_rule(interface: &'static str, member: &'static str) -> MatchRule<'static> {
    MatchRule::builder().msg_type(MessageType::Signal).interface(interface).unwrap().member(member).unwrap().build()
}

// Sends the calls back to back, in this order, and waits for every reply.
fn back_to_back(connection: &Connection, messages: Vec<Message>) -> Vec<Message> {
    let mut stream = MessageStream::from(connection);
    let serials: Vec<u32> = messages.iter().map(|message| message.primary_header().serial_num().get()).collect();
    for message in &messages {
        block(connection.send(message)).unwrap();
    }
    let mut replies: BTreeMap<u32, Message> = BTreeMap::new();
    block(async {
        let deadline = async_io::Timer::after(Duration::from_secs(5));
        let collect = async {
            while replies.len() < serials.len() {
                let Some(Ok(message)) = stream.next().await else { break };
                if let Some(serial) = message.header().reply_serial() {
                    if serials.contains(&serial.get()) {
                        replies.insert(serial.get(), message);
                    }
                }
            }
        };
        futures_lite::future::or(collect, async {
            deadline.await;
        })
        .await;
    });
    serials.iter().map(|serial| replies.remove(serial).expect("a reply to each call")).collect()
}

fn method_call<B>(path: &str, interface: &str, member: &str, body: &B) -> Message
where
    B: serde::Serialize + zbus::zvariant::DynamicType,
{
    Message::method_call(path, member)
        .unwrap()
        .destination(SERVICE)
        .unwrap()
        .interface(interface)
        .unwrap()
        .build(body)
        .unwrap()
}

// A call whose reply is awaited on a thread of its own.
fn call_later<B>(
    connection: &Connection,
    path: &str,
    interface: &str,
    method: &str,
    body: B,
) -> JoinHandle<zbus::Result<Message>>
where
    B: serde::Serialize + zbus::zvariant::DynamicType + Send + 'static,
{
    let connection = connection.clone();
    let (path, interface, method) = (path.to_owned(), interface.to_owned(), method.to_owned());
    std::thread::spawn(move || {
        block(connection.call_method(Some(SERVICE), path.as_str(), Some(interface.as_str()), method.as_str(), &body))
    })
}

// Stand-ins, pinned to the types the real services take on the laptop
// (busctl introspect, recorded in REAL_TYPES).

#[derive(Clone, Default)]
struct Appearance {
    dark: Arc<AtomicBool>,
}

#[interface(name = "org.danphe.Services.Appearance")]
impl Appearance {
    #[zbus(property, name = "isDarkMode")]
    fn is_dark_mode(&self) -> bool {
        self.dark.load(Ordering::SeqCst)
    }

    #[zbus(signal, name = "darkModeChanged")]
    async fn dark_mode_changed(emitter: &SignalEmitter<'_>, dark: bool) -> zbus::Result<()>;
}

struct AppearanceService {
    connection: Connection,
    appearance: Appearance,
}

const APPEARANCE_PATH: &str = "/org/danphe/Services/Appearance";

impl AppearanceService {
    fn new(daemon: &Daemon) -> AppearanceService {
        let appearance = Appearance::default();
        let connection = block(
            connection::Builder::address(daemon.address.as_str())
                .unwrap()
                .serve_at(APPEARANCE_PATH, appearance.clone())
                .unwrap()
                .build(),
        )
        .unwrap();
        AppearanceService { connection, appearance }
    }

    fn own(&self, dark: bool) {
        self.appearance.dark.store(dark, Ordering::SeqCst);
        block(self.connection.request_name("org.danphe.Services")).unwrap();
    }

    fn release(&self) {
        block(self.connection.release_name("org.danphe.Services")).unwrap();
    }

    fn change(&self, dark: bool) {
        self.appearance.dark.store(dark, Ordering::SeqCst);
        let emitter = SignalEmitter::new(&self.connection, APPEARANCE_PATH).unwrap();
        block(Appearance::dark_mode_changed(&emitter, dark)).unwrap();
    }
}

#[derive(Default)]
struct ChooserState {
    reply: Option<String>,
    calls: Vec<(String, Vec<String>)>,
    pending: Vec<async_channel::Sender<String>>,
}

#[derive(Clone, Default)]
struct Chooser {
    state: Arc<Mutex<ChooserState>>,
}

#[interface(name = "org.danphe.FileChooser")]
impl Chooser {
    async fn open(&self, id: String, payload: String) -> String {
        let receiver = {
            let mut state = self.state.lock().unwrap();
            state.calls.push(("Open".into(), vec![id, payload]));
            if let Some(reply) = state.reply.clone() {
                return reply;
            }
            let (sender, receiver) = async_channel::bounded(1);
            state.pending.push(sender);
            receiver
        };
        receiver.recv().await.unwrap_or_default()
    }

    fn close(&self, id: String) {
        self.state.lock().unwrap().calls.push(("Close".into(), vec![id]));
    }
}

struct ChooserService {
    _connection: Connection,
    chooser: Chooser,
}

impl ChooserService {
    // `answer` is Open's reply; without one, Open waits.
    fn new(daemon: &Daemon, answer: Option<&str>) -> ChooserService {
        let chooser = Chooser::default();
        chooser.state.lock().unwrap().reply = answer.map(str::to_owned);
        let connection = block(
            connection::Builder::address(daemon.address.as_str())
                .unwrap()
                .serve_at("/org/danphe/FileChooser", chooser.clone())
                .unwrap()
                .name("org.danphe.FileChooser")
                .unwrap()
                .build(),
        )
        .unwrap();
        ChooserService { _connection: connection, chooser }
    }

    fn calls(&self) -> Vec<(String, Vec<String>)> {
        self.chooser.state.lock().unwrap().calls.clone()
    }

    fn pending(&self) -> usize {
        self.chooser.state.lock().unwrap().pending.len()
    }

    // The one call's payload.
    fn request(&self) -> danphe_portal::json::Value {
        let calls = self.calls();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].0, "Open");
        danphe_portal::json::Value::parse(&calls[0].1[1]).unwrap()
    }
}

#[derive(Default)]
struct SaverState {
    cookies: BTreeMap<u32, (String, String)>,
    next: u32,
    delay: bool,
    fail: bool,
    delayed: Option<async_channel::Sender<()>>,
}

#[derive(Clone, Default)]
struct Saver {
    state: Arc<Mutex<SaverState>>,
}

#[interface(name = "org.freedesktop.ScreenSaver")]
impl Saver {
    async fn inhibit(&self, app: String, reason: String) -> zbus::fdo::Result<u32> {
        let (cookie, wait) = {
            let mut state = self.state.lock().unwrap();
            if state.fail {
                return Err(zbus::fdo::Error::Failed("Unavailable".into()));
            }
            state.next += 1;
            let cookie = state.next;
            state.cookies.insert(cookie, (app, reason));
            if !state.delay {
                return Ok(cookie);
            }
            let (sender, receiver) = async_channel::bounded(1);
            state.delayed = Some(sender);
            (cookie, receiver)
        };
        let _ = wait.recv().await;
        Ok(cookie)
    }

    fn un_inhibit(&self, cookie: u32) {
        self.state.lock().unwrap().cookies.remove(&cookie);
    }
}

struct ScreenSaverService {
    connection: Connection,
    saver: Saver,
}

impl ScreenSaverService {
    fn new(daemon: &Daemon) -> ScreenSaverService {
        let saver = Saver::default();
        let connection = block(
            connection::Builder::address(daemon.address.as_str())
                .unwrap()
                .serve_at("/org/freedesktop/ScreenSaver", saver.clone())
                .unwrap()
                .name("org.freedesktop.ScreenSaver")
                .unwrap()
                .build(),
        )
        .unwrap();
        ScreenSaverService { connection, saver }
    }

    fn cookies(&self) -> BTreeMap<u32, (String, String)> {
        self.saver.state.lock().unwrap().cookies.clone()
    }

    fn set(&self, change: impl FnOnce(&mut SaverState)) {
        change(&mut self.saver.state.lock().unwrap());
    }
}

#[derive(Clone, Default)]
struct Permissions;

#[interface(name = "org.danphe.Services.Permissions")]
impl Permissions {
    fn prompt(
        &self,
        _id: String,
        _kind: String,
        _app_id: String,
        _parent: String,
        _options: Results,
    ) -> (u32, Results) {
        (1, Results::new())
    }

    fn dismiss(&self, _id: String) {}
}

// What the real services take, as `busctl --user introspect` showed them on
// the laptop (Danphe from main 31c3d0a): service, path, interface, member,
// argument types in and out.
const REAL_TYPES: &[(&str, &str, &str, &str, &str, &str)] = &[
    ("org.danphe.FileChooser", "/org/danphe/FileChooser", "org.danphe.FileChooser", "Open", "ss", "s"),
    ("org.danphe.FileChooser", "/org/danphe/FileChooser", "org.danphe.FileChooser", "Close", "s", ""),
    (
        "org.freedesktop.ScreenSaver",
        "/org/freedesktop/ScreenSaver",
        "org.freedesktop.ScreenSaver",
        "Inhibit",
        "ss",
        "u",
    ),
    (
        "org.freedesktop.ScreenSaver",
        "/org/freedesktop/ScreenSaver",
        "org.freedesktop.ScreenSaver",
        "UnInhibit",
        "u",
        "",
    ),
    (
        "org.danphe.Services",
        "/org/danphe/Services/Permissions",
        "org.danphe.Services.Permissions",
        "Prompt",
        "ssssa{sv}",
        "ua{sv}",
    ),
    ("org.danphe.Services", "/org/danphe/Services/Permissions", "org.danphe.Services.Permissions", "Dismiss", "s", ""),
];

// What the frontend (xdg-desktop-portal 1.20.3, the laptop's) calls on a
// backend, from its interface files: interface, method, in, out.
const FRONTEND_TYPES: &[(&str, &str, &str, &str)] = &[
    (SETTINGS, "Read", "ss", "v"),
    (SETTINGS, "ReadAll", "as", "a{sa{sv}}"),
    (FILE_CHOOSER, "OpenFile", "osssa{sv}", "ua{sv}"),
    (FILE_CHOOSER, "SaveFile", "osssa{sv}", "ua{sv}"),
    (FILE_CHOOSER, "SaveFiles", "osssa{sv}", "ua{sv}"),
    (INHIBIT, "Inhibit", "ossua{sv}", ""),
    (SCREEN_CAST, "CreateSession", "oosa{sv}", "ua{sv}"),
    (SCREEN_CAST, "SelectSources", "oosa{sv}", "ua{sv}"),
    (SCREEN_CAST, "Start", "oossa{sv}", "ua{sv}"),
];

// Each method's argument types in and out, from introspection XML.
fn methods_of(xml: &str, interface: &str) -> BTreeMap<String, (String, String)> {
    let mut methods = BTreeMap::new();
    let Some(start) = xml.find(&format!("<interface name=\"{interface}\"")) else { return methods };
    let block = &xml[start..];
    let block = &block[..block.find("</interface>").unwrap_or(block.len())];
    let attribute = |tag: &str, name: &str| {
        let key = format!("{name}=\"");
        tag.find(&key).map(|at| {
            let rest = &tag[at + key.len()..];
            rest[..rest.find('"').unwrap()].to_owned()
        })
    };
    let mut rest = block;
    while let Some(at) = rest.find("<method ") {
        rest = &rest[at..];
        let end = rest.find("</method>").map(|end| end + 9).unwrap_or_else(|| rest.find("/>").unwrap() + 2);
        let element = &rest[..end];
        let name = attribute(element, "name").unwrap();
        let (mut inputs, mut outputs) = (String::new(), String::new());
        for tag in element.split("<arg").skip(1) {
            let tag = &tag[..tag.find('>').unwrap()];
            let kind = attribute(tag, "type").unwrap();
            if attribute(tag, "direction").as_deref() == Some("out") {
                outputs += &kind;
            } else {
                inputs += &kind;
            }
        }
        methods.insert(name, (inputs, outputs));
        rest = &rest[end..];
    }
    methods
}

fn introspect(connection: &Connection, service: &str, path: &str) -> String {
    let reply = block(connection.call_method(
        Some(service),
        path,
        Some("org.freedesktop.DBus.Introspectable"),
        "Introspect",
        &(),
    ))
    .unwrap();
    reply.body().deserialize().unwrap()
}

// The tests.

fn stand_ins_take_the_types_the_real_services_take() {
    let daemon = Daemon::start();
    let client = daemon.connect();
    let _chooser = ChooserService::new(&daemon, Some("{}"));
    let _saver = ScreenSaverService::new(&daemon);
    let _permissions = block(
        connection::Builder::address(daemon.address.as_str())
            .unwrap()
            .serve_at("/org/danphe/Services/Permissions", Permissions)
            .unwrap()
            .name("org.danphe.Services")
            .unwrap()
            .build(),
    )
    .unwrap();
    for (service, path, interface, member, inputs, outputs) in REAL_TYPES {
        let methods = methods_of(&introspect(&client, service, path), interface);
        assert_eq!(methods.get(*member), Some(&(inputs.to_string(), outputs.to_string())), "{interface}.{member}");
    }
    let appearance = AppearanceService::new(&daemon);
    appearance.own(false);
    let xml = introspect(&client, "org.danphe.Services", APPEARANCE_PATH);
    assert!(xml.contains("<property name=\"isDarkMode\" type=\"b\" access=\"read\""), "{xml}");
    assert!(xml.contains("<signal name=\"darkModeChanged\">\n      <arg name=\"dark\" type=\"b\"/>"), "{xml}");
}

fn served_methods_take_the_types_the_frontend_sends() {
    let daemon = Daemon::start();
    let client = daemon.connect();
    let _portal = Portal::start(&daemon, None);
    let xml = introspect(&client, SERVICE, PATH);
    for (interface, member, inputs, outputs) in FRONTEND_TYPES {
        let methods = methods_of(&xml, interface);
        assert_eq!(methods.get(*member), Some(&(inputs.to_string(), outputs.to_string())), "{interface}.{member}");
        // And as the installed frontend's own interface file has it.
        let file = format!("/usr/share/dbus-1/interfaces/{interface}.xml");
        if let Ok(text) = fs::read_to_string(&file) {
            assert_eq!(methods_of(&text, interface).get(*member), methods.get(*member), "{file}: {member}");
        }
    }
}

fn default_light_and_version() {
    let daemon = Daemon::start();
    let client = daemon.connect();
    let _portal = Portal::start(&daemon, None);
    assert_eq!(read_scheme(&client), 2);
    let version = call(&client, PATH, "org.freedesktop.DBus.Properties", "Get", &(SETTINGS, "version")).unwrap();
    let value: OwnedValue = version.body().deserialize().unwrap();
    assert_eq!(*value, Value::U32(1));
}

fn saved_dark_without_service() {
    if !settings_file_possible() {
        return eprintln!("skipped: no settings file for the program under test");
    }
    let daemon = Daemon::start();
    let client = daemon.connect();
    let _portal = Portal::start(&daemon, Some(true));
    assert_eq!(read_scheme(&client), 1);
}

fn live_property_overrides_stale_file() {
    if !settings_file_possible() {
        return eprintln!("skipped: no settings file for the program under test");
    }
    let daemon = Daemon::start();
    let client = daemon.connect();
    let appearance = AppearanceService::new(&daemon);
    appearance.own(true);
    let _portal = Portal::start(&daemon, Some(false));
    assert!(wait_until(Duration::from_secs(5), || read_scheme(&client) == 1));
}

fn read_all_filters_and_types() {
    let daemon = Daemon::start();
    let client = daemon.connect();
    let _portal = Portal::start(&daemon, None);
    for namespaces in [
        vec![],
        vec![""],
        vec!["*"],
        vec![NAMESPACE],
        vec!["org.*"],
        vec!["org.freedesktop.*"],
        vec!["other", NAMESPACE],
    ] {
        let reply = call(&client, PATH, SETTINGS, "ReadAll", &(namespaces,)).unwrap();
        assert_eq!(signature(&reply), "a{sa{sv}}");
        let all: BTreeMap<String, Results> = reply.body().deserialize().unwrap();
        assert_eq!(all.len(), 1);
        assert_eq!(*all[NAMESPACE]["color-scheme"], Value::U32(2));
    }
    for pattern in
        ["other", "org.freedesktop.appearance.*", "org.*.appearance", "org.freedesktop.appear*", "*appearance"]
    {
        let reply = call(&client, PATH, SETTINGS, "ReadAll", &(vec![pattern],)).unwrap();
        let all: BTreeMap<String, Results> = reply.body().deserialize().unwrap();
        assert!(all.is_empty(), "{pattern}");
    }
}

fn unknown_settings_return_not_found() {
    let daemon = Daemon::start();
    let client = daemon.connect();
    let _portal = Portal::start(&daemon, None);
    for (name_space, key) in [("unknown", "color-scheme"), (NAMESPACE, "unknown")] {
        let (name, text) = error_of(call(&client, PATH, SETTINGS, "Read", &(name_space, key)));
        assert_eq!(name, "org.freedesktop.portal.Error.NotFound");
        assert_eq!(text, format!("Unknown setting: {name_space}/{key}"));
    }
}

fn setting_changes(client: &Connection) -> Gathered {
    let gathered = Gathered::new(client, signal_rule(SETTINGS, "SettingChanged"));
    // Behind the match on the same connection, so the bus has it.
    let _ = block(client.call_method(
        Some("org.freedesktop.DBus"),
        "/org/freedesktop/DBus",
        Some("org.freedesktop.DBus"),
        "GetId",
        &(),
    ));
    gathered
}

fn live_signals_and_duplicate_suppression() {
    let daemon = Daemon::start();
    let client = daemon.connect();
    let appearance = AppearanceService::new(&daemon);
    appearance.own(false);
    let _portal = Portal::start(&daemon, None);
    let events = setting_changes(&client);
    for (index, dark) in [true, false].into_iter().enumerate() {
        appearance.change(dark);
        assert!(wait_until(Duration::from_secs(5), || events.count() == index + 1));
        let event = events.all().last().unwrap().clone();
        assert_eq!(signature(&event), "ssv");
        let (name_space, key, value): (String, String, OwnedValue) = event.body().deserialize().unwrap();
        assert_eq!(name_space, NAMESPACE);
        assert_eq!(key, "color-scheme");
        assert_eq!(*value, Value::U32(if dark { 1 } else { 2 }));
        assert_eq!(read_scheme(&client), if dark { 1 } else { 2 });
    }
    appearance.change(false);
    std::thread::sleep(Duration::from_millis(150));
    assert_eq!(events.count(), 2);
}

fn late_service_and_restart() {
    let daemon = Daemon::start();
    let client = daemon.connect();
    let _portal = Portal::start(&daemon, None);
    let events = setting_changes(&client);
    let appearance = AppearanceService::new(&daemon);
    appearance.own(true);
    assert!(wait_until(Duration::from_secs(5), || events.count() == 1));
    assert_eq!(read_scheme(&client), 1);
    appearance.release();
    assert_eq!(read_scheme(&client), 1);
    appearance.own(false);
    assert!(wait_until(Duration::from_secs(5), || events.count() == 2));
    assert_eq!(read_scheme(&client), 2);
    appearance.change(true);
    assert!(wait_until(Duration::from_secs(5), || events.count() == 3));
    assert_eq!(read_scheme(&client), 1);
}

fn a_signal_from_another_sender_is_ignored() {
    let daemon = Daemon::start();
    let client = daemon.connect();
    let appearance = AppearanceService::new(&daemon);
    appearance.own(false);
    let _portal = Portal::start(&daemon, None);
    let events = setting_changes(&client);
    // The same signal from a connection that does not own the service.
    let impostor = AppearanceService::new(&daemon);
    impostor.change(true);
    std::thread::sleep(Duration::from_millis(150));
    assert_eq!(events.count(), 0);
    assert_eq!(read_scheme(&client), 2);
}

fn second_instance_fails() {
    let daemon = Daemon::start();
    let client = daemon.connect();
    let _portal = Portal::start(&daemon, None);
    let output = Command::new(executable()).env("DBUS_SESSION_BUS_ADDRESS", &daemon.address).output().unwrap();
    assert_ne!(output.status.code(), Some(0));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("Cannot own"), "{stderr}");
    assert_eq!(read_scheme(&client), 2);
}

fn a_termination_signal_ends_the_program_cleanly() {
    let daemon = Daemon::start();
    let client = daemon.connect();
    let mut child = Command::new(executable())
        .env("DBUS_SESSION_BUS_ADDRESS", &daemon.address)
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    assert!(wait_until(Duration::from_secs(10), || owned(&client, SERVICE)));
    // SAFETY: a signal to our own child.
    unsafe { libc::kill(child.id() as i32, libc::SIGTERM) };
    let status = child.wait().unwrap();
    assert_eq!(status.code(), Some(0));
    let mut stderr = String::new();
    std::io::Read::read_to_string(&mut child.stderr.take().unwrap(), &mut stderr).unwrap();
    assert_eq!(stderr, "");
}

fn without_a_bus_the_program_says_so() {
    let output =
        Command::new(executable()).env("DBUS_SESSION_BUS_ADDRESS", "unix:path=/nonexistent/bus").output().unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(String::from_utf8_lossy(&output.stderr), "critical: Cannot connect to the session bus\n");
}

fn help_and_version() {
    let output = Command::new(executable()).arg("--version").output().unwrap();
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(String::from_utf8_lossy(&output.stdout), "xdg-desktop-portal-danphe 1.0\n");
    let output = Command::new(executable()).arg("--help").output().unwrap();
    assert_eq!(output.status.code(), Some(0));
    assert!(String::from_utf8_lossy(&output.stdout).starts_with("Usage: xdg-desktop-portal-danphe [options]\n"));
    let output = Command::new(executable()).arg("--bogus").output().unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(
        String::from_utf8_lossy(&output.stderr),
        "Unknown option 'bogus'.\nTry 'xdg-desktop-portal-danphe --help' for more information.\n"
    );
}

// The bus library's answers, as the C++ portal gave them.
fn objects_answer_as_the_bus_library_does() {
    let daemon = Daemon::start();
    let client = daemon.connect();
    let _portal = Portal::start(&daemon, None);
    let xml = introspect(&client, SERVICE, "/");
    assert!(xml.starts_with(
        "<!DOCTYPE node PUBLIC \"-//freedesktop//DTD D-BUS Object Introspection 1.0//EN\"\n\
         \"https://www.freedesktop.org/standards/dbus/1.0/introspect.dtd\">\n<node>\n \
         <interface name=\"org.freedesktop.DBus.Peer\">\n"
    ));
    assert!(xml.ends_with(" </interface>\n <node name=\"org\"/>\n</node>\n"), "{xml}");
    let xml = introspect(&client, SERVICE, PATH);
    let order: Vec<usize> = [SCREEN_CAST, FILE_CHOOSER, INHIBIT, SETTINGS]
        .iter()
        .map(|interface| xml.find(&format!("<interface name=\"{interface}\">")).unwrap())
        .collect();
    assert!(order.windows(2).all(|pair| pair[0] < pair[1]), "{xml}");
    assert!(xml.contains(
        "  <property name=\"AvailableCursorModes\" type=\"u\" access=\"read\">\n  </property>\n  \
         <property name=\"AvailableSourceTypes\" type=\"u\" access=\"read\">\n  </property>\n  \
         <property name=\"version\" type=\"u\" access=\"read\">\n  </property>\n"
    ));
    assert!(xml.contains(
        "  <signal name=\"SettingChanged\">\n   <arg type=\"s\" name=\"nameSpace\"/>\n   \
         <arg type=\"s\" name=\"key\"/>\n   <arg type=\"v\" name=\"value\"/>\n  </signal>\n"
    ));

    let errors = [
        (
            call(&client, PATH, "org.freedesktop.DBus.Properties", "Get", &(SCREEN_CAST, "nope")),
            "org.freedesktop.DBus.Error.UnknownProperty",
            "Unknown interface org.freedesktop.impl.portal.ScreenCast or property nope.",
        ),
        (
            call(&client, PATH, "org.freedesktop.DBus.Properties", "GetAll", &("org.example.Nope",)),
            "org.freedesktop.DBus.Error.UnknownInterface",
            "Unknown interface 'org.example.Nope'.",
        ),
        (
            call(&client, PATH, "org.freedesktop.DBus.Properties", "Set", &(SCREEN_CAST, "version", Value::U32(3))),
            "org.freedesktop.DBus.Error.PropertyReadOnly",
            "Property 'version' is not writable.",
        ),
        (
            call(&client, PATH, SETTINGS, "Read", &("x",)),
            "org.freedesktop.DBus.Error.InvalidArgs",
            "Invalid arguments 's' to call org.freedesktop.impl.portal.Settings.Read(), expecting 'ss'.",
        ),
        (
            call(&client, PATH, SETTINGS, "Nope", &()),
            "org.freedesktop.DBus.Error.UnknownMethod",
            "Unknown method Nope or interface org.freedesktop.impl.portal.Settings.",
        ),
        (
            call(&client, PATH, "org.example.Nope", "Nope", &()),
            "org.freedesktop.DBus.Error.UnknownMethod",
            "Unknown method Nope or interface org.example.Nope.",
        ),
        (
            call(&client, "/nowhere", "org.example.Nope", "Nope", &()),
            "org.freedesktop.DBus.Error.UnknownObject",
            "Unknown object '/nowhere'.",
        ),
        (
            call(&client, "/nowhere", "org.freedesktop.DBus.Peer", "Nope", &()),
            "org.freedesktop.DBus.Error.UnknownMethod",
            "Unknown method 'Nope' on interface 'org.freedesktop.DBus.Peer'.",
        ),
        (
            call(&client, "/nowhere", "org.freedesktop.DBus.Introspectable", "Introspect", &()),
            "org.freedesktop.DBus.Error.UnknownObject",
            "Unknown object '/nowhere'.",
        ),
    ];
    for (result, name, text) in errors {
        assert_eq!(error_of(result), (name.to_owned(), text.to_owned()));
    }
    assert!(call(&client, "/nowhere", "org.freedesktop.DBus.Peer", "Ping", &()).is_ok());
    let all = call(&client, PATH, "org.freedesktop.DBus.Properties", "GetAll", &(SCREEN_CAST,)).unwrap();
    let all: Results = all.body().deserialize().unwrap();
    assert_eq!(*all["version"], Value::U32(4));
    assert_eq!(*all["AvailableSourceTypes"], Value::U32(3));
    assert_eq!(*all["AvailableCursorModes"], Value::U32(3));
    // Every interface's, newest first, a name repeated for each that has it.
    let all = call(&client, PATH, "org.freedesktop.DBus.Properties", "GetAll", &("",)).unwrap();
    let Entries(entries) = all.body().deserialize().unwrap();
    let entries: Vec<(String, u32)> = entries
        .into_iter()
        .map(|(key, value)| match &*value {
            Value::U32(value) => (key, *value),
            other => panic!("{key} as {other:?}"),
        })
        .collect();
    let expected =
        [("AvailableCursorModes", 3), ("AvailableSourceTypes", 3), ("version", 4), ("version", 4), ("version", 1)];
    assert_eq!(entries, expected.map(|(key, value)| (key.to_owned(), value)));
}

// An a{sv}'s entries in the order sent, repeats and all.
struct Entries(Vec<(String, OwnedValue)>);

impl<'de> serde::Deserialize<'de> for Entries {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Visitor;
        impl<'de> serde::de::Visitor<'de> for Visitor {
            type Value = Entries;
            fn expecting(&self, formatter: &mut std::fmt::Formatter) -> std::fmt::Result {
                formatter.write_str("a{sv}")
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(self, mut map: A) -> Result<Entries, A::Error> {
                let mut entries = Vec::new();
                while let Some(entry) = map.next_entry::<String, OwnedValue>()? {
                    entries.push(entry);
                }
                Ok(Entries(entries))
            }
        }
        deserializer.deserialize_map(Visitor)
    }
}

impl zbus::zvariant::Type for Entries {
    const SIGNATURE: &'static zbus::zvariant::Signature = <Results as zbus::zvariant::Type>::SIGNATURE;
}

// File chooser

fn file_request(client: &Connection, method: &str, options: Options, handle: &str) -> zbus::Result<Message> {
    call(client, PATH, FILE_CHOOSER, method, &(path(handle), "org.example.Editor", "", "Choose a file", options))
}

fn file_chooser_filters_choices_and_encoded_uris() {
    let daemon = Daemon::start();
    let client = daemon.connect();
    let _portal = Portal::start(&daemon, None);
    let chooser = ChooserService::new(
        &daemon,
        Some(
            r#"{"response": 0, "uris": ["file:///tmp/Hello%20world.txt"], "filter_index": 0, "choices": {"encoding": "utf8"}}"#,
        ),
    );
    let selected: Filter = ("Text".into(), vec![(0, "*.txt".into()), (1, "text/plain".into())]);
    type Choice = (String, String, Vec<(String, String)>, String);
    let choices: Vec<Choice> =
        vec![("encoding".into(), "Encoding".into(), vec![("utf8".into(), "UTF-8".into())], "utf8".into())];
    let mut options = Options::new();
    options.insert("filters".into(), Value::from(vec![selected.clone()]));
    options.insert("current_filter".into(), Value::from(selected.clone()));
    options.insert("choices".into(), Value::from(choices));
    options.insert("current_folder".into(), Value::from(b"/tmp\0".to_vec()));
    options.insert("multiple".into(), Value::Bool(true));
    let (code, results) = response(file_request(&client, "OpenFile", options, &format!("{REQUEST}chooser")));
    assert_eq!(code, 0);
    assert_eq!(*results["uris"], Value::from(vec!["file:///tmp/Hello%20world.txt"]));
    assert_eq!(results["current_filter"].value_signature().to_string(), "(sa(us))");
    assert_eq!(*results["current_filter"], Value::from(selected));
    assert_eq!(results["choices"].value_signature().to_string(), "a(ss)");
    assert_eq!(*results["choices"], Value::from(vec![("encoding".to_owned(), "utf8".to_owned())]));
    let payload = chooser.request();
    assert_eq!(chooser.calls()[0].1[0], format!("{REQUEST}chooser"));
    assert_eq!(payload.get("mode").to_string_value(), "OpenFile");
    assert_eq!(payload.get("current_folder").to_string_value(), "/tmp");
    let rule = &payload.get("filters").to_array()[0].get("rules").to_array()[1];
    assert_eq!(rule.get("type").to_double(-1.0), 1.0);
    assert_eq!(rule.get("value").to_string_value(), "text/plain");
    assert_eq!(*payload.get("multiple"), danphe_portal::json::Value::Bool(true));
    assert_eq!(*payload.get("modal"), danphe_portal::json::Value::Bool(true));
    assert_eq!(payload.get("filter_index").to_double(-1.0), 0.0);
    // The keys arrive in the order the chooser has always had them in.
    assert_eq!(
        chooser.calls()[0].1[1],
        "{\"accept_label\":\"\",\"app_id\":\"org.example.Editor\",\"choices\":[{\"id\":\"encoding\",\"label\":\"Encoding\",\
         \"options\":[{\"id\":\"utf8\",\"label\":\"UTF-8\"}],\"selected\":\"utf8\"}],\"current_file\":\"\",\
         \"current_folder\":\"/tmp\",\"current_name\":\"\",\"directory\":false,\"files\":[],\"filter_index\":0,\
         \"filters\":[{\"name\":\"Text\",\"rules\":[{\"type\":0,\"value\":\"*.txt\"},{\"type\":1,\"value\":\"text/plain\"}]}],\
         \"modal\":true,\"mode\":\"OpenFile\",\"multiple\":true,\"parent_window\":\"\",\"title\":\"Choose a file\"}"
    );
    assert_eq!(read_scheme(&client), 2);
}

fn save_files_passes_suggested_names() {
    let daemon = Daemon::start();
    let client = daemon.connect();
    let _portal = Portal::start(&daemon, None);
    let chooser = ChooserService::new(
        &daemon,
        Some(r#"{"response": 0, "uris": ["file:///tmp/one.txt", "file:///tmp/two.txt"]}"#),
    );
    let mut options = Options::new();
    options.insert("files".into(), Value::from(vec![b"one.txt\0".to_vec(), b"two.txt\0".to_vec()]));
    let (code, results) = response(file_request(&client, "SaveFiles", options, &format!("{REQUEST}chooser")));
    assert_eq!(code, 0);
    assert_eq!(*results["uris"], Value::from(vec!["file:///tmp/one.txt", "file:///tmp/two.txt"]));
    let files = chooser.request().get("files").to_array().to_vec();
    assert_eq!(files.len(), 2);
    assert_eq!(files[0].to_string_value(), "one.txt");
    assert_eq!(files[1].to_string_value(), "two.txt");
}

fn file_chooser_rejects_nonlocal_result() {
    let daemon = Daemon::start();
    let client = daemon.connect();
    let _portal = Portal::start(&daemon, None);
    let _chooser = ChooserService::new(&daemon, Some(r#"{"response": 0, "uris": ["https://example.com/file"]}"#));
    let (code, results) = response(file_request(&client, "OpenFile", Options::new(), &format!("{REQUEST}chooser")));
    assert_eq!(code, 2);
    assert!(results.is_empty());
}

fn file_chooser_without_file_manager() {
    let daemon = Daemon::start();
    let client = daemon.connect();
    let _portal = Portal::start(&daemon, None);
    let (code, results) = response(file_request(&client, "OpenFile", Options::new(), &format!("{REQUEST}chooser")));
    assert_eq!(code, 2);
    assert!(results.is_empty());
    assert_eq!(read_scheme(&client), 2);
}

fn file_chooser_cancellation_and_request_cleanup() {
    let daemon = Daemon::start();
    let client = daemon.connect();
    let _portal = Portal::start(&daemon, None);
    let chooser = ChooserService::new(&daemon, None);
    let handle = format!("{REQUEST}cancel");
    let reply = call_later(
        &client,
        PATH,
        FILE_CHOOSER,
        "OpenFile",
        (path(&handle), "org.example.App", "", "Open", Options::new()),
    );
    assert!(wait_until(Duration::from_secs(5), || chooser.pending() == 1));
    assert_eq!(read_scheme(&client), 2);
    assert!(call(&client, &handle, REQUEST_INTERFACE, "Close", &()).is_ok());
    let (code, results) = response(reply.join().unwrap());
    assert!(wait_until(Duration::from_secs(5), || chooser.calls().len() == 2));
    assert_eq!(code, 1);
    assert!(results.is_empty());
    assert_eq!(chooser.calls()[1], ("Close".to_owned(), vec![handle.clone()]));
    std::thread::sleep(Duration::from_millis(10));
    assert!(call(&client, &handle, REQUEST_INTERFACE, "Close", &()).is_err());
    // The daemon's late cancellation reply finds the request gone.
    let late = chooser.chooser.state.lock().unwrap().pending[0].clone();
    block(late.send(r#"{"response":1}"#.to_owned())).unwrap();
    assert_eq!(read_scheme(&client), 2);
}

fn file_chooser_requests_need_a_request_handle() {
    let daemon = Daemon::start();
    let client = daemon.connect();
    let _portal = Portal::start(&daemon, None);
    let chooser = ChooserService::new(&daemon, Some(r#"{"response": 0, "uris": ["file:///tmp/a"]}"#));
    let (code, _) = response(file_request(&client, "OpenFile", Options::new(), "/somewhere/else"));
    assert_eq!(code, 2);
    assert!(chooser.calls().is_empty());
}

fn file_chooser_closes_when_the_caller_goes() {
    let daemon = Daemon::start();
    let client = daemon.connect();
    let _portal = Portal::start(&daemon, None);
    let chooser = ChooserService::new(&daemon, None);
    let caller = daemon.connect();
    let handle = format!("{REQUEST}gone");
    // Sent without a thread waiting on the reply, which would keep the
    // connection open.
    let open =
        method_call(PATH, FILE_CHOOSER, "OpenFile", &(path(&handle), "org.example.App", "", "Open", Options::new()));
    block(caller.send(&open)).unwrap();
    assert!(wait_until(Duration::from_secs(5), || chooser.pending() == 1));
    // Another connection may not close it.
    let (name, _) = error_of(call(&client, &handle, REQUEST_INTERFACE, "Close", &()));
    assert_eq!(name, "org.freedesktop.DBus.Error.AccessDenied");
    drop(caller);
    assert!(wait_until(Duration::from_secs(5), || chooser.calls().len() == 2));
    assert_eq!(chooser.calls()[1], ("Close".to_owned(), vec![handle]));
}

// Inhibit

fn inhibit_call(from: &Connection, name: &str, flags: u32) -> zbus::Result<Message> {
    let mut options = Options::new();
    options.insert("reason".into(), Value::from("Playing video"));
    call(from, PATH, INHIBIT, "Inhibit", &(path(&format!("{REQUEST}{name}")), "org.test.Player", "", flags, options))
}

fn close_request(from: &Connection, name: &str) -> zbus::Result<Message> {
    call(from, &format!("{REQUEST}{name}"), REQUEST_INTERFACE, "Close", &())
}

fn inhibit_multiple_requests_close_and_duplicate_path() {
    let daemon = Daemon::start();
    let client = daemon.connect();
    let _portal = Portal::start(&daemon, None);
    let saver = ScreenSaverService::new(&daemon);
    let first = inhibit_call(&client, "one", 8).unwrap();
    assert_eq!(signature(&first), "");
    inhibit_call(&client, "two", 8).unwrap();
    assert_eq!(saver.cookies().len(), 2);
    for (app, reason) in saver.cookies().values() {
        assert_eq!((app.as_str(), reason.as_str()), ("org.test.Player", "Playing video"));
    }
    let (name, _) = error_of(inhibit_call(&client, "one", 8));
    assert_eq!(name, "org.freedesktop.portal.Error.Failed");
    close_request(&client, "one").unwrap();
    assert!(wait_until(Duration::from_secs(5), || saver.cookies().len() == 1));
    close_request(&client, "two").unwrap();
    assert!(wait_until(Duration::from_secs(5), || saver.cookies().is_empty()));
}

fn inhibit_flags_and_source_failure() {
    let daemon = Daemon::start();
    let client = daemon.connect();
    let _portal = Portal::start(&daemon, None);
    let saver = ScreenSaverService::new(&daemon);
    for flags in [0, 1, 2, 4, 16] {
        assert_eq!(error_of(inhibit_call(&client, "flags", flags)).0, "org.freedesktop.portal.Error.NotSupported");
    }
    assert!(saver.cookies().is_empty());
    let bad = call(&client, PATH, INHIBIT, "Inhibit", &(path("/bad/path"), "a", "", 8u32, Options::new()));
    assert_eq!(error_of(bad).0, "org.freedesktop.portal.Error.InvalidArgument");
    inhibit_call(&client, "both", 12).unwrap();
    close_request(&client, "both").unwrap();
    assert!(wait_until(Duration::from_secs(5), || saver.cookies().is_empty()));
    saver.set(|state| state.fail = true);
    assert_eq!(
        error_of(inhibit_call(&client, "failure", 8)),
        ("org.freedesktop.DBus.Error.Failed".to_owned(), "Unavailable".to_owned())
    );
    saver.set(|state| state.fail = false);
    inhibit_call(&client, "failure", 8).unwrap();
    close_request(&client, "failure").unwrap();
    assert!(wait_until(Duration::from_secs(5), || saver.cookies().is_empty()));
}

fn inhibit_without_screen_saver() {
    let daemon = Daemon::start();
    let client = daemon.connect();
    let _portal = Portal::start(&daemon, None);
    let saver = ScreenSaverService::new(&daemon);
    block(saver.connection.release_name("org.freedesktop.ScreenSaver")).unwrap();
    assert_eq!(
        error_of(inhibit_call(&client, "none", 8)),
        ("org.freedesktop.portal.Error.Failed".to_owned(), "ScreenSaver inhibition service is unavailable".to_owned())
    );
    assert!(close_request(&client, "none").is_err());
}

fn inhibit_owner_and_disconnect() {
    let daemon = Daemon::start();
    let client = daemon.connect();
    let _portal = Portal::start(&daemon, None);
    let saver = ScreenSaverService::new(&daemon);
    let owner = daemon.connect();
    inhibit_call(&owner, "owner", 8).unwrap();
    assert_eq!(error_of(close_request(&client, "owner")).0, "org.freedesktop.DBus.Error.AccessDenied");
    assert_eq!(saver.cookies().len(), 1);
    drop(owner);
    assert!(wait_until(Duration::from_secs(5), || saver.cookies().is_empty()));
}

fn inhibit_close_before_cookie_arrives() {
    let daemon = Daemon::start();
    let client = daemon.connect();
    let _portal = Portal::start(&daemon, None);
    let saver = ScreenSaverService::new(&daemon);
    saver.set(|state| state.delay = true);
    let reply = call_later(
        &client,
        PATH,
        INHIBIT,
        "Inhibit",
        (path(&format!("{REQUEST}pending")), "org.test.Player", "", 8u32, Options::new()),
    );
    assert!(wait_until(Duration::from_secs(5), || saver.saver.state.lock().unwrap().delayed.is_some()));
    close_request(&client, "pending").unwrap();
    assert_eq!(error_of(reply.join().unwrap()).0, "org.freedesktop.portal.Error.Cancelled");
    let delayed = saver.saver.state.lock().unwrap().delayed.take().unwrap();
    block(delayed.send(())).unwrap();
    assert!(wait_until(Duration::from_secs(5), || saver.cookies().is_empty()));
}

fn inhibit_close_right_after_inhibit() {
    let daemon = Daemon::start();
    let client = daemon.connect();
    let _portal = Portal::start(&daemon, None);
    let saver = ScreenSaverService::new(&daemon);
    // Sent back to back, as the frontend does when the app closes at once.
    let early = format!("{REQUEST}early");
    let replies = back_to_back(
        &client,
        vec![
            method_call(PATH, INHIBIT, "Inhibit", &(path(&early), "org.test.Player", "", 8u32, Options::new())),
            method_call(&early, REQUEST_INTERFACE, "Close", &()),
        ],
    );
    assert_eq!(replies[1].message_type(), MessageType::MethodReturn, "{:?}", replies[1]);
    std::thread::sleep(Duration::from_millis(50));
    assert!(saver.cookies().is_empty());
}

// The frontend, where it is installed.

struct Frontend {
    child: Child,
}

impl Frontend {
    fn start(daemon: &Daemon, preferred: &str) -> Option<Frontend> {
        if !Path::new(FRONTEND).exists() {
            eprintln!("skipped: the xdg-desktop-portal frontend is not installed");
            return None;
        }
        let config = daemon.folder.path().join("config");
        fs::create_dir_all(config.join("xdg-desktop-portal")).unwrap();
        fs::write(
            config.join("xdg-desktop-portal/danphe-portals.conf"),
            format!("[preferred]\ndefault=none;\n{preferred}"),
        )
        .unwrap();
        let child = Command::new(FRONTEND)
            .env("DBUS_SESSION_BUS_ADDRESS", &daemon.address)
            .env("XDG_CONFIG_HOME", &config)
            .env("XDG_CURRENT_DESKTOP", "Danphe")
            .env("XDG_DESKTOP_PORTAL_DIR", data_dir())
            .stderr(fs::File::create(daemon.folder.path().join("frontend.log")).unwrap())
            .spawn()
            .unwrap();
        let client = daemon.connect();
        assert!(
            wait_until(Duration::from_secs(10), || owned(&client, "org.freedesktop.portal.Desktop")),
            "the frontend did not start"
        );
        Some(Frontend { child })
    }
}

impl Drop for Frontend {
    fn drop(&mut self) {
        // SAFETY: a signal to our own child.
        unsafe { libc::kill(self.child.id() as i32, libc::SIGTERM) };
        let _ = self.child.wait();
    }
}

const DESKTOP: &str = "org.freedesktop.portal.Desktop";

fn frontend_call<B>(client: &Connection, interface: &str, method: &str, body: &B) -> zbus::Result<Message>
where
    B: serde::Serialize + zbus::zvariant::DynamicType,
{
    block(client.call_method(Some(DESKTOP), PATH, Some(interface), method, body))
}

// A request through the frontend, and the Response its handle gets.
fn frontend_request<B>(client: &Connection, interface: &str, method: &str, body: &B) -> (u32, Results)
where
    B: serde::Serialize + zbus::zvariant::DynamicType,
{
    let responses = Gathered::new(client, signal_rule("org.freedesktop.portal.Request", "Response"));
    let reply = frontend_call(client, interface, method, body).expect("the frontend's reply");
    assert_eq!(signature(&reply), "o");
    let handle: OwnedObjectPath = reply.body().deserialize().unwrap();
    assert!(wait_until(Duration::from_secs(10), || {
        responses
            .all()
            .iter()
            .any(|message| message.header().path().is_some_and(|path| path.as_str() == handle.as_str()))
    }));
    let message = responses
        .all()
        .into_iter()
        .find(|message| message.header().path().is_some_and(|path| path.as_str() == handle.as_str()))
        .unwrap();
    message.body().deserialize().unwrap()
}

fn frontend_inhibit_and_close() {
    let daemon = Daemon::start();
    let _portal = Portal::start(&daemon, None);
    let saver = ScreenSaverService::new(&daemon);
    let Some(_frontend) = Frontend::start(&daemon, "org.freedesktop.impl.portal.Inhibit=danphe;\n") else { return };
    let client = daemon.connect();
    let mut options = Options::new();
    options.insert("reason".into(), Value::from("Public portal test"));
    let reply = frontend_call(&client, "org.freedesktop.portal.Inhibit", "Inhibit", &("", 8u32, options)).unwrap();
    let handle: OwnedObjectPath = reply.body().deserialize().unwrap();
    assert!(wait_until(Duration::from_secs(5), || saver.cookies().len() == 1));
    assert_eq!(saver.cookies().values().next().unwrap().1, "Public portal test");
    block(client.call_method(Some(DESKTOP), handle.as_str(), Some("org.freedesktop.portal.Request"), "Close", &()))
        .unwrap();
    assert!(wait_until(Duration::from_secs(5), || saver.cookies().is_empty()));
}

fn frontend_file_chooser_response() {
    let daemon = Daemon::start();
    let selected = daemon.folder.path().join("selected.txt");
    fs::write(&selected, "example").unwrap();
    let _portal = Portal::start(&daemon, None);
    let url = format!("file://{}", selected.display());
    let _chooser = ChooserService::new(&daemon, Some(&format!("{{\"response\": 0, \"uris\": [\"{url}\"]}}")));
    let Some(_frontend) = Frontend::start(
        &daemon,
        "org.freedesktop.impl.portal.Settings=danphe;\norg.freedesktop.impl.portal.FileChooser=danphe;\n",
    ) else {
        return;
    };
    let client = daemon.connect();
    let (code, results) =
        frontend_request(&client, "org.freedesktop.portal.FileChooser", "OpenFile", &("", "Open File", Options::new()));
    assert_eq!(code, 0);
    let uris: Vec<String> = results["uris"].try_clone().unwrap().try_into().unwrap();
    assert_eq!(uris.len(), 1);
}

fn frontend_forwards_reads_and_changes() {
    let daemon = Daemon::start();
    let appearance = AppearanceService::new(&daemon);
    appearance.own(false);
    let _portal = Portal::start(&daemon, None);
    let Some(_frontend) = Frontend::start(
        &daemon,
        "org.freedesktop.impl.portal.Settings=danphe;\norg.freedesktop.impl.portal.FileChooser=danphe;\n",
    ) else {
        return;
    };
    let client = daemon.connect();
    let frontend_interface = "org.freedesktop.portal.Settings";
    assert_eq!(read(&client, DESKTOP, frontend_interface, "ReadOne"), 2);
    let changes = Gathered::new(&client, signal_rule("org.freedesktop.portal.Settings", "SettingChanged"));
    let _ = block(client.call_method(
        Some("org.freedesktop.DBus"),
        "/org/freedesktop/DBus",
        Some("org.freedesktop.DBus"),
        "GetId",
        &(),
    ));
    appearance.change(true);
    assert!(wait_until(Duration::from_secs(5), || changes.count() > 0));
    let (name_space, key, value): (String, String, OwnedValue) =
        changes.all().last().unwrap().body().deserialize().unwrap();
    assert_eq!((name_space.as_str(), key.as_str()), (NAMESPACE, "color-scheme"));
    assert_eq!(*value, Value::U32(1));
    assert_eq!(read(&client, DESKTOP, frontend_interface, "ReadOne"), 1);
}

fn frontend_screen_cast_without_compositor() {
    let daemon = Daemon::start();
    let _portal = Portal::start(&daemon, None);
    let Some(_frontend) = Frontend::start(&daemon, "org.freedesktop.impl.portal.ScreenCast=danphe;\n") else { return };
    let client = daemon.connect();
    let interface = "org.freedesktop.portal.ScreenCast";
    let mut options = Options::new();
    options.insert("handle_token".into(), Value::from("create"));
    options.insert("session_handle_token".into(), Value::from("cast"));
    let (code, results) = frontend_request(&client, interface, "CreateSession", &(options,));
    assert_eq!(code, 0);
    let session: String = results["session_handle"].try_clone().unwrap().try_into().unwrap();
    let session = path(&session);
    let mut options = Options::new();
    options.insert("handle_token".into(), Value::from("select"));
    options.insert("types".into(), Value::U32(1));
    options.insert("cursor_mode".into(), Value::U32(2));
    let (code, _) = frontend_request(&client, interface, "SelectSources", &(session.clone(), options));
    assert_eq!(code, 0);
    let mut options = Options::new();
    options.insert("handle_token".into(), Value::from("start"));
    let (code, results) = frontend_request(&client, interface, "Start", &(session, "", options));
    assert_eq!(code, 2);
    assert!(results.is_empty());
}

// Screen cast. No compositor or PipeWire is reachable here, so Start can
// only fail cleanly.

struct ScreenCastTest {
    daemon: Daemon,
    client: Connection,
    _portal: Portal,
    closed: Gathered,
}

impl ScreenCastTest {
    fn new() -> ScreenCastTest {
        let daemon = Daemon::start();
        let client = daemon.connect();
        let portal = Portal::start(&daemon, None);
        let closed = Gathered::new(&client, signal_rule(SESSION_INTERFACE, "Closed"));
        let _ = block(client.call_method(
            Some("org.freedesktop.DBus"),
            "/org/freedesktop/DBus",
            Some("org.freedesktop.DBus"),
            "GetId",
            &(),
        ));
        ScreenCastTest { daemon, client, _portal: portal, closed }
    }

    fn create(&self, name: &str, from: Option<&Connection>) -> zbus::Result<Message> {
        let from = from.unwrap_or(&self.client);
        let body =
            (path(&format!("{REQUEST}{name}")), path(&format!("{SESSION}{name}")), "org.test.Recorder", Options::new());
        call(from, PATH, SCREEN_CAST, "CreateSession", &body)
    }

    fn select(&self, name: &str, options: Options, from: Option<&Connection>) -> zbus::Result<Message> {
        let from = from.unwrap_or(&self.client);
        let body = (path(&format!("{REQUEST}{name}")), path(&format!("{SESSION}{name}")), "org.test.Recorder", options);
        call(from, PATH, SCREEN_CAST, "SelectSources", &body)
    }

    fn start(&self, name: &str) -> zbus::Result<Message> {
        let body = (
            path(&format!("{REQUEST}{name}")),
            path(&format!("{SESSION}{name}")),
            "org.test.Recorder",
            "",
            Options::new(),
        );
        call(&self.client, PATH, SCREEN_CAST, "Start", &body)
    }

    fn exists(&self, name: &str) -> bool {
        call(
            &self.client,
            &format!("{SESSION}{name}"),
            "org.freedesktop.DBus.Properties",
            "Get",
            &(SESSION_INTERFACE, "version"),
        )
        .is_ok()
    }

    fn closed(&self) -> Vec<String> {
        self.closed.all().iter().filter_map(|message| message.header().path().map(|path| path.to_string())).collect()
    }
}

fn screen_cast_session_lifecycle() {
    let test = ScreenCastTest::new();
    let (code, results) = response(test.create("one", None));
    assert_eq!(code, 0);
    assert_eq!(results["session_id"].value_signature().to_string(), "s");
    assert_eq!(*results["session_id"], Value::from("one"));
    let version = call(
        &test.client,
        &format!("{SESSION}one"),
        "org.freedesktop.DBus.Properties",
        "Get",
        &(SESSION_INTERFACE, "version"),
    )
    .unwrap();
    let version: OwnedValue = version.body().deserialize().unwrap();
    assert_eq!(*version, Value::U32(1));
    // The same handle cannot be created twice, and bad paths are refused.
    assert_eq!(response(test.create("one", None)).0, 2);
    let body = (path(&format!("{REQUEST}x")), path("/somewhere/else"), "org.test.Recorder", Options::new());
    assert_eq!(response(call(&test.client, PATH, SCREEN_CAST, "CreateSession", &body)).0, 2);

    let other = test.daemon.connect();
    assert_eq!(
        error_of(call(&other, &format!("{SESSION}one"), SESSION_INTERFACE, "Close", &())).0,
        "org.freedesktop.DBus.Error.AccessDenied"
    );
    assert!(test.exists("one"));
    assert!(call(&test.client, &format!("{SESSION}one"), SESSION_INTERFACE, "Close", &()).is_ok());
    std::thread::sleep(Duration::from_millis(10));
    assert!(!test.exists("one"));
    assert!(test.closed().is_empty());
}

fn screen_cast_owner_disconnect_frees_session() {
    let test = ScreenCastTest::new();
    let owner = test.daemon.connect();
    assert_eq!(response(test.create("gone", Some(&owner))).0, 0);
    assert!(test.exists("gone"));
    drop(owner);
    assert!(wait_until(Duration::from_secs(5), || !test.exists("gone")));
}

fn screen_cast_select_sources_validation() {
    let test = ScreenCastTest::new();
    test.create("types", None).unwrap();
    // Virtual sources alone are refused; monitors or windows are fine.
    let mut options = Options::new();
    options.insert("types".into(), Value::U32(4));
    assert_eq!(response(test.select("types", options, None)).0, 2);
    assert!(wait_until(Duration::from_secs(5), || test.closed() == vec![format!("{SESSION}types")]));
    std::thread::sleep(Duration::from_millis(10));
    assert!(!test.exists("types"));
    test.create("windows", None).unwrap();
    let mut options = Options::new();
    options.insert("types".into(), Value::U32(2));
    assert_eq!(response(test.select("windows", options, None)).0, 0);

    test.create("cursor", None).unwrap();
    let mut options = Options::new();
    options.insert("cursor_mode".into(), Value::U32(4));
    assert_eq!(response(test.select("cursor", options, None)).0, 2);
    assert!(wait_until(Duration::from_secs(5), || test.closed().len() == 2
        && test.closed()[1] == format!("{SESSION}cursor")));

    test.create("ok", None).unwrap();
    let mut restore = Options::new();
    restore.insert("monitors".into(), Value::from(vec!["eDP-1"]));
    let mut options = Options::new();
    options.insert("types".into(), Value::U32(3));
    options.insert("cursor_mode".into(), Value::U32(2));
    options.insert("persist_mode".into(), Value::U32(2));
    options.insert(
        "restore_data".into(),
        Value::from(("Danphe".to_owned(), 1u32, Value::Dict(zbus::zvariant::Dict::from(restore)))),
    );
    assert_eq!(response(test.select("ok", options, None)).0, 0);
    assert!(test.exists("ok"));
    // Another connection may not drive this session.
    let other = test.daemon.connect();
    assert_eq!(response(test.select("ok", Options::new(), Some(&other))).0, 2);
}

fn screen_cast_start_without_compositor_fails_cleanly() {
    let test = ScreenCastTest::new();
    test.create("start", None).unwrap();
    test.select("start", Options::new(), None).unwrap();
    assert_eq!(response(test.start("start")).0, 2);
    // The request path is released again, and the session survives for
    // the frontend to close.
    std::thread::sleep(Duration::from_millis(10));
    assert!(call(&test.client, &format!("{REQUEST}start"), REQUEST_INTERFACE, "Close", &()).is_err());
    assert!(test.exists("start"));
    assert_eq!(response(test.start("unknown")).0, 2);
}

fn screen_cast_closing_a_session_with_a_bad_select_signals_before_the_reply() {
    let test = ScreenCastTest::new();
    test.create("order", None).unwrap();
    let mut options = Options::new();
    options.insert("persist_mode".into(), Value::U32(3));
    let mut stream = MessageStream::from(&test.client);
    let replies = back_to_back(
        &test.client,
        vec![method_call(
            PATH,
            SCREEN_CAST,
            "SelectSources",
            &(path(&format!("{REQUEST}order")), path(&format!("{SESSION}order")), "org.test.Recorder", options),
        )],
    );
    assert_eq!(replies[0].body().deserialize::<(u32, Results)>().unwrap().0, 2);
    // Closed came before the reply.
    let mut seen = Vec::new();
    block(async {
        let deadline = async_io::Timer::after(Duration::from_secs(2));
        futures_lite::future::or(
            async {
                while let Some(Ok(message)) = stream.next().await {
                    let closed = message.message_type() == MessageType::Signal
                        && message.header().member().is_some_and(|member| member.as_str() == "Closed");
                    let reply = message.header().reply_serial().is_some();
                    if closed || reply {
                        seen.push(if closed { "Closed" } else { "reply" });
                    }
                    if reply {
                        break;
                    }
                }
            },
            async {
                deadline.await;
            },
        )
        .await;
    });
    assert_eq!(seen, ["Closed", "reply"]);
}

// A reply as text: its signature and values, or its error.
fn describe(reply: zbus::Result<Message>) -> String {
    match reply {
        Ok(message) => {
            let body = message.body();
            let values = match body.deserialize::<zbus::zvariant::Structure>() {
                Ok(structure) => {
                    structure.fields().iter().map(|field| field.to_string()).collect::<Vec<_>>().join(", ")
                }
                Err(_) => String::new(),
            };
            format!("({}) {values}", signature(&message))
        }
        Err(zbus::Error::MethodError(name, text, _)) => format!("error {name}: {}", text.unwrap_or_default()),
        Err(other) => format!("failed {other}"),
    }
}

// Odd inputs and odd answers, the replies and what the chooser was sent
// written down one per line, for comparing one build of the portal with
// another (PORTAL_TRANSCRIPT names the file). The test itself only checks
// that the portal answers everything.
fn transcript_of_odd_inputs() {
    let daemon = Daemon::start();
    let client = daemon.connect();
    let _portal = Portal::start(&daemon, None);
    let chooser = ChooserService::new(&daemon, Some("{}"));
    let mut lines: Vec<String> = Vec::new();
    let mut note = |step: &str, text: String| lines.push(format!("{step}: {text}"));

    note("read", describe(call(&client, PATH, SETTINGS, "Read", &(NAMESPACE, "color-scheme"))));
    note("read-all-star", describe(call(&client, PATH, SETTINGS, "ReadAll", &(vec!["*.appearance"],))));
    note("get-all-every", describe(call(&client, PATH, "org.freedesktop.DBus.Properties", "GetAll", &("",))));
    note("get-all-root", describe(call(&client, "/", "org.freedesktop.DBus.Properties", "GetAll", &(SETTINGS,))));
    note(
        "introspect-portal",
        describe(call(&client, "/org/freedesktop/portal", "org.freedesktop.DBus.Introspectable", "Introspect", &())),
    );
    note(
        "peer-machine",
        describe(call(&client, "/x", "org.freedesktop.DBus.Peer", "GetMachineId", &())).len().to_string(),
    );

    let ask = |step: &str, method: &str, answer: &str, options: Options| {
        chooser.chooser.state.lock().unwrap().reply = Some(answer.to_owned());
        let before = chooser.calls().len();
        let reply = describe(file_request(&client, method, options, &format!("{REQUEST}{}", step.replace('-', "_"))));
        let calls = chooser.calls();
        let payload = calls.get(before).map(|(_, arguments)| arguments[1].clone()).unwrap_or_default();
        (reply, payload)
    };
    let filter = |name: &str, glob: &str| -> Filter { (name.into(), vec![(0, glob.into())]) };
    let ok = r#"{"response":0,"uris":["file:///x"],"filter_index":0}"#;
    let deep = format!("{{\"response\":0,\"uris\":[\"file:///a\"],\"x\":{}{}}}", "[".repeat(1100), "]".repeat(1100));
    let huge = format!("{{\"response\":0,\"uris\":[\"file:///a\"],\"x\":\"{}\"}}", "a".repeat(1024 * 1024));
    let cases: Vec<(&str, &str, &str, Options)> = vec![
        ("preferred-only", "OpenFile", ok, [("current_filter".to_owned(), Value::from(filter("A", "*.a")))].into()),
        ("preferred-bogus", "OpenFile", ok, [("current_filter".to_owned(), Value::from("bogus"))].into()),
        (
            "preferred-second",
            "OpenFile",
            r#"{"response":0,"uris":["file:///x"],"filter_index":1}"#,
            [
                ("filters".to_owned(), Value::from(vec![filter("A", "*.a"), filter("B", "*.b"), filter("B", "*.b")])),
                ("current_filter".to_owned(), Value::from(filter("B", "*.b"))),
            ]
            .into(),
        ),
        (
            "loose-types",
            "OpenFile",
            r#"{"response":0,"uris":["file:///x","file:///y"]}"#,
            [
                ("multiple".to_owned(), Value::from("yes")),
                ("modal".to_owned(), Value::U32(0)),
                ("directory".to_owned(), Value::F64(1.5)),
                ("accept_label".to_owned(), Value::ObjectPath(ObjectPath::try_from("/label").unwrap())),
                ("current_name".to_owned(), Value::from(b"name\0".to_vec())),
                ("current_folder".to_owned(), Value::from("/home/x")),
                ("current_file".to_owned(), Value::from(b"/tmp/\xff\xfe.txt\0".to_vec())),
            ]
            .into(),
        ),
        ("save-two", "SaveFile", r#"{"response":0,"uris":["file:///a","file:///b"]}"#, Options::new()),
        ("save-files-two", "SaveFiles", r#"{"response":0,"uris":["file:///a","file:///b"]}"#, Options::new()),
        ("response-float", "OpenFile", r#"{"response":1.0}"#, Options::new()),
        ("response-seven", "OpenFile", r#"{"response":7}"#, Options::new()),
        ("response-text", "OpenFile", r#"{"response":"0","uris":["file:///a"]}"#, Options::new()),
        ("response-half", "OpenFile", r#"{"response":0.5,"uris":["file:///a"]}"#, Options::new()),
        ("no-uris", "OpenFile", r#"{"response":0}"#, Options::new()),
        ("uri-number", "OpenFile", r#"{"response":0,"uris":[1]}"#, Options::new()),
        ("uris-object", "OpenFile", r#"{"response":0,"uris":{"a":"file:///a"}}"#, Options::new()),
        ("not-json", "OpenFile", "nope", Options::new()),
        ("json-array", "OpenFile", "[0]", Options::new()),
        ("duplicate-keys", "OpenFile", r#"{"response":1,"response":0,"uris":["file:///a"]}"#, Options::new()),
        (
            "filter-out-of-range",
            "OpenFile",
            r#"{"response":0,"uris":["file:///a"],"filter_index":5}"#,
            [("filters".to_owned(), Value::from(vec![filter("A", "*.a")]))].into(),
        ),
        (
            "filter-negative",
            "OpenFile",
            r#"{"response":0,"uris":["file:///a"],"filter_index":-1}"#,
            [("filters".to_owned(), Value::from(vec![filter("A", "*.a")]))].into(),
        ),
        (
            "checkbox",
            "OpenFile",
            r#"{"response":0,"uris":["file:///a"],"choices":{"box":"true"}}"#,
            [(
                "choices".to_owned(),
                Value::from(vec![(
                    "box".to_owned(),
                    "Box".to_owned(),
                    Vec::<(String, String)>::new(),
                    "false".to_owned(),
                )]),
            )]
            .into(),
        ),
        (
            "checkbox-bad",
            "OpenFile",
            r#"{"response":0,"uris":["file:///a"],"choices":{"box":true}}"#,
            [(
                "choices".to_owned(),
                Value::from(vec![(
                    "box".to_owned(),
                    "Box".to_owned(),
                    Vec::<(String, String)>::new(),
                    "false".to_owned(),
                )]),
            )]
            .into(),
        ),
        (
            "choice-missing",
            "OpenFile",
            r#"{"response":0,"uris":["file:///a"]}"#,
            [(
                "choices".to_owned(),
                Value::from(vec![(
                    "c".to_owned(),
                    "C".to_owned(),
                    vec![("x".to_owned(), "X".to_owned())],
                    "x".to_owned(),
                )]),
            )]
            .into(),
        ),
        (
            "files-odd",
            "SaveFiles",
            r#"{"response":0,"uris":["file:///a"]}"#,
            [("files".to_owned(), Value::from(vec![b"\xff\0".to_vec(), b"plain".to_vec(), Vec::new()]))].into(),
        ),
        (
            "text-escapes",
            "OpenFile",
            r#"{"response":0,"uris":["file:///é a"]}"#,
            [("accept_label".to_owned(), Value::from("\"quoted\"\n\ttab \u{1} é 😀 /"))].into(),
        ),
        ("deep-json", "OpenFile", &deep, Options::new()),
        ("huge-json", "OpenFile", &huge, Options::new()),
    ];
    for (step, method, answer, options) in cases {
        let (reply, payload) = ask(step, method, answer, options);
        note(step, reply);
        note(&format!("{step}-payload"), payload);
    }

    // Screen cast options of other types than documented.
    let create = |name: &str| {
        let body = (path(&format!("{REQUEST}{name}")), path(&format!("{SESSION}{name}")), "app", Options::new());
        describe(call(&client, PATH, SCREEN_CAST, "CreateSession", &body))
    };
    let select = |name: &str, options: Options| {
        let body = (path(&format!("{REQUEST}{name}")), path(&format!("{SESSION}{name}")), "app", options);
        describe(call(&client, PATH, SCREEN_CAST, "SelectSources", &body))
    };
    note("create-loose", create("loose"));
    note(
        "select-loose",
        select(
            "loose",
            [
                ("types".to_owned(), Value::from(" 3")),
                ("cursor_mode".to_owned(), Value::F64(2.4)),
                ("persist_mode".to_owned(), Value::Bool(true)),
            ]
            .into(),
        ),
    );
    note("introspect-desktop", describe(call(&client, PATH, "org.freedesktop.DBus.Introspectable", "Introspect", &())));
    note(
        "introspect-session",
        describe(call(&client, &format!("{SESSION}loose"), "org.freedesktop.DBus.Introspectable", "Introspect", &())),
    );
    note(
        "session-all",
        describe(call(
            &client,
            &format!("{SESSION}loose"),
            "org.freedesktop.DBus.Properties",
            "GetAll",
            &(SESSION_INTERFACE,),
        )),
    );
    note("create-wide", create("wide"));
    note("select-wide", select("wide", [("types".to_owned(), Value::U64(1 << 32 | 1))].into()));
    note("create-zero", create("zero"));
    note("select-zero", select("zero", [("types".to_owned(), Value::U32(0))].into()));
    note("select-gone", select("zero", Options::new()));
    note(
        "create-relative",
        describe(call(
            &client,
            PATH,
            SCREEN_CAST,
            "CreateSession",
            &(path(&format!("{REQUEST}r")), path("/org/freedesktop/portal/desktop/sessions"), "app", Options::new()),
        )),
    );
    note(
        "start-other-request",
        describe(call(
            &client,
            PATH,
            SCREEN_CAST,
            "Start",
            &(path("/elsewhere"), path(&format!("{SESSION}loose")), "app", "", Options::new()),
        )),
    );

    // Inhibit with a reason of another type.
    let saver = ScreenSaverService::new(&daemon);
    note(
        "inhibit-bytes",
        describe(call(
            &client,
            PATH,
            INHIBIT,
            "Inhibit",
            &(
                path(&format!("{REQUEST}bytes")),
                "app",
                "",
                8u32,
                Options::from([("reason".to_owned(), Value::from(b"why".to_vec()))]),
            ),
        )),
    );
    note("inhibit-cookies", format!("{:?}", saver.cookies()));

    if let Ok(file) = std::env::var("PORTAL_TRANSCRIPT") {
        fs::write(file, lines.join("\n") + "\n").unwrap();
    }
}

fn main() {
    // A session of its own, as the C++ tests had it: private XDG folders
    // for everything started from here, and no display to reach.
    let session = tempfile::tempdir().unwrap();
    for (variable, name) in [
        ("XDG_CONFIG_HOME", "config"),
        ("XDG_DATA_HOME", "data"),
        ("XDG_CACHE_HOME", "cache"),
        ("XDG_STATE_HOME", "state"),
        ("XDG_RUNTIME_DIR", "runtime"),
    ] {
        let folder = session.path().join(name);
        fs::create_dir(&folder).unwrap();
        fs::set_permissions(&folder, std::os::unix::fs::PermissionsExt::from_mode(0o700)).unwrap();
        // SAFETY: before any thread of this program starts.
        unsafe { std::env::set_var(variable, &folder) };
    }
    for variable in ["WAYLAND_DISPLAY", "WAYLAND_SOCKET", "DISPLAY", "DBUS_SESSION_BUS_ADDRESS"] {
        // SAFETY: as above.
        unsafe { std::env::remove_var(variable) };
    }
    let bus = Command::new("dbus-daemon").arg("--version").stdout(Stdio::null()).status();
    if !bus.is_ok_and(|status| status.success()) {
        println!("skipped: dbus-daemon is not installed, so the portal is not tested on a bus");
        return;
    }

    let tests: &[(&str, fn())] = &[
        ("stand_ins_take_the_types_the_real_services_take", stand_ins_take_the_types_the_real_services_take),
        ("served_methods_take_the_types_the_frontend_sends", served_methods_take_the_types_the_frontend_sends),
        ("default_light_and_version", default_light_and_version),
        ("saved_dark_without_service", saved_dark_without_service),
        ("live_property_overrides_stale_file", live_property_overrides_stale_file),
        ("read_all_filters_and_types", read_all_filters_and_types),
        ("unknown_settings_return_not_found", unknown_settings_return_not_found),
        ("live_signals_and_duplicate_suppression", live_signals_and_duplicate_suppression),
        ("late_service_and_restart", late_service_and_restart),
        ("a_signal_from_another_sender_is_ignored", a_signal_from_another_sender_is_ignored),
        ("second_instance_fails", second_instance_fails),
        ("a_termination_signal_ends_the_program_cleanly", a_termination_signal_ends_the_program_cleanly),
        ("without_a_bus_the_program_says_so", without_a_bus_the_program_says_so),
        ("help_and_version", help_and_version),
        ("objects_answer_as_the_bus_library_does", objects_answer_as_the_bus_library_does),
        ("file_chooser_filters_choices_and_encoded_uris", file_chooser_filters_choices_and_encoded_uris),
        ("save_files_passes_suggested_names", save_files_passes_suggested_names),
        ("file_chooser_rejects_nonlocal_result", file_chooser_rejects_nonlocal_result),
        ("file_chooser_without_file_manager", file_chooser_without_file_manager),
        ("file_chooser_cancellation_and_request_cleanup", file_chooser_cancellation_and_request_cleanup),
        ("file_chooser_requests_need_a_request_handle", file_chooser_requests_need_a_request_handle),
        ("file_chooser_closes_when_the_caller_goes", file_chooser_closes_when_the_caller_goes),
        ("inhibit_multiple_requests_close_and_duplicate_path", inhibit_multiple_requests_close_and_duplicate_path),
        ("inhibit_flags_and_source_failure", inhibit_flags_and_source_failure),
        ("inhibit_without_screen_saver", inhibit_without_screen_saver),
        ("inhibit_owner_and_disconnect", inhibit_owner_and_disconnect),
        ("inhibit_close_before_cookie_arrives", inhibit_close_before_cookie_arrives),
        ("inhibit_close_right_after_inhibit", inhibit_close_right_after_inhibit),
        ("frontend_inhibit_and_close", frontend_inhibit_and_close),
        ("frontend_file_chooser_response", frontend_file_chooser_response),
        ("frontend_forwards_reads_and_changes", frontend_forwards_reads_and_changes),
        ("frontend_screen_cast_without_compositor", frontend_screen_cast_without_compositor),
        ("screen_cast_session_lifecycle", screen_cast_session_lifecycle),
        ("screen_cast_owner_disconnect_frees_session", screen_cast_owner_disconnect_frees_session),
        ("screen_cast_select_sources_validation", screen_cast_select_sources_validation),
        ("screen_cast_start_without_compositor_fails_cleanly", screen_cast_start_without_compositor_fails_cleanly),
        (
            "screen_cast_closing_a_session_with_a_bad_select_signals_before_the_reply",
            screen_cast_closing_a_session_with_a_bad_select_signals_before_the_reply,
        ),
        ("transcript_of_odd_inputs", transcript_of_odd_inputs),
    ];
    let filter = std::env::args().skip(1).find(|argument| !argument.starts_with('-'));
    let mut failed = Vec::new();
    let mut ran = 0;
    for (name, test) in tests {
        if filter.as_deref().is_some_and(|filter| !name.contains(filter)) {
            continue;
        }
        ran += 1;
        let outcome = std::panic::catch_unwind(test);
        println!("test {name} ... {}", if outcome.is_ok() { "ok" } else { "FAILED" });
        if outcome.is_err() {
            failed.push(*name);
        }
    }
    // The frontend's document helper may leave a FUSE mount behind.
    let documents = session.path().join("runtime/doc");
    for unmount in ["fusermount3", "fusermount"] {
        let _ = Command::new(unmount).arg("-u").arg(&documents).stderr(Stdio::null()).status();
    }
    println!(
        "\ntest result: {}. {} passed; {} failed",
        if failed.is_empty() { "ok" } else { "FAILED" },
        ran - failed.len(),
        failed.len()
    );
    if !failed.is_empty() {
        println!("failures: {}", failed.join(", "));
        std::process::exit(101);
    }
}
