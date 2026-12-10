// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The system's side of the Applications folder's packages: dpkg tells which
//! package installed what and what Danphe ships, PackageKit removes and
//! installs, asking for an administrator's password, and AppRuntime knows
//! what is open. Each call blocks, on a loop of its own, as the operations'
//! threads run them.

use std::cell::{Cell, RefCell};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use danphe_base::EventLoop;
use danphe_base::process::Process;
use danphe_base::timer::Timer;
use zbus::zvariant::OwnedValue;

use super::operation_context::OperationContext;
use super::packaged_applications::{Backend, Outcome, PackageDetails, owner_from_search, package_names};
use super::path_utils::canonical_path;
use crate::bus::{self, Bus, BusKind, CallOptions, Target};
use crate::packagekit::{ERROR_NOT_AUTHORIZED, Installer, InstallerState, Package, Transaction, TransactionResult};
use crate::variant;

// PackageKit's enumerations, as libpackagekit-glib2 1.3 numbers them. Its
// bitfields hold 1 << the enumeration's value.
const FILTER_INSTALLED: u64 = 1 << 2;
const NO_FLAGS: u64 = 0;
const SIMULATE: u64 = 1 << 2;
const INFO_INSTALLED: u32 = 1;
const STATUS_WAITING_FOR_AUTH: u32 = 31;
const ERROR_DEPENDENCIES: u32 = 13;
const ERROR_CANNOT_REMOVE_SYSTEM_PACKAGE: u32 = 20;

// The package Danphe is installed by; what it depends on or recommends comes
// with Danphe.
const DESKTOP_PACKAGE: &str = "danphe-desktop";
const RUNTIME: &str = "org.danphe.AppRuntime";
const RUNTIME_PATH: &str = "/AppRuntime";

fn log(warning: bool, message: std::fmt::Arguments<'_>) {
    danphe_base::log::write("danphe.files.applications", warning, message);
}

#[cfg(target_arch = "x86_64")]
const NATIVE_ARCHITECTURE: &str = "amd64";
#[cfg(target_arch = "aarch64")]
const NATIVE_ARCHITECTURE: &str = "arm64";
#[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
const NATIVE_ARCHITECTURE: &str = "";

// "name;version;arch;repository": a package of this system's architecture or
// of none. An unknown host architecture takes any.
fn is_native(package: &Package) -> bool {
    let fields: Vec<&str> = package.id.splitn(4, ';').collect();
    if NATIVE_ARCHITECTURE.is_empty() || fields.len() < 3 {
        return true;
    }
    fields[2] == NATIVE_ARCHITECTURE || fields[2] == "all"
}

fn is_cancelled(ctx: &OperationContext) -> bool {
    ctx.is_canceled()
}

// What dpkg-query printed; nothing when it failed, as for a package it does
// not know.
fn dpkg_query(arguments: &[&str]) -> Option<String> {
    let event_loop = EventLoop::new().ok()?;
    let process = Process::with_loop(&event_loop);
    let exit_code = Rc::new(Cell::new(-1));
    {
        let exit_code = exit_code.clone();
        process.set_on_finished(move |code, crashed| exit_code.set(if crashed { -1 } else { code }));
    }
    if !process.start("dpkg-query", arguments) {
        return None;
    }
    if !process.wait_for_finished(Duration::from_secs(30)) {
        process.kill();
        return None;
    }
    if exit_code.get() != 0 {
        return None;
    }
    Some(String::from_utf8_lossy(&process.standard_output()).into_owned())
}

struct SystemBackend;

impl SystemBackend {
    fn failure(result: &TransactionResult) -> Outcome {
        if result.cancelled || result.error_code == ERROR_NOT_AUTHORIZED {
            return Outcome::Cancelled;
        }
        log(true, format_args!("PackageKit: {}", result.error));
        Outcome::Failed
    }

