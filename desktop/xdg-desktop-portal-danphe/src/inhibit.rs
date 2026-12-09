// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! org.freedesktop.impl.portal.Inhibit: idle inhibition, held through the
//! session's org.freedesktop.ScreenSaver for as long as the request lives.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use zbus::zvariant::{ObjectPath, Value};

use crate::bus::{Bus, DEFAULT_TIMEOUT, Interface, Method, MethodCall, NameWatch, ObjectHandle, PendingCall};
use crate::options::{Options, option_string};
use crate::request::{ACCESS_DENIED, REQUEST_PREFIX, export_request, watch_requester};

pub const INTERFACE: &str = "org.freedesktop.impl.portal.Inhibit";
pub const PATH: &str = "/org/freedesktop/portal/desktop";

const SCREEN_SAVER: &str = "org.freedesktop.ScreenSaver";
const SCREEN_SAVER_PATH: &str = "/org/freedesktop/ScreenSaver";
const FAILED: &str = "org.freedesktop.portal.Error.Failed";

const METHODS: &[Method] = &[Method {
    name: "Inhibit",
    inputs: &[("handle", "o"), ("appId", "s"), ("window", "s"), ("flags", "u"), ("options", "a{sv}")],
    outputs: &[],
}];

struct PortalInner {
    bus: Bus,
    object: RefCell<Option<ObjectHandle>>,
    requests: RefCell<Vec<Rc<InhibitRequest>>>,
}

pub struct InhibitPortal {
    inner: Rc<PortalInner>,
}

struct InhibitRequest {
    portal: Weak<PortalInner>,
    bus: Bus,
    call: MethodCall,
    requester: String,
    path: String,
    owner: RefCell<String>,
    object: RefCell<Option<ObjectHandle>>,
    requester_watch: RefCell<NameWatch>,
    lookup: RefCell<PendingCall>,
    inhibit: RefCell<PendingCall>,
    cookie: Cell<u32>,
    acquired: Cell<bool>,
    pending: Cell<bool>,
    closed: Cell<bool>,
}

impl InhibitPortal {
    pub fn new(bus: &Bus) -> InhibitPortal {
        InhibitPortal {
            inner: Rc::new(PortalInner {
                bus: bus.clone(),
                object: RefCell::new(None),
                requests: RefCell::new(Vec::new()),
            }),
        }
    }

    pub fn publish(&self) -> bool {
        let interface = Interface { name: INTERFACE, methods: METHODS, properties: Vec::new(), signals: &[] };
        let weak = Rc::downgrade(&self.inner);
        let object = self.inner.bus.export(PATH, interface, move |_, call| {
            if let Some(portal) = weak.upgrade() {
                inhibit(&portal, call);
            }
        });
        let published = object.is_some();
        *self.inner.object.borrow_mut() = object;
        published
    }
}

fn inhibit(portal: &Rc<PortalInner>, call: MethodCall) {
    let body = call.message().body();
    let Ok((handle, app_id, _window, flags, options)) =
        body.deserialize::<(ObjectPath, String, String, u32, Options)>()
    else {
        return;
    };
    // Only the idle bit is honoured; the others ride along, e.g. suspend|idle from players.
    if flags & 8 == 0 {
        call.reply_error("org.freedesktop.portal.Error.NotSupported", "Only idle inhibition (flag 8) is supported");
        return;
    }
    if !handle.as_str().starts_with(REQUEST_PREFIX) {
        call.reply_error("org.freedesktop.portal.Error.InvalidArgument", "Invalid request path");
        return;
    }
    let request = Rc::new(InhibitRequest {
        portal: Rc::downgrade(portal),
        bus: portal.bus.clone(),
        requester: call.sender(),
        call: call.clone(),
        path: handle.to_string(),
        owner: RefCell::new(String::new()),
        object: RefCell::new(None),
        requester_watch: RefCell::new(NameWatch::default()),
        lookup: RefCell::new(PendingCall::default()),
        inhibit: RefCell::new(PendingCall::default()),
        cookie: Cell::new(0),
        acquired: Cell::new(false),
        pending: Cell::new(true),
        closed: Cell::new(false),
    });
    if !request.export_object() {
        call.reply_error(FAILED, "Cannot export inhibition request");
        return;
    }
    portal.requests.borrow_mut().push(request.clone());
    request.start(&app_id, &option_string(&options, "reason"));
}

