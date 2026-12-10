// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The PackageKit clients against a stand-in daemon and its transactions.

#![cfg(feature = "packagekit")]

mod support;

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use danphe_base::EventLoop;
use danphe_framework::packagekit::{Availability, Installer, InstallerState, Phase, Updates, UpdatesState};
use danphe_framework::variant::{self, VariantMap};
use support::{Answer, Context, StandIn, TestBus, run_for, wait_for};
use zbus::zvariant::{OwnedValue, Value};

const SERVICE: &str = "org.freedesktop.PackageKit";
const PATH: &str = "/org/freedesktop/PackageKit";
const TRANSACTION: &str = "org.freedesktop.PackageKit.Transaction";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";

// PK_STATUS_ENUM_RUNNING, DOWNLOAD, INSTALL and WAITING_FOR_AUTH.
const STATUS_RUNNING: u32 = 3;
const STATUS_DOWNLOAD: u32 = 8;
const STATUS_INSTALL: u32 = 9;
const STATUS_WAITING_FOR_AUTH: u32 = 31;

type Entry = (u32, String, String);

fn entry(info: u32, id: &str, summary: &str) -> Entry {
    (info, id.to_owned(), summary.to_owned())
}

fn entries(list: &[Entry]) -> OwnedValue {
    Value::from(list.to_vec()).try_to_owned().unwrap()
}

fn get_entries(state: &support::State, name: &str) -> Vec<Entry> {
    state.values.get(name).and_then(|v| variant::get::<Vec<(u32, String, String)>>(v)).unwrap_or_default()
}

fn set_entries(state: &mut support::State, name: &str, list: &[Entry]) {
    state.values.insert(name.into(), entries(list));
}

fn text(state: &support::State, name: &str) -> Option<String> {
    state.values.get(name).and_then(|v| variant::get::<String>(v))
}

// What the C++ tests' stand-in recorded: every transaction method but the
// hints, with its arguments.
fn calls(service: &StandIn) -> Vec<String> {
    service
        .calls()
        .into_iter()
        .filter(|call| call.interface == TRANSACTION && call.member != "SetHints")
        .map(|call| match call.member.as_str() {
            "RefreshCache" => format!("RefreshCache {}", call.argument::<bool>(0).unwrap()),
            "Resolve" => format!("Resolve {} {}", call.argument::<u64>(0).unwrap(), call.argument::<Vec<String>>(1).unwrap()[0]),
            "InstallPackages" => {
                format!("InstallPackages {} {}", call.argument::<u64>(0).unwrap(), call.argument::<Vec<String>>(1).unwrap()[0])
            }
            "GetUpdates" => format!("GetUpdates {}", call.argument::<u64>(0).unwrap()),
            "UpdatePackages" => {
                let mut line = format!("UpdatePackages {}", call.argument::<u64>(0).unwrap());
                for id in call.argument::<Vec<String>>(1).unwrap() {
                    line += &format!(" {id}");
                }
                line
            }
            other => other.to_owned(),
        })
        .collect()
}

fn hints(service: &StandIn) -> Vec<Vec<String>> {
    service.calls().into_iter().filter(|call| call.member == "SetHints").map(|call| call.argument::<Vec<String>>(0).unwrap()).collect()
}

fn clear_calls(service: &StandIn) {
    service.with(|state| state.calls.clear());
}

fn set_progress(context: &mut Context<'_>, path: &str, status: u32, percentage: u32, allow_cancel: bool) {
    let values = context.state.objects.get_mut(path).unwrap().get_mut(TRANSACTION).unwrap();
    values.insert("Status".into(), OwnedValue::from(status));
    values.insert("Percentage".into(), OwnedValue::from(percentage));
    let mut changed = VariantMap::new();
    changed.insert("Status".into(), OwnedValue::from(status));
    changed.insert("Percentage".into(), OwnedValue::from(percentage));
    let before = values.get("AllowCancel").and_then(|v| variant::get::<bool>(v));
    if before != Some(allow_cancel) {
        values.insert("AllowCancel".into(), OwnedValue::from(allow_cancel));
        changed.insert("AllowCancel".into(), OwnedValue::from(allow_cancel));
    }
    context.emit(path, PROPERTIES, "PropertiesChanged", vec![variant::string(TRANSACTION), variant::map(&changed), variant::string_list(&[])]);
}

