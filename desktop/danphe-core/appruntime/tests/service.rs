// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The runtime from the build tree on a session bus of its own, a
//! dbus-daemon each test starts, with stand-ins for the user manager and
//! danphe-services where a test needs them. Without dbus-daemon the tests
//! say so and pass.

use std::fs;
use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_io::Timer;
use danphe_appruntime::{BUS_NAME, INTERFACE, OBJECT_PATH, scope};
use danphe_base::application_registry::ApplicationRegistry;
use futures_lite::{StreamExt, future};
use zbus::message::Type;
use zbus::zvariant::{OwnedObjectPath, OwnedValue};
use zbus::{Connection, MatchRule, MessageStream, connection, interface};

const SYSTEMD: &str = "org.freedesktop.systemd1";
const SYSTEMD_PATH: &str = "/org/freedesktop/systemd1";

// A private bus; gone with the value.
struct Bus {
    daemon: Child,
    address: String,
    folder: tempfile::TempDir,
}

impl Bus {
    fn start() -> Option<Bus> {
        let folder = tempfile::tempdir().unwrap();
        let config = folder.path().join("bus.conf");
        let socket = folder.path().join("bus");
        fs::write(
            &config,
            format!(
                "<!DOCTYPE busconfig PUBLIC \"-//freedesktop//DTD D-Bus Bus Configuration 1.0//EN\" \
                 \"http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd\">\n<busconfig>\n<type>session</type>\n\
                 <listen>unix:path={}</listen>\n<auth>EXTERNAL</auth>\n<policy context=\"default\">\n\
                 <allow send_destination=\"*\" eavesdrop=\"true\"/>\n<allow eavesdrop=\"true\"/>\n<allow own=\"*\"/>\n\
                 </policy>\n</busconfig>\n",
                socket.display()
            ),
        )
        .unwrap();
        let daemon = Command::new("dbus-daemon")
            .arg(format!("--config-file={}", config.display()))
            .args(["--nofork", "--print-address"])
            .stdout(Stdio::piped())
            .spawn();
        let mut daemon = match daemon {
            Ok(daemon) => daemon,
            Err(_) => {
                eprintln!("dbus-daemon is not installed: the runtime is not tested on a bus");
                return None;
            }
        };
        let mut address = String::new();
        BufReader::new(daemon.stdout.take().unwrap()).read_line(&mut address).unwrap();
        Some(Bus { daemon, address: address.trim().to_owned(), folder })
    }

    async fn connect(&self) -> Connection {
        connection::Builder::address(self.address.as_str()).unwrap().build().await.unwrap()
    }
}

impl Drop for Bus {
    fn drop(&mut self) {
        let _ = self.daemon.kill();
        let _ = self.daemon.wait();
    }
}

// The runtime on the bus, with what it wrote to standard error.
struct Runtime {
    process: Child,
    log: std::path::PathBuf,
}

impl Runtime {
    async fn start(bus: &Bus, connection: &Connection) -> Runtime {
        let log = bus.folder.path().join("runtime.log");
        let process = Command::new(env!("CARGO_BIN_EXE_danphe-appruntime"))
            .env("DBUS_SESSION_BUS_ADDRESS", &bus.address)
            .stderr(fs::File::create(&log).unwrap())
            .spawn()
            .unwrap();
        let dbus = zbus::fdo::DBusProxy::new(connection).await.unwrap();
        let named = wait_until(Duration::from_secs(5), || async {
            dbus.name_has_owner(BUS_NAME.try_into().unwrap()).await.unwrap_or(false)
        });
        assert!(named.await, "the runtime did not take its name");
        Runtime { process, log }
    }

    fn log(&self) -> String {
        fs::read_to_string(&self.log).unwrap_or_default()
    }
}

impl Drop for Runtime {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}

async fn wait_until<F, Fut>(timeout: Duration, mut condition: F) -> bool
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    let deadline = Instant::now() + timeout;
    loop {
        if condition().await {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        Timer::after(Duration::from_millis(10)).await;
    }
}

