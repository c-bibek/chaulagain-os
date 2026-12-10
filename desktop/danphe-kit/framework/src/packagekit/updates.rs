// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The system's pending updates, listed and installed through PackageKit
//! while the session runs, and whether PackageKit is there at all. The
//! getters never block.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use danphe_base::Signal;
use zbus::zvariant::{OwnedObjectPath, OwnedValue};

use super::transaction::{ERROR_NOT_AUTHORIZED, Package, Transaction};
use super::{PATH, SERVICE, TRANSACTION_INTERFACE};
use crate::bus::{self, Bus, PendingCall, Proxy};
use crate::variant;

// PackageKit's bitfields hold 1 << the enum value: PK_FILTER_ENUM_NONE, and
// PK_TRANSACTION_FLAG_ENUM_ONLY_TRUSTED and ONLY_DOWNLOAD.
const FILTER_NONE: u64 = 1 << 1;
const ONLY_TRUSTED: u64 = 1 << 1;
const ONLY_DOWNLOAD: u64 = 1 << 3;
// PK_ROLE_ENUM_UPDATE_PACKAGES.
const ROLE_UPDATE_PACKAGES: u32 = 22;
// PK_INFO_ENUM_BLOCKED: held back, so it cannot be installed with the rest.
const INFO_BLOCKED: u32 = 9;

/// Asks the bus once whether PackageKit runs there or can be started
/// there; dropping it drops the answer.
pub struct Availability {
    _call: Rc<RefCell<PendingCall>>,
}

