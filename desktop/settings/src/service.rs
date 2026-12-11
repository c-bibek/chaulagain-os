// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Single-instance D-Bus service (`org.danphe.SettingsUI` at `/SettingsUI`):
//! forwards `-m` and `--join-wifi` to a running instance, or publishes
//! `switchToPage` and `joinWifi` on the session bus.

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};

use danphe_base::event_loop::LoopHandle;
use danphe_framework::bus::{Bus, Proxy};

use crate::options::{PATH, SERVICE};
use crate::window::SettingsWindow;

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

thread_local! {
    static TARGETS: RefCell<HashMap<u64, SettingsWindow>> = RefCell::new(HashMap::new());
}

struct SettingsInterface {
    id: u64,
    handle: LoopHandle,
}

#[zbus::interface(name = "org.danphe.SettingsUI")]
impl SettingsInterface {
    #[zbus(name = "switchToPage")]
    async fn switch_to_page(&self, name: String, token: String) {
        let id = self.id;
        let _ = self.handle.post(move || {
            let window = TARGETS.with(|map| map.borrow().get(&id).cloned());
            if let Some(window) = window {
                window.switch_to_page(&name, &token);
            }
        });
    }

    #[zbus(name = "joinWifi")]
    async fn join_wifi(&self, access_point: String, token: String) {
        let id = self.id;
        let _ = self.handle.post(move || {
            let window = TARGETS.with(|map| map.borrow().get(&id).cloned());
            if let Some(window) = window {
                window.join_wifi(&access_point, &token);
            }
        });
    }
}

/// Keeps the `org.danphe.SettingsUI` object published on the bus until dropped.
pub struct PublishedService {
    id: u64,
    bus: Bus,
}

impl PublishedService {
    pub fn publish(bus: &Bus, window: &SettingsWindow, on_published: impl FnOnce(bool) + 'static) -> PublishedService {
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        TARGETS.with(|map| map.borrow_mut().insert(id, window.clone()));
        let interface = SettingsInterface { id, handle: bus.handle().clone() };
        bus.serve_later(PATH, interface, on_published);
        PublishedService { id, bus: bus.clone() }
    }
}

impl Drop for PublishedService {
    fn drop(&mut self) {
        TARGETS.with(|map| map.borrow_mut().remove(&self.id));
        self.bus.unserve_later::<SettingsInterface>(PATH);
    }
}

/// Tries to claim `org.danphe.SettingsUI`. If another instance already owns
/// it, forwards `access_point` (if non-empty) or `module` with `token` to
/// that instance and returns `false` so this process can exit.
pub fn claim_or_forward(bus: &Bus, module: &str, access_point: &str, token: &str) -> bool {
    if bus.request_name(SERVICE) {
        return true;
    }
    let existing = Proxy::new(Some(bus), SERVICE, PATH, SERVICE);
    if !access_point.is_empty() {
        let _ = existing.call("joinWifi", &(access_point, token));
    } else {
        let _ = existing.call("switchToPage", &(module, token));
    }
    false
}
