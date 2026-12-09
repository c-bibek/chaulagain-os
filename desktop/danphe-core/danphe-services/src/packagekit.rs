// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! PackageKit, as far as the services use it: the system's pending
//! updates, listed and installed while the session runs ([`Updates`]),
//! one transaction at a time ([`Transaction`]), and whether PackageKit is
//! there at all ([`Availability`]). Nothing here ever blocks.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use danphe_base::Signal;
use zbus::zvariant::OwnedObjectPath;

use crate::bus::{self, Bus, CallOptions, Match, PendingCall, PropertyMap, Target};

pub const SERVICE: &str = "org.freedesktop.PackageKit";
const PATH: &str = "/org/freedesktop/PackageKit";
const TRANSACTION_INTERFACE: &str = "org.freedesktop.PackageKit.Transaction";

// PK_EXIT_ENUM_SUCCESS and PK_EXIT_ENUM_CANCELLED.
const EXIT_SUCCESS: u32 = 1;
const EXIT_CANCELLED: u32 = 3;
// PK_STATUS_ENUM_UNKNOWN and PK_STATUS_ENUM_WAITING_FOR_AUTH.
const STATUS_UNKNOWN: u32 = 0;
const STATUS_WAITING_FOR_AUTH: u32 = 31;
// The Percentage property's value while the progress is unknown.
const PERCENTAGE_UNKNOWN: u32 = 101;
/// PK_ERROR_ENUM_NOT_AUTHORIZED: polkit refused, or the person dismissed
/// its password prompt.
pub const ERROR_NOT_AUTHORIZED: u32 = 48;

// PackageKit's bitfields hold 1 << the enum value: PK_FILTER_ENUM_NONE, and
// PK_TRANSACTION_FLAG_ENUM_ONLY_TRUSTED and ONLY_DOWNLOAD.
const FILTER_NONE: u64 = 1 << 1;
const ONLY_TRUSTED: u64 = 1 << 1;
const ONLY_DOWNLOAD: u64 = 1 << 3;
// PK_ROLE_ENUM_UPDATE_PACKAGES.
const ROLE_UPDATE_PACKAGES: u32 = 22;
// PK_INFO_ENUM_BLOCKED: held back, so it cannot be installed with the rest.
const INFO_BLOCKED: u32 = 9;

fn daemon() -> Target {
    Target::new(SERVICE, PATH, SERVICE)
}

/// A package, as PackageKit lists it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Package {
    /// PackageKit's id: "name;version;arch;repository".
    pub id: String,
    pub summary: String,
    /// PK_INFO_ENUM in the low 16 bits; PackageKit 1.3 puts the update's
    /// severity in the high ones.
    pub info: u32,
}

fn id_field(id: &str, index: usize) -> String {
    id.split(';').nth(index).unwrap_or("").to_owned()
}

impl Package {
    pub fn name(&self) -> String {
        id_field(&self.id, 0)
    }

    pub fn version(&self) -> String {
        id_field(&self.id, 1)
    }
}

/// How a transaction ended.
#[derive(Clone, Debug, Default)]
pub struct Outcome {
    pub success: bool,
    /// Stopped by cancel().
    pub cancelled: bool,
    /// From the ErrorCode signal, or the refused call's D-Bus error; empty
    /// on success.
    pub error: String,
    /// The ErrorCode signal's PK_ERROR_ENUM; 0 without one.
    pub error_code: u32,
}

/// The methods run on a transaction, with their arguments.
#[derive(Clone, Debug)]
pub enum Method {
    RefreshCache(bool),
    GetUpdates(u64),
    UpdatePackages(u64, Vec<String>),
    Resolve(u64, Vec<String>),
    InstallPackages(u64, Vec<String>),
}