fn finish(context: &mut Context<'_>, path: &str, exit: u32) {
    context.state.flags.insert(format!("finished {path}"), true);
    context.emit(path, TRANSACTION, "Finished", vec![OwnedValue::from(exit), OwnedValue::from(10u32)]);
}

fn create_transaction(context: &mut Context<'_>, role: u32) -> String {
    let count = context.state.values.get("count").and_then(|v| variant::get::<u32>(v)).unwrap_or(0) + 1;
    context.state.values.insert("count".into(), OwnedValue::from(count));
    let path = format!("/{count}_test");
    let mut values = VariantMap::new();
    values.insert("Role".into(), OwnedValue::from(role));
    values.insert("Status".into(), OwnedValue::from(0u32));
    values.insert("Percentage".into(), OwnedValue::from(101u32));
    values.insert("AllowCancel".into(), OwnedValue::from(true));
    values.insert("TransactionFlags".into(), OwnedValue::from(1u64 << 1));
    context.state.objects.entry(path.clone()).or_default().insert(TRANSACTION.into(), values);
    path
}

fn held(context: &Context<'_>) -> String {
    text(context.state, "held").unwrap_or_default()
}

fn hold(context: &mut Context<'_>, path: &str) {
    context.state.values.insert("held".into(), variant::string(path));
}

fn finish_update(context: &mut Context<'_>) {
    let path = held(context);
    finish(context, &path, 1);
    hold(context, "");
}

