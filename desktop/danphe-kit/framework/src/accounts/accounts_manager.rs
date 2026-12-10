// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The accounts org.freedesktop.Accounts lists, kept up to date as the
//! service adds and deletes them, and the calls that add and delete
//! accounts. One UserAccount is kept per account and shared.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;
use std::time::Duration;

use danphe_base::Signal;
use zbus::zvariant::OwnedObjectPath;

use super::user_account::{AccountType, UserAccount, leading_number};
use crate::bus::{self, Bus, CallOptions, Match, PendingCall, Proxy, Target};
use crate::i18n::tr;
use crate::variant;

const SERVICE: &str = "org.freedesktop.Accounts";
const PATH: &str = "/org/freedesktop/Accounts";
const INTERFACE: &str = "org.freedesktop.Accounts";
const USER_PATH_PREFIX: &str = "/org/freedesktop/Accounts/User";
// Adding and deleting ask polkit, which may take a password's worth of time.
const TIMEOUT: Duration = Duration::from_secs(120);
// Only replies still in flight can be older than a deletion; no more
// history is needed.
const MAX_DELETION_SERIALS: usize = 64;

pub type AccountPtr = Rc<UserAccount>;

pub struct AccountsManager {
    bus: Option<Bus>,
    service: Proxy,
    matches: RefCell<Vec<Match>>,
    calls: RefCell<BTreeMap<u64, PendingCall>>,
    next_call: Cell<u64>,
    by_path: RefCell<BTreeMap<String, AccountPtr>>,
    accounts: RefCell<Vec<AccountPtr>>,
    loaded: Cell<bool>,
    // Increases with every request and every deletion, so a reply can tell
    // whether the account it names was deleted after it was asked for.
    serial: Cell<u64>,
    deletion_serials: RefCell<BTreeMap<String, u64>>,

    /// After accounts() changed: an account added or deleted, or the first
    /// listing.
    pub accounts_changed: Signal<()>,
    pub user_added: Signal<AccountPtr>,
    pub user_deleted: Signal<i64>,
}

impl AccountsManager {
    /// On the system bus.
    pub fn new() -> Rc<AccountsManager> {
        Self::with_bus(Bus::system().as_ref())
    }

    pub fn with_bus(bus: Option<&Bus>) -> Rc<AccountsManager> {
        let mut service = Proxy::new(bus, SERVICE, PATH, INTERFACE);
        service.set_timeout(Some(TIMEOUT));
        let manager = Rc::new(AccountsManager {
            bus: bus.cloned(),
            service,
            matches: RefCell::new(Vec::new()),
            calls: RefCell::new(BTreeMap::new()),
            next_call: Cell::new(0),
            by_path: RefCell::new(BTreeMap::new()),
            accounts: RefCell::new(Vec::new()),
            loaded: Cell::new(false),
            serial: Cell::new(0),
            deletion_serials: RefCell::new(BTreeMap::new()),
            accounts_changed: Signal::new(),
            user_added: Signal::new(),
            user_deleted: Signal::new(),
        });
        if bus.is_none() {
            return manager;
        }
        let weak = Rc::downgrade(&manager);
        let added = manager.service.on_signal("UserAdded", move |message| {
            let Some(manager) = weak.upgrade() else { return };
            if let Some(path) = variant::argument::<OwnedObjectPath>(message, 0) {
                manager.added_by_service(path.as_str());
            }
        });
        let weak = Rc::downgrade(&manager);
        let deleted = manager.service.on_signal("UserDeleted", move |message| {
            let Some(manager) = weak.upgrade() else { return };
            if let Some(path) = variant::argument::<OwnedObjectPath>(message, 0) {
                manager.removed_by_service(path.as_str());
            }
        });
        manager.matches.borrow_mut().extend([added, deleted]);

        let started = manager.serial.get();
        let id = manager.start_call();
        let weak = Rc::downgrade(&manager);
        let call = manager.service.call_async("ListCachedUsers", &(), move |reply| {
            let Some(manager) = weak.upgrade() else { return };
            match &reply {
                Err(error) => eprintln!("ListCachedUsers failed: {}", error.message),
                Ok(_) => {
                    for path in bus::value::<Vec<OwnedObjectPath>>(&reply, 0).unwrap_or_default() {
                        if let Some(user) = manager.account(path.as_str(), started) {
                            manager.add_to_list(&user);
                        }
                    }
                }
            }
            manager.loaded.set(true);
            manager.accounts_changed.fire();
            manager.end_call(id);
        });
        manager.keep_call(id, call);
        manager
    }

    /// In the order the service listed or added them; filled once the first
    /// listing answers.
    pub fn accounts(&self) -> Vec<AccountPtr> {
        self.accounts.borrow().clone()
    }

    pub fn is_loaded(&self) -> bool {
        self.loaded.get()
    }

    fn start_call(&self) -> u64 {
        let id = self.next_call.get() + 1;
        self.next_call.set(id);
        id
    }

    fn keep_call(&self, id: u64, call: PendingCall) {
        // A reply that came already has ended the call.
        if call.is_pending() {
            self.calls.borrow_mut().insert(id, call);
        } else {
            call.detach();
        }
    }

    fn end_call(&self, id: u64) {
        self.calls.borrow_mut().remove(&id);
    }