async fn call<B, R>(connection: &Connection, method: &str, body: &B) -> zbus::Result<R>
where
    B: serde::Serialize + zbus::zvariant::DynamicType,
    R: for<'d> serde::Deserialize<'d> + zbus::zvariant::Type,
{
    let reply = connection.call_method(Some(BUS_NAME), OBJECT_PATH, Some(INTERFACE), method, body).await?;
    reply.body().deserialize()
}

type Signals = Arc<Mutex<Vec<(String, String, u32)>>>;

// The runtime's signals, as they come: (name, appId, pid).
async fn follow_signals(connection: &Connection) -> Signals {
    let rule = MatchRule::builder().msg_type(Type::Signal).interface(INTERFACE).unwrap().build();
    let mut stream = MessageStream::for_match_rule(rule, connection, None).await.unwrap();
    let signals = Signals::default();
    let seen = signals.clone();
    connection
        .executor()
        .spawn(
            async move {
                while let Some(Ok(message)) = stream.next().await {
                    let member = message.header().member().map(|m| m.to_string()).unwrap_or_default();
                    if let Ok((app_id, pid)) = message.body().deserialize::<(String, u32)>() {
                        seen.lock().unwrap().push((member, app_id, pid));
                    }
                }
            },
            "signals",
        )
        .detach();
    signals
}

fn named(signals: &Signals, name: &str) -> Vec<(String, u32)> {
    signals.lock().unwrap().iter().filter(|(member, ..)| member == name).map(|(_, id, pid)| (id.clone(), *pid)).collect()
}

fn strings(list: &[&str]) -> Vec<String> {
    list.iter().map(|item| (*item).to_owned()).collect()
}

// (ssssssouso): a unit as the user manager lists it.
type UnitInfo = (String, String, String, String, String, String, OwnedObjectPath, u32, String, OwnedObjectPath);

fn active_scope(name: &str) -> UnitInfo {
    let path = |text: &str| OwnedObjectPath::try_from(text).unwrap();
    (name.into(), name.into(), "loaded".into(), "active".into(), "running".into(), String::new(), path("/org/freedesktop/systemd1/unit/x"), 0, String::new(), path("/"))
}

// What the stand-in user manager was asked.
#[derive(Clone, Default)]
struct Manager {
    units: Arc<Mutex<Vec<UnitInfo>>>,
    listed: Arc<Mutex<Vec<(Vec<String>, Vec<String>)>>>,
    stopped: Arc<Mutex<Vec<(String, String)>>>,
    killed: Arc<Mutex<Vec<(String, String, i32)>>>,
    started: Arc<Mutex<Vec<(String, String, Vec<(String, OwnedValue)>)>>>,
}

#[interface(name = "org.freedesktop.systemd1.Manager")]
impl Manager {
    fn list_units_by_patterns(&self, states: Vec<String>, patterns: Vec<String>) -> Vec<UnitInfo> {
        self.listed.lock().unwrap().push((states, patterns));
        self.units.lock().unwrap().clone()
    }

    fn stop_unit(&self, name: String, mode: String) -> OwnedObjectPath {
        self.stopped.lock().unwrap().push((name, mode));
        OwnedObjectPath::try_from("/org/freedesktop/systemd1/job/1").unwrap()
    }

    fn kill_unit(&self, name: String, whom: String, signal: i32) {
        self.killed.lock().unwrap().push((name, whom, signal));
    }

    fn start_transient_unit(
        &self,
        name: String,
        mode: String,
        properties: Vec<(String, OwnedValue)>,
        _auxiliary: Vec<(String, Vec<(String, OwnedValue)>)>,
    ) -> OwnedObjectPath {
        self.started.lock().unwrap().push((name, mode, properties));
        OwnedObjectPath::try_from("/org/freedesktop/systemd1/job/2").unwrap()
    }
}

async fn serve_manager(bus: &Bus, manager: &Manager) -> Connection {
    connection::Builder::address(bus.address.as_str())
        .unwrap()
        .serve_at(SYSTEMD_PATH, manager.clone())
        .unwrap()
        .name(SYSTEMD)
        .unwrap()
        .build()
        .await
        .unwrap()
}