impl InhibitRequest {
    // Exported before the reply, as the frontend may close it at once.
    fn export_object(self: &Rc<Self>) -> bool {
        let weak = Rc::downgrade(self);
        let object = export_request(&self.bus, &self.path, move |close| {
            if let Some(request) = weak.upgrade() {
                request.close_call(close);
            }
        });
        let Some(object) = object else { return false };
        *self.object.borrow_mut() = Some(object);
        let weak = Rc::downgrade(self);
        *self.requester_watch.borrow_mut() = watch_requester(&self.bus, &self.requester, move || {
            if let Some(request) = weak.upgrade() {
                request.close();
            }
        });
        true
    }

    fn start(self: &Rc<Self>, app_id: &str, reason: &str) {
        // Asked without blocking, so a busy bus never stalls the other
        // portals; the reply waits for the answer.
        let Some(message) = self.bus.method_call(
            "org.freedesktop.DBus",
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus",
            "GetNameOwner",
            &[],
            &(SCREEN_SAVER,),
        ) else {
            return;
        };
        let weak = Rc::downgrade(self);
        let (app_id, reason) = (app_id.to_owned(), reason.to_owned());
        let lookup = self.bus.call(message, Some(DEFAULT_TIMEOUT), move |owner| {
            let Some(request) = weak.upgrade() else { return };
            if request.closed.get() {
                request.delete_later();
                return;
            }
            let name = match owner.arguments().first().map(|value| &**value) {
                Some(Value::Str(name)) if !owner.is_error() => Some(name.to_string()),
                _ => None,
            };
            let Some(name) = name else {
                request.call.reply_error(FAILED, "ScreenSaver inhibition service is unavailable");
                drop(request.object.borrow_mut().take());
                request.delete_later();
                return;
            };
            *request.owner.borrow_mut() = name;
            request.inhibit(&app_id, &reason);
        });
        *self.lookup.borrow_mut() = lookup;
    }

    fn inhibit(self: &Rc<Self>, app_id: &str, reason: &str) {
        let owner = self.owner.borrow().clone();
        let Some(message) =
            self.bus.method_call(&owner, SCREEN_SAVER_PATH, SCREEN_SAVER, "Inhibit", &[], &(app_id, reason))
        else {
            return;
        };
        let weak = Rc::downgrade(self);
        let pending = self.bus.call(message, Some(DEFAULT_TIMEOUT), move |reply| {
            let Some(request) = weak.upgrade() else { return };
            request.pending.set(false);
            let cookie = match reply.arguments().first().map(|value| &**value) {
                Some(Value::U32(cookie)) if !reply.is_error() => Some(*cookie),
                _ => None,
            };
            if let Some(cookie) = cookie {
                request.cookie.set(cookie);
                request.acquired.set(true);
            }
            if request.closed.get() {
                request.release();
                request.delete_later();
                return;
            }
            if cookie.is_none() {
                if reply.is_error() {
                    request.call.reply_error(reply.error_name(), reply.error_message());
                } else {
                    request.call.reply_error(
                        "org.freedesktop.DBus.Error.InvalidSignature",
                        &format!("Unexpected reply signature: got \"{}\", expected \"u\"", reply.signature()),
                    );
                }
                drop(request.object.borrow_mut().take());
                request.delete_later();
                return;
            }
            request.call.reply_empty();
        });
        *self.inhibit.borrow_mut() = pending;
    }

    fn close_call(&self, close: &MethodCall) {
        if close.sender() != self.requester {
            close.reply_error(ACCESS_DENIED, "Only the requesting service may close this inhibition");
            return;
        }
        self.close();
    }

    fn release(&self) {
        if !self.acquired.replace(false) {
            return;
        }
        // Pinned to the unique owner, so a restarted service cannot receive
        // an old cookie.
        let owner = self.owner.borrow().clone();
        if let Some(message) =
            self.bus.method_call(&owner, SCREEN_SAVER_PATH, SCREEN_SAVER, "UnInhibit", &[], &(self.cookie.get(),))
        {
            self.bus.send(message);
        }
    }

    fn close(&self) {
        if self.closed.replace(true) {
            return;
        }
        drop(self.object.borrow_mut().take());
        if self.pending.get() {
            self.call.reply_error("org.freedesktop.portal.Error.Cancelled", "Inhibition was closed");
            // Kept alive to release a cookie returned after Close.
            return;
        }
        self.release();
        self.delete_later();
    }

    // Destroys the request on the next loop turn.
    fn delete_later(&self) {
        let portal = self.portal.clone();
        let this = self as *const InhibitRequest;
        danphe_base::event_loop::post(move || {
            if let Some(portal) = portal.upgrade() {
                let removed = {
                    let mut requests = portal.requests.borrow_mut();
                    requests.iter().position(|request| Rc::as_ptr(request) == this).map(|index| requests.remove(index))
                };
                drop(removed);
            }
        });
    }
}

impl Drop for InhibitRequest {
    fn drop(&mut self) {
        self.release();
    }
}