// PackageKit on a connection of its own: the daemon and the transactions
// it creates.
fn packagekit(bus: &TestBus) -> StandIn {
    let service = StandIn::new(bus);
    service.declare_real(&[SERVICE, TRANSACTION]);
    service.declare_properties();
    service.with(|state| {
        state.objects.entry(PATH.into()).or_default().entry(SERVICE.into()).or_default().insert("Roles".into(), OwnedValue::from(0u64));
        set_entries(
            state,
            "updates",
            &[
                entry(5, "tzdata;2026f-0+deb13u1;all;debian-stable-updates", "time zone and daylight-saving time data"),
                entry(9, "linux-image-amd64;6.12.99-1;amd64;debian-stable", "Linux for 64-bit PCs"),
                entry((6 << 16) | 8, "openssl;3.5.4-1~deb13u2;amd64;debian-security", "Secure Sockets Layer toolkit"),
            ],
        );
    });
    service.method(SERVICE, "CreateTransaction", |context, _| {
        let path = create_transaction(context, 0);
        Answer::Reply(vec![variant::object_path(&path)])
    });
    service.method(SERVICE, "GetTransactionList", |context, _| {
        let paths: Vec<String> = context
            .state
            .objects
            .keys()
            .filter(|path| path.ends_with("_test"))
            .filter(|path| !context.state.flag(&format!("finished {path}")))
            .cloned()
            .collect();
        Answer::Reply(vec![variant::object_path_list(&paths)])
    });
    // A transaction marked so goes away right after its first look.
    service.method(PROPERTIES, "GetAll", |context, call| {
        let answer = support::properties_get_all(context, call);
        if context.state.flag(&format!("vanishes {}", call.path)) {
            let path = call.path.clone();
            context.after(Duration::from_millis(0), move |service| {
                service.with(|state| {
                    state.flags.insert(format!("finished {path}"), true);
                    state.objects.remove(&path);
                });
            });
        }
        answer
    });
    service.method(PROPERTIES, "Get", |context, call| support::properties_get(context, call));
    service.method(TRANSACTION, "SetHints", |_, _| Answer::Reply(vec![]));
    service.method(TRANSACTION, "Cancel", |context, call| {
        if call.path != held(context) {
            return Answer::Reply(vec![]);
        }
        hold(context, "");
        finish(context, &call.path, 3);
        Answer::Reply(vec![])
    });
    service.method(TRANSACTION, "RefreshCache", |context, call| {
        match text(context.state, "refresh error") {
            Some(error) => {
                context.emit(&call.path, TRANSACTION, "ErrorCode", vec![OwnedValue::from(2u32), variant::string(&error)]);
                finish(context, &call.path, 2);
            }
            None => {
                let mut known = get_entries(context.state, "known");
                known.extend(get_entries(context.state, "after refresh"));
                set_entries(context.state, "known", &known);
                finish(context, &call.path, 1);
            }
        }
        Answer::Reply(vec![])
    });
    service.method(TRANSACTION, "Resolve", |context, call| {
        let name = call.argument::<Vec<String>>(1).unwrap()[0].clone();
        let found: Vec<Entry> = get_entries(context.state, "known").into_iter().filter(|e| e.1.starts_with(&format!("{name};"))).collect();
        context.emit(&call.path, TRANSACTION, "Packages", vec![entries(&found)]);
        finish(context, &call.path, 1);
        Answer::Reply(vec![])
    });
    service.method(TRANSACTION, "InstallPackages", |context, call| {
        let path = call.path.clone();
        if context.state.flag("refuse authorization") {
            context.emit(&path, TRANSACTION, "ErrorCode", vec![OwnedValue::from(48u32), variant::string("Failed to obtain authentication.")]);
            finish(context, &path, 2);
            return Answer::Reply(vec![]);
        }
        hold(context, &path);
        if context.state.flag("hold authorization") {
            set_progress(context, &path, STATUS_WAITING_FOR_AUTH, 101, true);
            return Answer::Reply(vec![]);
        }
        set_progress(context, &path, STATUS_DOWNLOAD, 0, true);
        if !context.state.flag("hold update") {
            set_progress(context, &path, STATUS_INSTALL, 50, false);
            finish_update(context);
        }
        Answer::Reply(vec![])
    });
    service.method(TRANSACTION, "GetUpdates", |context, call| {
        let updates = get_entries(context.state, "updates");
        context.emit(&call.path, TRANSACTION, "Packages", vec![entries(&updates)]);
        finish(context, &call.path, 1);
        Answer::Reply(vec![])
    });
    service.method(TRANSACTION, "UpdatePackages", |context, call| {
        let path = call.path.clone();
        context.state.objects.get_mut(&path).unwrap().get_mut(TRANSACTION).unwrap().insert("Role".into(), OwnedValue::from(22u32));
        if context.state.flag("refuse authorization") {
            context.emit(&path, TRANSACTION, "ErrorCode", vec![OwnedValue::from(48u32), variant::string("Failed to obtain authentication.")]);
            finish(context, &path, 2);
            return Answer::Reply(vec![]);
        }
        hold(context, &path);
        set_progress(context, &path, STATUS_DOWNLOAD, 0, true);
        if !context.state.flag("hold update") {
            set_progress(context, &path, STATUS_INSTALL, 50, false);
            finish_update(context);
        }
        Answer::Reply(vec![])
    });
    assert!(service.serve(SERVICE));
    service
}

fn flag(service: &StandIn, name: &str, value: bool) {
    service.with(|state| state.flags.insert(name.into(), value));
}

// An update another process started, already downloading.
fn start_foreign_update(service: &StandIn) {
    service.act(|context| {
        let path = create_transaction(context, 22);
        hold(context, &path);
        set_progress(context, &path, STATUS_DOWNLOAD, 10, true);
    });
}

// An update that ends, its object gone, right after its first look.
fn start_vanishing_update(service: &StandIn) {
    service.act(|context| {
        let path = create_transaction(context, 22);
        context.state.flags.insert(format!("vanishes {path}"), true);
        set_progress(context, &path, STATUS_DOWNLOAD, 10, true);
    });
}

fn progress(service: &StandIn, status: u32, percentage: u32, allow_cancel: bool) {
    service.act(|context| {
        let path = held(context);
        set_progress(context, &path, status, percentage, allow_cancel);
    });
}

fn setup() -> Option<(EventLoop, TestBus, StandIn, danphe_framework::Bus)> {
    let event_loop = EventLoop::new().unwrap();
    let bus = TestBus::start()?;
    let service = packagekit(&bus);
    let client = bus.client();
    Some((event_loop, bus, service, client))
}

