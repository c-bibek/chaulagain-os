// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! System updates through PackageKit, installed while the session runs:
//! checked once a day and announced when there are some, installed from
//! Settings, which reads and drives them through
//! org.danphe.Services.SoftwareUpdate. After an install it suggests a
//! restart until the next boot. Without PackageKit it does nothing.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::{Rc, Weak};
use std::time::Duration;

use danphe_base::Subscription;
use danphe_base::i18n::{tr, trn};
use zbus::zvariant::Value;
use zbus::{fdo, interface};

use crate::bus::{Bus, Target};
use crate::notification::Notification;
use crate::packagekit::{Availability, Phase, State, Updates};
use crate::served::Part;
use crate::settings::Settings;
use crate::timer::Timer;

pub const PATH: &str = "/org/danphe/Services/SoftwareUpdate";
pub const INTERFACE: &str = "org.danphe.Services.SoftwareUpdate";
const LAST_CHECK_KEY: &str = "SoftwareUpdate/LastCheck";
const RESTART_BOOT_KEY: &str = "SoftwareUpdate/RestartBoot";
const CHECK_AGE: i64 = 24 * 60 * 60;
// The first check waits for the session to settle.
const FIRST_CHECK_DELAY: Duration = Duration::from_secs(2 * 60);
const CHECK_INTERVAL: Duration = Duration::from_secs(60 * 60);

fn current_boot_id() -> String {
    std::fs::read_to_string("/proc/sys/kernel/random/boot_id")
        .ok()
        .and_then(|text| text.split_whitespace().next().map(str::to_owned))
        .unwrap_or_default()
}

fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

pub struct SoftwareUpdate {
    this: Weak<SoftwareUpdate>,
    system: Option<Bus>,
    session: Option<Bus>,
    settings: Settings,
    availability: RefCell<Option<Availability>>,
    updates: RefCell<Option<Rc<Updates>>>,
    published: Cell<bool>,
    updates_notification: Notification,
    installed_notification: Notification,
    subscriptions: RefCell<Vec<Subscription>>,
    timer: Timer,
    background_check: Cell<bool>,
    // The list goes out with a change of state only, not with every step of
    // an update.
    announced_state: RefCell<String>,
    open_settings: RefCell<Rc<dyn Fn()>>,
    boot_id: RefCell<Rc<dyn Fn() -> String>>,
}

impl SoftwareUpdate {
    /// PackageKit on `system`; the object, the notifications and the
    /// restart on `session`. `settings` keeps the time of the last check and
    /// the boot that installed updates.
    pub fn new(system: Option<Bus>, session: Option<Bus>, settings: Settings) -> Rc<SoftwareUpdate> {
        let update = Rc::new_cyclic(|this| SoftwareUpdate {
            this: this.clone(),
            system,
            session: session.clone(),
            settings,
            availability: RefCell::new(None),
            updates: RefCell::new(None),
            published: Cell::new(false),
            updates_notification: Notification::new(session.clone()),
            installed_notification: Notification::new(session),
            subscriptions: RefCell::new(Vec::new()),
            timer: Timer::new(),
            background_check: Cell::new(false),
            announced_state: RefCell::new(String::new()),
            open_settings: RefCell::new(Rc::new(|| {
                let environment = danphe_core_common::process_environment();
                danphe_core_common::detached_process::start_detached(
                    &["danphe-settings", "-m", "softwareupdate"],
                    "",
                    &environment,
                );
            })),
            boot_id: RefCell::new(Rc::new(current_boot_id)),
        });
        update.setup_notification(&update.updates_notification);
        update.setup_notification(&update.installed_notification);
        update.timer.set_single_shot(true);
        let weak = update.this.clone();
        update.timer.set_callback(move || {
            let Some(update) = weak.upgrade() else { return };
            if update.updates.borrow().is_some() {
                update.check_if_due();
            } else {
                update.find_package_kit();
            }
            update.timer.start_with(CHECK_INTERVAL);
        });
        update.find_package_kit();
        update
    }

    /// Opens Settings on the page, for a click on a notification; a test
    /// sets its own.
    pub fn set_open_settings(&self, open: impl Fn() + 'static) {
        *self.open_settings.borrow_mut() = Rc::new(open);
    }

    /// This boot's id; a test sets its own.
    pub fn set_boot_id(&self, boot_id: impl Fn() -> String + 'static) {
        *self.boot_id.borrow_mut() = Rc::new(boot_id);
    }

    /// Says what changes on the session bus from now on; its object is
    /// served there.
    pub fn set_published(&self, published: bool) {
        self.published.set(published && self.session.is_some());
    }