    // The shared account at the path, unless the service deleted it after
    // the request that names it was made.
    fn account(&self, path: &str, request_serial: u64) -> Option<AccountPtr> {
        if path.is_empty() {
            return None;
        }
        if self.deletion_serials.borrow().get(path).is_some_and(|deleted| *deleted > request_serial) {
            return None;
        }
        if let Some(user) = self.by_path.borrow().get(path) {
            return Some(user.clone());
        }
        let user = UserAccount::with_path(path, self.bus.as_ref());
        self.by_path.borrow_mut().insert(path.to_owned(), user.clone());
        Some(user)
    }

    fn add_to_list(&self, account: &AccountPtr) {
        let mut accounts = self.accounts.borrow_mut();
        if !accounts.iter().any(|other| Rc::ptr_eq(other, account)) {
            accounts.push(account.clone());
        }
    }

    fn added_by_service(&self, path: &str) {
        let serial = self.serial.get() + 1;
        self.serial.set(serial);
        let Some(user) = self.account(path, serial) else { return };
        let listed = self.accounts.borrow().iter().any(|other| Rc::ptr_eq(other, &user));
        self.add_to_list(&user);
        self.user_added.emit(&user);
        if !listed {
            self.accounts_changed.fire();
        }
    }

    fn removed_by_service(&self, path: &str) {
        let serial = self.serial.get() + 1;
        self.serial.set(serial);
        {
            let mut serials = self.deletion_serials.borrow_mut();
            serials.insert(path.to_owned(), serial);
            while serials.len() > MAX_DELETION_SERIALS {
                let oldest = serials.iter().min_by_key(|(_, serial)| **serial).map(|(path, _)| path.clone());
                if let Some(oldest) = oldest {
                    serials.remove(&oldest);
                }
            }
        }

        let mut uid = path.strip_prefix(USER_PATH_PREFIX).and_then(leading_number).map_or(-1, |uid| uid as i64);
        let user = self.by_path.borrow_mut().remove(path);
        if uid < 0 {
            if let Some(user) = &user {
                uid = user.user_id();
            }
        }
        let changed = {
            let mut accounts = self.accounts.borrow_mut();
            let before = accounts.len();
            accounts.retain(|account| {
                let same = user.as_ref().is_some_and(|user| Rc::ptr_eq(user, account));
                !(same || (uid >= 0 && account.user_id() == uid))
            });
            accounts.len() != before
        };
        if uid >= 0 {
            self.user_deleted.emit(&uid);
        }
        if changed {
            self.accounts_changed.fire();
        }
    }

    /// Waits for the service.
    pub fn find_user_by_id(&self, uid: i64) -> Option<AccountPtr> {
        let started = self.serial.get();
        let reply = self.service.call("FindUserById", &(uid,));
        if let Err(error) = &reply {
            eprintln!("FindUserById failed: {}", error.message);
            return None;
        }
        let path = bus::value::<OwnedObjectPath>(&reply, 0).map(|p| p.as_str().to_owned()).unwrap_or_default();
        self.account(&path, started)
    }

    /// Waits for the service.
    pub fn find_user_by_name(&self, user_name: &str) -> Option<AccountPtr> {
        let started = self.serial.get();
        let reply = self.service.call("FindUserByName", &(user_name,));
        if let Err(error) = &reply {
            eprintln!("FindUserByName failed: {}", error.message);
            return None;
        }
        let path = bus::value::<OwnedObjectPath>(&reply, 0).map(|p| p.as_str().to_owned()).unwrap_or_default();
        self.account(&path, started)
    }

    /// Calls back with the new account, or with the error the service gave;
    /// asking polkit may take a while.
    pub fn create_user(
        self: &Rc<Self>,
        user_name: &str,
        full_name: &str,
        kind: AccountType,
        done: impl FnOnce(Option<AccountPtr>, &str) + 'static,
    ) {
        let Some(bus) = &self.bus else {
            done(None, &tr("The accounts service cannot be reached"));
            return;
        };
        let started = self.serial.get();
        let id = self.start_call();
        let weak = Rc::downgrade(self);
        let target = Target::new(SERVICE, PATH, INTERFACE);
        let call = bus.call_async(
            &target,
            "CreateUser",
            &(user_name, full_name, kind as i32),
            CallOptions::interactive(TIMEOUT),
            move |reply| {
                let Some(manager) = weak.upgrade() else { return };
                match &reply {
                    Err(error) => done(None, &error.message),
                    Ok(_) => {
                        let path = bus::value::<OwnedObjectPath>(&reply, 0).map(|p| p.as_str().to_owned()).unwrap_or_default();
                        match manager.account(&path, started) {
                            Some(user) => done(Some(user), ""),
                            None => done(None, &tr("Created user was removed")),
                        }
                    }
                }
                manager.end_call(id);
            },
        );
        self.keep_call(id, call);
    }

    /// Calls back with the error, empty when the account is gone.
    pub fn delete_user(self: &Rc<Self>, uid: i64, remove_files: bool, done: impl FnOnce(&str) + 'static) {
        let Some(bus) = &self.bus else { return };
        let id = self.start_call();
        let weak = Rc::downgrade(self);
        let target = Target::new(SERVICE, PATH, INTERFACE);
        let call = bus.call_async(&target, "DeleteUser", &(uid, remove_files), CallOptions::interactive(TIMEOUT), move |reply| {
            let Some(manager) = weak.upgrade() else { return };
            let error = match reply {
                Err(error) => {
                    eprintln!("DeleteUser failed: {}", error.message);
                    error.message
                }
                Ok(_) => String::new(),
            };
            done(&error);
            manager.end_call(id);
        });
        self.keep_call(id, call);
    }
}