fn settles_in(event_loop: &EventLoop, updates: &Updates, state: UpdatesState) -> bool {
    wait_for(event_loop, || updates.state() == state)
}

#[test]
fn loads_without_fetching_the_lists() {
    let Some((event_loop, _bus, service, client)) = setup() else { return };
    let updates = Updates::with_bus(Some(&client));
    assert_eq!(updates.state(), UpdatesState::Unknown);
    updates.load();
    assert_eq!(updates.state(), UpdatesState::Checking);
    assert!(settles_in(&event_loop, &updates, UpdatesState::Available));
    assert_eq!(calls(&service), vec!["GetUpdates 2"]);

    // Held-back packages are left out, the rest sorted by name.
    let packages = updates.packages();
    assert_eq!(packages.len(), 2);
    assert_eq!(packages[0].name(), "openssl");
    assert_eq!(packages[0].version(), "3.5.4-1~deb13u2");
    assert_eq!(packages[0].summary, "Secure Sockets Layer toolkit");
    assert_eq!(packages[1].name(), "tzdata");
    assert_eq!(packages[1].version(), "2026f-0+deb13u1");
}

#[test]
fn checks_after_fetching_the_lists() {
    let Some((event_loop, _bus, service, client)) = setup() else { return };
    let updates = Updates::with_bus(Some(&client));
    updates.check(false);
    assert!(settles_in(&event_loop, &updates, UpdatesState::Available));
    assert_eq!(calls(&service), vec!["RefreshCache false", "GetUpdates 2"]);
    let given = hints(&service);
    assert_eq!(given.len(), 2);
    assert_eq!(given[0], vec!["interactive=false", "background=true"]);

    clear_calls(&service);
    service.with(|state| set_entries(state, "updates", &[]));
    updates.check(true);
    assert!(settles_in(&event_loop, &updates, UpdatesState::UpToDate));
    assert!(updates.packages().is_empty());
    let given = hints(&service);
    assert_eq!(given.len(), 2);
    assert_eq!(given[0], vec!["interactive=true"]);
    assert!(service.calls().iter().filter(|call| call.member == "RefreshCache").all(|call| call.interactive));
}

#[test]
fn a_failed_refresh_is_an_error() {
    let Some((event_loop, _bus, service, client)) = setup() else { return };
    service.with(|state| state.values.insert("refresh error".into(), variant::string("Cannot download the package lists")));
    let updates = Updates::with_bus(Some(&client));
    updates.check(true);
    assert!(settles_in(&event_loop, &updates, UpdatesState::Error));
    assert_eq!(updates.error(), "Cannot download the package lists");
    assert_eq!(calls(&service), vec!["RefreshCache false"]);

    // A later check starts over.
    service.with(|state| state.values.remove("refresh error"));
    updates.check(true);
    assert!(settles_in(&event_loop, &updates, UpdatesState::Available));
    assert_eq!(updates.error(), "");
}

#[test]
fn installs_downloading_then_installing() {
    let Some((event_loop, _bus, service, client)) = setup() else { return };
    flag(&service, "hold update", true);
    let updates = Updates::with_bus(Some(&client));
    updates.load();
    assert!(settles_in(&event_loop, &updates, UpdatesState::Available));
    let installed = Rc::new(Cell::new(0));
    let i = installed.clone();
    let _subscription = updates.installed.connect(move |_| i.set(i.get() + 1));

    updates.update(true);
    assert_eq!(updates.state(), UpdatesState::Updating);
    assert_eq!(updates.phase(), Phase::Downloading);
    assert!(wait_for(&event_loop, || calls(&service).len() == 2));
    // Only trusted packages, installed now.
    assert_eq!(
        calls(&service)[1],
        "UpdatePackages 2 openssl;3.5.4-1~deb13u2;amd64;debian-security tzdata;2026f-0+deb13u1;all;debian-stable-updates"
    );
    assert!(wait_for(&event_loop, || updates.can_cancel()));

    progress(&service, STATUS_DOWNLOAD, 42, true);
    assert!(wait_for(&event_loop, || updates.progress() == 42));
    assert_eq!(updates.phase(), Phase::Downloading);
    assert!(updates.can_cancel());

    // Once it installs, it can no longer be stopped.
    progress(&service, STATUS_INSTALL, 80, false);
    assert!(wait_for(&event_loop, || updates.progress() == 80));
    assert_eq!(updates.phase(), Phase::Installing);
    assert!(!updates.can_cancel());
    assert_eq!(installed.get(), 0);

    service.with(|state| set_entries(state, "updates", &[]));
    service.act(finish_update);
    assert!(settles_in(&event_loop, &updates, UpdatesState::UpToDate));
    assert_eq!(installed.get(), 1);
    assert_eq!(calls(&service).last().unwrap(), "GetUpdates 2");
}