    // Runs one method of a transaction to its end, collecting the packages
    // it lists. A cancelled operation stops it, but not while PackageKit
    // waits for the password or has started changing the system.
    fn run(event_loop: &EventLoop, bus: &Bus, ctx: &OperationContext, method: &str, arguments: Vec<OwnedValue>, packages: Option<Rc<RefCell<Vec<Package>>>>) -> TransactionResult {
        let transaction = Transaction::new(Some(bus), true);
        let result: Rc<RefCell<Option<TransactionResult>>> = Rc::new(RefCell::new(None));
        if let Some(packages) = packages {
            transaction.set_on_packages(move |listed| packages.borrow_mut().extend_from_slice(listed));
        }
        {
            let result = result.clone();
            transaction.set_on_finished(move |finished| *result.borrow_mut() = Some(finished.clone()));
        }
        let poll = Timer::with_loop(event_loop);
        {
            let weak = Rc::downgrade(&transaction);
            let cancellation = ctx.cancellation();
            poll.set_on_timeout(move || {
                let Some(transaction) = weak.upgrade() else { return };
                if cancellation.is_canceled()
                    && transaction.can_cancel()
                    && transaction.status() != STATUS_WAITING_FOR_AUTH
                    && !transaction.changes_the_system()
                {
                    transaction.cancel();
                }
            });
        }
        poll.start_with(Duration::from_millis(200));
        transaction.run(method, arguments);
        while result.borrow().is_none() {
            event_loop.turn(None);
        }
        let outcome = result.borrow_mut().take().unwrap_or_default();
        outcome
    }
}

impl Backend for SystemBackend {
    fn owner(&self, path: &Path) -> String {
        // dpkg knows the entry by the path it installed it at, which a link
        // in an entry directory is not.
        let path = path.as_os_str().as_bytes().to_vec();
        for candidate in [path.clone(), canonical_path(&path)] {
            if candidate.is_empty() {
                continue;
            }
            let candidate = String::from_utf8_lossy(&candidate).into_owned();
            if let Some(output) = dpkg_query(&["-S", &candidate]) {
                let package = owner_from_search(&output, &candidate);
                if !package.is_empty() {
                    return package;
                }
            }
        }
        String::new()
    }

    fn is_built_in(&self, package: &str) -> bool {
        // Removing it would take Danphe with it.
        if package == DESKTOP_PACKAGE {
            return true;
        }
        if let Some(own) = dpkg_query(&["-W", "-f=${Essential}\\n${Priority}\\n", package]) {
            let fields: Vec<&str> = own.split('\n').collect();
            if fields.len() >= 2 && (fields[0] == "yes" || fields[1] == "required" || fields[1] == "important") {
                return true;
            }
        }
        // Without Danphe's own list, nothing counts as removable.
        let Some(shipped) = dpkg_query(&["-W", "-f=${Depends}\\n${Pre-Depends}\\n${Recommends}\\n", DESKTOP_PACKAGE]) else {
            return true;
        };
        package_names(&shipped).iter().any(|name| name == package)
    }

    fn is_running(&self, id: &str) -> bool {
        // Without the session's runtime nothing is known to be open, and
        // nothing stops the removal.
        let Ok(event_loop) = EventLoop::new() else { return false };
        let Some(connection) = Bus::open(BusKind::Session) else { return false };
        let reply = connection.call(
            &Target::new(RUNTIME, RUNTIME_PATH, RUNTIME),
            "isRunning",
            &(id,),
            CallOptions::with_timeout(Duration::from_secs(5)),
        );
        drop(connection);
        drop(event_loop);
        bus::value::<bool>(&reply, 0).unwrap_or(false)
    }

    fn details(&self, package: &str) -> PackageDetails {
        let mut details = PackageDetails::default();
        let Some(output) = dpkg_query(&["-W", "-f=${Version}\\t${Installed-Size}\\n", package]) else { return details };
        let line = output.split('\n').next().unwrap_or("");
        let fields: Vec<&str> = line.split('\t').collect();
        details.version = danphe_base::strings::trimmed(fields[0]).to_owned();
        if fields.len() > 1 {
            details.installed_size = danphe_base::strings::to_number::<u64>(fields[1], 10).unwrap_or(0);
        }
        details
    }