/// One PackageKit transaction: created on the daemon, given its hints, then
/// one method run on it; or one already running there, followed from now on.
pub struct Transaction {
    this: Weak<Transaction>,
    bus: Option<Bus>,
    interactive: bool,
    method: RefCell<Option<Method>>,
    target: RefCell<Option<Target>>,
    matches: RefCell<Vec<Match>>,
    create_call: RefCell<PendingCall>,
    hints_call: RefCell<PendingCall>,
    run_call: RefCell<PendingCall>,
    run_started: Cell<bool>,
    properties_call: RefCell<PendingCall>,
    cancel_call: RefCell<PendingCall>,
    error: RefCell<String>,
    error_code: Cell<u32>,
    percentage: Cell<i32>,
    status: Cell<u32>,
    // PackageKit announces AllowCancel only when it changes.
    can_cancel: Cell<bool>,
    finished: Cell<bool>,
    cancelled: Cell<bool>,
    attached: Cell<bool>,
    on_packages: RefCell<Option<Rc<dyn Fn(&[Package])>>>,
    on_changed: RefCell<Option<Rc<dyn Fn()>>>,
    on_finished: RefCell<Option<Box<dyn FnOnce(&Outcome)>>>,
}

impl Transaction {
    /// An interactive transaction may ask the person to authorize it through
    /// the session's polkit agent; any other is refused instead, and runs
    /// with background priority.
    pub fn new(bus: Option<Bus>, interactive: bool) -> Rc<Transaction> {
        Rc::new_cyclic(|this| Transaction {
            this: this.clone(),
            bus,
            interactive,
            method: RefCell::new(None),
            target: RefCell::new(None),
            matches: RefCell::new(Vec::new()),
            create_call: RefCell::new(PendingCall::default()),
            hints_call: RefCell::new(PendingCall::default()),
            run_call: RefCell::new(PendingCall::default()),
            run_started: Cell::new(false),
            properties_call: RefCell::new(PendingCall::default()),
            cancel_call: RefCell::new(PendingCall::default()),
            error: RefCell::new(String::new()),
            error_code: Cell::new(0),
            percentage: Cell::new(-1),
            status: Cell::new(0),
            can_cancel: Cell::new(true),
            finished: Cell::new(false),
            cancelled: Cell::new(false),
            attached: Cell::new(false),
            on_packages: RefCell::new(None),
            on_changed: RefCell::new(None),
            on_finished: RefCell::new(None),
        })
    }

    pub fn set_on_packages(&self, callback: impl Fn(&[Package]) + 'static) {
        *self.on_packages.borrow_mut() = Some(Rc::new(callback));
    }

    /// The percentage, the status or whether it can be cancelled changed.
    pub fn set_on_changed(&self, callback: impl Fn() + 'static) {
        *self.on_changed.borrow_mut() = Some(Rc::new(callback));
    }

    /// The last call; it may drop the transaction.
    pub fn set_on_finished(&self, callback: impl FnOnce(&Outcome) + 'static) {
        *self.on_finished.borrow_mut() = Some(Box::new(callback));
    }

    /// From 0 to 100; -1 while PackageKit does not know.
    pub fn percentage(&self) -> i32 {
        self.percentage.get()
    }

    /// PK_STATUS_ENUM.
    pub fn status(&self) -> u32 {
        self.status.get()
    }

    /// Whether it has started changing the system, past its downloads:
    /// PK_STATUS_ENUM's remove, install, update, cleanup, obsolete,
    /// test-commit and commit.
    pub fn changes_the_system(&self) -> bool {
        matches!(self.status.get(), 6 | 9 | 10 | 11 | 12 | 15 | 16)
    }

    /// Whether PackageKit can still stop the transaction; PackageKit 1.3.1
    /// aborts on a cancel while polkit asks for the password.
    pub fn can_cancel(&self) -> bool {
        if self.status.get() == STATUS_WAITING_FOR_AUTH {
            return false;
        }
        if self.status.get() == STATUS_UNKNOWN && self.run_started.get() {
            return false;
        }
        self.can_cancel.get()
    }

    /// Runs one method of the transaction interface, once.
    pub fn run(&self, method: Method) {
        *self.method.borrow_mut() = Some(method);
        let Some(bus) = self.bus.clone() else {
            self.finish(Outcome::default());
            return;
        };
        let weak = self.this.clone();
        let call = bus.call_async(&daemon(), "CreateTransaction", &(), CallOptions::default(), move |reply| {
            let Some(transaction) = weak.upgrade() else { return };
            match bus::read::<OwnedObjectPath>(&reply) {
                Some(path) => transaction.start(path.as_str()),
                None => {
                    let error = reply.err().map(|error| error.message).unwrap_or_default();
                    transaction.finish(Outcome { error, ..Outcome::default() });
                }
            }
        });
        *self.create_call.borrow_mut() = call;
    }