#[test]
fn a_dismissed_password_prompt_leaves_the_updates_available() {
    let Some((event_loop, _bus, service, client)) = setup() else { return };
    flag(&service, "refuse authorization", true);
    let updates = Updates::with_bus(Some(&client));
    updates.load();
    assert!(settles_in(&event_loop, &updates, UpdatesState::Available));
    let states = Rc::new(RefCell::new(Vec::new()));
    let (s, u) = (states.clone(), Rc::downgrade(&updates));
    let _subscription = updates.changed.connect(move |_| s.borrow_mut().push(u.upgrade().unwrap().state()));
    updates.update(true);
    assert!(wait_for(&event_loop, || states.borrow().len() >= 2));
    assert_eq!(*states.borrow().last().unwrap(), UpdatesState::Available);
    assert_eq!(updates.error(), "");
    assert_eq!(updates.packages().len(), 2);
}

#[test]
fn a_stopped_update_is_available_again() {
    let Some((event_loop, _bus, service, client)) = setup() else { return };
    flag(&service, "hold update", true);
    let updates = Updates::with_bus(Some(&client));
    updates.load();
    assert!(settles_in(&event_loop, &updates, UpdatesState::Available));
    updates.update(true);
    assert!(wait_for(&event_loop, || calls(&service).len() == 2));
    // The stand-in answers on a thread of its own: its progress (0 %, from
    // -1 before) may come a moment after the call is seen.
    assert!(wait_for(&event_loop, || updates.progress() == 0));
    assert!(updates.can_cancel());

    let states = Rc::new(RefCell::new(Vec::new()));
    let (s, u) = (states.clone(), Rc::downgrade(&updates));
    let _changed = updates.changed.connect(move |_| s.borrow_mut().push(u.upgrade().unwrap().state()));
    updates.cancel();
    assert!(settles_in(&event_loop, &updates, UpdatesState::Available));
    assert_eq!(calls(&service).last().unwrap(), "Cancel");
    assert_eq!(*states.borrow(), vec![UpdatesState::Available]);
    assert_eq!(updates.error(), "");
    assert_eq!(updates.packages().len(), 2);

    // Stopped before PackageKit had it, nothing runs.
    clear_calls(&service);
    updates.update(true);
    updates.cancel();
    assert!(settles_in(&event_loop, &updates, UpdatesState::Available));
    run_for(&event_loop, Duration::from_millis(50));
    assert!(calls(&service).is_empty());
}

#[test]
fn follows_an_update_already_running() {
    let Some((event_loop, _bus, service, client)) = setup() else { return };
    start_foreign_update(&service);
    let updates = Updates::with_bus(Some(&client));
    let installed = Rc::new(Cell::new(0));
    let i = installed.clone();
    let _subscription = updates.installed.connect(move |_| i.set(i.get() + 1));
    updates.load();
    assert!(settles_in(&event_loop, &updates, UpdatesState::Updating));
    assert!(wait_for(&event_loop, || updates.progress() == 10));
    assert!(updates.can_cancel());
    assert!(!calls(&service).contains(&"GetUpdates 2".to_owned()));

    progress(&service, STATUS_INSTALL, 70, false);
    assert!(wait_for(&event_loop, || updates.phase() == Phase::Installing));
    service.with(|state| set_entries(state, "updates", &[]));
    service.act(finish_update);
    assert!(settles_in(&event_loop, &updates, UpdatesState::UpToDate));
    assert_eq!(installed.get(), 1);
}