    // As the App Store removes one: PackageKit's APT backend takes what
    // depends on a package along whatever allow_deps says, so a simulation
    // finds that out first, and the removal only runs when nothing else
    // would go.
    fn remove(&self, package: &str, ctx: &mut OperationContext) -> Outcome {
        let Ok(event_loop) = EventLoop::new() else { return Outcome::Failed };
        let Some(connection) = Bus::open(BusKind::System) else { return Outcome::Failed };

        let found = Rc::new(RefCell::new(Vec::new()));
        let result = Self::run(
            &event_loop,
            &connection,
            ctx,
            "Resolve",
            vec![OwnedValue::from(FILTER_INSTALLED), variant::string_list(&[package.to_owned()])],
            Some(found.clone()),
        );
        if !result.success {
            return Self::failure(&result);
        }
        let installed = found
            .borrow()
            .iter()
            .find(|p| is_native(p) && p.name() == package && (p.info & 0xffff) == INFO_INSTALLED)
            .map(|p| p.id.clone());
        let Some(id) = installed else { return Outcome::Failed };

        let going = Rc::new(RefCell::new(Vec::new()));
        let arguments = || vec![variant::string_list(&[id.clone()]), OwnedValue::from(false), OwnedValue::from(false)];
        let mut simulated = vec![OwnedValue::from(SIMULATE)];
        simulated.extend(arguments());
        let result = Self::run(&event_loop, &connection, ctx, "RemovePackages", simulated, Some(going.clone()));
        if !result.success {
            return Self::failure(&result);
        }
        if going.borrow().iter().any(|p| p.name() != package) {
            log(false, format_args!("Not removing {package} as other packages would go with it"));
            return Outcome::NeededByOthers;
        }

        if is_cancelled(ctx) {
            return Outcome::Cancelled;
        }
        let mut real = vec![OwnedValue::from(NO_FLAGS)];
        real.extend(arguments());
        let result = Self::run(&event_loop, &connection, ctx, "RemovePackages", real, None);
        if result.success {
            return Outcome::Done;
        }
        if result.error_code == ERROR_DEPENDENCIES || result.error_code == ERROR_CANNOT_REMOVE_SYSTEM_PACKAGE {
            return Outcome::NeededByOthers;
        }
        Self::failure(&result)
    }

    // As the App Store installs one: from a trusted source only, the
    // package lists fetched once when they do not know it.
    fn install(&self, package: &str, ctx: &mut OperationContext) -> Outcome {
        let Ok(event_loop) = EventLoop::new() else { return Outcome::Failed };
        let Some(connection) = Bus::open(BusKind::System) else { return Outcome::Failed };

        let installer = Installer::with_bus(Some(&connection));
        let started = Rc::new(std::cell::Cell::new(false));
        let outcome: Rc<std::cell::Cell<Option<Outcome>>> = Rc::new(std::cell::Cell::new(None));
        let _changed = {
            let (weak, started, outcome, package) = (Rc::downgrade(&installer), started.clone(), outcome.clone(), package.to_owned());
            installer.changed.connect(move |_| {
                let Some(installer) = weak.upgrade() else { return };
                match installer.state() {
                    InstallerState::Installed => outcome.set(Some(Outcome::Done)),
                    // As the user turning the password down leaves it.
                    InstallerState::Idle => {
                        if started.get() {
                            outcome.set(Some(Outcome::Cancelled));
                        }
                    }
                    InstallerState::Unavailable | InstallerState::Error => {
                        log(true, format_args!("Cannot install {package} {}", installer.error()));
                        outcome.set(Some(Outcome::Failed));
                    }
                    _ => {}
                }
            })
        };

        // Only the download can be stopped from here: looking the package up
        // covers the password prompt, and PackageKit does not take a cancel
        // while it is open.
        let poll = Timer::with_loop(&event_loop);
        {
            let weak = Rc::downgrade(&installer);
            let cancellation = ctx.cancellation();
            poll.set_on_timeout(move || {
                let Some(installer) = weak.upgrade() else { return };
                if cancellation.is_canceled() && installer.state() == InstallerState::Downloading && installer.can_cancel() {
                    installer.cancel();
                }
            });
        }
        poll.start_with(Duration::from_millis(200));

        started.set(true);
        installer.install(package);
        while outcome.get().is_none() {
            event_loop.turn(None);
        }
        outcome.get().unwrap_or(Outcome::Failed)
    }
}

/// dpkg, PackageKit and the session's AppRuntime.
pub fn system_backend() -> Arc<dyn Backend> {
    Arc::new(SystemBackend)
}