#[test]
fn launches_tracks_and_quits_commands() {
    let Some(bus) = Bus::start() else { return };
    async_io::block_on(async {
        let connection = bus.connect().await;
        let _runtime = Runtime::start(&bus, &connection).await;
        let signals = follow_signals(&connection).await;

        // The form without an activation token, and the one with it.
        let first: u32 = call(&connection, "launchCommand", &("sleeper", strings(&["sleep", "30"]), "")).await.unwrap();
        let second: u32 =
            call(&connection, "launchCommand", &("", strings(&["sleep", "30"]), "/", "token")).await.unwrap();
        assert_ne!(first, 0);
        assert_ne!(second, 0);

        // The second runs where it was asked to, with the token.
        let environment = fs::read(format!("/proc/{second}/environ")).unwrap_or_default();
        assert!(environment.split(|&c| c == 0).any(|entry| entry == b"XDG_ACTIVATION_TOKEN=token"));
        assert_eq!(fs::read_link(format!("/proc/{second}/cwd")).unwrap(), std::path::Path::new("/"));
        let first_environment = fs::read(format!("/proc/{first}/environ")).unwrap_or_default();
        assert!(!first_environment.split(|&c| c == 0).any(|entry| entry.starts_with(b"XDG_ACTIVATION_TOKEN=")));

        assert!(call::<_, bool>(&connection, "isRunning", &("sleeper",)).await.unwrap());
        // Without an id, the executable's name is the key.
        assert_eq!(call::<_, Vec<u32>>(&connection, "pidsForApplication", &("sleep",)).await.unwrap(), [second]);
        let mut running: Vec<String> = call(&connection, "runningApplications", &()).await.unwrap();
        running.sort();
        assert_eq!(running, ["sleep", "sleeper"]);

        assert!(wait_until(Duration::from_secs(2), || async { named(&signals, "applicationLaunched").len() == 2 }).await);
        let launched = named(&signals, "applicationLaunched");
        assert_eq!(launched, [("sleeper".to_owned(), first), ("sleep".to_owned(), second)]);

        assert!(call::<_, bool>(&connection, "quitApplication", &("sleeper",)).await.unwrap());
        assert!(wait_until(Duration::from_secs(5), || async { named(&signals, "applicationQuit").len() == 1 }).await);
        assert_eq!(named(&signals, "applicationQuit"), [("sleeper".to_owned(), first)]);

        assert!(call::<_, bool>(&connection, "quitAll", &()).await.unwrap());
        assert!(wait_until(Duration::from_secs(5), || async { named(&signals, "applicationQuit").len() == 2 }).await);
        assert!(!call::<_, bool>(&connection, "isRunning", &("sleep",)).await.unwrap());
        assert!(call::<_, Vec<String>>(&connection, "runningApplications", &()).await.unwrap().is_empty());
    });
}

// A stand-in for the user manager: quitAll has it stop every application
// scope, the ones the runtime made and those applications moved into.
#[test]
fn quit_all_stops_every_application_scope() {
    let Some(bus) = Bus::start() else { return };
    async_io::block_on(async {
        let connection = bus.connect().await;
        let runtime = Runtime::start(&bus, &connection).await;
        let manager = Manager::default();
        *manager.units.lock().unwrap() =
            vec![active_scope("app-danphe-sleeper-123.scope"), active_scope("app-org.example.Browser-456.scope")];
        let _systemd = serve_manager(&bus, &manager).await;

        assert!(!call::<_, bool>(&connection, "quitAll", &()).await.unwrap());
        assert!(wait_until(Duration::from_secs(5), || async { manager.stopped.lock().unwrap().len() == 2 }).await);
        let mut stopped = manager.stopped.lock().unwrap().clone();
        stopped.sort();
        assert_eq!(
            stopped,
            [
                ("app-danphe-sleeper-123.scope".to_owned(), "replace".to_owned()),
                ("app-org.example.Browser-456.scope".to_owned(), "replace".to_owned())
            ]
        );
        assert_eq!(*manager.listed.lock().unwrap(), [(strings(&["active", "activating"]), strings(&["app-*.scope"]))]);
        assert!(!runtime.log().contains("warning"), "{}", runtime.log());
    });
}

