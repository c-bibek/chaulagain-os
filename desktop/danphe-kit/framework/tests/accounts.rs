// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The accounts clients against a stand-in accounts service, and the
//! account pictures.

#![cfg(feature = "accounts")]

mod support;

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use danphe_base::EventLoop;
use danphe_framework::accounts::{
    AccountPtr, AccountType, AccountsManager, UserAccount, picture_color, preset_pictures, random_preset_picture,
};
use danphe_framework::variant::{self, VariantMap};
use support::{Answer, Refusal, StandIn, TestBus, run_for, wait_for};
use zbus::zvariant::OwnedValue;

const SERVICE: &str = "org.freedesktop.Accounts";
const USER: &str = "org.freedesktop.Accounts.User";
const MANAGER_PATH: &str = "/org/freedesktop/Accounts";

fn path(uid: i64) -> String {
    format!("/org/freedesktop/Accounts/User{uid}")
}

fn add_user(context: &mut support::Context<'_>, uid: i64, name: &str, real_name: &str, kind: i32) {
    let mut values = VariantMap::new();
    values.insert("Uid".into(), OwnedValue::from(uid as u64));
    values.insert("UserName".into(), variant::string(name));
    values.insert("RealName".into(), variant::string(real_name));
    values.insert("AccountType".into(), OwnedValue::from(kind));
    values.insert("IconFile".into(), variant::string("/nonexistent/icon"));
    values.insert("Locked".into(), OwnedValue::from(false));
    values.insert("LoginFrequency".into(), OwnedValue::from(3u64));
    values.insert("LoginTime".into(), OwnedValue::from(1_700_000_000i64));
    values.insert("PasswordMode".into(), OwnedValue::from(0i32));
    context.state.objects.entry(path(uid)).or_default().insert(USER.into(), values);
}

fn service(bus: &TestBus) -> StandIn {
    let service = StandIn::new(bus);
    service.declare_real(&[SERVICE, USER]);
    service.act(|context| {
        context.state.objects.entry(MANAGER_PATH.into()).or_default().entry(SERVICE.into()).or_default().insert(
            "HasMultipleUsers".into(),
            OwnedValue::from(true),
        );
        add_user(context, 1000, "sita", "Sita Rai", 0);
        add_user(context, 1001, "guest", "", 0);
    });
    service.method(SERVICE, "ListCachedUsers", |context, _| {
        let paths: Vec<String> = context.state.objects.keys().filter(|p| p.contains("/User")).cloned().collect();
        Answer::Reply(vec![variant::object_path_list(&paths)])
    });
    service.method(SERVICE, "FindUserById", |context, call| {
        let uid = call.argument::<i64>(0).unwrap();
        if !context.state.objects.contains_key(&path(uid)) {
            return Answer::Error(Refusal::new("org.freedesktop.Accounts.Error.Failed", "No such user"));
        }
        Answer::Reply(vec![variant::object_path(&path(uid))])
    });
    service.method(SERVICE, "CreateUser", |context, call| {
        let name = call.argument::<String>(0).unwrap();
        let real_name = call.argument::<String>(1).unwrap();
        let kind = call.argument::<i32>(2).unwrap();
        context.state.flags.insert("create interactive".into(), call.interactive);
        if name == "taken" {
            return Answer::Error(Refusal::new("org.freedesktop.Accounts.Error.Failed", "A user with name 'taken' already exists"));
        }
        let uid = 1000 + context.state.objects.keys().filter(|p| p.contains("/User")).count() as i64;
        add_user(context, uid, &name, &real_name, kind);
        context.emit(MANAGER_PATH, SERVICE, "UserAdded", vec![variant::object_path(&path(uid))]);
        Answer::Reply(vec![variant::object_path(&path(uid))])
    });
    service.method(SERVICE, "DeleteUser", |context, call| {
        let uid = call.argument::<i64>(0).unwrap();
        context.state.objects.remove(&path(uid));
        context.emit(MANAGER_PATH, SERVICE, "UserDeleted", vec![variant::object_path(&path(uid))]);
        Answer::Reply(vec![])
    });
    service.method(USER, "SetRealName", |context, call| {
        let name = call.argument::<String>(0).unwrap();
        let token = context.defer();
        let user = call.path.clone();
        // Answers a little later, as a real service waiting for polkit does.
        context.after(Duration::from_millis(30), move |service| {
            if service.with(|state| state.flag("fail SetRealName")) {
                service.reply_later(token, Err(Refusal::new("org.freedesktop.Accounts.Error.PermissionDenied", "Not allowed")));
                return;
            }
            service.act(|context| {
                context.state.objects.get_mut(&user).unwrap().get_mut(USER).unwrap().insert("RealName".into(), variant::string(&name));
                context.emit(&user, USER, "Changed", vec![]);
            });
            service.reply_later(token, Ok(vec![]));
        });
        Answer::Later(token)
    });
    service.method(USER, "SetPassword", |context, call| {
        context.state.values.insert(format!("password {}", call.path), variant::string(&call.argument::<String>(0).unwrap()));
        context.state.flags.insert("password interactive".into(), call.interactive);
        Answer::Reply(vec![])
    });
    assert!(service.serve(SERVICE));
    service
}

