// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The system clock's settings as org.freedesktop.timedate1 keeps them: the
//! time zone and network time. Read when made, so the first frame can show
//! them, and kept up to date from the service's PropertiesChanged.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use danphe_base::Signal;

use crate::bus::{Bus, Match, PendingCall, Proxy};
use crate::variant::{self, FromVariant, VariantMap};

const SERVICE: &str = "org.freedesktop.timedate1";
const PATH: &str = "/org/freedesktop/timedate1";
const INTERFACE: &str = "org.freedesktop.timedate1";

pub struct TimeDate {
    service: Proxy,
    properties_match: RefCell<Match>,
    ntp_call: RefCell<PendingCall>,
    timezone_call: RefCell<PendingCall>,
    values: RefCell<VariantMap>,
    available: Cell<bool>,

    /// After any value changed.
    pub changed: Signal<()>,
}

impl TimeDate {
    /// On the system bus.
    pub fn new() -> Rc<TimeDate> {
        Self::with_bus(Bus::system().as_ref())
    }

    pub fn with_bus(bus: Option<&Bus>) -> Rc<TimeDate> {
        let mut service = Proxy::new(bus, SERVICE, PATH, INTERFACE);
        // timedated only asks the polkit agent when the message itself
        // allows it, and the reply then waits for the password.
        service.set_interactive_authorization_allowed(true);
        service.set_timeout(Some(Duration::from_secs(120)));
        let time_date = Rc::new(TimeDate {
            service,
            properties_match: RefCell::new(Match::default()),
            ntp_call: RefCell::new(PendingCall::default()),
            timezone_call: RefCell::new(PendingCall::default()),
            values: RefCell::new(VariantMap::new()),
            available: Cell::new(false),
            changed: Signal::new(),
        });
        if bus.is_none() {
            return time_date;
        }
        let weak = Rc::downgrade(&time_date);
        *time_date.properties_match.borrow_mut() = time_date.service.on_properties_changed(move |changed, _| {
            let Some(time_date) = weak.upgrade() else { return };
            for (name, value) in changed {
                time_date.values.borrow_mut().insert(name.clone(), value.clone());
            }
            time_date.changed.fire();
        });
        if let Ok(values) = time_date.service.get_all() {
            *time_date.values.borrow_mut() = values;
            time_date.available.set(true);
        }
        time_date
    }

    pub fn is_available(&self) -> bool {
        self.available.get()
    }

    fn value<T: FromVariant>(&self, name: &str, fallback: T) -> T {
        variant::entry_or(&self.values.borrow(), name, fallback)
    }

    /// An IANA id such as "Asia/Singapore".
    pub fn timezone(&self) -> String {
        self.value("Timezone", String::new())
    }

    pub fn ntp(&self) -> bool {
        self.value("NTP", false)
    }

    /// Whether a network time service is installed.
    pub fn can_ntp(&self) -> bool {
        self.value("CanNTP", false)
    }

    pub fn ntp_synchronized(&self) -> bool {
        self.value("NTPSynchronized", false)
    }

    pub fn local_rtc(&self) -> bool {
        self.value("LocalRTC", false)
    }

    /// The service may ask polkit first. Calls back with the error, empty on
    /// success; the values change once the service says so.
    pub fn set_ntp(self: &Rc<Self>, enabled: bool, done: impl FnOnce(&str) + 'static) {
        *self.ntp_call.borrow_mut() = self.service.call_async("SetNTP", &(enabled, true), move |reply| {
            let error = match reply {
                Err(error) => {
                    eprintln!("Failed to change automatic time sync: {}", error.message);
                    error.message
                }
                Ok(_) => String::new(),
            };
            done(&error);
        });
    }

    pub fn set_timezone(self: &Rc<Self>, timezone: &str, done: impl FnOnce(&str) + 'static) {
        if timezone.is_empty() {
            return;
        }
        let weak = Rc::downgrade(self);
        let zone = timezone.to_owned();
        *self.timezone_call.borrow_mut() = self.service.call_async("SetTimezone", &(timezone, true), move |reply| {
            let error = reply.err().map(|error| error.message);
            match &error {
                Some(message) => eprintln!("Failed to set timezone: {message}"),
                None => {
                    if let Some(time_date) = weak.upgrade() {
                        if time_date.timezone() != zone {
                            // PropertiesChanged says so too, but may come
                            // later than the reply.
                            time_date.values.borrow_mut().insert("Timezone".into(), variant::string(&zone));
                            time_date.changed.fire();
                        }
                    }
                }
            }
            done(&error.unwrap_or_default());
        });
    }
}
