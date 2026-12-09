// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Follows the session's proxy settings, which Danphe's Settings and other
//! proxy clients write, and hands them to the environment of the programs
//! the session's bus and systemd start. Applications the runtime starts
//! read the settings themselves.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap};
use std::rc::{Rc, Weak};
use std::time::Duration;

use danphe_core_common::gsettings_keyfile::gsettings;
use danphe_core_common::proxy::{self, ProxySettings};

use crate::bus::{Bus, Target};
use crate::file_watch::FileWatch;
use crate::timer::Timer;

pub struct ProxyService {
    session: Option<Bus>,
    keyfile: String,
    _watch: RefCell<Option<FileWatch>>,
    reload_timer: Timer,
    environment: RefCell<BTreeMap<String, String>>,
    environment_published: Cell<bool>,
}

impl ProxyService {
    pub fn new(session: Option<Bus>) -> Rc<ProxyService> {
        Self::with_keyfile(session, &gsettings::path())
    }

    /// Following the settings at `keyfile`; tests keep their own.
    pub fn with_keyfile(session: Option<Bus>, keyfile: &str) -> Rc<ProxyService> {
        let service = Rc::new(ProxyService {
            session,
            keyfile: keyfile.to_owned(),
            _watch: RefCell::new(None),
            reload_timer: Timer::new(),
            environment: RefCell::new(BTreeMap::new()),
            environment_published: Cell::new(false),
        });
        // gsettings and atomic writers both replace the file by rename; the
        // folder is what is watched.
        service.reload_timer.set_single_shot(true);
        service.reload_timer.set_interval(Duration::from_millis(100));
        let weak: Weak<ProxyService> = Rc::downgrade(&service);
        service.reload_timer.set_callback(move || {
            if let Some(service) = weak.upgrade() {
                service.reload();
            }
        });
        if let Some(parent) = std::path::Path::new(keyfile).parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let weak = Rc::downgrade(&service);
        *service._watch.borrow_mut() = FileWatch::file(keyfile, move || {
            if let Some(service) = weak.upgrade() {
                service.reload_timer.start();
            }
        });
        service.reload();
        service
    }

    fn reload(&self) {
        let variables = proxy::variables(&ProxySettings::from_keyfile(&self.keyfile));
        // The first pass always publishes: systemd keeps what an earlier
        // login exported.
        if self.environment_published.get() && variables == *self.environment.borrow() {
            return;
        }
        self.environment_published.set(true);
        *self.environment.borrow_mut() = variables;
        self.publish_environment();
    }

    fn publish_environment(&self) {
        let Some(session) = &self.session else { return };
        let environment = self.environment.borrow();
        let mut unset: Vec<String> = Vec::new();
        let mut assignments: Vec<String> = Vec::new();
        let mut activation: HashMap<String, String> = HashMap::new();
        for name in proxy::names() {
            match environment.get(&name) {
                Some(value) => assignments.push(format!("{name}={value}")),
                None => unset.push(name.clone()),
            }
            // dbus-daemon cannot unset; an empty proxy variable means none
            // to every reader.
            activation.insert(name.clone(), environment.get(&name).cloned().unwrap_or_default());
        }
        let systemd = Target::new("org.freedesktop.systemd1", "/org/freedesktop/systemd1", "org.freedesktop.systemd1.Manager");
        session.send(&systemd, "UnsetAndSetEnvironment", &(unset, assignments));
        let dbus = Target::new("org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus");
        session.send(&dbus, "UpdateActivationEnvironment", &(activation,));
    }
}
