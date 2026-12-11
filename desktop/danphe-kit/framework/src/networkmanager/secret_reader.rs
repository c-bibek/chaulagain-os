// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Reads connection secrets from the user's keyring through the
//! freedesktop Secret Service, using the standard network secret
//! attributes that the shell's secret agent stores them with.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::{Rc, Weak};
use std::time::Duration;

use zbus::zvariant::{OwnedObjectPath, OwnedValue};

use crate::bus::{self, Bus, CallOptions, Error, Match, PendingCall, Proxy, Reply, Target};
use crate::timer::Timer;
use crate::variant::{self, Arguments};

const SERVICE: &str = "org.freedesktop.secrets";
const SERVICE_PATH: &str = "/org/freedesktop/secrets";
const SERVICE_INTERFACE: &str = "org.freedesktop.Secret.Service";
const ITEM_INTERFACE: &str = "org.freedesktop.Secret.Item";
const PROMPT_INTERFACE: &str = "org.freedesktop.Secret.Prompt";
const SESSION_INTERFACE: &str = "org.freedesktop.Secret.Session";
const PROPERTIES_INTERFACE: &str = "org.freedesktop.DBus.Properties";

// Completed arrives on the prompt object after the user answered it.
const PROMPT_TIMEOUT: Duration = Duration::from_secs(10 * 60);

type Paths = Vec<String>;
/// key → value of one setting.
pub type Secrets = BTreeMap<String, String>;

struct Inner {
    bus: Option<Bus>,
    pending: RefCell<BTreeMap<u64, PendingCall>>,
    prompts: RefCell<BTreeMap<u64, (Match, Timer)>>,
    next_id: Cell<u64>,
}

pub struct SecretReader {
    inner: Rc<Inner>,
}

impl Default for SecretReader {
    fn default() -> Self {
        SecretReader::new()
    }
}

fn paths(value: Option<Vec<OwnedObjectPath>>) -> Option<Paths> {
    value.map(|paths| paths.into_iter().map(|path| path.as_str().to_owned()).collect())
}

impl SecretReader {
    pub fn new() -> SecretReader {
        SecretReader::with_bus(Bus::session())
    }

    pub fn with_bus(bus: Option<Bus>) -> SecretReader {
        SecretReader {
            inner: Rc::new(Inner {
                bus,
                pending: RefCell::new(BTreeMap::new()),
                prompts: RefCell::new(BTreeMap::new()),
                next_id: Cell::new(0),
            }),
        }
    }

    /// Hands over key → value for one setting of a connection; empty when
    /// none are stored.
    pub fn load(&self, uuid: &str, setting_name: &str, done: impl FnOnce(&Secrets) + 'static) {
        load(&self.inner, uuid, setting_name, Box::new(done));
    }
}

fn next_id(inner: &Inner) -> u64 {
    let id = inner.next_id.get() + 1;
    inner.next_id.set(id);
    id
}

fn call(inner: &Rc<Inner>, path: &str, interface: &str, method: &str, arguments: Arguments, done: impl FnOnce(&Reply) + 'static) {
    let Some(bus) = &inner.bus else {
        done(&Err(Error::new("org.freedesktop.DBus.Error.Disconnected", "There is no session bus")));
        return;
    };
    let id = next_id(inner);
    let weak = Rc::downgrade(inner);
    let target = Target::new(SERVICE, path, interface);
    let call = bus.call_arguments_async(&target, method, &arguments, CallOptions::default(), move |reply| {
        let Some(inner) = weak.upgrade() else { return };
        inner.pending.borrow_mut().remove(&id);
        done(&reply);
    });
    if call.is_pending() {
        inner.pending.borrow_mut().insert(id, call);
    } else {
        call.detach();
    }
}

fn load(inner: &Rc<Inner>, uuid: &str, setting_name: &str, done: Box<dyn FnOnce(&Secrets)>) {
    // "plain" sends the secret unencrypted, which is what libsecret falls
    // back to as well; the session bus never leaves the machine.
    let weak = Rc::downgrade(inner);
    let attributes: BTreeMap<String, String> =
        [("connection-uuid".to_owned(), uuid.to_owned()), ("setting-name".to_owned(), setting_name.to_owned())].into();
    call(
        inner,
        SERVICE_PATH,
        SERVICE_INTERFACE,
        "OpenSession",
        vec![variant::string("plain"), variant::wrapped(&variant::string(""))],
        move |reply| {
            let Some(inner) = weak.upgrade() else { return };
            let Some(session) = bus::value::<OwnedObjectPath>(reply, 1) else {
                done(&Secrets::new());
                return;
            };
            let session = session.as_str().to_owned();
            let weak = Rc::downgrade(&inner);
            search(&inner, &attributes, move |items| {
                let Some(inner) = weak.upgrade() else { return };
                if items.is_empty() {
                    close_session(&inner, &session);
                    done(&Secrets::new());
                    return;
                }
                read_items(&inner, items, session, done);
            });
        },
    );
}