#[test]
fn an_update_gone_before_it_is_followed_is_no_install() {
    let Some((event_loop, _bus, service, client)) = setup() else { return };
    start_vanishing_update(&service);
    let updates = Updates::with_bus(Some(&client));
    let installed = Rc::new(Cell::new(0));
    let states = Rc::new(RefCell::new(Vec::new()));
    let i = installed.clone();
    let _installs = updates.installed.connect(move |_| i.set(i.get() + 1));
    let (s, u) = (states.clone(), Rc::downgrade(&updates));
    let _changed = updates.changed.connect(move |_| s.borrow_mut().push(u.upgrade().unwrap().state()));
    updates.load();
    assert!(settles_in(&event_loop, &updates, UpdatesState::Available));
    assert!(states.borrow().contains(&UpdatesState::Updating));
    assert_eq!(installed.get(), 0);
    assert_eq!(updates.error(), "");
    assert_eq!(calls(&service).last().unwrap(), "GetUpdates 2");
}

#[test]
fn a_failed_background_check_changes_nothing() {
    let Some((event_loop, _bus, service, client)) = setup() else { return };
    let updates = Updates::with_bus(Some(&client));
    updates.load();
    assert!(settles_in(&event_loop, &updates, UpdatesState::Available));
    let listed = updates.packages();

    let finished = Rc::new(RefCell::new(Vec::new()));
    let states = Rc::new(RefCell::new(Vec::new()));
    let f = finished.clone();
    let _checked = updates.check_finished.connect(move |success| f.borrow_mut().push(*success));
    let (s, u) = (states.clone(), Rc::downgrade(&updates));
    let _changed = updates.changed.connect(move |_| s.borrow_mut().push(u.upgrade().unwrap().state()));
    service.with(|state| state.values.insert("refresh error".into(), variant::string("Cannot download the package lists")));
    clear_calls(&service);
    updates.check_in_background();
    assert!(updates.is_checking_in_background());
    assert_eq!(updates.state(), UpdatesState::Available);
    assert!(wait_for(&event_loop, || !finished.borrow().is_empty()));
    assert_eq!(*finished.borrow(), vec![false]);
    assert!(!updates.is_checking_in_background());
    assert!(states.borrow().is_empty());
    assert_eq!(updates.state(), UpdatesState::Available);
    assert_eq!(updates.error(), "");
    assert_eq!(updates.packages().len(), listed.len());
    assert_eq!(updates.packages()[0].id, listed[0].id);
    assert_eq!(hints(&service)[0], vec!["interactive=false", "background=true"]);

    // One that goes through shows its result without passing through Checking.
    service.with(|state| {
        state.values.remove("refresh error");
        let mut updates = get_entries(state, "updates");
        updates.push(entry(5, "zstd;1.5.7+dfsg-1;amd64;debian-stable", "fast lossless compression"));
        set_entries(state, "updates", &updates);
    });
    updates.check_in_background();
    assert!(wait_for(&event_loop, || finished.borrow().len() == 2));
    assert!(finished.borrow()[1]);
    assert_eq!(*states.borrow(), vec![UpdatesState::Available]);
    assert_eq!(updates.packages().len(), 3);
}

#[test]
fn a_check_takes_over_from_a_background_one() {
    let Some((event_loop, _bus, service, client)) = setup() else { return };
    service.with(|state| state.values.insert("refresh error".into(), variant::string("Cannot download the package lists")));
    let updates = Updates::with_bus(Some(&client));
    updates.load();
    assert!(settles_in(&event_loop, &updates, UpdatesState::Available));
    updates.check_in_background();
    updates.check(true);
    assert!(!updates.is_checking_in_background());
    // A check from the user shows its failure.
    assert!(settles_in(&event_loop, &updates, UpdatesState::Error));
    assert_eq!(updates.error(), "Cannot download the package lists");
}

fn know(service: &StandIn, name: &str, list: &[Entry]) {
    service.with(|state| set_entries(state, name, list));
}

