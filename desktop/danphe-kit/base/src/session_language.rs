// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Following the session language and region that danphe-services keeps:
//! when they change, the process's language variables, locale and regional
//! preferences ([`Locale::set_system_preferences`]) are set again and
//! `changed` fires. The ui's Application holds one; a process without it,
//! such as a daemon, makes its own.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::{Rc, Weak};

use crate::event_loop::{EventLoop, LoopHandle};
use crate::locale::{Locale, RegionalPreferences};
use crate::signal::Signal;

const SERVICE: &str = "org.danphe.Services";
const PATH: &str = "/org/danphe/Services/Language";
const INTERFACE: &str = "org.danphe.Services.Language";

struct Inner {
    preferences: RefCell<RegionalPreferences>,
    changed: Signal<()>,
}

thread_local! {
    // The followers of this thread, by number, for results posted from the
    // D-Bus thread.
    static FOLLOWERS: RefCell<HashMap<u64, Weak<Inner>>> = RefCell::new(HashMap::new());
    static NEXT: Cell<u64> = const { Cell::new(1) };
}

pub struct SessionLanguage {
    inner: Rc<Inner>,
    id: u64,
}

impl SessionLanguage {
    /// Makes [`Locale::system`] follow the session's region now, and follows
    /// the session's language and region on the session bus from now on,
    /// on this loop.
    pub fn new(event_loop: &EventLoop) -> SessionLanguage {
        let language = SessionLanguage::without_bus();
        follow(event_loop.handle(), language.id);
        language
    }

    /// The region read and applied once, without following the bus; for
    /// tests and for a caller that hands changes in through
    /// [`SessionLanguage::language_changed`].
    pub fn without_bus() -> SessionLanguage {
        let preferences = RegionalPreferences::read(&RegionalPreferences::session_path());
        Locale::set_system_preferences(Some(preferences.clone()));
        Locale::reload_system();
        let inner = Rc::new(Inner {
            preferences: RefCell::new(preferences),
            changed: Signal::new(),
        });
        let id = NEXT.with(|next| next.replace(next.get() + 1));
        FOLLOWERS.with(|followers| followers.borrow_mut().insert(id, Rc::downgrade(&inner)));
        SessionLanguage { inner, id }
    }

    /// Fires after the language or the region changed.
    pub fn changed(&self) -> &Signal<()> {
        &self.inner.changed
    }

    /// What the service's languageChanged brings: the environment it now
    /// gives programs, or none when it could not be read. The region is
    /// read again from its settings, which it syncs before it signals.
    /// True when anything changed, after `changed` fired.
    pub fn language_changed(&self, environment: Option<&HashMap<String, String>>) -> bool {
        language_changed(&self.inner, environment)
    }

    /// Sets LANG, LANGUAGE and the LC_ variables, an empty value removing
    /// one; then the C library's locale and [`Locale::system`] again. False
    /// when nothing differed.
    pub fn apply(variables: &HashMap<String, String>) -> bool {
        let differs = variables.iter().any(|(name, value)| {
            let current = std::env::var_os(name);
            if value.is_empty() { current.is_some() } else { current.as_deref() != Some(std::ffi::OsStr::new(value)) }
        });
        if !differs {
            return false;
        }
        for (name, value) in variables {
            // SAFETY: threads reading the environment meanwhile are safe as
            // long as only set variables are replaced: the C library keeps
            // their previous strings.
            unsafe {
                if value.is_empty() {
                    std::env::remove_var(name);
                } else {
                    std::env::set_var(name, value);
                }
            }
        }
        Locale::set_process_locale();
        Locale::reload_system();
        true
    }
}

fn language_changed(inner: &Inner, environment: Option<&HashMap<String, String>>) -> bool {
    let preferences = RegionalPreferences::read(&RegionalPreferences::session_path());
    let region = preferences != *inner.preferences.borrow();
    if region {
        Locale::set_system_preferences(Some(preferences.clone()));
        *inner.preferences.borrow_mut() = preferences;
    }
    let language = environment.is_some_and(SessionLanguage::apply);
    if region && !language {
        Locale::reload_system();
    }
    if region || language {
        inner.changed.emit(&());
    }
    region || language
}

impl Drop for SessionLanguage {
    fn drop(&mut self) {
        FOLLOWERS.with(|followers| followers.borrow_mut().remove(&self.id));
        Locale::set_system_preferences(None);
    }
}

// On the loop's thread: hands a change to the follower it is for.
fn deliver(id: u64, environment: Option<HashMap<String, String>>) {
    let inner = FOLLOWERS.with(|followers| followers.borrow().get(&id).and_then(Weak::upgrade));
    if let Some(inner) = inner {
        language_changed(&inner, environment.as_ref());
    }
}

// Waits for the service's languageChanged on a thread of its own and hands
// the new environment to the loop.
fn follow(handle: LoopHandle, id: u64) {
    use zbus::blocking::{Connection, MessageIterator, Proxy};
    use zbus::{MatchRule, message};

    let Ok(connection) = Connection::session() else { return };
    let _ = std::thread::Builder::new().name("session-language".into()).spawn(move || {
        let Ok(rule) = MatchRule::builder()
            .msg_type(message::Type::Signal)
            .sender(SERVICE)
            .and_then(|rule| rule.path(PATH))
            .and_then(|rule| rule.interface(INTERFACE))
            .and_then(|rule| rule.member("languageChanged"))
            .map(|rule| rule.build())
        else {
            return;
        };
        let Ok(messages) = MessageIterator::for_match_rule(rule, &connection, None) else { return };
        for message in messages {
            if message.is_err() {
                break;
            }
            let environment = Proxy::new(&connection, SERVICE, PATH, INTERFACE)
                .ok()
                .and_then(|proxy| proxy.get_property::<HashMap<String, String>>("environment").ok());
            if !handle.post(move || deliver(id, environment)) {
                break;
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn apply_sets_and_removes_variables() {
        let _serial = crate::locale::SYSTEM_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let name = "DANPHE_SESSION_LANGUAGE_TEST";
        let mut variables = HashMap::new();
        variables.insert(name.to_owned(), "set".to_owned());
        assert!(SessionLanguage::apply(&variables));
        assert_eq!(std::env::var(name).as_deref(), Ok("set"));
        assert!(!SessionLanguage::apply(&variables));
        variables.insert(name.to_owned(), String::new());
        assert!(SessionLanguage::apply(&variables));
        assert!(std::env::var_os(name).is_none());
        assert!(!SessionLanguage::apply(&variables));
    }

    #[test]
    // The service's environment property, as danphe-services serves it.
    fn the_environment_is_a_string_map() {
        use zbus::zvariant::Type;
        assert_eq!(HashMap::<String, String>::SIGNATURE.to_string(), "a{ss}");
    }

    #[test]
    fn follows_the_region_and_lets_go_when_dropped() {
        let _serial = crate::locale::SYSTEM_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let language = SessionLanguage::without_bus();
        let fired = Rc::new(Cell::new(0));
        let f = fired.clone();
        let _subscription = language.changed().connect(move |_| f.set(f.get() + 1));
        // Nothing changed: the same settings, no environment.
        assert!(!language.language_changed(None));
        assert_eq!(fired.get(), 0);
        drop(language);
        assert!(FOLLOWERS.with(|followers| followers.borrow().is_empty()));
    }
}
