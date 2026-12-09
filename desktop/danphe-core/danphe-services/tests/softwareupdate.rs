// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Software updates against a PackageKit, a notification server and a
//! session of the test's own, on a connection of their own, so every call
//! crosses the bus. PackageKit is on the system bus, which the test's bus
//! stands in for.

mod support;

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use danphe_base::EventLoop;
use danphe_services::bus::{Bus, Match, Target};
use danphe_services::served::Part;
use danphe_services::settings::Settings;
use danphe_services::softwareupdate::{PATH, SoftwareUpdate, SoftwareUpdateInterface};
use zbus::object_server::{ObjectServer, SignalEmitter};
use zbus::zvariant::{OwnedObjectPath, OwnedValue};
use zbus::interface;

use support::*;

const PACKAGE_KIT: &str = "org.freedesktop.PackageKit";
const INTERFACE: &str = "org.danphe.Services.SoftwareUpdate";

#[derive(Clone, Debug)]
struct Notice {
    summary: String,
    body: String,
    actions: Vec<String>,
}

type Entry = (u32, String, String);

struct Shared {
    updates: Vec<Entry>,
    fail_refresh: bool,
    // Leaves an update running until finish_update() or Cancel.
    hold_update: bool,
    // PackageKit's methods and the session's reboot, in order.
    calls: Vec<String>,
    notices: Vec<Notice>,
    transactions: i32,
    held: String,
}

type State = Arc<Mutex<Shared>>;

struct Daemon {
    state: State,
}

// Their members take and give exactly what PackageKit's do:
// `stand_ins_take_what_packagekit_takes`.
#[interface(name = "org.freedesktop.PackageKit")]
impl Daemon {
    #[zbus(name = "CreateTransaction")]
    async fn create_transaction(&self, #[zbus(object_server)] server: &ObjectServer) -> OwnedObjectPath {
        let path = {
            let mut state = self.state.lock().unwrap();
            state.transactions += 1;
            format!("/{}_test", state.transactions)
        };
        server.at(path.as_str(), Transaction { state: self.state.clone(), path: path.clone() }).await.unwrap();
        OwnedObjectPath::try_from(path).unwrap()
    }

    #[zbus(name = "GetTransactionList")]
    fn get_transaction_list(&self) -> Vec<OwnedObjectPath> {
        let state = self.state.lock().unwrap();
        if state.held.is_empty() { Vec::new() } else { vec![OwnedObjectPath::try_from(state.held.clone()).unwrap()] }
    }
}

struct Transaction {
    state: State,
    path: String,
}

#[interface(name = "org.freedesktop.PackageKit.Transaction")]
impl Transaction {
    #[zbus(property, name = "Role")]
    fn role(&self) -> u32 {
        22
    }

    #[zbus(property, name = "TransactionFlags")]
    fn transaction_flags(&self) -> u64 {
        1 << 1
    }

    #[zbus(property, name = "Status")]
    fn status(&self) -> u32 {
        8
    }

    #[zbus(property, name = "Percentage")]
    fn percentage(&self) -> u32 {
        30
    }

    #[zbus(property, name = "AllowCancel")]
    fn allow_cancel(&self) -> bool {
        true
    }

    #[zbus(name = "SetHints")]
    fn set_hints(&self, hints: Vec<String>) {
        let _ = hints;
    }

    #[zbus(name = "Cancel")]
    async fn cancel(&self, #[zbus(signal_emitter)] emitter: SignalEmitter<'_>) {
        let held = {
            let mut state = self.state.lock().unwrap();
            state.calls.push("Cancel".into());
            let held = state.held == self.path;
            if held {
                state.held.clear();
            }
            held
        };
        if held {
            let _ = Self::finished(&emitter, 3, 10).await;
        }
    }

    #[zbus(name = "RefreshCache")]
    async fn refresh_cache(&self, force: bool, #[zbus(signal_emitter)] emitter: SignalEmitter<'_>) {
        let _ = force;
        let fail = {
            let mut state = self.state.lock().unwrap();
            state.calls.push("RefreshCache".into());
            state.fail_refresh
        };
        if fail {
            let _ = Self::error_code(&emitter, 2, "No network connection").await;
        }
        let _ = Self::finished(&emitter, if fail { 2 } else { 1 }, 10).await;
    }