#[test]
fn installs_a_package_the_lists_know() {
    let Some((event_loop, _bus, service, client)) = setup() else { return };
    know(&service, "known", &[entry(2, "zsh;5.9-8;all;debian-stable-main", "shell with lots of features")]);
    flag(&service, "hold update", true);
    let installer = Installer::with_bus(Some(&client));
    installer.install("zsh");
    assert_eq!(installer.state(), InstallerState::Looking);
    assert!(wait_for(&event_loop, || installer.state() == InstallerState::Downloading));
    assert!(wait_for(&event_loop, || installer.can_cancel()));
    // Only trusted packages, and no fetch of lists that know the name.
    assert_eq!(calls(&service), vec!["Resolve 2 zsh", "InstallPackages 2 zsh;5.9-8;all;debian-stable-main"]);
    assert_eq!(hints(&service).last().unwrap(), &vec!["interactive=true".to_owned()]);
    assert!(service.last("InstallPackages").unwrap().interactive);

    // The download is the first half and the installation the second.
    progress(&service, STATUS_DOWNLOAD, 42, true);
    assert!(wait_for(&event_loop, || installer.progress() == 21));
    assert_eq!(installer.state(), InstallerState::Downloading);

    // A step in between reports a percentage of its own.
    progress(&service, STATUS_RUNNING, 5, true);
    progress(&service, STATUS_INSTALL, 20, false);
    assert!(wait_for(&event_loop, || installer.state() == InstallerState::Installing));
    assert_eq!(installer.progress(), 60);
    assert!(!installer.can_cancel());

    // Neither the state nor the progress goes back.
    progress(&service, STATUS_DOWNLOAD, 10, false);
    progress(&service, STATUS_INSTALL, 80, false);
    assert!(wait_for(&event_loop, || installer.progress() == 90));
    assert_eq!(installer.state(), InstallerState::Installing);

    service.act(finish_update);
    assert!(wait_for(&event_loop, || installer.state() == InstallerState::Installed));
}

#[test]
fn installs_only_the_package_of_this_architecture() {
    let (native, foreign) = if cfg!(target_arch = "x86_64") {
        ("amd64", "arm64")
    } else if cfg!(target_arch = "aarch64") {
        ("arm64", "amd64")
    } else {
        return;
    };
    let Some((event_loop, _bus, service, client)) = setup() else { return };
    know(
        &service,
        "known",
        &[
            entry(2, &format!("zsh;5.9-8;{foreign};debian-stable-main"), "shell with lots of features"),
            entry(2, &format!("zsh;5.9-8;{native};debian-stable-main"), "shell with lots of features"),
        ],
    );
    flag(&service, "hold update", true);
    let installer = Installer::with_bus(Some(&client));
    installer.install("zsh");
    assert!(wait_for(&event_loop, || installer.state() == InstallerState::Downloading));
    assert_eq!(calls(&service).last().unwrap(), &format!("InstallPackages 2 zsh;5.9-8;{native};debian-stable-main"));
}

#[test]
fn an_installed_package_is_installed_at_once() {
    let Some((event_loop, _bus, service, client)) = setup() else { return };
    know(&service, "known", &[entry(1, "zsh;5.9-8;all;installed:debian-stable-main", "shell with lots of features")]);
    let installer = Installer::with_bus(Some(&client));
    installer.install("zsh");
    assert!(wait_for(&event_loop, || installer.state() == InstallerState::Installed));
    assert_eq!(calls(&service), vec!["Resolve 2 zsh"]);
}

#[test]
fn fetches_the_lists_once_for_an_unknown_name() {
    let Some((event_loop, _bus, service, client)) = setup() else { return };
    know(&service, "after refresh", &[entry(2, "zsh;5.9-8;all;debian-stable-main", "shell with lots of features")]);
    let installer = Installer::with_bus(Some(&client));
    installer.install("zsh");
    assert!(wait_for(&event_loop, || installer.state() == InstallerState::Installed));
    assert_eq!(
        calls(&service),
        vec!["Resolve 2 zsh", "RefreshCache false", "Resolve 2 zsh", "InstallPackages 2 zsh;5.9-8;all;debian-stable-main"]
    );
}