    fn updates(&self) -> Option<Rc<Updates>> {
        self.updates.borrow().clone()
    }

    /// Checks in the background once a day has passed since the last check
    /// that went through; the service asks every hour.
    pub fn check_if_due(&self) {
        let Some(updates) = self.updates() else { return };
        if updates.is_busy() || updates.is_checking_in_background() {
            return;
        }
        let last_check = self.settings.int_value(LAST_CHECK_KEY, 0);
        if now() - last_check < CHECK_AGE {
            return;
        }
        self.background_check.set(true);
        updates.check_in_background();
    }

    // PackageKit can be installed while the session runs, so a missing one
    // is looked for again on every check.
    fn find_package_kit(&self) {
        let weak = self.this.clone();
        let availability = Availability::new(self.system.clone(), move |available| {
            let Some(update) = weak.upgrade() else { return };
            if available && update.updates.borrow().is_none() {
                update.start();
            } else if !available {
                info!("PackageKit is not available; software updates are off");
                if !update.timer.is_active() {
                    update.timer.start_with(CHECK_INTERVAL);
                }
            }
        });
        *self.availability.borrow_mut() = Some(availability);
    }

    fn start(&self) {
        let updates = Updates::new(self.system.clone());
        let weak = self.this.clone();
        let changed = updates.changed().connect(move |_| {
            if let Some(update) = weak.upgrade() {
                update.updates_changed();
            }
        });
        let weak = self.this.clone();
        let finished = updates.check_finished().connect(move |success| {
            if let Some(update) = weak.upgrade() {
                update.check_finished(*success);
            }
        });
        let weak = self.this.clone();
        let installed = updates.installed().connect(move |_| {
            if let Some(update) = weak.upgrade() {
                update.installed();
            }
        });
        self.subscriptions.borrow_mut().extend([changed, finished, installed]);
        *self.updates.borrow_mut() = Some(updates.clone());
        updates.load();
        self.timer.start_with(FIRST_CHECK_DELAY);
    }

    fn property(&self, name: &str) -> Value<'static> {
        match name {
            "state" => Value::from(self.state_name()),
            "updates" => Value::from(self.update_list()),
            "phase" => Value::from(self.phase()),
            "progress" => Value::from(self.progress()),
            "canCancel" => Value::from(self.can_cancel()),
            _ => Value::from(self.error()),
        }
    }

    fn updates_changed(&self) {
        if !self.published.get() {
            return;
        }
        let Some(session) = &self.session else { return };
        let state = self.state_name();
        let names: &[&str] = if *self.announced_state.borrow() != state {
            *self.announced_state.borrow_mut() = state;
            &["state", "updates", "phase", "progress", "canCancel", "error"]
        } else {
            &["phase", "progress", "canCancel"]
        };
        let changed: HashMap<&str, Value<'_>> = names.iter().map(|name| (*name, self.property(name))).collect();
        session.emit_properties_changed(PATH, INTERFACE, changed);
    }

    fn check_finished(&self, success: bool) {
        let background = self.background_check.replace(false);
        if !success {
            return;
        }
        self.settings.set_int(LAST_CHECK_KEY, now());
        self.settings.sync();
        if background && self.updates().is_some_and(|updates| updates.state() == State::Available) {
            self.notify_updates();
        }
    }

    fn installed(&self) {
        // PackageKit's apt backend asks for a restart only when a package
        // left /run/reboot-required, which Debian's packages do not, so
        // every install suggests one.
        let boot = (self.boot_id.borrow().clone())();
        self.settings.set_string(RESTART_BOOT_KEY, &boot);
        self.settings.sync();
        self.installed_notification.set_summary(&tr("Updates Installed"));
        self.installed_notification.set_body(&tr("Restart the computer to finish installing them."));
        self.installed_notification.show();
    }

    fn notify_updates(&self) {
        let count = self.updates().map_or(0, |updates| updates.packages().len()) as u64;
        self.updates_notification.set_summary(&tr("Software Updates Available"));
        self.updates_notification.set_body(&trn(
            "{n} update is available for this computer.",
            "{n} updates are available for this computer.",
            count,
        ));
        self.updates_notification.show();
    }

    fn setup_notification(&self, notification: &Notification) {
        notification.set_desktop_entry("danphe-settings");
        notification.set_icon_name("system-software-install");
        notification.set_activatable(true);
        let weak = self.this.clone();
        let activated = notification.activated().connect(move |_| {
            if let Some(update) = weak.upgrade() {
                let open = update.open_settings.borrow().clone();
                open();
            }
        });
        self.subscriptions.borrow_mut().push(activated);
    }

    fn restart_suggested(&self) -> bool {
        let boot = self.settings.string_value(RESTART_BOOT_KEY, "");
        !boot.is_empty() && boot == (self.boot_id.borrow().clone())()
    }

    pub fn update_list(&self) -> Vec<(String, String, String)> {
        let Some(updates) = self.updates() else { return Vec::new() };
        updates.packages().into_iter().map(|package| (package.name(), package.version(), package.summary)).collect()
    }

    pub fn state_name(&self) -> String {
        let state = self.updates().map_or(State::Unknown, |updates| updates.state());
        match state {
            State::Unknown => "unknown",
            State::Checking => "checking",
            State::UpToDate => {
                if self.restart_suggested() {
                    "restart"
                } else {
                    "up-to-date"
                }
            }
            State::Available => "available",
            State::Updating => "updating",
            State::Error => "error",
        }
        .to_owned()
    }

    fn phase(&self) -> String {
        let installing = self.updates().is_some_and(|updates| updates.phase() == Phase::Installing);
        if installing { "installing".into() } else { "downloading".into() }
    }

    fn progress(&self) -> i32 {
        self.updates().map_or(-1, |updates| updates.progress())
    }

    fn can_cancel(&self) -> bool {
        self.updates().is_some_and(|updates| updates.can_cancel())
    }

    fn error(&self) -> String {
        self.updates().map(|updates| updates.error()).unwrap_or_default()
    }

    pub fn check(&self) {
        let Some(updates) = self.updates() else {
            self.find_package_kit();
            return;
        };
        if updates.is_busy() {
            return;
        }
        self.background_check.set(false);
        updates.check(true);
    }

    pub fn update(&self) {
        if let Some(updates) = self.updates() {
            updates.update(true);
        }
    }

    pub fn cancel(&self) {
        if let Some(updates) = self.updates() {
            updates.cancel();
        }
    }

    pub fn restart(&self) {
        // The session quits the applications before it restarts, and stays
        // if one of them keeps it.
        if let Some(session) = &self.session {
            session.send(&Target::new("org.danphe.Session", "/Session", "org.danphe.Session"), "reboot", &());
        }
    }
}