fn real_name(service: &StandIn, uid: i64) -> String {
    service.with(|state| state.property(&path(uid), USER, "RealName")).and_then(|v| variant::get::<String>(&v)).unwrap_or_default()
}

#[test]
fn lists_accounts_and_reads_their_values() {
    let event_loop = EventLoop::new().unwrap();
    let Some(bus) = TestBus::start() else { return };
    let _service = service(&bus);
    let manager = AccountsManager::with_bus(Some(&bus.client()));
    let changes = Rc::new(Cell::new(0));
    let c = changes.clone();
    let _subscription = manager.accounts_changed.connect(move |_| c.set(c.get() + 1));
    assert!(wait_for(&event_loop, || manager.is_loaded()));
    assert_eq!(changes.get(), 1);
    let accounts = manager.accounts();
    assert_eq!(accounts.len(), 2);
    let sita = accounts[0].clone();
    // Known from the path at once; the rest once the read answers.
    assert_eq!(sita.user_id(), 1000);
    assert!(wait_for(&event_loop, || sita.user_name() == "sita"));
    assert_eq!(sita.display_name(), "Sita Rai");
    assert_eq!(sita.login_frequency(), 3);
    assert_eq!(sita.login_time(), 1_700_000_000);
    let guest = accounts[1].clone();
    assert!(wait_for(&event_loop, || guest.user_name() == "guest"));
    assert_eq!(guest.display_name(), "guest");
    // A picture that is not there is no picture.
    assert_eq!(guest.icon_file_name(), "");
    assert!(Rc::ptr_eq(&manager.find_user_by_id(1001).unwrap(), &guest));
    assert!(manager.find_user_by_id(4242).is_none());
}

#[test]
fn a_set_value_shows_until_the_service_answers() {
    let event_loop = EventLoop::new().unwrap();
    let Some(bus) = TestBus::start() else { return };
    let service = service(&bus);
    let account = UserAccount::with_uid(1000, Some(&bus.client()));
    assert!(wait_for(&event_loop, || account.real_name() == "Sita Rai"));
    let changes = Rc::new(Cell::new(0));
    let c = changes.clone();
    let _subscription = account.changed.connect(move |_| c.set(c.get() + 1));
    account.set_real_name("Sita");
    assert_eq!(account.real_name(), "Sita");
    assert_eq!(changes.get(), 1);
    // The service's Changed re-reads, and the reply ends the pending value.
    assert!(wait_for(&event_loop, || real_name(&service, 1000) == "Sita"));
    run_for(&event_loop, Duration::from_millis(100));
    assert_eq!(account.real_name(), "Sita");
    assert!(service.last("SetRealName").unwrap().interactive);
}

#[test]
fn a_refused_value_goes_back() {
    let event_loop = EventLoop::new().unwrap();
    let Some(bus) = TestBus::start() else { return };
    let service = service(&bus);
    service.with(|state| state.flags.insert("fail SetRealName".into(), true));
    let account = UserAccount::with_uid(1000, Some(&bus.client()));
    assert!(wait_for(&event_loop, || account.real_name() == "Sita Rai"));
    account.set_real_name("Someone");
    assert_eq!(account.real_name(), "Someone");
    assert!(wait_for(&event_loop, || account.real_name() == "Sita Rai"));
}

