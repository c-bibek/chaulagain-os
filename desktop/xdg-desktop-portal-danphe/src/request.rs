// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! What every request of the portals shares: the Request object the
//! frontend may close, and the watch on the application that asked.

use crate::bus::{Bus, Interface, Method, MethodCall, NameWatch, ObjectHandle};

pub const REQUEST_PREFIX: &str = "/org/freedesktop/portal/desktop/request/";
pub const REQUEST_INTERFACE: &str = "org.freedesktop.impl.portal.Request";

pub const ACCESS_DENIED: &str = "org.freedesktop.DBus.Error.AccessDenied";

const REQUEST_METHODS: &[Method] = &[Method { name: "Close", inputs: &[], outputs: &[] }];

/// Exports an org.freedesktop.impl.portal.Request at a request handle,
/// from the method that creates the request and before it returns, so a
/// Close the frontend sends right behind that method finds it. None when
/// the path is not a request handle or is taken. `close` may reply itself;
/// otherwise Close gets an empty reply after it. Dropping the handle, from
/// `close` too, unexports it.
pub fn export_request(bus: &Bus, path: &str, close: impl Fn(&MethodCall) + 'static) -> Option<ObjectHandle> {
    if !path.starts_with(REQUEST_PREFIX) {
        return None;
    }
    let interface =
        Interface { name: REQUEST_INTERFACE, methods: REQUEST_METHODS, properties: Vec::new(), signals: &[] };
    bus.export(path, interface, move |_, call| {
        close(&call);
        if !call.is_replied() {
            call.reply_empty();
        }
    })
}

/// Runs `gone` when the service has no owner, on a later turn when it has
/// none already. It can run more than once, so it must ignore a repeat.
pub fn watch_requester(bus: &Bus, service: &str, gone: impl Fn() + 'static) -> NameWatch {
    bus.watch_name(service, move |owner| {
        if owner.is_empty() {
            gone();
        }
    })
}
