// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! A message in the notification centre.

use std::cell::RefCell;
use std::rc::Rc;

use danphe_base::event_loop;
use danphe_framework::bus::{Bus, PendingCall, Proxy};
use danphe_framework::variant::{self, Arguments, VariantMap};
use zbus::zvariant::OwnedValue;

/// A message in the notification centre, titled with the desktop entry's
/// application; `failed` runs when no notification service answers.
pub fn show(desktop_entry: &str, icon: &str, body: &str, timeout_ms: i32, failed: Option<Box<dyn Fn()>>) {
    let Some(bus) = Bus::session() else {
        if let Some(failed) = failed {
            failed();
        }
        return;
    };
    let proxy = Proxy::new(Some(&bus), "org.freedesktop.Notifications", "/org/freedesktop/Notifications", "org.freedesktop.Notifications");
    let mut hints = VariantMap::new();
    hints.insert("desktop-entry".to_owned(), variant::string(desktop_entry));
    let arguments: Arguments = vec![
        variant::string(""),
        OwnedValue::from(0u32),
        variant::string(icon),
        variant::string(""),
        variant::string(body),
        variant::string_list(&[]),
        variant::map(&hints),
        OwnedValue::from(timeout_ms),
    ];
    // The pending call keeps itself until the answer came.
    let pending: Rc<RefCell<Option<PendingCall>>> = Rc::new(RefCell::new(None));
    let keep = pending.clone();
    let call = proxy.call_arguments_async("Notify", &arguments, move |reply| {
        if reply.is_err() {
            if let Some(failed) = &failed {
                failed();
            }
        }
        // Released on the next turn, not inside its own callback.
        event_loop::post(move || drop(keep));
    });
    *pending.borrow_mut() = Some(call);
}