    /// Follows the transaction at `path` instead, whoever started it.
    pub fn attach(&self, path: &str) {
        self.attached.set(true);
        let Some(bus) = self.bus.clone() else {
            self.finish(Outcome::default());
            return;
        };
        self.start(path);
        let target = Target::new(SERVICE, path, TRANSACTION_INTERFACE);
        let weak = self.this.clone();
        let call = bus.get_all_async(&target, move |result| {
            let Some(transaction) = weak.upgrade() else { return };
            match result {
                // Gone already: it finished before we listened, and how is unknown.
                Err(_) => transaction.finish(Outcome { cancelled: true, ..Outcome::default() }),
                Ok(properties) => transaction.update(&properties),
            }
        });
        *self.properties_call.borrow_mut() = call;
    }

    fn start(&self, path: &str) {
        let Some(bus) = self.bus.clone() else { return };
        let target = Target::new(SERVICE, path, TRANSACTION_INTERFACE);
        *self.target.borrow_mut() = Some(target.clone());

        let mut matches = Vec::new();
        // PackageKit 1.3 sends the results in one Packages signal; older
        // versions send a Package signal for each.
        let weak = self.this.clone();
        matches.push(bus.on_signal(&target, "Packages", move |message| {
            let Some(transaction) = weak.upgrade() else { return };
            let Ok(entries) = message.body().deserialize::<Vec<(u32, String, String)>>() else { return };
            let packages: Vec<Package> =
                entries.into_iter().map(|(info, id, summary)| Package { id, summary, info }).collect();
            let callback = transaction.on_packages.borrow().clone();
            if let Some(callback) = callback {
                callback(&packages);
            }
        }));
        let weak = self.this.clone();
        matches.push(bus.on_signal(&target, "Package", move |message| {
            let Some(transaction) = weak.upgrade() else { return };
            let Ok((info, id, summary)) = message.body().deserialize::<(u32, String, String)>() else { return };
            let callback = transaction.on_packages.borrow().clone();
            if let Some(callback) = callback {
                callback(&[Package { id, summary, info }]);
            }
        }));
        let weak = self.this.clone();
        matches.push(bus.on_signal(&target, "ErrorCode", move |message| {
            let Some(transaction) = weak.upgrade() else { return };
            if let Ok((code, details)) = message.body().deserialize::<(u32, String)>() {
                transaction.error_code.set(code);
                *transaction.error.borrow_mut() = details;
            }
        }));
        let weak = self.this.clone();
        matches.push(bus.on_signal(&target, "Finished", move |message| {
            let Some(transaction) = weak.upgrade() else { return };
            let exit = message.body().deserialize::<(u32, u32)>().map(|(exit, _)| exit).unwrap_or(0);
            let success = exit == EXIT_SUCCESS;
            let cancelled = exit == EXIT_CANCELLED;
            if success || cancelled {
                transaction.finish(Outcome { success, cancelled, ..Outcome::default() });
            } else {
                let error = transaction.error.borrow().clone();
                transaction.finish(Outcome { error, error_code: transaction.error_code.get(), ..Outcome::default() });
            }
        }));
        let weak = self.this.clone();
        matches.push(bus.on_properties_changed(&target, move |changed, _| {
            if let Some(transaction) = weak.upgrade() {
                transaction.update(changed);
            }
        }));
        *self.matches.borrow_mut() = matches;
        if self.attached.get() {
            return;
        }

        let hints: Vec<&str> =
            if self.interactive { vec!["interactive=true"] } else { vec!["interactive=false", "background=true"] };
        let weak = self.this.clone();
        let call = bus.call_async(&target, "SetHints", &(hints,), CallOptions::default(), move |_| {
            if let Some(transaction) = weak.upgrade() {
                transaction.run_method();
            }
        });
        *self.hints_call.borrow_mut() = call;
    }

