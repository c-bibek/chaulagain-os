// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! One package, found by name and installed with what it depends on
//! through PackageKit. The getters never block.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use danphe_base::Signal;
use zbus::zvariant::OwnedValue;

use super::transaction::{ERROR_NOT_AUTHORIZED, Package, Transaction};
use crate::bus::Bus;
use crate::variant;

// PackageKit's bitfields hold 1 << the enum value: PK_FILTER_ENUM_NONE and
// PK_TRANSACTION_FLAG_ENUM_ONLY_TRUSTED.
const FILTER_NONE: u64 = 1 << 1;
const ONLY_TRUSTED: u64 = 1 << 1;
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
pub(crate) fn is_native_id(id: &str) -> bool {
    if NATIVE_ARCH.is_empty() {
        return true;
    }
    let mut fields = id.splitn(4, ';');
    let (Some(_), Some(_), Some(arch)) = (fields.next(), fields.next(), fields.next()) else { return true };
    arch == NATIVE_ARCH || arch == "all"
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum InstallerState {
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

pub struct Installer {
    this: Weak<Installer>,
    bus: Option<Bus>,
    transaction: RefCell<Option<Rc<Transaction>>>,
    name: RefCell<String>,
    state: Cell<InstallerState>,
    progress: Cell<i32>,
    installing: Cell<bool>,
    error: RefCell<String>,

    pub changed: Signal<()>,
}

impl Installer {
    /// On the system bus.
    pub fn new() -> Rc<Installer> {
        Self::with_bus(Bus::system().as_ref())
    }

    pub fn with_bus(bus: Option<&Bus>) -> Rc<Installer> {
        Rc::new_cyclic(|this| Installer {
            this: this.clone(),
            bus: bus.cloned(),
            transaction: RefCell::new(None),
            name: RefCell::new(String::new()),
            state: Cell::new(InstallerState::Idle),
            progress: Cell::new(-1),
            installing: Cell::new(false),
            error: RefCell::new(String::new()),
            changed: Signal::new(),
        })
    }

    pub fn state(&self) -> InstallerState {
        self.state.get()
    }

    pub fn is_busy(&self) -> bool {
        matches!(self.state.get(), InstallerState::Looking | InstallerState::Downloading | InstallerState::Installing)
    }

    /// Of the download and the installation as one, never going back: from
    /// 0 to 100, -1 before the download starts.
    pub fn progress(&self) -> i32 {
        self.progress.get()
    }

    /// Whether cancel() can still stop it.
    pub fn can_cancel(&self) -> bool {
        if !self.installing.get() {
            return self.state.get() == InstallerState::Looking;
        }
        self.transaction.borrow().as_ref().is_some_and(|transaction| transaction.can_cancel())
    }

    /// In the Error state: PackageKit's own text, which may be empty.
    pub fn error(&self) -> String {
        self.error.borrow().clone()
    }

    /// Installs the package; one already installed is Installed at once.
    /// The package lists are fetched once when they do not know the name,
    /// as those of a source added since the last fetch. Ignored while busy.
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
        self.set_state(InstallerState::Looking);
        self.resolve(false);
    }

    /// Stops it while can_cancel(); the state is Idle again, as it is when
    /// the user turns the authorization down.
    pub fn cancel(&self) {
        if !self.installing.get() {
            self.transaction.borrow_mut().take();
            self.set_state(InstallerState::Idle);
            return;
        }
        let transaction = self.transaction.borrow().clone();
        if let Some(transaction) = transaction {
            transaction.cancel();
        }
    }

    fn take_transaction(&self) -> Option<Rc<Transaction>> {
        self.transaction.borrow_mut().take()
    }

    fn resolve(&self, refreshed: bool) {
        let found: Rc<RefCell<Vec<Package>>> = Rc::new(RefCell::new(Vec::new()));
        let transaction = Transaction::new(self.bus.as_ref(), true);
        let collect = found.clone();
        transaction.set_on_packages(move |packages| collect.borrow_mut().extend_from_slice(packages));
        let weak = self.this.clone();
        transaction.set_on_finished(move |result| {
            let Some(installer) = weak.upgrade() else { return };
            let _finished = installer.take_transaction();
            if !result.success {
                installer.fail(&result.error);
                return;
            }
            // A source lists every architecture it carries, whichever this
            // system runs.
            let native: Vec<Package> = found.borrow().iter().filter(|package| is_native_id(&package.id)).cloned().collect();
            if native.iter().any(|package| package.info & 0xffff == INFO_INSTALLED) {
                installer.set_state(InstallerState::Installed);
                return;
            }
            if let Some(first) = native.first() {
                installer.install_package(&first.id);
            } else if refreshed {
                installer.set_state(InstallerState::Unavailable);
            } else {
                installer.refresh();
            }
        });
        *self.transaction.borrow_mut() = Some(transaction.clone());
        let name = self.name.borrow().clone();
        transaction.run("Resolve", vec![OwnedValue::from(FILTER_NONE), variant::string_list(&[name])]);
    }

    fn refresh(&self) {
        let transaction = Transaction::new(self.bus.as_ref(), true);
        let weak = self.this.clone();
        transaction.set_on_finished(move |result| {
            let Some(installer) = weak.upgrade() else { return };
            let _finished = installer.take_transaction();
            if result.success {
                installer.resolve(true);
            } else if result.error_code == ERROR_NOT_AUTHORIZED {
                installer.set_state(InstallerState::Idle);
            } else {
                installer.fail(&result.error);
            }
        });
        *self.transaction.borrow_mut() = Some(transaction.clone());
        transaction.run("RefreshCache", vec![OwnedValue::from(false)]);
    }

    fn install_package(&self, id: &str) {
        let transaction = Transaction::new(self.bus.as_ref(), true);
        // The transaction's status and percentage go back and forth between
        // its steps, so the state only moves forward and each half of the
        // progress only counts the percentages of its own step.
        let weak = self.this.clone();
        transaction.set_on_changed(move || {
            let Some(installer) = weak.upgrade() else { return };
            let Some(transaction) = installer.transaction.borrow().clone() else { return };
            let downloading = transaction.status() == STATUS_DOWNLOAD;
            if transaction.changes_the_system() {
                installer.state.set(InstallerState::Installing);
            } else if downloading && installer.state.get() == InstallerState::Looking {
                installer.state.set(InstallerState::Downloading);
            }
            let percentage = transaction.percentage();
            if percentage >= 0 && installer.state.get() == InstallerState::Installing {
                installer.progress.set(installer.progress.get().max(50 + percentage / 2));
            } else if percentage >= 0 && downloading && installer.state.get() == InstallerState::Downloading {
                installer.progress.set(installer.progress.get().max(percentage / 2));
            }
            installer.changed.fire();
        });
        let weak = self.this.clone();
        transaction.set_on_finished(move |result| {
            let Some(installer) = weak.upgrade() else { return };
            let _finished = installer.take_transaction();
            installer.installing.set(false);
            if result.success {
                installer.set_state(InstallerState::Installed);
            } else if result.cancelled || result.error_code == ERROR_NOT_AUTHORIZED {
                installer.set_state(InstallerState::Idle);
            } else {
                installer.fail(&result.error);
            }
        });
        *self.transaction.borrow_mut() = Some(transaction.clone());
        self.installing.set(true);
        self.changed.fire();
        transaction.run("InstallPackages", vec![OwnedValue::from(ONLY_TRUSTED), variant::string_list(&[id.to_owned()])]);
    }

    fn set_state(&self, state: InstallerState) {
        self.state.set(state);
        self.changed.fire();
    }

    fn fail(&self, error: &str) {
        *self.error.borrow_mut() = error.to_owned();
        self.set_state(InstallerState::Error);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_ids_are_this_architecture_or_all() {
        assert!(is_native_id("hello;1.0;all;debian"));
        assert!(is_native_id("hello"));
        assert!(is_native_id("hello;1.0"));
        if NATIVE_ARCH == "amd64" {
            assert!(is_native_id("hello;1.0;amd64;debian"));
            assert!(!is_native_id("hello;1.0;i386;debian"));
            assert!(is_native_id("hello;1.0;amd64"));
        }
    }
}