/// org.danphe.Services.SoftwareUpdate.
pub struct SoftwareUpdateInterface {
    pub part: Part<SoftwareUpdate>,
}

#[interface(name = "org.danphe.Services.SoftwareUpdate")]
impl SoftwareUpdateInterface {
    /// unknown, checking, up-to-date, available, updating, restart
    /// (installed in this boot; a restart finishes them) or error.
    #[zbus(property, name = "state")]
    async fn state(&self) -> fdo::Result<String> {
        self.part.run(|update| update.state_name()).await
    }

    /// Name, new version and summary of each pending update.
    #[zbus(property, name = "updates")]
    async fn updates(&self) -> fdo::Result<Vec<(String, String, String)>> {
        self.part.run(|update| update.update_list()).await
    }

    /// While updating: downloading or installing.
    #[zbus(property, name = "phase")]
    async fn phase(&self) -> fdo::Result<String> {
        self.part.run(|update| update.phase()).await
    }

    /// While updating: 0 to 100, or -1 while unknown.
    #[zbus(property, name = "progress")]
    async fn progress(&self) -> fdo::Result<i32> {
        self.part.run(|update| update.progress()).await
    }

    /// While updating: whether cancel can still stop it.
    #[zbus(property, name = "canCancel")]
    async fn can_cancel(&self) -> fdo::Result<bool> {
        self.part.run(|update| update.can_cancel()).await
    }

    /// In the error state: the package manager's message, which may be empty.
    #[zbus(property, name = "error")]
    async fn error(&self) -> fdo::Result<String> {
        self.part.run(|update| update.error()).await
    }

    #[zbus(name = "check")]
    async fn check(&self) -> fdo::Result<()> {
        self.part.run(|update| update.check()).await
    }

    /// Downloads and installs every pending update now.
    #[zbus(name = "update")]
    async fn update(&self) -> fdo::Result<()> {
        self.part.run(|update| update.update()).await
    }

    #[zbus(name = "cancel")]
    async fn cancel(&self) -> fdo::Result<()> {
        self.part.run(|update| update.cancel()).await
    }

    /// Restarts the computer through the session.
    #[zbus(name = "restart")]
    async fn restart(&self) -> fdo::Result<()> {
        self.part.run(|update| update.restart()).await
    }
}