    fn run_method(&self) {
        if self.cancelled.get() {
            self.finish(Outcome { cancelled: true, ..Outcome::default() });
            return;
        }
        let (Some(bus), Some(target), Some(method)) =
            (self.bus.clone(), self.target.borrow().clone(), self.method.borrow().clone())
        else {
            return;
        };
        let options = CallOptions { interactive: self.interactive, ..CallOptions::default() };
        let weak = self.this.clone();
        let done = move |reply: bus::Reply| {
            if let (Some(transaction), Err(error)) = (weak.upgrade(), reply) {
                transaction.finish(Outcome { error: error.message, ..Outcome::default() });
            }
        };
        let call = match method {
            Method::RefreshCache(force) => bus.call_async(&target, "RefreshCache", &(force,), options, done),
            Method::GetUpdates(filter) => bus.call_async(&target, "GetUpdates", &(filter,), options, done),
            Method::UpdatePackages(flags, ids) => bus.call_async(&target, "UpdatePackages", &(flags, ids), options, done),
            Method::Resolve(filter, names) => bus.call_async(&target, "Resolve", &(filter, names), options, done),
            Method::InstallPackages(flags, ids) => bus.call_async(&target, "InstallPackages", &(flags, ids), options, done),
        };
        self.run_started.set(true);
        *self.run_call.borrow_mut() = call;
    }

    fn update(&self, properties: &PropertyMap) {
        let mut changed = false;
        if let Some(value) = bus::property::<u32>(properties, "Percentage") {
            let percentage = if value >= PERCENTAGE_UNKNOWN { -1 } else { value as i32 };
            changed |= self.percentage.replace(percentage) != percentage;
        }
        if let Some(status) = bus::property::<u32>(properties, "Status") {
            changed |= self.status.replace(status) != status;
        }
        if let Some(can_cancel) = bus::property::<bool>(properties, "AllowCancel") {
            changed |= self.can_cancel.replace(can_cancel) != can_cancel;
        }
        if changed {
            let callback = self.on_changed.borrow().clone();
            if let Some(callback) = callback {
                callback();
            }
        }
    }

    /// Asks PackageKit to stop the method; it finishes as cancelled unless
    /// it was done already.
    pub fn cancel(&self) {
        if self.finished.get() || self.cancelled.get() {
            return;
        }
        // Until the method runs there is nothing on the daemon to stop.
        if !self.attached.get() && !self.run_started.get() {
            self.cancelled.set(true);
            return;
        }
        if !self.can_cancel() {
            return;
        }
        let (Some(bus), Some(target)) = (self.bus.clone(), self.target.borrow().clone()) else { return };
        self.cancelled.set(true);
        let weak = self.this.clone();
        let call = bus.call_async(&target, "Cancel", &(), CallOptions::default(), move |reply| {
            if let (Some(transaction), true) = (weak.upgrade(), reply.is_err()) {
                transaction.cancelled.set(false);
            }
        });
        *self.cancel_call.borrow_mut() = call;
    }

    fn finish(&self, outcome: Outcome) {
        if self.finished.replace(true) {
            return;
        }
        self.matches.borrow_mut().clear();
        // Taken out, so the transaction may be dropped while it runs.
        let done = self.on_finished.borrow_mut().take();
        if let Some(done) = done {
            done(&outcome);
        }
    }
}

/// Asks the bus once whether PackageKit runs there or can be started
/// there; dropping it drops the answer.
pub struct Availability {
    _call: Rc<RefCell<PendingCall>>,
}