#[test]
fn creates_and_deletes_accounts() {
    let event_loop = EventLoop::new().unwrap();
    let Some(bus) = TestBus::start() else { return };
    let service = service(&bus);
    let manager = AccountsManager::with_bus(Some(&bus.client()));
    assert!(wait_for(&event_loop, || manager.is_loaded()));
    let deleted = Rc::new(Cell::new(-1i64));
    let d = deleted.clone();
    let _subscription = manager.user_deleted.connect(move |uid| d.set(*uid));

    let created: Rc<RefCell<Option<AccountPtr>>> = Rc::new(RefCell::new(None));
    let error = Rc::new(RefCell::new(String::from("unset")));
    let (c, e) = (created.clone(), error.clone());
    manager.create_user("alice", "", AccountType::Administrator, move |account, message| {
        *c.borrow_mut() = account;
        *e.borrow_mut() = message.to_owned();
    });
    assert!(wait_for(&event_loop, || *error.borrow() != "unset"));
    assert_eq!(*error.borrow(), "");
    let created = created.borrow().clone().unwrap();
    assert!(service.with(|state| state.flag("create interactive")));
    assert_eq!(manager.accounts().len(), 3);
    assert!(Rc::ptr_eq(manager.accounts().last().unwrap(), &created));
    assert!(wait_for(&event_loop, || created.user_name() == "alice"));
    assert_eq!(created.account_type(), AccountType::Administrator);

    created.set_password("$6$salt$hash", "");
    assert!(wait_for(&event_loop, || {
        service.with(|state| state.values.get(&format!("password {}", path(1002))).and_then(|v| variant::get::<String>(v)))
            == Some("$6$salt$hash".into())
    }));
    assert!(service.with(|state| state.flag("password interactive")));

    let delete_error = Rc::new(RefCell::new(String::from("unset")));
    let e = delete_error.clone();
    manager.delete_user(created.user_id(), true, move |message| *e.borrow_mut() = message.to_owned());
    assert!(wait_for(&event_loop, || *delete_error.borrow() != "unset" && deleted.get() >= 0));
    assert_eq!(*delete_error.borrow(), "");
    assert_eq!(deleted.get(), 1002);
    assert_eq!(manager.accounts().len(), 2);
}

#[test]
fn a_failed_creation_reports_the_services_message() {
    let event_loop = EventLoop::new().unwrap();
    let Some(bus) = TestBus::start() else { return };
    let _service = service(&bus);
    let manager = AccountsManager::with_bus(Some(&bus.client()));
    let result: Rc<RefCell<Option<(bool, String)>>> = Rc::new(RefCell::new(None));
    let r = result.clone();
    manager.create_user("taken", "", AccountType::Standard, move |account, message| {
        *r.borrow_mut() = Some((account.is_some(), message.to_owned()));
    });
    assert!(wait_for(&event_loop, || result.borrow().is_some()));
    let (has_account, error) = result.borrow().clone().unwrap();
    assert!(!has_account);
    assert_eq!(error, "A user with name 'taken' already exists");
}

#[test]
fn without_a_bus_creating_says_so() {
    let _event_loop = EventLoop::new().unwrap();
    let manager = AccountsManager::with_bus(None);
    let result = Rc::new(RefCell::new(String::new()));
    let r = result.clone();
    manager.create_user("x", "", AccountType::Standard, move |_, message| *r.borrow_mut() = message.to_owned());
    assert_eq!(*result.borrow(), "The accounts service cannot be reached");
}

struct Pictures(std::path::PathBuf);

impl Pictures {
    fn new() -> Pictures {
        let directory = tempfile::tempdir().unwrap().keep();
        std::fs::create_dir_all(directory.join("nested")).unwrap();
        for name in ["night.jpg", "autumn.jpg", "hills.jpg"] {
            std::fs::write(directory.join(name), "x").unwrap();
        }
        Pictures(directory)
    }

    fn dir(&self) -> String {
        self.0.to_string_lossy().into_owned()
    }
}

impl Drop for Pictures {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn lists_the_preset_files_sorted() {
    let pictures = Pictures::new();
    let list = preset_pictures(&pictures.dir());
    assert_eq!(list.len(), 3);
    assert_eq!(list[0], pictures.0.join("autumn.jpg").to_string_lossy());
    assert_eq!(list[1], pictures.0.join("hills.jpg").to_string_lossy());
    assert_eq!(list[2], pictures.0.join("night.jpg").to_string_lossy());
}

#[test]
fn picks_one_of_the_presets() {
    let pictures = Pictures::new();
    let list = preset_pictures(&pictures.dir());
    for _ in 0..20 {
        assert!(list.contains(&random_preset_picture(&pictures.dir())));
    }
}

#[test]
fn no_presets_pick_nothing() {
    let pictures = Pictures::new();
    let missing = pictures.0.join("missing").to_string_lossy().into_owned();
    assert!(preset_pictures(&missing).is_empty());
    assert_eq!(random_preset_picture(&missing), "");
}

#[test]
fn picture_color_is_the_same_for_one_user_name() {
    assert_eq!(picture_color("alice"), picture_color("alice"));
    assert_eq!(picture_color(""), picture_color(""));
    assert!(picture_color("alice") <= 0xFFFFFF);
    // FNV-1a of the bytes, as the C++ function computes it.
    assert_eq!(picture_color("alice"), 0x8E6E99);
    assert_eq!(picture_color(""), 0xC9714A);
    assert_eq!(picture_color("sita"), 0x5F9EA3);
    assert_eq!(picture_color("bibek"), picture_color("bibek"));
}
