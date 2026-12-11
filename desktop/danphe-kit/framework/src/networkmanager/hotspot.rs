// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The hotspot's name and password, the same for everything in the
//! process. They live in NetworkManager's hotspot profile once it exists;
//! until then the machine's name and a generated password stand in.

use std::cell::RefCell;
use std::rc::{Rc, Weak};

use danphe_base::{EventLoop, Signal, Subscription};

use super::client::{CallContext, Client};
use super::types::*;
use super::variants::*;
use super::wifi;
use crate::bus::{self, Reply};
use crate::variant;

thread_local! {
    static SHARED: RefCell<Option<Rc<HotspotConfiguration>>> = const { RefCell::new(None) };
    static HOOKED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

fn host_name() -> String {
    let mut name = [0u8; 256];
    // SAFETY: the buffer is ours; one byte is kept for the end.
    if unsafe { libc::gethostname(name.as_mut_ptr().cast(), name.len() - 1) } != 0 {
        return String::new();
    }
    let end = name.iter().position(|b| *b == 0).unwrap_or(name.len());
    String::from_utf8_lossy(&name[..end]).into_owned()
}

/// Two profiles are the same, value for value.
pub(crate) fn settings_equal(a: &Settings, b: &Settings) -> bool {
    a.len() == b.len() && a.iter().zip(b.iter()).all(|((ka, va), (kb, vb))| ka == kb && variant::maps_equal(va, vb))
}

pub struct HotspotConfiguration {
    this: Weak<HotspotConfiguration>,
    client: Rc<Client>,
    context: CallContext,
    subscriptions: RefCell<Vec<Subscription>>,
    loaded_profile: RefCell<String>,
    loaded_settings: RefCell<Settings>,
    name: RefCell<String>,
    password: RefCell<String>,
    profile_password: RefCell<String>,
    generated_password: String,

    pub changed: Signal<()>,
}

impl HotspotConfiguration {
    /// Shared by everything on the thread's loop; made again when the
    /// shared client was.
    pub fn instance() -> Rc<HotspotConfiguration> {
        let client = Client::instance();
        if let Some(configuration) = SHARED.with(|shared| shared.borrow().clone()) {
            if Rc::ptr_eq(&configuration.client, &client) {
                return configuration;
            }
        }
        let configuration = HotspotConfiguration::new();
        SHARED.with(|shared| *shared.borrow_mut() = Some(configuration.clone()));
        if !HOOKED.with(|hooked| hooked.replace(true)) {
            if let Some(event_loop) = EventLoop::current() {
                // The loop may go as the thread ends, when these are gone already.
                event_loop.add_destroy_hook(|| {
                    let configuration = SHARED.try_with(|shared| shared.borrow_mut().take()).ok().flatten();
                    drop(configuration);
                    let _ = HOOKED.try_with(|hooked| hooked.set(false));
                });
            }
        }
        configuration
    }

    pub fn new() -> Rc<HotspotConfiguration> {
        let configuration = Rc::new_cyclic(|this| HotspotConfiguration {
            this: this.clone(),
            client: Client::instance(),
            context: CallContext::new(),
            subscriptions: RefCell::new(Vec::new()),
            loaded_profile: RefCell::new(String::new()),
            loaded_settings: RefCell::new(Settings::new()),
            name: RefCell::new(String::new()),
            password: RefCell::new(String::new()),
            profile_password: RefCell::new(String::new()),
            generated_password: wifi::generated_password(),
            changed: Signal::new(),
        });
        let weak = Rc::downgrade(&configuration);
        let ready = configuration.client.ready_changed.connect(move |_| {
            if let Some(configuration) = weak.upgrade() {
                configuration.load();
            }
        });
        // A profile made or edited later, here or elsewhere, is read again.
        let weak = Rc::downgrade(&configuration);
        let changed = configuration.client.changed.connect(move |_| {
            let Some(configuration) = weak.upgrade() else { return };
            let profile = configuration.connection();
            let differs = profile != *configuration.loaded_profile.borrow()
                || !settings_equal(&configuration.client.settings(&profile), &configuration.loaded_settings.borrow());
            if differs {
                configuration.load();
            }
        });
        configuration.subscriptions.borrow_mut().extend([ready, changed]);
        configuration.load();
        configuration
    }

    fn connection(&self) -> String {
        self.client.hotspot_connection()
    }

    pub fn name(&self) -> String {
        if !self.name.borrow().is_empty() {
            return self.name.borrow().clone();
        }
        let profile = self.connection();
        if !profile.is_empty() {
            return wifi::ssid_label(&to_bytes(self.client.setting(&profile, "802-11-wireless", "ssid").as_deref()), "");
        }
        let host = host_name();
        if host.is_empty() || host == "localhost" { "Hotspot".into() } else { host }
    }

    pub fn password(&self) -> String {
        if !self.password.borrow().is_empty() {
            return self.password.borrow().clone();
        }
        let profile = self.profile_password.borrow();
        if profile.is_empty() { self.generated_password.clone() } else { profile.clone() }
    }

    pub fn set_name(&self, name: &str) {
        if name == self.name() {
            return;
        }
        *self.name.borrow_mut() = name.to_owned();
        self.changed.fire();
    }

    pub fn set_password(&self, password: &str) {
        if password == self.password() {
            return;
        }
        *self.password.borrow_mut() = password.to_owned();
        self.changed.fire();
    }

    /// 1 to 32 bytes, the SSID limit.
    pub fn name_valid(name: &str) -> bool {
        !name.is_empty() && name.len() <= 32
    }

    /// A WPA passphrase: 8 to 63 bytes, or 64 hex digits.
    pub fn password_valid(password: &str) -> bool {
        wifi::psk_valid(password)
    }

    pub fn generate_password() -> String {
        wifi::generated_password()
    }

    // The profile keeps its password with NetworkManager, which reads it
    // out only on request.
    fn load(&self) {
        let profile = self.connection();
        *self.loaded_profile.borrow_mut() = profile.clone();
        *self.loaded_settings.borrow_mut() = self.client.settings(&profile);
        if profile.is_empty() {
            return;
        }
        self.changed.fire();
        let weak = self.this.clone();
        self.client.call(
            &profile,
            CONNECTION_INTERFACE,
            "GetSecrets",
            vec![variant::string("802-11-wireless-security")],
            Some(&self.context),
            Some(Box::new(move |reply: &Reply| {
                let Some(configuration) = weak.upgrade() else { return };
                let Some(secrets) = bus::value::<Settings>(reply, 0) else { return };
                let Some(security) = secrets.get("802-11-wireless-security") else { return };
                let mut password = to_string(value(security, "psk"));
                if !contains(security, "psk") {
                    password = to_string(value(security, "wep-key0"));
                }
                if password.is_empty() || password == *configuration.profile_password.borrow() {
                    return;
                }
                *configuration.profile_password.borrow_mut() = password;
                configuration.changed.fire();
            })),
            None,
        );
    }
}