#[test]
fn refuses_what_it_cannot_start() {
    let Some(bus) = Bus::start() else { return };
    async_io::block_on(async {
        let connection = bus.connect().await;
        let runtime = Runtime::start(&bus, &connection).await;
        let refused: u32 = call(&connection, "launchCommand", &("", strings(&["/does-not-exist/program"]), "")).await.unwrap();
        assert_eq!(refused, 0);
        let empty: u32 = call(&connection, "launchCommand", &("x", Vec::<String>::new(), "")).await.unwrap();
        assert_eq!(empty, 0);
        let unknown: u32 = call(&connection, "launchApplication", &("no-such-entry", Vec::<String>::new())).await.unwrap();
        assert_eq!(unknown, 0);
        let unknown: u32 =
            call(&connection, "launchApplication", &("no-such-entry", Vec::<String>::new(), "")).await.unwrap();
        assert_eq!(unknown, 0);
        let nameless: u32 = call(&connection, "launchApplication", &("", Vec::<String>::new())).await.unwrap();
        assert_eq!(nameless, 0);
        // A pid it did not start.
        assert!(!call::<_, bool>(&connection, "forceQuitByPid", &(1u32,)).await.unwrap());
        assert!(!call::<_, bool>(&connection, "quitByPid", &(1u32,)).await.unwrap());
        assert!(!call::<_, bool>(&connection, "quitApplication", &("",)).await.unwrap());

        let log = runtime.log();
        assert!(log.contains("danphe.appruntime: warning: AppRuntime: failed to start /does-not-exist/program\n"), "{log}");
        assert!(log.contains("danphe.appruntime: warning: AppRuntime: no desktop entry for no-such-entry\n"), "{log}");
    });
}

// The calls as the bus library the runtime was written with answered them:
// both forms of the overloaded methods, though introspection lists only the
// one with the activation token, and its errors for the others.
#[test]
fn answers_each_form_by_its_signature() {
    let Some(bus) = Bus::start() else { return };
    async_io::block_on(async {
        let connection = bus.connect().await;
        let _runtime = Runtime::start(&bus, &connection).await;

        let introspection: String = connection
            .call_method(Some(BUS_NAME), OBJECT_PATH, Some("org.freedesktop.DBus.Introspectable"), "Introspect", &())
            .await
            .unwrap()
            .body()
            .deserialize()
            .unwrap();
        assert_eq!(introspection.matches("<method name=\"launchApplication\">").count(), 1);
        assert_eq!(introspection.matches("<method name=\"launchCommand\">").count(), 1);
        assert_eq!(introspection.matches("<arg name=\"activationToken\" type=\"s\" direction=\"in\"/>").count(), 2);
        assert!(introspection.contains("<signal name=\"applicationQuit\">"));

        // The forms introspection leaves out are answered all the same.
        let short: u32 = call(&connection, "launchApplication", &("no-such-entry", Vec::<String>::new())).await.unwrap();
        assert_eq!(short, 0);
        let short: u32 = call(&connection, "launchCommand", &("", vec!["/no/such/program"], "")).await.unwrap();
        assert_eq!(short, 0);

        let error = |result: zbus::Result<u32>| match result {
            Err(zbus::Error::MethodError(name, message, _)) => (name.to_string(), message.unwrap_or_default()),
            other => panic!("not an error: {other:?}"),
        };
        assert_eq!(
            error(call(&connection, "launchApplication", &("x",)).await),
            (
                "org.freedesktop.DBus.Error.InvalidArgs".to_owned(),
                "Invalid arguments 's' to call org.danphe.AppRuntime.launchApplication(), expecting 'sass'.".to_owned()
            )
        );
        assert_eq!(
            error(call(&connection, "launchApplication", &(("x", Vec::<String>::new()),)).await).1,
            "Invalid arguments '(sas)' to call org.danphe.AppRuntime.launchApplication(), expecting 'sass'."
        );
        assert_eq!(
            error(call(&connection, "launchCommand", &("x", Vec::<String>::new())).await).1,
            "Invalid arguments 'sas' to call org.danphe.AppRuntime.launchCommand(), expecting 'sasss'."
        );
        assert_eq!(
            error(call(&connection, "quitAll", &("x",)).await).1,
            "Invalid arguments 's' to call org.danphe.AppRuntime.quitAll(), expecting ''."
        );
        assert_eq!(
            error(call(&connection, "applicationQuit", &()).await),
            (
                "org.freedesktop.DBus.Error.UnknownMethod".to_owned(),
                "Unknown method applicationQuit or interface org.danphe.AppRuntime.".to_owned()
            )
        );

        // No properties.
        let properties = "org.freedesktop.DBus.Properties";
        let get = connection
            .call_method(Some(BUS_NAME), OBJECT_PATH, Some(properties), "Get", &(INTERFACE, "x"))
            .await;
        match get {
            Err(zbus::Error::MethodError(name, message, _)) => {
                assert_eq!(name.as_str(), "org.freedesktop.DBus.Error.UnknownProperty");
                assert_eq!(message.unwrap_or_default(), "Unknown interface org.danphe.AppRuntime or property x.");
            }
            other => panic!("not an error: {other:?}"),
        }
        let all: std::collections::HashMap<String, OwnedValue> = connection
            .call_method(Some(BUS_NAME), OBJECT_PATH, Some(properties), "GetAll", &(INTERFACE,))
            .await
            .unwrap()
            .body()
            .deserialize()
            .unwrap();
        assert!(all.is_empty());
    });
}