fn read_items(inner: &Rc<Inner>, items: Paths, session: String, done: Box<dyn FnOnce(&Secrets)>) {
    struct Pending {
        secrets: Secrets,
        calls: usize,
        done: Option<Box<dyn FnOnce(&Secrets)>>,
    }
    let pending = Rc::new(RefCell::new(Pending { secrets: Secrets::new(), calls: items.len(), done: Some(done) }));
    let settle = {
        let weak = Rc::downgrade(inner);
        let pending = pending.clone();
        let session = session.clone();
        Rc::new(move || {
            let finished = {
                let mut pending = pending.borrow_mut();
                pending.calls -= 1;
                pending.calls == 0
            };
            if !finished {
                return;
            }
            if let Some(inner) = weak.upgrade() {
                close_session(&inner, &session);
            }
            let (secrets, done) = {
                let mut pending = pending.borrow_mut();
                (pending.secrets.clone(), pending.done.take())
            };
            if let Some(done) = done {
                done(&secrets);
            }
        })
    };
    for item in items {
        let weak = Rc::downgrade(inner);
        let (pending, settle, session) = (pending.clone(), settle.clone(), session.clone());
        let item_path = item.clone();
        call(
            inner,
            &item,
            PROPERTIES_INTERFACE,
            "Get",
            vec![variant::string(ITEM_INTERFACE), variant::string("Attributes")],
            move |reply| {
                let map = bus::value::<OwnedValue>(reply, 0).and_then(|value| variant::get::<BTreeMap<String, String>>(&value));
                let name = map.and_then(|map| map.get("setting-key").cloned()).filter(|key| !key.is_empty());
                let (Some(name), Some(inner)) = (name, weak.upgrade()) else {
                    settle();
                    return;
                };
                call(&inner, &item_path, ITEM_INTERFACE, "GetSecret", vec![variant::object_path(&session)], move |reply| {
                    if let Some((_, _, value, _)) = bus::value::<(OwnedObjectPath, Vec<u8>, Vec<u8>, String)>(reply, 0) {
                        pending.borrow_mut().secrets.insert(name, String::from_utf8_lossy(&value).into_owned());
                    }
                    settle();
                });
            },
        );
    }
}

fn search(inner: &Rc<Inner>, attributes: &BTreeMap<String, String>, done: impl FnOnce(Paths) + 'static) {
    let weak = Rc::downgrade(inner);
    call(inner, SERVICE_PATH, SERVICE_INTERFACE, "SearchItems", vec![variant::string_map(attributes)], move |reply| {
        let unlocked = paths(bus::value::<Vec<OwnedObjectPath>>(reply, 0));
        let locked = paths(bus::value::<Vec<OwnedObjectPath>>(reply, 1));
        let (Some(unlocked), Some(locked), Some(inner)) = (unlocked, locked, weak.upgrade()) else {
            done(Paths::new());
            return;
        };
        unlock(&inner, locked, move |paths| {
            let mut all = unlocked;
            all.extend(paths);
            done(all);
        });
    });
}

fn unlock(inner: &Rc<Inner>, objects: Paths, done: impl FnOnce(Paths) + 'static) {
    if objects.is_empty() {
        done(Paths::new());
        return;
    }
    let weak = Rc::downgrade(inner);
    call(inner, SERVICE_PATH, SERVICE_INTERFACE, "Unlock", vec![variant::object_path_list(&objects)], move |reply| {
        let unlocked = paths(bus::value::<Vec<OwnedObjectPath>>(reply, 0));
        let prompt_path = bus::value::<OwnedObjectPath>(reply, 1);
        let (Some(unlocked), Some(prompt_path), Some(inner)) = (unlocked, prompt_path, weak.upgrade()) else {
            done(Paths::new());
            return;
        };
        if prompt_path.as_str() == "/" {
            done(unlocked);
            return;
        }
        prompt(&inner, prompt_path.as_str(), move |dismissed, result| {
            let mut all = unlocked;
            if !dismissed {
                all.extend(result);
            }
            done(all);
        });
    });
}

fn prompt(inner: &Rc<Inner>, prompt: &str, done: impl FnOnce(bool, Paths) + 'static) {
    let id = next_id(inner);
    let done: Rc<RefCell<Option<Box<dyn FnOnce(bool, Paths)>>>> = Rc::new(RefCell::new(Some(Box::new(done))));
    let weak: Weak<Inner> = Rc::downgrade(inner);
    let finish = Rc::new(move |dismissed: bool, result: Paths| {
        let Some(callback) = done.borrow_mut().take() else { return };
        let Some(inner) = weak.upgrade() else { return };
        // Dropping the entry stops its timer and its match.
        let entry = inner.prompts.borrow_mut().remove(&id);
        drop(entry);
        callback(dismissed, result);
    });

    let proxy = Proxy::new(inner.bus.as_ref(), SERVICE, prompt, PROMPT_INTERFACE);
    let completed = {
        let finish = finish.clone();
        proxy.on_signal("Completed", move |message| {
            let dismissed = variant::argument::<bool>(message, 0).unwrap_or(true);
            let result = variant::argument::<OwnedValue>(message, 1)
                .and_then(|value| variant::get::<Vec<OwnedObjectPath>>(&value))
                .map(|paths| paths.into_iter().map(|path| path.as_str().to_owned()).collect())
                .unwrap_or_default();
            finish(dismissed, result);
        })
    };
    // A prompt the service never completes - it crashed, or the dialog was
    // lost - counts as dismissed instead of keeping the callback chain.
    let timer = Timer::new();
    timer.set_single_shot(true);
    {
        let finish = finish.clone();
        timer.set_on_timeout(move || finish(true, Paths::new()));
    }
    timer.start_with(PROMPT_TIMEOUT);
    inner.prompts.borrow_mut().insert(id, (completed, timer));

    call(inner, prompt, PROMPT_INTERFACE, "Prompt", vec![variant::string("")], move |reply| {
        if reply.is_err() {
            finish(true, Paths::new());
        }
    });
}

fn close_session(inner: &Rc<Inner>, session: &str) {
    call(inner, session, SESSION_INTERFACE, "Close", vec![], |_| {});
}