impl Availability {
    pub fn new(bus: Option<&Bus>, done: impl FnOnce(bool) + 'static) -> Availability {
        let call = Rc::new(RefCell::new(PendingCall::default()));
        let Some(bus) = bus else {
            done(false);
            return Availability { _call: call };
        };
        let daemon = Proxy::new(Some(bus), "org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus");
        let weak = Rc::downgrade(&call);
        let second = daemon.clone();
        let first = daemon.call_async("NameHasOwner", &(SERVICE,), move |reply| {
            if bus::value::<bool>(&reply, 0).unwrap_or(false) {
                done(true);
                return;
            }
            let Some(slot) = weak.upgrade() else { return };
            let next = second.call_async("ListActivatableNames", &(), move |reply| {
                let names = bus::value::<Vec<String>>(&reply, 0).unwrap_or_default();
                done(names.iter().any(|name| name == SERVICE));
            });
            *slot.borrow_mut() = next;
        });
        *call.borrow_mut() = first;
        Availability { _call: call }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum UpdatesState {
    /// Nothing asked yet.
    Unknown,
    Checking,
    UpToDate,
    Available,
    Updating,
    Error,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Phase {
    Downloading,
    Installing,
}

pub struct Updates {
    this: Weak<Updates>,
    bus: Option<Bus>,
    daemon: Proxy,
    transaction: RefCell<Option<Rc<Transaction>>>,
    lookup_call: RefCell<PendingCall>,
    state: Cell<UpdatesState>,
    packages: RefCell<Vec<Package>>,
    phase: Cell<Phase>,
    progress: Cell<i32>,
    can_cancel: Cell<bool>,
    error: RefCell<String>,
    background: Cell<bool>,

    pub changed: Signal<()>,
    /// After check() or check_in_background(), whether the lists were
    /// fetched and the updates listed.
    pub check_finished: Signal<bool>,
    /// An update went through, before the updates are listed again.
    pub installed: Signal<()>,
}

impl Updates {
    /// On the system bus.
    pub fn new() -> Rc<Updates> {
        Self::with_bus(Bus::system().as_ref())
    }

    pub fn with_bus(bus: Option<&Bus>) -> Rc<Updates> {
        Rc::new_cyclic(|this| Updates {
            this: this.clone(),
            bus: bus.cloned(),
            daemon: Proxy::new(bus, SERVICE, PATH, SERVICE),
            transaction: RefCell::new(None),
            lookup_call: RefCell::new(PendingCall::default()),
            state: Cell::new(UpdatesState::Unknown),
            packages: RefCell::new(Vec::new()),
            phase: Cell::new(Phase::Downloading),
            progress: Cell::new(-1),
            can_cancel: Cell::new(false),
            error: RefCell::new(String::new()),
            background: Cell::new(false),
            changed: Signal::new(),
            check_finished: Signal::new(),
            installed: Signal::new(),
        })
    }

    pub fn state(&self) -> UpdatesState {
        self.state.get()
    }

    pub fn is_busy(&self) -> bool {
        matches!(self.state.get(), UpdatesState::Checking | UpdatesState::Updating)
    }

    pub fn is_checking_in_background(&self) -> bool {
        self.background.get()
    }

    /// Sorted by name.
    pub fn packages(&self) -> Vec<Package> {
        self.packages.borrow().clone()
    }

    /// While updating.
    pub fn phase(&self) -> Phase {
        self.phase.get()
    }

    /// While updating: from 0 to 100, -1 while unknown.
    pub fn progress(&self) -> i32 {
        self.progress.get()
    }

    /// While updating: whether cancel() can still stop it.
    pub fn can_cancel(&self) -> bool {
        self.can_cancel.get()
    }

    /// In the Error state: PackageKit's own text, which may be empty.
    pub fn error(&self) -> String {
        self.error.borrow().clone()
    }

    /// Follows an update PackageKit is already running, as after this
    /// process restarted in the middle of one; lists the updates the
    /// package lists already know otherwise, without fetching them again.
    pub fn load(&self) {
        if self.is_busy() || self.bus.is_none() {
            return;
        }
        self.stop_background_check();
        self.set_state(UpdatesState::Checking);
        let weak = self.this.clone();
        let call = self.daemon.call_async("GetTransactionList", &(), move |reply| {
            let Some(updates) = weak.upgrade() else { return };
            let paths = bus::value::<Vec<OwnedObjectPath>>(&reply, 0).unwrap_or_default();
            updates.find_running_update(paths.into_iter().map(|path| path.as_str().to_owned()).collect());
        });
        *self.lookup_call.borrow_mut() = call;
    }

    /// Fetches the package lists, then lists the updates. Ignored while busy.
    pub fn check(&self, interactive: bool) {
        self.list(true, interactive, false);
    }

    /// Checks without showing it: the state stays as it is until the check
    /// went through, and a failed one changes nothing. Ignored while busy;
    /// check() and update() take over from it.
    pub fn check_in_background(&self) {
        self.list(true, false, true);
    }

    /// Downloads and installs every listed update. Ignored unless updates
    /// are available.
    pub fn update(&self, interactive: bool) {
        if self.state.get() != UpdatesState::Available {
            return;
        }
        self.stop_background_check();
        let ids: Vec<String> = self.packages.borrow().iter().map(|package| package.id.clone()).collect();
        let transaction = Transaction::new(self.bus.as_ref(), interactive);
        self.follow(transaction.clone());
        transaction.run("UpdatePackages", vec![OwnedValue::from(ONLY_TRUSTED), variant::string_list(&ids)]);
    }

    /// Stops an update while can_cancel(); the updates are available again.
    pub fn cancel(&self) {
        if self.state.get() != UpdatesState::Updating {
            return;
        }
        let transaction = self.transaction.borrow().clone();
        if let Some(transaction) = transaction {
            transaction.cancel();
        }
    }

    fn find_running_update(&self, mut paths: Vec<String>) {
        if paths.is_empty() {
            self.fetch(false, false);
            return;
        }
        let path = paths.remove(0);
        let transaction = Proxy::new(self.bus.as_ref(), SERVICE, &path, TRANSACTION_INTERFACE);
        let weak = self.this.clone();
        let call = transaction.get_all_async(move |reply| {
            let Some(updates) = weak.upgrade() else { return };
            let properties = reply.unwrap_or_default();
            let role = properties.get("Role").map(|v| variant::value_or(v, 0u32));
            let flags = properties.get("TransactionFlags").map(|v| variant::value_or(v, 0u64));
            let installs = role == Some(ROLE_UPDATE_PACKAGES) && flags.is_none_or(|flags| flags & ONLY_DOWNLOAD == 0);
            if !installs {
                updates.find_running_update(paths);
                return;
            }
            let followed = Transaction::new(updates.bus.as_ref(), false);
            updates.follow(followed.clone());
            followed.attach(&path);
        });
        *self.lookup_call.borrow_mut() = call;
    }

    fn follow(&self, transaction: Rc<Transaction>) {
        self.phase.set(Phase::Downloading);
        self.progress.set(-1);
        *self.transaction.borrow_mut() = Some(transaction.clone());
        self.can_cancel.set(transaction.can_cancel());
        let weak = self.this.clone();
        transaction.set_on_changed(move || {
            let Some(updates) = weak.upgrade() else { return };
            let Some(transaction) = updates.transaction.borrow().clone() else { return };
            updates.progress.set(transaction.percentage());
            updates.can_cancel.set(transaction.can_cancel());
            if transaction.changes_the_system() {
                updates.phase.set(Phase::Installing);
            }
            updates.changed.fire();
        });
        let weak = self.this.clone();
        transaction.set_on_finished(move |result| {
            let Some(updates) = weak.upgrade() else { return };
            let _finished = updates.transaction.borrow_mut().take();
            updates.can_cancel.set(false);
            if result.success {
                updates.installed.fire();
                updates.fetch(false, false);
            } else if result.cancelled || result.error_code == ERROR_NOT_AUTHORIZED {
                // A followed update has no list yet.
                if updates.packages.borrow().is_empty() {
                    updates.fetch(false, false);
                } else {
                    updates.set_state(UpdatesState::Available);
                }
            } else {
                updates.fail(&result.error, false);
            }
        });
        self.set_state(UpdatesState::Updating);
    }

    fn list(&self, refresh: bool, interactive: bool, background: bool) {
        if self.is_busy() || self.bus.is_none() || (background && self.background.get()) {
            return;
        }
        if background {
            self.background.set(true);
        } else {
            self.stop_background_check();
            self.set_state(UpdatesState::Checking);
        }
        self.fetch(refresh, interactive);
    }

    fn fetch(&self, refresh: bool, interactive: bool) {
        if !self.background.get() && self.state.get() != UpdatesState::Checking {
            self.set_state(UpdatesState::Checking);
        }
        let weak = self.this.clone();
        let get_updates = move || {
            let Some(updates) = weak.upgrade() else { return };
            let packages: Rc<RefCell<Vec<Package>>> = Rc::new(RefCell::new(Vec::new()));
            let transaction = Transaction::new(updates.bus.as_ref(), interactive);
            let collect = packages.clone();
            transaction.set_on_packages(move |found| {
                collect.borrow_mut().extend(found.iter().filter(|package| package.info & 0xffff != INFO_BLOCKED).cloned());
            });
            let weak = updates.this.clone();
            transaction.set_on_finished(move |result| {
                let Some(updates) = weak.upgrade() else { return };
                let _finished = updates.transaction.borrow_mut().take();
                if result.success {
                    updates.set_packages(packages.take(), refresh);
                } else {
                    updates.fail(&result.error, refresh);
                }
            });
            *updates.transaction.borrow_mut() = Some(transaction.clone());
            transaction.run("GetUpdates", vec![OwnedValue::from(FILTER_NONE)]);
        };

        if !refresh {
            get_updates();
            return;
        }
        let transaction = Transaction::new(self.bus.as_ref(), interactive);
        let weak = self.this.clone();
        transaction.set_on_finished(move |result| {
            let Some(updates) = weak.upgrade() else { return };
            let _finished = updates.transaction.borrow_mut().take();
            if result.success {
                get_updates();
            } else {
                updates.fail(&result.error, true);
            }
        });
        *self.transaction.borrow_mut() = Some(transaction.clone());
        transaction.run("RefreshCache", vec![OwnedValue::from(false)]);
    }

    fn stop_background_check(&self) {
        if !self.background.get() {
            return;
        }
        self.background.set(false);
        self.transaction.borrow_mut().take();
    }

    fn set_packages(&self, mut packages: Vec<Package>, checked: bool) {
        packages.sort_by_key(|package| package.name());
        self.background.set(false);
        *self.packages.borrow_mut() = packages;
        self.error.borrow_mut().clear();
        let empty = self.packages.borrow().is_empty();
        self.set_state(if empty { UpdatesState::UpToDate } else { UpdatesState::Available });
        if checked {
            self.check_finished.emit(&true);
        }
    }

    fn set_state(&self, state: UpdatesState) {
        self.state.set(state);
        self.changed.fire();
    }

    fn fail(&self, error: &str, checked: bool) {
        if self.background.get() {
            self.background.set(false);
        } else {
            *self.error.borrow_mut() = error.to_owned();
            self.set_state(UpdatesState::Error);
        }
        if checked {
            self.check_finished.emit(&false);
        }
    }
}
