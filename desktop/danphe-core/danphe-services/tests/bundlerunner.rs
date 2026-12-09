// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The program that runs bundles, installed through a PackageKit of the
//! test's own, and the offer to install it when a bundle is opened.

mod support;

use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use danphe_base::EventLoop;
use danphe_base::application_registry::ApplicationRegistry;
use danphe_services::bundlerunner::{BundleRunner, InstallDialog, Page};
use danphe_ui::test_input::TestInput;
use danphe_ui::{View, keys};
use danphe_services::bus::Bus;
use danphe_services::packagekit::{InstallState, Installer};
use zbus::interface;
use zbus::object_server::{ObjectServer, SignalEmitter};
use zbus::zvariant::OwnedObjectPath;

use support::*;

const PACKAGE_KIT: &str = "org.freedesktop.PackageKit";
const NATIVE: &str = if cfg!(target_arch = "aarch64") { "arm64" } else { "amd64" };
const FOREIGN: &str = if cfg!(target_arch = "aarch64") { "amd64" } else { "arm64" };

type Entry = (u32, String, String);

#[derive(Default)]
struct Shared {
    // What each Resolve finds, in turn; nothing once they are used up.
    resolved: VecDeque<Vec<Entry>>,
    // The error RefreshCache fails with.
    refresh_error: Option<u32>,
    calls: Vec<String>,
    installed: Vec<String>,
    transactions: u32,
}

type State = Arc<Mutex<Shared>>;

struct Daemon {
    state: State,
}

#[interface(name = "org.freedesktop.PackageKit")]
impl Daemon {
    #[zbus(name = "CreateTransaction")]
    async fn create_transaction(&self, #[zbus(object_server)] server: &ObjectServer) -> OwnedObjectPath {
        let path = {
            let mut state = self.state.lock().unwrap();
            state.transactions += 1;
            format!("/{}_test", state.transactions)
        };
        server.at(path.as_str(), Transaction { state: self.state.clone(), status: Mutex::new(1), percentage: Mutex::new(101) }).await.unwrap();
        OwnedObjectPath::try_from(path).unwrap()
    }
}

struct Transaction {
    state: State,
    status: Mutex<u32>,
    percentage: Mutex<u32>,
}

// The members PackageKit 1.3.1's org.freedesktop.PackageKit.Transaction.xml
// gives them.
#[interface(name = "org.freedesktop.PackageKit.Transaction")]
impl Transaction {
    #[zbus(property, name = "Status")]
    fn status(&self) -> u32 {
        *self.status.lock().unwrap()
    }

    #[zbus(property, name = "Percentage")]
    fn percentage(&self) -> u32 {
        *self.percentage.lock().unwrap()
    }

    #[zbus(property, name = "AllowCancel")]
    fn allow_cancel(&self) -> bool {
        true
    }

    #[zbus(name = "SetHints")]
    fn set_hints(&self, hints: Vec<String>) {
        let _ = hints;
    }

    #[zbus(name = "Resolve")]
    async fn resolve(&self, filter: u64, packages: Vec<String>, #[zbus(signal_emitter)] emitter: SignalEmitter<'_>) {
        let found = {
            let mut state = self.state.lock().unwrap();
            state.calls.push(format!("Resolve {filter} {}", packages.join(",")));
            state.resolved.pop_front().unwrap_or_default()
        };
        let _ = Self::packages(&emitter, found).await;
        let _ = Self::finished(&emitter, 1, 10).await;
    }

    #[zbus(name = "RefreshCache")]
    async fn refresh_cache(&self, force: bool, #[zbus(signal_emitter)] emitter: SignalEmitter<'_>) {
        let error = {
            let mut state = self.state.lock().unwrap();
            state.calls.push(format!("RefreshCache {force}"));
            state.refresh_error
        };
        if let Some(code) = error {
            let _ = Self::error_code(&emitter, code, "Not authorized").await;
        }
        let _ = Self::finished(&emitter, if error.is_some() { 2 } else { 1 }, 10).await;
    }

    #[zbus(name = "InstallPackages")]
    async fn install_packages(&self, transaction_flags: u64, package_ids: Vec<String>, #[zbus(signal_emitter)] emitter: SignalEmitter<'_>) {
        {
            let mut state = self.state.lock().unwrap();
            state.calls.push(format!("InstallPackages {transaction_flags} {}", package_ids.join(",")));
            state.installed.extend(package_ids);
        }
        // Downloading at 40 %, then installing at 50 %.
        for (status, percentage) in [(8, 40), (9, 50)] {
            *self.status.lock().unwrap() = status;
            *self.percentage.lock().unwrap() = percentage;
            let _ = self.status_changed(&emitter).await;
            let _ = self.percentage_changed(&emitter).await;
        }
        let _ = Self::finished(&emitter, 1, 10).await;
    }

    #[zbus(name = "Cancel")]
    fn cancel(&self) {}

