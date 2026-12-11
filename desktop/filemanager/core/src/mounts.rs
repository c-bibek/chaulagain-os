// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The phones, servers and disk images danphe-mountd serves, shared by
//! every view of the process.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::{Rc, Weak};
use std::time::Duration;

use danphe_base::event_loop;
use danphe_base::i18n::tr;
use danphe_base::signal::Signal;
use danphe_base::strings::trimmed;
use danphe_framework::bus::{self, Bus, CallOptions, Match, PendingCall, Proxy, Reply, Target};
use danphe_framework::files::Url;
use danphe_framework::variant::{self, Arguments, VariantMap};

const SERVICE: &str = "org.danphe.Mounts1";
const PATH: &str = "/org/danphe/Mounts1";
const INTERFACE: &str = "org.danphe.Mounts1";

// Connecting asks the server and maybe the keyring; a slow server answers late.
const MOUNT_TIMEOUT: Duration = Duration::from_secs(120);

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Mount {
    pub id: String,
    pub name: String,
    pub icon: String,
    pub path: String,
    pub network: bool,
    pub device: bool,
    pub ejectable: bool,
}

/// What the service answered a mount request: the status and its details.
pub type MountReply = Box<dyn FnOnce(&str, &VariantMap)>;

pub struct MountsClient {
    this: Weak<MountsClient>,
    proxy: Proxy,
    changed: RefCell<Match>,
    mounts: RefCell<Vec<Mount>>,
    calls: RefCell<BTreeMap<i32, PendingCall>>,
    next_call: RefCell<i32>,

    pub mounts_changed: Signal<()>,
}

thread_local! {
    static INSTANCE: RefCell<Option<Rc<MountsClient>>> = const { RefCell::new(None) };
}

impl MountsClient {
    /// The mounts of the thread's session bus, shared.
    pub fn instance() -> Rc<MountsClient> {
        if let Some(client) = INSTANCE.with(|instance| instance.borrow().clone()) {
            return client;
        }
        let client = MountsClient::new(Bus::session());
        INSTANCE.with(|instance| *instance.borrow_mut() = Some(client.clone()));
        client
    }

    /// On another bus, for tests.
    pub fn new(bus: Option<Bus>) -> Rc<MountsClient> {
        let client = Rc::new_cyclic(|this| MountsClient {
            this: this.clone(),
            proxy: Proxy::new(bus.as_ref(), SERVICE, PATH, INTERFACE),
            changed: RefCell::new(Match::default()),
            mounts: RefCell::new(Vec::new()),
            calls: RefCell::new(BTreeMap::new()),
            next_call: RefCell::new(1),
            mounts_changed: Signal::new(),
        });
        if client.proxy.is_valid() {
            let weak = client.this.clone();
            *client.changed.borrow_mut() = client.proxy.on_signal("MountsChanged", move |_| {
                if let Some(client) = weak.upgrade() {
                    client.refresh();
                }
            });
            client.refresh();
        }
        client
    }

    pub fn mounts(&self) -> Vec<Mount> {
        self.mounts.borrow().clone()
    }

    pub fn mount(&self, id: &str) -> Mount {
        self.mounts.borrow().iter().find(|mount| mount.id == id).cloned().unwrap_or_default()
    }

    /// The mount a local path lies in, or an empty one.
    pub fn mount_at(&self, path: &str) -> Mount {
        self.mounts
            .borrow()
            .iter()
            .find(|mount| !mount.path.is_empty() && (path == mount.path || path.starts_with(&format!("{}/", mount.path))))
            .cloned()
            .unwrap_or_default()
    }

    fn call(&self, method: &str, arguments: Arguments, timeout: Duration, done: impl FnOnce(Reply) + 'static) {
        let Some(bus) = self.proxy.bus() else {
            done(Err(bus::Error::new("org.freedesktop.DBus.Error.Disconnected", &tr("No session bus"))));
            return;
        };
        let id = {
            let mut next = self.next_call.borrow_mut();
            *next += 1;
            *next - 1
        };
        let weak = self.this.clone();
        let target = Target::new(SERVICE, PATH, INTERFACE);
        let pending = bus.call_arguments_async(&target, method, &arguments, CallOptions::with_timeout(timeout), move |reply| {
            done(reply);
            // Not from inside the call's own callback.
            event_loop::post(move || {
                if let Some(client) = weak.upgrade() {
                    client.calls.borrow_mut().remove(&id);
                }
            });
        });
        self.calls.borrow_mut().insert(id, pending);
    }

    fn refresh(&self) {
        let weak = self.this.clone();
        self.call("Mounts", Vec::new(), bus::DEFAULT_TIMEOUT, move |reply| {
            let Some(client) = weak.upgrade() else { return };
            let Some(entries) = bus::value::<Vec<VariantMap>>(&reply, 0) else { return };
            let mounts = entries
                .iter()
                .map(|entry| Mount {
                    id: variant::entry_or(entry, "id", String::new()),
                    name: variant::entry_or(entry, "name", String::new()),
                    icon: variant::entry_or(entry, "icon", String::new()),
                    path: variant::entry_or(entry, "path", String::new()),
                    network: variant::entry_or(entry, "network", false),
                    device: variant::entry_or(entry, "device", false),
                    ejectable: variant::entry_or(entry, "ejectable", false),
                })
                .collect();
            *client.mounts.borrow_mut() = mounts;
            client.mounts_changed.fire();
        });
    }

    /// Mounts the location (a URL, or the path of a disk image); `reply`
    /// gets the status ("mounted", "password", "hostkey", "failed") and details.
    pub fn request_mount(&self, location: &str, options: &VariantMap, reply: MountReply) {
        self.call(
            "Mount",
            vec![variant::string(location), variant::map(options)],
            MOUNT_TIMEOUT,
            move |answer| {
                let status = bus::value::<String>(&answer, 0);
                let details = bus::value::<VariantMap>(&answer, 1);
                match (answer.is_err(), status, details) {
                    (false, Some(status), Some(details)) => reply(&status, &details),
                    _ => {
                        let message = bus::error_of_reply(&answer).message;
                        let mut details = VariantMap::new();
                        details.insert("message".to_owned(), variant::string(&message));
                        reply("failed", &details);
                    }
                }
            },
        );
    }

    /// Unmounts; `reply` gets the error message, empty when it went.
    pub fn request_unmount(&self, id: &str, reply: Option<Box<dyn FnOnce(&str)>>) {
        self.call("Unmount", vec![variant::string(id)], bus::DEFAULT_TIMEOUT, move |answer| {
            if let Some(reply) = reply {
                reply(&if answer.is_err() { bus::error_of_reply(&answer).message } else { String::new() });
            }
        });
    }

    /// smb://server/share for "server/share" or \\server\share; empty when not a location.
    pub fn normalized_address(address: &str) -> String {
        let mut text = trimmed(address).to_owned();
        if text.is_empty() {
            return String::new();
        }
        // \\server\share, as written on some systems.
        if let Some(rest) = text.strip_prefix("\\\\") {
            text = format!("smb://{}", rest.replace('\\', "/"));
        } else if !text.contains("://") {
            text = format!("smb://{text}");
        }
        let mut url = Url::new(&text);
        if url.scheme() == "ssh" {
            url.set_scheme("sftp");
        }
        if !url.is_valid() || url.host().is_empty() || (url.scheme() != "smb" && url.scheme() != "sftp") {
            return String::new();
        }
        url.stripped_trailing_slash().to_string()
    }
}