// Force quit kills what is left in the scope made for the pid, found by
// the scope's name, through the user manager.
#[test]
fn force_quit_kills_the_scope_of_the_pid() {
    let Some(bus) = Bus::start() else { return };
    async_io::block_on(async {
        let connection = bus.connect().await;
        let _runtime = Runtime::start(&bus, &connection).await;
        let pid: u32 = call(&connection, "launchCommand", &("sleeper", strings(&["sleep", "30"]), "")).await.unwrap();
        assert_ne!(pid, 0);

        let manager = Manager::default();
        *manager.units.lock().unwrap() = vec![
            active_scope(&format!("app-danphe-sleeper-{pid}.scope")),
            active_scope(&format!("app-danphe-other-9{pid}.scope")),
            active_scope(&format!("app-danphe-a-b-{pid}.scope")),
        ];
        let _systemd = serve_manager(&bus, &manager).await;

        assert!(call::<_, bool>(&connection, "forceQuitByPid", &(pid,)).await.unwrap());
        assert!(wait_until(Duration::from_secs(5), || async { !manager.killed.lock().unwrap().is_empty() }).await);
        Timer::after(Duration::from_millis(200)).await;
        assert_eq!(*manager.killed.lock().unwrap(), [(format!("app-danphe-sleeper-{pid}.scope"), "all".to_owned(), 9)]);
        assert_eq!(
            *manager.listed.lock().unwrap(),
            [(strings(&["active", "activating", "deactivating"]), vec![format!("app-danphe-*-{pid}.scope")])]
        );

        assert!(call::<_, bool>(&connection, "quitAll", &()).await.unwrap());
    });
}