    #[zbus(signal, name = "Packages")]
    async fn packages(emitter: &SignalEmitter<'_>, packages: Vec<Entry>) -> zbus::Result<()>;

    #[zbus(signal, name = "ErrorCode")]
    async fn error_code(emitter: &SignalEmitter<'_>, code: u32, details: &str) -> zbus::Result<()>;

    #[zbus(signal, name = "Finished")]
    async fn finished(emitter: &SignalEmitter<'_>, exit: u32, runtime: u32) -> zbus::Result<()>;
}

struct Fixture {
    _guard: std::sync::MutexGuard<'static, ()>,
    directory: tempfile::TempDir,
    _bus: TestBus,
    _fakes: zbus::blocking::Connection,
    state: State,
    event_loop: EventLoop,
    system: Bus,
}

impl Fixture {
    fn new(prepare: impl FnOnce(&mut Shared)) -> Option<Fixture> {
        let guard = serial();
        let directory = tempfile::tempdir().unwrap();
        let Some(bus) = TestBus::start(directory.path()) else {
            eprintln!("skipped: no dbus-daemon to run a bus");
            return None;
        };
        let mut shared = Shared::default();
        prepare(&mut shared);
        let state = Arc::new(Mutex::new(shared));
        let fakes = bus.connect();
        fakes.object_server().at("/org/freedesktop/PackageKit", Daemon { state: state.clone() }).unwrap();
        fakes.request_name(PACKAGE_KIT).unwrap();
        let event_loop = EventLoop::new().unwrap();
        let system = bus.services(&event_loop);
        Some(Fixture { _guard: guard, directory, _bus: bus, _fakes: fakes, state, event_loop, system })
    }

    fn calls(&self) -> Vec<String> {
        self.state.lock().unwrap().calls.clone()
    }

    // Installs the program; the states it went through, without repeats.
    fn install(&self, installer: &Rc<Installer>) -> Vec<InstallState> {
        let states = Rc::new(RefCell::new(vec![installer.state()]));
        let seen = states.clone();
        let watched = installer.clone();
        let _changed = installer.changed().connect(move |_| {
            let state = watched.state();
            if seen.borrow().last() != Some(&state) {
                seen.borrow_mut().push(state);
            }
        });
        installer.install("danphe-reef");
        assert!(wait_for(&self.event_loop, || !installer.is_busy()));
        states.take()
    }
}

fn package(info: u32, arch: &str) -> Entry {
    (info, format!("danphe-reef;1.0-1;{arch};danphe"), "Runs application bundles".into())
}

#[test]
fn the_package_for_this_computer_is_installed() {
    let Some(fixture) =
        Fixture::new(|shared| shared.resolved.push_back(vec![package(2, FOREIGN), package(2, NATIVE), package(2, "all")]))
    else {
        return;
    };
    let installer = Installer::new(Some(fixture.system.clone()));
    let states = fixture.install(&installer);
    assert_eq!(states, [InstallState::Idle, InstallState::Looking, InstallState::Downloading, InstallState::Installing, InstallState::Installed]);
    // Half for the download, half for the installation, never back.
    assert_eq!(installer.progress(), 75);
    let native = format!("danphe-reef;1.0-1;{NATIVE};danphe");
    // FILTER_NONE and ONLY_TRUSTED are both 1 << 1.
    assert_eq!(fixture.calls(), ["Resolve 2 danphe-reef".to_string(), format!("InstallPackages 2 {native}")]);
}

#[test]
fn an_installed_package_is_there_at_once() {
    let Some(fixture) = Fixture::new(|shared| shared.resolved.push_back(vec![package(1, NATIVE)])) else { return };
    let installer = Installer::new(Some(fixture.system.clone()));
    assert_eq!(fixture.install(&installer), [InstallState::Idle, InstallState::Looking, InstallState::Installed]);
    assert_eq!(fixture.calls(), ["Resolve 2 danphe-reef"]);
}

#[test]
fn an_unknown_name_is_looked_up_once_more_after_a_refresh() {
    let Some(fixture) = Fixture::new(|shared| shared.resolved.push_back(vec![package(2, FOREIGN)])) else { return };
    let installer = Installer::new(Some(fixture.system.clone()));
    assert_eq!(fixture.install(&installer), [InstallState::Idle, InstallState::Looking, InstallState::Unavailable]);
    assert_eq!(fixture.calls(), ["Resolve 2 danphe-reef", "RefreshCache false", "Resolve 2 danphe-reef"]);
}

#[test]
fn a_refresh_turned_down_goes_back_to_the_start() {
    let Some(fixture) = Fixture::new(|shared| shared.refresh_error = Some(48)) else { return };
    let installer = Installer::new(Some(fixture.system.clone()));
    assert_eq!(fixture.install(&installer), [InstallState::Idle, InstallState::Looking, InstallState::Idle]);

    // Any other failure is said, with PackageKit's text.
    fixture.state.lock().unwrap().refresh_error = Some(2);
    assert_eq!(fixture.install(&installer), [InstallState::Idle, InstallState::Looking, InstallState::Error]);
    assert_eq!(installer.error(), "Not authorized");
}

#[test]
fn a_bundle_is_offered_until_no_source_has_the_program() {
    let Some(fixture) = Fixture::new(|_| {}) else { return };
    let applications = fixture.directory.path().join("applications");
    std::fs::create_dir_all(&applications).unwrap();
    let registry = ApplicationRegistry::new(vec![applications.to_string_lossy().into_owned()], Vec::new());
    let runner = BundleRunner::new(None, Some(fixture.system.clone()), registry);

    assert!(!runner.offer(&fixture.directory.path().join("Notes").to_string_lossy(), ""));
    let bundle = fixture.directory.path().join("Notes.app").to_string_lossy().into_owned();
    // Asked while the registry still reads its folders, then shown.
    assert!(runner.offer(&bundle, "token"));
    assert!(wait_for(&fixture.event_loop, || runner.dialog().is_some()));
    let dialog = runner.dialog().unwrap();
    assert_eq!(dialog.page(), Page::Ask);
    assert!(dialog.window().is_some());

    // No source has it: the dialog says so, and no bundle is offered again.
    dialog.installer().install("danphe-reef");
    assert!(wait_for(&fixture.event_loop, || dialog.page() == Page::Unavailable));
    assert!(!runner.is_installable());
    assert!(!runner.offer(&bundle, ""));

    dialog.close();
    assert!(wait_for(&fixture.event_loop, || runner.dialog().is_none()));
}

#[test]
fn the_stand_in_takes_what_packagekit_takes() {
    let Some(fixture) = Fixture::new(|_| {}) else { return };
    let reader = fixture._bus.connect();
    let path: OwnedObjectPath = reader
        .call_method(Some(PACKAGE_KIT), "/org/freedesktop/PackageKit", Some(PACKAGE_KIT), "CreateTransaction", &())
        .unwrap()
        .body()
        .deserialize()
        .unwrap();
    // As PackageKit 1.3.1's org.freedesktop.PackageKit.Transaction.xml has them.
    let xml = introspect(&reader, PACKAGE_KIT, path.as_str());
    let transaction = "org.freedesktop.PackageKit.Transaction";
    assert_eq!(method_signature(&xml, transaction, "Resolve"), Some(("tas".into(), "".into())));
    assert_eq!(method_signature(&xml, transaction, "InstallPackages"), Some(("tas".into(), "".into())));
    assert_eq!(method_signature(&xml, transaction, "RefreshCache"), Some(("b".into(), "".into())));
    assert_eq!(method_signature(&xml, transaction, "SetHints"), Some(("as".into(), "".into())));
    assert_eq!(signal_signature(&xml, transaction, "Packages"), Some("a(uss)".into()));
    assert_eq!(signal_signature(&xml, transaction, "ErrorCode"), Some("us".into()));
    assert_eq!(signal_signature(&xml, transaction, "Finished"), Some("uu".into()));
    for (name, kind) in [("Status", "u"), ("Percentage", "u"), ("AllowCancel", "b")] {
        assert_eq!(property_signature(&xml, transaction, name), Some((kind.into(), "read".into())), "{name}");
    }
}

#[test]
fn the_install_dialog_shows_each_page_as_its_installation_goes() {
    let Some(fixture) = Fixture::new(|shared| shared.refresh_error = Some(2)) else { return };
    let dialog = InstallDialog::new("danphe-reef", "Notes.app", Some(fixture.system.clone()));
    let done = Rc::new(std::cell::Cell::new(0));
    let count = done.clone();
    dialog.set_on_done(move || count.set(count.get() + 1));
    let window = dialog.window().unwrap();
    dialog.show("");
    TestInput::layout(&window);
    assert_eq!(dialog.dialog().title(), "Install Reef");
    assert_eq!(window.size().width, 400.0);
    assert_eq!(dialog.page(), Page::Ask);
    assert_eq!(dialog.message(), "To open “Notes.app”, Reef has to be downloaded and installed.");

    // Looking: a bar that stands still, made before it was placed, and a
    // stop button with its tip.
    dialog.installer().install("danphe-reef");
    assert_eq!(dialog.page(), Page::Progress);
    assert_eq!(dialog.message(), "Looking for Reef…");
    let bar = dialog.progress_bar().unwrap();
    assert!(bar.is_indeterminate() && !bar.is_animating());
    assert_eq!(dialog.stop_button().unwrap().core().tool_tip(), "Stop");

    // PackageKit's error text is shown, to select and copy.
    assert!(wait_for(&fixture.event_loop, || dialog.page() == Page::Failed));
    assert_eq!(dialog.message(), "Reef could not be installed.");
    let details = dialog.details().unwrap();
    assert!(details.is_read_only());
    assert_eq!(details.text(), "Not authorized");

    // Escape closes it once nothing runs.
    TestInput::type_key(&window, keys::ESCAPE, danphe_ui::event::NO_MODIFIER, "");
    assert_eq!(done.get(), 1);
    assert!(dialog.window().is_none());
}
