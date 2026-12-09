// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! One message in the notification centre (org.freedesktop.Notifications).
//! Showing it again replaces what it showed, until the person or close()
//! removed it.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::{Rc, Weak};

use danphe_base::Signal;
use zbus::zvariant::Value;

use crate::bus::{self, Bus, CallOptions, Match, PendingCall, Target};

const SERVICE: &str = "org.freedesktop.Notifications";
const PATH: &str = "/org/freedesktop/Notifications";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Urgency {
    Low = 0,
    Normal = 1,
    Critical = 2,
}

struct Inner {
    this: Weak<Inner>,
    bus: Option<Bus>,
    closed_match: RefCell<Match>,
    action_match: RefCell<Match>,
    call: RefCell<PendingCall>,
    desktop_entry: RefCell<String>,
    icon_name: RefCell<String>,
    summary: RefCell<String>,
    body: RefCell<String>,
    urgency: Cell<Urgency>,
    timeout: Cell<i32>,
    activatable: Cell<bool>,
    id: Cell<u32>,
    pending: Cell<bool>,
    show_again: Cell<bool>,
    close_when_shown: Cell<bool>,
    closed: Signal,
    failed: Signal,
    activated: Signal,
}

pub struct Notification(Rc<Inner>);

fn target() -> Target {
    Target::new(SERVICE, PATH, SERVICE)
}

impl Notification {
    pub fn new(bus: Option<Bus>) -> Notification {
        Notification(Rc::new_cyclic(|this| Inner {
            this: this.clone(),
            bus,
            closed_match: RefCell::new(Match::default()),
            action_match: RefCell::new(Match::default()),
            call: RefCell::new(PendingCall::default()),
            desktop_entry: RefCell::new(String::new()),
            icon_name: RefCell::new(String::new()),
            summary: RefCell::new(String::new()),
            body: RefCell::new(String::new()),
            urgency: Cell::new(Urgency::Normal),
            timeout: Cell::new(-1),
            activatable: Cell::new(false),
            id: Cell::new(0),
            pending: Cell::new(false),
            show_again: Cell::new(false),
            close_when_shown: Cell::new(false),
            closed: Signal::new(),
            failed: Signal::new(),
            activated: Signal::new(),
        }))
    }

    /// The application it is from.
    pub fn set_desktop_entry(&self, id: &str) {
        *self.0.desktop_entry.borrow_mut() = id.to_owned();
    }

    pub fn set_icon_name(&self, name: &str) {
        *self.0.icon_name.borrow_mut() = name.to_owned();
    }

    pub fn set_summary(&self, summary: &str) {
        *self.0.summary.borrow_mut() = summary.to_owned();
    }

    pub fn set_body(&self, body: &str) {
        *self.0.body.borrow_mut() = body.to_owned();
    }

    pub fn set_urgency(&self, urgency: Urgency) {
        self.0.urgency.set(urgency);
    }

    /// Notify's expire_timeout; -1 leaves it to the server.
    pub fn set_timeout(&self, timeout: i32) {
        self.0.timeout.set(timeout);
    }

    /// Clicking it then fires `activated`.
    pub fn set_activatable(&self, activatable: bool) {
        self.0.activatable.set(activatable);
    }

    /// The person or the server removed it.
    pub fn closed(&self) -> &Signal {
        &self.0.closed
    }

    /// No server took it, as early in a session.
    pub fn failed(&self) -> &Signal {
        &self.0.failed
    }

    /// The person clicked it.
    pub fn activated(&self) -> &Signal {
        &self.0.activated
    }

    pub fn show(&self) {
        self.0.close_when_shown.set(false);
        // The reply brings the id the new content has to replace.
        if self.0.pending.get() {
            self.0.show_again.set(true);
            return;
        }
        self.0.send();
    }

    pub fn close(&self) {
        self.0.close();
    }
}

impl Inner {
    fn close(&self) {
        self.show_again.set(false);
        if self.pending.get() {
            self.close_when_shown.set(true);
            return;
        }
        self.send_close();
    }

    fn send(&self) {
        let Some(bus) = self.bus.clone() else {
            self.failed.fire();
            return;
        };

        if self.closed_match.borrow().is_null() {
            let weak = self.this.clone();
            *self.closed_match.borrow_mut() = bus.on_signal(&target(), "NotificationClosed", move |message| {
                let Some(inner) = weak.upgrade() else { return };
                let Ok((id, _)) = message.body().deserialize::<(u32, u32)>() else { return };
                if id == 0 || id != inner.id.get() {
                    return;
                }
                // A later show() is a new notification.
                inner.id.set(0);
                inner.closed.fire();
            });
        }
        if self.activatable.get() && self.action_match.borrow().is_null() {
            let weak = self.this.clone();
            *self.action_match.borrow_mut() = bus.on_signal(&target(), "ActionInvoked", move |message| {
                let Some(inner) = weak.upgrade() else { return };
                let Ok((id, key)) = message.body().deserialize::<(u32, String)>() else { return };
                if id != 0 && id == inner.id.get() && key == "default" {
                    inner.activated.fire();
                }
            });
        }

        let mut hints: HashMap<&str, Value<'_>> = HashMap::new();
        hints.insert("urgency", Value::U8(self.urgency.get() as u8));
        let desktop_entry = self.desktop_entry.borrow().clone();
        if !desktop_entry.is_empty() {
            hints.insert("desktop-entry", Value::from(desktop_entry.as_str()));
        }
        let actions: Vec<&str> = if self.activatable.get() { vec!["default", ""] } else { Vec::new() };
        let (icon_name, summary, text) =
            (self.icon_name.borrow().clone(), self.summary.borrow().clone(), self.body.borrow().clone());
        let body = ("", self.id.get(), icon_name.as_str(), summary.as_str(), text.as_str(), actions, hints, self.timeout.get());
        // Only a running notification server shows it; none is started for it.
        let options = CallOptions { no_auto_start: true, ..CallOptions::default() };
        self.pending.set(true);
        let weak = self.this.clone();
        let call = bus.call_async(&target(), "Notify", &body, options, move |reply| {
            if let Some(inner) = weak.upgrade() {
                inner.notified(reply);
            }
        });
        *self.call.borrow_mut() = call;
    }

    fn notified(&self, reply: bus::Reply) {
        self.pending.set(false);
        if reply.is_err() {
            self.id.set(0);
            self.show_again.set(false);
            self.close_when_shown.set(false);
            self.failed.fire();
            return;
        }
        // 0: the server dropped it, as the shell does with a repeat within a second.
        self.id.set(bus::read::<u32>(&reply).unwrap_or(0));
        if self.close_when_shown.get() {
            self.close_when_shown.set(false);
            self.close();
        } else if self.show_again.get() {
            self.show_again.set(false);
            self.send();
        }
    }

    fn send_close(&self) {
        let Some(bus) = &self.bus else { return };
        if self.id.get() == 0 {
            return;
        }
        bus.send_with(&target(), "CloseNotification", &(self.id.get(),), true);
        self.id.set(0);
    }
}
