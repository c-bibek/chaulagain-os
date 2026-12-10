// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! One PackageKit transaction: created on the daemon, given its hints, then
//! one method run on it; or one already running there, followed from now
//! on. The getters never block.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use zbus::zvariant::OwnedObjectPath;

use super::{PATH, SERVICE, TRANSACTION_INTERFACE};
use crate::bus::{self, Bus, CallOptions, Match, PendingCall, Proxy, Target};
use crate::variant::{self, Arguments, VariantMap};

// PK_EXIT_ENUM_SUCCESS and PK_EXIT_ENUM_CANCELLED.
const EXIT_SUCCESS: u32 = 1;
const EXIT_CANCELLED: u32 = 3;
// PK_STATUS_ENUM_UNKNOWN and PK_STATUS_ENUM_WAITING_FOR_AUTH.
const STATUS_UNKNOWN: u32 = 0;
const STATUS_WAITING_FOR_AUTH: u32 = 31;
// The Percentage property's value while the progress is unknown.
const PERCENTAGE_UNKNOWN: u32 = 101;

/// PK_ERROR_ENUM_NOT_AUTHORIZED: polkit refused, or the user dismissed its
/// password prompt.
pub const ERROR_NOT_AUTHORIZED: u32 = 48;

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
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TransactionResult {
    pub success: bool,
    /// Stopped by cancel().
    pub cancelled: bool,
    /// From the ErrorCode signal, or the refused call's D-Bus error; empty
    /// on success.
    pub error: String,
    /// The ErrorCode signal's PK_ERROR_ENUM; 0 without one.
    pub error_code: u32,
}

pub struct Transaction {
    this: Weak<Transaction>,
    bus: Option<Bus>,
    interactive: bool,
    method: RefCell<String>,
    arguments: RefCell<Arguments>,
    transaction: RefCell<Proxy>,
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
    on_finished: RefCell<Option<Box<dyn FnOnce(&TransactionResult)>>>,
}