#[test]
fn a_name_no_source_has_is_unavailable() {
    let Some((event_loop, _bus, service, client)) = setup() else { return };
    let installer = Installer::with_bus(Some(&client));
    installer.install("zsh");
    assert!(wait_for(&event_loop, || installer.state() == InstallerState::Unavailable));
    assert_eq!(calls(&service), vec!["Resolve 2 zsh", "RefreshCache false", "Resolve 2 zsh"]);

    // A later install starts over.
    clear_calls(&service);
    know(&service, "known", &[entry(2, "zsh;5.9-8;all;debian-stable-main", "shell with lots of features")]);
    installer.install("zsh");
    assert!(wait_for(&event_loop, || installer.state() == InstallerState::Installed));
}

#[test]
fn a_failed_fetch_is_an_error() {
    let Some((event_loop, _bus, service, client)) = setup() else { return };
    service.with(|state| state.values.insert("refresh error".into(), variant::string("Cannot download the package lists")));
    let installer = Installer::with_bus(Some(&client));
    installer.install("zsh");
    assert!(wait_for(&event_loop, || installer.state() == InstallerState::Error));
    assert_eq!(installer.error(), "Cannot download the package lists");
}

#[test]
fn a_dismissed_password_prompt_or_a_stop_is_idle_again() {
    let Some((event_loop, _bus, service, client)) = setup() else { return };
    know(&service, "known", &[entry(2, "zsh;5.9-8;all;debian-stable-main", "shell with lots of features")]);
    flag(&service, "refuse authorization", true);
    let installer = Installer::with_bus(Some(&client));
    installer.install("zsh");
    assert!(wait_for(&event_loop, || calls(&service).len() == 2));
    assert!(wait_for(&event_loop, || installer.state() == InstallerState::Idle));
    assert_eq!(installer.error(), "");

    flag(&service, "refuse authorization", false);
    flag(&service, "hold update", true);
    installer.install("zsh");
    assert!(wait_for(&event_loop, || installer.state() == InstallerState::Downloading && installer.can_cancel()));
    installer.cancel();
    assert!(wait_for(&event_loop, || installer.state() == InstallerState::Idle));
    assert_eq!(calls(&service).last().unwrap(), "Cancel");
}

#[test]
fn nothing_stops_it_while_the_password_is_asked_for() {
    let Some((event_loop, _bus, service, client)) = setup() else { return };
    know(&service, "known", &[entry(2, "zsh;5.9-8;all;debian-stable-main", "shell with lots of features")]);
    flag(&service, "hold authorization", true);
    flag(&service, "hold update", true);
    let installer = Installer::with_bus(Some(&client));
    installer.install("zsh");
    assert!(wait_for(&event_loop, || calls(&service).len() == 2));
    run_for(&event_loop, Duration::from_millis(50));
    assert!(!installer.can_cancel());
    installer.cancel();
    run_for(&event_loop, Duration::from_millis(50));
    assert_eq!(calls(&service).last().unwrap(), "InstallPackages 2 zsh;5.9-8;all;debian-stable-main");

    progress(&service, STATUS_DOWNLOAD, 0, true);
    assert!(wait_for(&event_loop, || installer.can_cancel()));
    installer.cancel();
    assert!(wait_for(&event_loop, || installer.state() == InstallerState::Idle));
    assert_eq!(calls(&service).last().unwrap(), "Cancel");
}

#[test]
fn availability_follows_the_daemon() {
    let Some((event_loop, _bus, service, client)) = setup() else { return };
    let available: Rc<Cell<Option<bool>>> = Rc::new(Cell::new(None));
    {
        let a = available.clone();
        let _check = Availability::new(Some(&client), move |answer| a.set(Some(answer)));
        assert!(wait_for(&event_loop, || available.get().is_some()));
        assert_eq!(available.get(), Some(true));
    }

    // A bus without a PackageKit to start either.
    service.release(SERVICE);
    available.set(None);
    let a = available.clone();
    let _check = Availability::new(Some(&client), move |answer| a.set(Some(answer)));
    assert!(wait_for(&event_loop, || available.get().is_some()));
    assert_eq!(available.get(), Some(false));
}