impl Availability {
    pub fn new(bus: Option<Bus>, done: impl FnOnce(bool) + 'static) -> Availability {
        let call = Rc::new(RefCell::new(PendingCall::default()));
        let Some(bus) = bus else {
            done(false);
            return Availability { _call: call };
        };
        let dbus = Target::new("org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus");
        let weak = Rc::downgrade(&call);
        let second = bus.clone();
        let first = bus.call_async(&dbus, "NameHasOwner", &(SERVICE,), CallOptions::default(), move |reply| {
            if bus::read::<bool>(&reply).unwrap_or(false) {
                done(true);
                return;
            }
            let Some(slot) = weak.upgrade() else { return };
            let dbus = Target::new("org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus");
            let next = second.call_async(&dbus, "ListActivatableNames", &(), CallOptions::default(), move |reply| {
                let names = bus::read::<Vec<String>>(&reply).unwrap_or_default();
                done(names.iter().any(|name| name == SERVICE));
            });
            *slot.borrow_mut() = next;
        });
        *call.borrow_mut() = first;
        Availability { _call: call }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    /// Nothing asked yet.
    Unknown,
    Checking,
    UpToDate,
    Available,
    Updating,
    Error,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Downloading,
    Installing,
}

/// The system's pending updates, listed and installed through PackageKit
/// while the session runs.
pub struct Updates {
    this: Weak<Updates>,
    bus: Option<Bus>,
    transaction: RefCell<Option<Rc<Transaction>>>,
    lookup_call: RefCell<PendingCall>,
    state: Cell<State>,
    packages: RefCell<Vec<Package>>,
    phase: Cell<Phase>,
    progress: Cell<i32>,
    can_cancel: Cell<bool>,
    error: RefCell<String>,
    background: Cell<bool>,
    changed: Signal,
    check_finished: Signal<bool>,
    installed: Signal,
}

impl Updates {
    pub fn new(bus: Option<Bus>) -> Rc<Updates> {
        Rc::new_cyclic(|this| Updates {
            this: this.clone(),
            bus,
            transaction: RefCell::new(None),
            lookup_call: RefCell::new(PendingCall::default()),
            state: Cell::new(State::Unknown),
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

    pub fn state(&self) -> State {
        self.state.get()
    }

    pub fn is_busy(&self) -> bool {
        matches!(self.state.get(), State::Checking | State::Updating)
    }

    pub fn is_checking_in_background(&self) -> bool {
        self.background.get()
    }

    /// Sorted by name.
    pub fn packages(&self) -> Vec<Package> {
        self.packages.borrow().clone()
    }

    pub fn phase(&self) -> Phase {
        self.phase.get()
    }

    pub fn progress(&self) -> i32 {
        self.progress.get()
    }

    pub fn can_cancel(&self) -> bool {
        self.can_cancel.get()
    }

    /// In the error state: PackageKit's own text, which may be empty.
    pub fn error(&self) -> String {
        self.error.borrow().clone()
    }

    pub fn changed(&self) -> &Signal {
        &self.changed
    }

    /// After check() or check_in_background(), whether the lists were
    /// fetched and the updates listed.
    pub fn check_finished(&self) -> &Signal<bool> {
        &self.check_finished
    }

    /// An update went through, before the updates are listed again.
    pub fn installed(&self) -> &Signal {
        &self.installed
    }

    /// Follows an update PackageKit is already running, as after this
    /// process restarted in the middle of one; lists the updates the
    /// package lists already know otherwise, without fetching them again.
    pub fn load(&self) {
        let Some(bus) = self.bus.clone() else { return };
        if self.is_busy() {
            return;
        }
        self.stop_background_check();
        self.set_state(State::Checking);
        let weak = self.this.clone();
        let call = bus.call_async(&daemon(), "GetTransactionList", &(), CallOptions::default(), move |reply| {
            let Some(updates) = weak.upgrade() else { return };
            let paths = bus::read::<Vec<OwnedObjectPath>>(&reply).unwrap_or_default();
            updates.find_running_update(paths.into_iter().map(|path| path.as_str().to_owned()).collect());
        });
        *self.lookup_call.borrow_mut() = call;
    }

    /// Fetches the package lists, then lists the updates. Ignored while busy.
    pub fn check(&self, interactive: bool) {
        self.list(true, interactive, false);
    }

    /// Checks without showing it: the state stays until the check went
    /// through, and a failed one changes nothing.
    pub fn check_in_background(&self) {
        self.list(true, false, true);
    }

    /// Downloads and installs every listed update. Ignored unless updates
    /// are available.
    pub fn update(&self, interactive: bool) {
        if self.state.get() != State::Available {
            return;
        }
        self.stop_background_check();
        let ids: Vec<String> = self.packages.borrow().iter().map(|package| package.id.clone()).collect();
        let transaction = Transaction::new(self.bus.clone(), interactive);
        self.follow(transaction.clone());
        transaction.run(Method::UpdatePackages(ONLY_TRUSTED, ids));
    }

    /// Stops an update while can_cancel(); the updates are available again.
    pub fn cancel(&self) {
        if self.state.get() != State::Updating {
            return;
        }
        let transaction = self.transaction.borrow().clone();
        if let Some(transaction) = transaction {
            transaction.cancel();
        }
    }

    fn find_running_update(&self, mut paths: Vec<String>) {
        let Some(bus) = self.bus.clone() else { return };
        if paths.is_empty() {
            self.fetch(false, false);
            return;
        }
        let path = paths.remove(0);
        let target = Target::new(SERVICE, &path, TRANSACTION_INTERFACE);
        let weak = self.this.clone();
        let call = bus.get_all_async(&target, move |result| {
            let Some(updates) = weak.upgrade() else { return };
            let properties = result.unwrap_or_default();
            let installs = bus::property::<u32>(&properties, "Role") == Some(ROLE_UPDATE_PACKAGES)
                && properties
                    .get("TransactionFlags")
                    .is_none_or(|flags| u64::try_from(flags).unwrap_or(0) & ONLY_DOWNLOAD == 0);
            if !installs {
                updates.find_running_update(paths);
                return;
            }
            let followed = Transaction::new(updates.bus.clone(), false);
            updates.follow(followed.clone());
            followed.attach(&path);
        });
        *self.lookup_call.borrow_mut() = call;
    }

    fn follow(&self, transaction: Rc<Transaction>) {
        self.phase.set(Phase::Downloading);
        self.progress.set(-1);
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
        transaction.set_on_finished(move |outcome| {
            let Some(updates) = weak.upgrade() else { return };
            let finished = updates.transaction.borrow_mut().take();
            updates.can_cancel.set(false);
            if outcome.success {
                updates.installed.fire();
                updates.fetch(false, false);
            } else if outcome.cancelled || outcome.error_code == ERROR_NOT_AUTHORIZED {
                // A followed update has no list yet.
                if updates.packages.borrow().is_empty() {
                    updates.fetch(false, false);
                } else {
                    updates.set_state(State::Available);
                }
            } else {
                updates.fail(&outcome.error, false);
            }
            // Dropped on the next turn, outside its own call.
            danphe_base::event_loop::post(move || drop(finished));
        });
        *self.transaction.borrow_mut() = Some(transaction);
        self.set_state(State::Updating);
    }

    fn list(&self, refresh: bool, interactive: bool, background: bool) {
        if self.is_busy() || self.bus.is_none() || (background && self.background.get()) {
            return;
        }
        if background {
            self.background.set(true);
        } else {
            self.stop_background_check();
            self.set_state(State::Checking);
        }
        self.fetch(refresh, interactive);
    }

    fn fetch(&self, refresh: bool, interactive: bool) {
        if !self.background.get() && self.state.get() != State::Checking {
            self.set_state(State::Checking);
        }
        if refresh {
            let transaction = Transaction::new(self.bus.clone(), interactive);
            let weak = self.this.clone();
            transaction.set_on_finished(move |outcome| {
                let Some(updates) = weak.upgrade() else { return };
                let finished = updates.transaction.borrow_mut().take();
                if outcome.success {
                    updates.get_updates(true, interactive);
                } else {
                    updates.fail(&outcome.error, true);
                }
                danphe_base::event_loop::post(move || drop(finished));
            });
            *self.transaction.borrow_mut() = Some(transaction.clone());
            transaction.run(Method::RefreshCache(false));
            return;
        }
        self.get_updates(false, interactive);
    }

    fn get_updates(&self, refresh: bool, interactive: bool) {
        let packages = Rc::new(RefCell::new(Vec::new()));
        let transaction = Transaction::new(self.bus.clone(), interactive);
        let found = packages.clone();
        transaction.set_on_packages(move |list| {
            found.borrow_mut().extend(list.iter().filter(|package| package.info & 0xffff != INFO_BLOCKED).cloned());
        });
        let weak = self.this.clone();
        transaction.set_on_finished(move |outcome| {
            let Some(updates) = weak.upgrade() else { return };
            let finished = updates.transaction.borrow_mut().take();
            if outcome.success {
                updates.set_packages(packages.take(), refresh);
            } else {
                updates.fail(&outcome.error, refresh);
            }
            danphe_base::event_loop::post(move || drop(finished));
        });
        *self.transaction.borrow_mut() = Some(transaction.clone());
        transaction.run(Method::GetUpdates(FILTER_NONE));
    }

    fn stop_background_check(&self) {
        if !self.background.replace(false) {
            return;
        }
        self.transaction.borrow_mut().take();
    }

    fn set_packages(&self, mut packages: Vec<Package>, checked: bool) {
        packages.sort_by_key(Package::name);
        self.background.set(false);
        let empty = packages.is_empty();
        *self.packages.borrow_mut() = packages;
        self.error.borrow_mut().clear();
        self.set_state(if empty { State::UpToDate } else { State::Available });
        if checked {
            self.check_finished.emit(&true);
        }
    }

    fn set_state(&self, state: State) {
        self.state.set(state);
        self.changed.fire();
    }

    fn fail(&self, error: &str, checked: bool) {
        if self.background.get() {
            self.background.set(false);
        } else {
            *self.error.borrow_mut() = error.to_owned();
            self.set_state(State::Error);
        }
        if checked {
            self.check_finished.emit(&false);
        }
    }
}

// PK_STATUS_ENUM_DOWNLOAD.
const STATUS_DOWNLOAD: u32 = 8;
// PK_INFO_ENUM_INSTALLED.
const INFO_INSTALLED: u32 = 1;

#[cfg(target_arch = "x86_64")]
const NATIVE_ARCH: &str = "amd64";
#[cfg(target_arch = "aarch64")]
const NATIVE_ARCH: &str = "arm64";
#[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
const NATIVE_ARCH: &str = "";

// The id is "name;version;arch;repository"; architecture-independent
// packages say "all". An unknown host architecture accepts everything.
fn is_native_id(id: &str) -> bool {
    if NATIVE_ARCH.is_empty() {
        return true;
    }
    let mut fields = id.split(';');
    let (Some(_), Some(_), Some(arch)) = (fields.next(), fields.next(), fields.next()) else { return true };
    arch == NATIVE_ARCH || arch == "all"
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InstallState {
    Idle,
    /// Looking the package up, which may fetch the package lists.
    Looking,
    Downloading,
    Installing,
    Installed,
    /// No package source of this system has it.
    Unavailable,
    Error,
}

/// One package, found by name and installed with what it depends on.
pub struct Installer {
    this: Weak<Installer>,
    bus: Option<Bus>,
    transaction: RefCell<Option<Rc<Transaction>>>,
    name: RefCell<String>,
    state: Cell<InstallState>,
    progress: Cell<i32>,
    installing: Cell<bool>,
    error: RefCell<String>,
    changed: Signal,
}

impl Installer {
    pub fn new(bus: Option<Bus>) -> Rc<Installer> {
        Rc::new_cyclic(|this| Installer {
            this: this.clone(),
            bus,
            transaction: RefCell::new(None),
            name: RefCell::new(String::new()),
            state: Cell::new(InstallState::Idle),
            progress: Cell::new(-1),
            installing: Cell::new(false),
            error: RefCell::new(String::new()),
            changed: Signal::new(),
        })
    }

    pub fn state(&self) -> InstallState {
        self.state.get()
    }

    pub fn is_busy(&self) -> bool {
        matches!(self.state.get(), InstallState::Looking | InstallState::Downloading | InstallState::Installing)
    }

    /// Of the download and the installation as one, never going back: from
    /// 0 to 100, -1 before the download starts.
    pub fn progress(&self) -> i32 {
        self.progress.get()
    }

    pub fn can_cancel(&self) -> bool {
        if !self.installing.get() {
            return self.state.get() == InstallState::Looking;
        }
        self.transaction.borrow().as_ref().is_some_and(|transaction| transaction.can_cancel())
    }

    /// In the error state: PackageKit's own text, which may be empty.
    pub fn error(&self) -> String {
        self.error.borrow().clone()
    }

    pub fn changed(&self) -> &Signal {
        &self.changed
    }

    /// Installs the package; one installed already is Installed at once.
    /// The package lists are fetched once when they do not know the name.
    /// Ignored while busy.
    pub fn install(&self, name: &str) {
        if self.is_busy() {
            return;
        }
        if self.bus.is_none() {
            self.fail("");
            return;
        }
        *self.name.borrow_mut() = name.to_owned();
        self.error.borrow_mut().clear();
        self.progress.set(-1);
        self.installing.set(false);
        self.set_state(InstallState::Looking);
        self.resolve(false);
    }

    /// Stops it while can_cancel(); the state is Idle again, as it is when
    /// the person turns the authorization down.
    pub fn cancel(&self) {
        if !self.installing.get() {
            self.transaction.borrow_mut().take();
            self.set_state(InstallState::Idle);
            return;
        }
        let transaction = self.transaction.borrow().clone();
        if let Some(transaction) = transaction {
            transaction.cancel();
        }
    }

    fn take_finished(&self) {
        let finished = self.transaction.borrow_mut().take();
        danphe_base::event_loop::post(move || drop(finished));
    }

    fn resolve(&self, refreshed: bool) {
        let found = Rc::new(RefCell::new(Vec::<Package>::new()));
        let transaction = Transaction::new(self.bus.clone(), true);
        let collected = found.clone();
        transaction.set_on_packages(move |packages| collected.borrow_mut().extend(packages.iter().cloned()));
        let weak = self.this.clone();
        transaction.set_on_finished(move |outcome| {
            let Some(installer) = weak.upgrade() else { return };
            installer.take_finished();
            if !outcome.success {
                installer.fail(&outcome.error);
                return;
            }
            // A source lists every architecture it carries, whichever this
            // system runs.
            let native: Vec<Package> = found.borrow().iter().filter(|package| is_native_id(&package.id)).cloned().collect();
            if native.iter().any(|package| package.info & 0xffff == INFO_INSTALLED) {
                installer.set_state(InstallState::Installed);
                return;
            }
            if let Some(first) = native.first() {
                installer.install_package(&first.id);
            } else if refreshed {
                installer.set_state(InstallState::Unavailable);
            } else {
                installer.refresh();
            }
        });
        *self.transaction.borrow_mut() = Some(transaction.clone());
        transaction.run(Method::Resolve(FILTER_NONE, vec![self.name.borrow().clone()]));
    }

    fn refresh(&self) {
        let transaction = Transaction::new(self.bus.clone(), true);
        let weak = self.this.clone();
        transaction.set_on_finished(move |outcome| {
            let Some(installer) = weak.upgrade() else { return };
            installer.take_finished();
            if outcome.success {
                installer.resolve(true);
            } else if outcome.error_code == ERROR_NOT_AUTHORIZED {
                installer.set_state(InstallState::Idle);
            } else {
                installer.fail(&outcome.error);
            }
        });
        *self.transaction.borrow_mut() = Some(transaction.clone());
        transaction.run(Method::RefreshCache(false));
    }

    fn install_package(&self, id: &str) {
        let transaction = Transaction::new(self.bus.clone(), true);
        // The transaction's status and percentage go back and forth between
        // its steps, so the state only moves forward and each half of the
        // progress only counts the percentages of its own step.
        let weak = self.this.clone();
        transaction.set_on_changed(move || {
            let Some(installer) = weak.upgrade() else { return };
            let Some(transaction) = installer.transaction.borrow().clone() else { return };
            let downloading = transaction.status() == STATUS_DOWNLOAD;
            if transaction.changes_the_system() {
                installer.state.set(InstallState::Installing);
            } else if downloading && installer.state.get() == InstallState::Looking {
                installer.state.set(InstallState::Downloading);
            }
            let percentage = transaction.percentage();
            if percentage >= 0 && installer.state.get() == InstallState::Installing {
                installer.progress.set(installer.progress.get().max(50 + percentage / 2));
            } else if percentage >= 0 && downloading && installer.state.get() == InstallState::Downloading {
                installer.progress.set(installer.progress.get().max(percentage / 2));
            }
            installer.changed.fire();
        });
        let weak = self.this.clone();
        transaction.set_on_finished(move |outcome| {
            let Some(installer) = weak.upgrade() else { return };
            installer.take_finished();
            installer.installing.set(false);
            if outcome.success {
                installer.set_state(InstallState::Installed);
            } else if outcome.cancelled || outcome.error_code == ERROR_NOT_AUTHORIZED {
                installer.set_state(InstallState::Idle);
            } else {
                installer.fail(&outcome.error);
            }
        });
        *self.transaction.borrow_mut() = Some(transaction.clone());
        self.installing.set(true);
        self.changed.fire();
        transaction.run(Method::InstallPackages(ONLY_TRUSTED, vec![id.to_owned()]));
    }

    fn set_state(&self, state: InstallState) {
        self.state.set(state);
        self.changed.fire();
    }

    fn fail(&self, error: &str) {
        *self.error.borrow_mut() = error.to_owned();
        self.set_state(InstallState::Error);
    }
}