// A known application gets a scope of its own, named after it.
#[test]
fn adopts_processes_into_scopes() {
    let Some(bus) = Bus::start() else { return };
    async_io::block_on(async {
        let manager = Manager::default();
        let _systemd = serve_manager(&bus, &manager).await;
        let connection = bus.connect().await;
        scope::adopt(&connection, "org.example.Editor", 4242).await;
        assert!(wait_until(Duration::from_secs(5), || async { !manager.started.lock().unwrap().is_empty() }).await);
        let started = manager.started.lock().unwrap().clone();
        assert_eq!(started.len(), 1);
        let (name, mode, properties) = &started[0];
        assert_eq!(name, "app-danphe-org.example.Editor-4242.scope");
        assert_eq!(mode, "fail");
        let property = |key: &str| properties.iter().find(|(name, _)| name == key).map(|(_, value)| value.clone());
        assert_eq!(Vec::<u32>::try_from(property("PIDs").unwrap()).unwrap(), [4242]);
        assert_eq!(String::try_from(property("CollectMode").unwrap()).unwrap(), "inactive-or-failed");
        assert_eq!(properties.len(), 2);

        // Nothing for an empty id or pid.
        scope::adopt(&connection, "", 1).await;
        scope::adopt(&connection, "x", 0).await;
        Timer::after(Duration::from_millis(200)).await;
        assert_eq!(manager.started.lock().unwrap().len(), 1);
    });
}

// What danphe-services' bundle runner was offered.
#[derive(Clone, Default)]
struct BundleRunner {
    offers: Arc<Mutex<Vec<(String, String)>>>,
}

#[interface(name = "org.danphe.Services.BundleRunner")]
impl BundleRunner {
    #[zbus(name = "offer")]
    fn offer(&self, path: String, activation_token: String) -> bool {
        self.offers.lock().unwrap().push((path, activation_token));
        true
    }
}

// Bundles in a folder of their own; nothing to test where a program runs
// them.
#[test]
fn offers_the_bundle_runner() {
    let Some(bus) = Bus::start() else { return };
    let registry = ApplicationRegistry::system();
    let loaded = async_io::block_on(future::or(
        wait_until(Duration::from_secs(5), || async { !registry.is_loading() }),
        async {
            registry.run(None).await;
            false
        },
    ));
    assert!(loaded);
    if registry.runs_bundles() {
        eprintln!("a program runs application bundles here: the offer is not tested");
        return;
    }

    async_io::block_on(async {
        let connection = bus.connect().await;
        let _runtime = Runtime::start(&bus, &connection).await;
        let runner = BundleRunner::default();
        let _services = connection::Builder::address(bus.address.as_str())
            .unwrap()
            .serve_at("/org/danphe/Services/BundleRunner", runner.clone())
            .unwrap()
            .name("org.danphe.Services")
            .unwrap()
            .build()
            .await
            .unwrap();

        let folder = tempfile::tempdir().unwrap();
        let bundle = format!("{}/Sample.app", folder.path().display());
        fs::create_dir_all(format!("{bundle}/Contents")).unwrap();
        fs::write(
            format!("{bundle}/Contents/Info.plist"),
            "<?xml version=\"1.0\"?><plist version=\"1.0\"><dict><key>CFBundleName</key>\
             <string>Sample</string></dict></plist>",
        )
        .unwrap();

        let pid: u32 = call(&connection, "launchApplication", &(bundle.as_str(), Vec::<String>::new(), "token")).await.unwrap();
        assert_eq!(pid, 0);
        assert!(wait_until(Duration::from_secs(2), || async { runner.offers.lock().unwrap().len() == 1 }).await);
        assert_eq!(runner.offers.lock().unwrap()[0], (bundle.clone(), "token".to_owned()));

        // Read by now: an entry without a command.
        Timer::after(Duration::from_millis(500)).await;
        let _: u32 = call(&connection, "launchApplication", &(bundle.as_str(), Vec::<String>::new(), "again")).await.unwrap();
        assert!(wait_until(Duration::from_secs(2), || async { runner.offers.lock().unwrap().len() == 2 }).await);
        assert_eq!(runner.offers.lock().unwrap()[1], (bundle.clone(), "again".to_owned()));

        // A bundle that cannot be read is offered by the path given.
        let broken = format!("{}/Broken.app/", folder.path().display());
        fs::create_dir_all(&broken).unwrap();
        let _: u32 = call(&connection, "launchApplication", &(broken.as_str(), Vec::<String>::new())).await.unwrap();
        assert!(wait_until(Duration::from_secs(2), || async { runner.offers.lock().unwrap().len() == 3 }).await);
        assert_eq!(runner.offers.lock().unwrap()[2], (broken, String::new()));
    });
}