    #[zbus(name = "GetUpdates")]
    async fn get_updates(&self, filter: u64, #[zbus(signal_emitter)] emitter: SignalEmitter<'_>) {
        let _ = filter;
        let updates = {
            let mut state = self.state.lock().unwrap();
            state.calls.push("GetUpdates".into());
            state.updates.clone()
        };
        let _ = Self::packages(&emitter, updates).await;
        let _ = Self::finished(&emitter, 1, 10).await;
    }

    #[zbus(name = "UpdatePackages")]
    async fn update_packages(
        &self,
        transaction_flags: u64,
        package_ids: Vec<String>,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
    ) {
        let _ = (transaction_flags, package_ids);
        let hold = {
            let mut state = self.state.lock().unwrap();
            state.calls.push("UpdatePackages".into());
            state.held = self.path.clone();
            state.hold_update
        };
        let _ = self.status_changed(&emitter).await;
        let _ = self.percentage_changed(&emitter).await;
        let _ = self.allow_cancel_changed(&emitter).await;
        if !hold {
            {
                let mut state = self.state.lock().unwrap();
                state.held.clear();
                state.updates.clear();
            }
            let _ = Self::finished(&emitter, 1, 10).await;
        }
    }

    #[zbus(signal, name = "Packages")]
    async fn packages(emitter: &SignalEmitter<'_>, packages: Vec<Entry>) -> zbus::Result<()>;

    #[zbus(signal, name = "ErrorCode")]
    async fn error_code(emitter: &SignalEmitter<'_>, code: u32, details: &str) -> zbus::Result<()>;

    #[zbus(signal, name = "Finished")]
    async fn finished(emitter: &SignalEmitter<'_>, exit: u32, runtime: u32) -> zbus::Result<()>;
}

struct Notifications {
    state: State,
}

#[interface(name = "org.freedesktop.Notifications")]
impl Notifications {
    #[allow(clippy::too_many_arguments)]
    #[zbus(name = "Notify")]
    fn notify(
        &self,
        app_name: String,
        replaces_id: u32,
        app_icon: String,
        summary: String,
        body: String,
        actions: Vec<String>,
        hints: HashMap<String, OwnedValue>,
        expire_timeout: i32,
    ) -> u32 {
        let _ = (app_name, app_icon, hints, expire_timeout);
        let mut state = self.state.lock().unwrap();
        state.notices.push(Notice { summary, body, actions });
        if replaces_id != 0 { replaces_id } else { state.notices.len() as u32 }
    }

    #[zbus(name = "CloseNotification")]
    fn close_notification(&self, id: u32) {
        let _ = id;
    }

    #[zbus(signal, name = "ActionInvoked")]
    async fn action_invoked(emitter: &SignalEmitter<'_>, id: u32, action_key: &str) -> zbus::Result<()>;

    #[zbus(signal, name = "NotificationClosed")]
    async fn notification_closed(emitter: &SignalEmitter<'_>, id: u32, reason: u32) -> zbus::Result<()>;
}

struct Session {
    state: State,
}

#[interface(name = "org.danphe.Session")]
impl Session {
    #[zbus(name = "reboot")]
    fn reboot(&self) {
        self.state.lock().unwrap().calls.push("reboot".into());
    }
}

struct Fixture {
    _guard: std::sync::MutexGuard<'static, ()>,
    directory: tempfile::TempDir,
    bus: TestBus,
    fakes: zbus::blocking::Connection,
    reader: zbus::blocking::Connection,
    state: State,
    event_loop: EventLoop,
    services: Bus,
    part: Part<SoftwareUpdate>,
    settings: Settings,
    service: RefCell<Option<Rc<SoftwareUpdate>>>,
    boot: Rc<RefCell<String>>,
    settings_opened: Rc<RefCell<i32>>,
    properties: Rc<RefCell<HashMap<String, OwnedValue>>>,
    changed: RefCell<Match>,
}

impl Fixture {
    fn new(prepare: impl FnOnce(&mut Shared)) -> Option<Fixture> {
        let guard = serial();
        let directory = tempfile::tempdir().unwrap();
        let Some(bus) = TestBus::start(directory.path()) else {
            eprintln!("skipped: no dbus-daemon to run a bus");
            return None;
        };
        let mut shared = Shared {
            updates: vec![
                (5, "tzdata;2026f-0+deb13u1;all;debian-stable-updates".into(), "time zone and daylight-saving time data".into()),
                (8, "openssl;3.5.4-1~deb13u2;amd64;debian-security".into(), "Secure Sockets Layer toolkit".into()),
            ],
            fail_refresh: false,
            hold_update: false,
            calls: Vec::new(),
            notices: Vec::new(),
            transactions: 0,
            held: String::new(),
        };
        prepare(&mut shared);
        let state = Arc::new(Mutex::new(shared));
        let fakes = bus.connect();
        {
            let server = fakes.object_server();
            server.at("/org/freedesktop/PackageKit", Daemon { state: state.clone() }).unwrap();
            server.at("/org/freedesktop/Notifications", Notifications { state: state.clone() }).unwrap();
            server.at("/Session", Session { state: state.clone() }).unwrap();
        }
        fakes.request_name("org.freedesktop.Notifications").unwrap();
        fakes.request_name("org.danphe.Session").unwrap();
        let event_loop = EventLoop::new().unwrap();
        let part = Part::new(event_loop.handle());
        let interface = SoftwareUpdateInterface { part: part.clone() };
        let services = bus.services_with(&event_loop, move |builder| builder.serve_at(PATH, interface).unwrap());
        let reader = bus.connect();
        let settings = danphe_services::settings::open(&directory.path().join("services.conf").to_string_lossy());
        Some(Fixture {
            _guard: guard,
            directory,
            bus,
            fakes,
            reader,
            state,
            event_loop,
            services,
            part,
            settings,
            service: RefCell::new(None),
            boot: Rc::new(RefCell::new("boot-a".into())),
            settings_opened: Rc::new(RefCell::new(0)),
            properties: Rc::new(RefCell::new(HashMap::new())),
            changed: RefCell::new(Match::default()),
        })
    }

    fn start(&self, with_package_kit: bool) {
        if with_package_kit {
            let _ = self.fakes.request_name(PACKAGE_KIT);
        }
        self.service.borrow_mut().take();
        self.properties.borrow_mut().clear();
        let service = SoftwareUpdate::new(Some(self.services.clone()), Some(self.services.clone()), self.settings.clone());
        let opened = self.settings_opened.clone();
        service.set_open_settings(move || *opened.borrow_mut() += 1);
        let boot = self.boot.clone();
        service.set_boot_id(move || boot.borrow().clone());
        self.part.attach(&service);
        service.set_published(true);
        *self.service.borrow_mut() = Some(service);
        let target = Target::new(&self.services.unique_name(), PATH, INTERFACE);
        let properties = self.properties.clone();
        *self.changed.borrow_mut() = self.services.on_properties_changed(&target, move |changed, _| {
            for (name, value) in changed {
                if let Ok(value) = value.try_clone() {
                    properties.borrow_mut().insert(name.clone(), value);
                }
            }
        });
    }

    fn service(&self) -> Rc<SoftwareUpdate> {
        self.service.borrow().clone().unwrap()
    }

    fn calls(&self) -> Vec<String> {
        self.state.lock().unwrap().calls.clone()
    }

    fn clear_calls(&self) {
        self.state.lock().unwrap().calls.clear();
    }

    fn notices(&self) -> Vec<Notice> {
        self.state.lock().unwrap().notices.clone()
    }

    // As the last PropertiesChanged had it.
    fn state_name(&self) -> String {
        self.properties
            .borrow()
            .get("state")
            .and_then(|value| value.try_clone().ok())
            .and_then(|value| String::try_from(value).ok())
            .unwrap_or_default()
    }

    fn settles_in(&self, expected: &str) -> bool {
        wait_for(&self.event_loop, || self.state_name() == expected)
    }

    fn called(&self, method: &str) -> bool {
        wait_for(&self.event_loop, || self.calls().iter().any(|call| call == method))
    }

    fn settle(&self) {
        settle(&self.event_loop, Duration::from_millis(150));
    }

    fn get(&self, name: &str) -> Option<OwnedValue> {
        let (reader, service, name) = (self.reader.clone(), self.services.unique_name(), name.to_owned());
        answer(
            &self.event_loop,
            call_in_thread(move || {
                let reply = reader
                    .call_method(Some(service.as_str()), PATH, Some("org.freedesktop.DBus.Properties"), "Get", &(INTERFACE, name.as_str()))
                    .ok()?;
                reply.body().deserialize::<OwnedValue>().ok()
            }),
        )
    }

    fn read(&self, name: &str) -> String {
        self.get(name).and_then(|value| String::try_from(value).ok()).unwrap_or_default()
    }

    fn update_count(&self) -> usize {
        self.get("updates")
            .and_then(|value| Vec::<(String, String, String)>::try_from(value).ok())
            .map_or(0, |updates| updates.len())
    }

    // Calls the service as Settings does; the reply comes once the loop runs.
    fn call(&self, method: &str) -> bool {
        let (reader, service, method) = (self.reader.clone(), self.services.unique_name(), method.to_owned());
        answer(
            &self.event_loop,
            call_in_thread(move || reader.call_method(Some(service.as_str()), PATH, Some(INTERFACE), method.as_str(), &()).is_ok()),
        )
    }

    fn click(&self, id: u32) {
        self.fakes
            .emit_signal(None::<&str>, "/org/freedesktop/Notifications", "org.freedesktop.Notifications", "ActionInvoked", &(id, "default"))
            .unwrap();
    }

    fn finish_update(&self) {
        let path = {
            let mut state = self.state.lock().unwrap();
            state.updates.clear();
            std::mem::take(&mut state.held)
        };
        self.fakes
            .emit_signal(None::<&str>, path.as_str(), "org.freedesktop.PackageKit.Transaction", "Finished", &(1u32, 10u32))
            .unwrap();
    }

    fn now() -> i64 {
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.service.borrow_mut().take();
        let _ = &self.directory;
        let _ = &self.bus;
    }
}

#[test]
fn a_session_starts_from_the_known_lists() {
    let Some(fixture) = Fixture::new(|_| {}) else { return };
    fixture.start(true);
    assert!(fixture.settles_in("available"));
    assert_eq!(fixture.calls(), ["GetUpdates"]);
    fixture.settle();
    assert!(fixture.notices().is_empty());
    assert!(!fixture.settings.contains("SoftwareUpdate/LastCheck"));
}

#[test]
fn a_due_check_announces_the_updates() {
    let Some(fixture) = Fixture::new(|_| {}) else { return };
    fixture.start(true);
    assert!(fixture.settles_in("available"));
    fixture.clear_calls();

    fixture.service().check_if_due();
    assert!(wait_for(&fixture.event_loop, || fixture.notices().len() == 1));
    assert_eq!(fixture.calls(), ["RefreshCache", "GetUpdates"]);
    let notice = &fixture.notices()[0];
    assert_eq!(notice.summary, "Software Updates Available");
    assert_eq!(notice.body, "2 updates are available for this computer.");
    assert_eq!(notice.actions, ["default", ""]);
    let last_check = fixture.settings.int_value("SoftwareUpdate/LastCheck", 0);
    assert!(Fixture::now() - last_check <= 5);

    // Not again on the same day.
    fixture.service().check_if_due();
    fixture.settle();
    assert_eq!(fixture.calls().len(), 2);
    assert_eq!(fixture.notices().len(), 1);

    fixture.click(1);
    assert!(wait_for(&fixture.event_loop, || *fixture.settings_opened.borrow() == 1));
}

#[test]
fn a_day_after_the_last_check_it_checks_again() {
    let Some(fixture) = Fixture::new(|_| {}) else { return };
    fixture.settings.set_int("SoftwareUpdate/LastCheck", Fixture::now() - 3600);
    fixture.start(true);
    assert!(fixture.settles_in("available"));
    fixture.service().check_if_due();
    fixture.settle();
    assert_eq!(fixture.calls(), ["GetUpdates"]);

    fixture.settings.set_int("SoftwareUpdate/LastCheck", Fixture::now() - 25 * 3600);
    fixture.service().check_if_due();
    assert!(wait_for(&fixture.event_loop, || fixture.notices().len() == 1));
    assert_eq!(fixture.calls(), ["GetUpdates", "RefreshCache", "GetUpdates"]);
}

#[test]
fn a_failed_background_check_stays_quiet() {
    let Some(fixture) = Fixture::new(|state| state.fail_refresh = true) else { return };
    fixture.start(true);
    assert!(fixture.settles_in("available"));
    fixture.service().check_if_due();
    assert!(wait_for(&fixture.event_loop, || fixture.calls().len() == 2));
    fixture.settle();
    assert_eq!(fixture.read("state"), "available");
    assert_eq!(fixture.read("error"), "");
    assert_eq!(fixture.update_count(), 2);
    assert!(fixture.notices().is_empty());
    // Tried again at the next hour.
    assert!(!fixture.settings.contains("SoftwareUpdate/LastCheck"));
}

#[test]
fn an_install_suggests_a_restart() {
    let Some(fixture) = Fixture::new(|_| {}) else { return };
    fixture.start(true);
    assert!(fixture.settles_in("available"));
    assert!(fixture.call("update"));
    assert!(fixture.settles_in("restart"));
    // The fresh list is asked for across the bus, which may reach the
    // stand-in just after the state does.
    assert!(wait_for(&fixture.event_loop, || fixture.calls().len() >= 3));
    assert_eq!(fixture.calls(), ["GetUpdates", "UpdatePackages", "GetUpdates"]);
    assert_eq!(fixture.settings.string_value("SoftwareUpdate/RestartBoot", ""), "boot-a");
    assert!(wait_for(&fixture.event_loop, || fixture.notices().len() == 1));
    let notice = &fixture.notices()[0];
    assert_eq!(notice.summary, "Updates Installed");
    assert_eq!(notice.body, "Restart the computer to finish installing them.");
    assert_eq!(notice.actions, ["default", ""]);

    assert!(fixture.call("restart"));
    assert!(fixture.called("reboot"));
}

#[test]
fn the_suggestion_lasts_until_the_next_boot() {
    let Some(fixture) = Fixture::new(|state| state.updates.clear()) else { return };
    fixture.settings.set_string("SoftwareUpdate/RestartBoot", "boot-a");
    fixture.start(true);
    assert!(fixture.settles_in("restart"));

    // Another start in the same boot still suggests it; the next boot does not.
    fixture.start(true);
    assert!(fixture.settles_in("restart"));
    *fixture.boot.borrow_mut() = "boot-b".into();
    fixture.start(true);
    assert!(fixture.settles_in("up-to-date"));
}

#[test]
fn settings_stops_an_update() {
    let Some(fixture) = Fixture::new(|state| state.hold_update = true) else { return };
    fixture.start(true);
    assert!(fixture.settles_in("available"));
    assert!(fixture.call("update"));
    assert!(fixture.settles_in("updating"));
    assert!(fixture.called("UpdatePackages"));
    assert!(fixture.call("cancel"));
    assert!(fixture.settles_in("available"));
    assert_eq!(fixture.calls(), ["GetUpdates", "UpdatePackages", "Cancel"]);
    assert_eq!(fixture.read("error"), "");
    assert_eq!(fixture.update_count(), 2);
    assert!(!fixture.settings.contains("SoftwareUpdate/RestartBoot"));
}

#[test]
fn a_restarted_service_follows_the_running_update() {
    let Some(fixture) = Fixture::new(|state| state.hold_update = true) else { return };
    fixture.start(true);
    assert!(fixture.settles_in("available"));
    assert!(fixture.call("update"));
    assert!(fixture.called("UpdatePackages"));

    // The update goes on in PackageKit while the service is replaced.
    fixture.start(true);
    assert!(fixture.settles_in("updating"));
    assert_eq!(fixture.read("phase"), "downloading");
    fixture.finish_update();
    assert!(fixture.settles_in("restart"));
    assert!(wait_for(&fixture.event_loop, || fixture.notices().len() == 1));
    assert_eq!(fixture.notices()[0].summary, "Updates Installed");
}

#[test]
fn a_check_from_settings_does_not_notify() {
    let Some(fixture) = Fixture::new(|_| {}) else { return };
    fixture.start(true);
    assert!(fixture.settles_in("available"));
    assert!(fixture.call("check"));
    assert!(wait_for(&fixture.event_loop, || fixture.calls().len() == 3));
    assert!(fixture.settles_in("available"));
    fixture.settle();
    assert!(fixture.notices().is_empty());
    assert!(fixture.settings.contains("SoftwareUpdate/LastCheck"));
}

#[test]
fn without_packagekit_nothing_happens() {
    let Some(fixture) = Fixture::new(|_| {}) else { return };
    fixture.start(false);
    fixture.settle();
    fixture.service().check_if_due();
    fixture.settle();
    assert_eq!(fixture.read("state"), "unknown");
    assert!(fixture.calls().is_empty());
    assert!(fixture.notices().is_empty());
    assert!(fixture.call("check"));
    fixture.settle();
    assert!(fixture.calls().is_empty());
}

#[test]
fn packagekit_installed_later_is_found_on_a_check() {
    let Some(fixture) = Fixture::new(|_| {}) else { return };
    fixture.start(false);
    fixture.settle();
    assert_eq!(fixture.read("state"), "unknown");
    fixture.fakes.request_name(PACKAGE_KIT).unwrap();
    assert!(fixture.call("check"));
    assert!(fixture.settles_in("available"));
    assert_eq!(fixture.calls(), ["GetUpdates"]);
}

#[test]
fn the_published_interface_is_what_clients_read() {
    let Some(fixture) = Fixture::new(|_| {}) else { return };
    fixture.start(false);
    let (reader, service) = (fixture.reader.clone(), fixture.services.unique_name());
    let xml = answer(&fixture.event_loop, call_in_thread(move || introspect(&reader, &service, PATH)));
    // As the installed program has it on the laptop.
    for (name, kind) in [("canCancel", "b"), ("error", "s"), ("phase", "s"), ("progress", "i"), ("state", "s"), ("updates", "a(sss)")] {
        assert_eq!(property_signature(&xml, INTERFACE, name), Some((kind.into(), "read".into())), "{name}");
    }
    for name in ["cancel", "check", "restart", "update"] {
        assert_eq!(method_signature(&xml, INTERFACE, name), Some(("".into(), "".into())), "{name}");
    }
}

#[test]
fn stand_ins_take_what_packagekit_takes() {
    let Some(fixture) = Fixture::new(|_| {}) else { return };
    fixture.fakes.request_name(PACKAGE_KIT).unwrap();
    // PackageKit 1.3's interfaces, as /usr/share/dbus-1/interfaces has them
    // on the laptop.
    let xml = introspect(&fixture.reader, PACKAGE_KIT, "/org/freedesktop/PackageKit");
    assert_eq!(method_signature(&xml, PACKAGE_KIT, "CreateTransaction"), Some(("".into(), "o".into())));
    assert_eq!(method_signature(&xml, PACKAGE_KIT, "GetTransactionList"), Some(("".into(), "ao".into())));
    let path: OwnedObjectPath = fixture
        .reader
        .call_method(Some(PACKAGE_KIT), "/org/freedesktop/PackageKit", Some(PACKAGE_KIT), "CreateTransaction", &())
        .unwrap()
        .body()
        .deserialize()
        .unwrap();
    let xml = introspect(&fixture.reader, PACKAGE_KIT, path.as_str());
    let transaction = "org.freedesktop.PackageKit.Transaction";
    assert_eq!(method_signature(&xml, transaction, "SetHints"), Some(("as".into(), "".into())));
    assert_eq!(method_signature(&xml, transaction, "RefreshCache"), Some(("b".into(), "".into())));
    assert_eq!(method_signature(&xml, transaction, "GetUpdates"), Some(("t".into(), "".into())));
    assert_eq!(method_signature(&xml, transaction, "UpdatePackages"), Some(("tas".into(), "".into())));
    assert_eq!(method_signature(&xml, transaction, "Cancel"), Some(("".into(), "".into())));
    assert_eq!(signal_signature(&xml, transaction, "Packages"), Some("a(uss)".into()));
    assert_eq!(signal_signature(&xml, transaction, "ErrorCode"), Some("us".into()));
    assert_eq!(signal_signature(&xml, transaction, "Finished"), Some("uu".into()));
    for (name, kind) in [("Role", "u"), ("TransactionFlags", "t"), ("Status", "u"), ("Percentage", "u"), ("AllowCancel", "b")] {
        assert_eq!(property_signature(&xml, transaction, name), Some((kind.into(), "read".into())), "{name}");
    }
}