impl Transaction {
    /// An interactive transaction may ask the user to authorize it through
    /// the session's polkit agent; any other is refused instead, and runs
    /// with background priority.
    pub fn new(bus: Option<&Bus>, interactive: bool) -> Rc<Transaction> {
        Rc::new_cyclic(|this| Transaction {
            this: this.clone(),
            bus: bus.cloned(),
            interactive,
            method: RefCell::new(String::new()),
            arguments: RefCell::new(Vec::new()),
            transaction: RefCell::new(Proxy::default()),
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

    /// The packages a method reports.
    pub fn set_on_packages(&self, callback: impl Fn(&[Package]) + 'static) {
        *self.on_packages.borrow_mut() = Some(Rc::new(callback));
    }

    /// The percentage, the status or whether it can be cancelled changed.
    pub fn set_on_changed(&self, callback: impl Fn() + 'static) {
        *self.on_changed.borrow_mut() = Some(Rc::new(callback));
    }

    /// The last call; it may drop the transaction.
    pub fn set_on_finished(&self, callback: impl FnOnce(&TransactionResult) + 'static) {
        *self.on_finished.borrow_mut() = Some(Box::new(callback));
    }

    /// Runs one method of org.freedesktop.PackageKit.Transaction, once,
    /// with arguments of their own D-Bus types.
    pub fn run(&self, method: &str, arguments: Arguments) {
        *self.method.borrow_mut() = method.to_owned();
        *self.arguments.borrow_mut() = arguments;
        let Some(bus) = self.bus.clone() else {
            self.finish(TransactionResult::default());
            return;
        };
        let weak = self.this.clone();
        let target = Target::new(SERVICE, PATH, SERVICE);
        let call = bus.call_async(&target, "CreateTransaction", &(), CallOptions::default(), move |reply| {
            let Some(transaction) = weak.upgrade() else { return };
            match bus::value::<OwnedObjectPath>(&reply, 0) {
                Some(path) => transaction.start(path.as_str()),
                None => {
                    let error = bus::error_of_reply(&reply).message;
                    transaction.finish(TransactionResult { error, ..TransactionResult::default() });
                }
            }
        });
        *self.create_call.borrow_mut() = call;
    }

    /// Follows the transaction at `path` instead, whoever started it.
    pub fn attach(&self, path: &str) {
        self.attached.set(true);
        if self.bus.is_none() {
            self.finish(TransactionResult::default());
            return;
        }
        self.start(path);
        let weak = self.this.clone();
        let call = self.transaction.borrow().get_all_async(move |reply| {
            let Some(transaction) = weak.upgrade() else { return };
            match reply {
                // Gone already: it finished before we listened, and how is unknown.
                Err(_) => transaction.finish(TransactionResult { cancelled: true, ..TransactionResult::default() }),
                Ok(properties) => transaction.update(&properties),
            }
        });
        *self.properties_call.borrow_mut() = call;
    }

    fn start(&self, path: &str) {
        let proxy = Proxy::new(self.bus.as_ref(), SERVICE, path, TRANSACTION_INTERFACE);
        *self.transaction.borrow_mut() = proxy.clone();

        let mut matches = Vec::new();
        // PackageKit 1.3 sends the results in one Packages signal; older
        // versions send a Package signal for each.
        let weak = self.this.clone();
        matches.push(proxy.on_signal("Packages", move |message| {
            let Some(transaction) = weak.upgrade() else { return };
            let Some(entries) = variant::argument::<Vec<(u32, String, String)>>(message, 0) else { return };
            let callback = transaction.on_packages.borrow().clone();
            if let Some(callback) = callback {
                let packages: Vec<Package> =
                    entries.into_iter().map(|(info, id, summary)| Package { id, summary, info }).collect();
                callback(&packages);
            }
        }));
        let weak = self.this.clone();
        matches.push(proxy.on_signal("Package", move |message| {
            let Some(transaction) = weak.upgrade() else { return };
            let arguments = variant::arguments(message);
            let info = arguments.first().and_then(|v| variant::get::<u32>(v));
            let id = arguments.get(1).and_then(|v| variant::get::<String>(v));
            let summary = arguments.get(2).and_then(|v| variant::get::<String>(v));
            let (Some(info), Some(id), Some(summary)) = (info, id, summary) else { return };
            let callback = transaction.on_packages.borrow().clone();
            if let Some(callback) = callback {
                callback(&[Package { id, summary, info }]);
            }
        }));
        let weak = self.this.clone();
        matches.push(proxy.on_signal("ErrorCode", move |message| {
            let Some(transaction) = weak.upgrade() else { return };
            let arguments = variant::arguments(message);
            let code = arguments.first().and_then(|v| variant::get::<u32>(v));
            let details = arguments.get(1).and_then(|v| variant::get::<String>(v));
            if let (Some(code), Some(details)) = (code, details) {
                transaction.error_code.set(code);
                *transaction.error.borrow_mut() = details;
            }
        }));
        let weak = self.this.clone();
        matches.push(proxy.on_signal("Finished", move |message| {
            let Some(transaction) = weak.upgrade() else { return };
            let exit = variant::argument::<u32>(message, 0).unwrap_or(0);
            let success = exit == EXIT_SUCCESS;
            let cancelled = exit == EXIT_CANCELLED;
            if success || cancelled {
                transaction.finish(TransactionResult { success, cancelled, ..TransactionResult::default() });
            } else {
                let error = transaction.error.borrow().clone();
                transaction.finish(TransactionResult { error, error_code: transaction.error_code.get(), ..TransactionResult::default() });
            }
        }));
        let weak = self.this.clone();
        matches.push(proxy.on_properties_changed(move |changed, _| {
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
        let path = path.to_owned();
        let call = proxy.call_async("SetHints", &(hints,), move |_| {
            if let Some(transaction) = weak.upgrade() {
                transaction.run_method(&path);
            }
        });
        *self.hints_call.borrow_mut() = call;
    }

    fn run_method(&self, path: &str) {
        if self.cancelled.get() {
            self.finish(TransactionResult { cancelled: true, ..TransactionResult::default() });
            return;
        }
        let Some(bus) = self.bus.clone() else { return };
        let target = Target::new(SERVICE, path, TRANSACTION_INTERFACE);
        let options = CallOptions { interactive: self.interactive, ..CallOptions::default() };
        let weak = self.this.clone();
        let method = self.method.borrow().clone();
        let arguments = self.arguments.borrow().clone();
        let call = bus.call_arguments_async(&target, &method, &arguments, options, move |reply| {
            if let (Some(transaction), Err(error)) = (weak.upgrade(), reply) {
                transaction.finish(TransactionResult { error: error.message, ..TransactionResult::default() });
            }
        });
        self.run_started.set(true);
        *self.run_call.borrow_mut() = call;
    }

    fn update(&self, properties: &VariantMap) {
        let mut changed = false;
        if let Some(value) = properties.get("Percentage") {
            let value = variant::value_or(value, 0u32);
            let percentage = if value >= PERCENTAGE_UNKNOWN { -1 } else { value as i32 };
            changed |= self.percentage.replace(percentage) != percentage;
        }
        if let Some(value) = properties.get("Status") {
            let status = variant::value_or(value, 0u32);
            changed |= self.status.replace(status) != status;
        }
        if let Some(value) = properties.get("AllowCancel") {
            let can_cancel = variant::value_or(value, false);
            changed |= self.can_cancel.replace(can_cancel) != can_cancel;
        }
        if changed {
            let callback = self.on_changed.borrow().clone();
            if let Some(callback) = callback {
                callback();
            }
        }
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
        self.cancelled.set(true);
        let weak = self.this.clone();
        let call = self.transaction.borrow().call_async("Cancel", &(), move |reply| {
            if let (Some(transaction), true) = (weak.upgrade(), reply.is_err()) {
                transaction.cancelled.set(false);
            }
        });
        *self.cancel_call.borrow_mut() = call;
    }

    fn finish(&self, result: TransactionResult) {
        if self.finished.replace(true) {
            return;
        }
        self.matches.borrow_mut().clear();
        // Taken out, so the transaction may be dropped while it runs.
        let done = self.on_finished.borrow_mut().take();
        if let Some(done) = done {
            done(&result);
        }
    }
}
