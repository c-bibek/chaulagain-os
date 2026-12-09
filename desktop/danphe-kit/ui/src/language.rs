// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Follows the session language Danphe's services keep: when the person
//! picks another one, the program's language variables and locale are set
//! again and [`crate::Application::language_changed`] fires, for texts to
//! be translated again.

use std::collections::HashMap;

use danphe_base::LoopHandle;
use zbus::blocking::{Connection, MessageIterator, Proxy};
use zbus::{MatchRule, message};

const SERVICE: &str = "org.danphe.Services";
const PATH: &str = "/org/danphe/Services/Language";
const INTERFACE: &str = "org.danphe.Services.Language";

fn environment(connection: &Connection) -> Option<HashMap<String, String>> {
    let proxy = Proxy::new(connection, SERVICE, PATH, INTERFACE).ok()?;
    proxy.get_property::<HashMap<String, String>>("environment").ok()
}

/// Sets LANG, LANGUAGE and the LC_ variables (an empty value removes one)
/// and the C library's locale; false when nothing differed.
pub(crate) fn apply(variables: &HashMap<String, String>) -> bool {
    let differs = variables.iter().any(|(name, value)| {
        let current = std::env::var(name).ok();
        if value.is_empty() { current.is_some() } else { current.as_deref() != Some(value) }
    });
    if !differs {
        return false;
    }
    for (name, value) in variables {
        // SAFETY: on the main thread. Other threads only read the
        // environment, and the C library keeps replaced strings alive.
        unsafe {
            if value.is_empty() {
                std::env::remove_var(name);
            } else {
                std::env::set_var(name, value);
            }
        }
    }
    // SAFETY: as above; the locale is read again from the variables, and
    // numbers keep the "C" decimal point, as at the start.
    unsafe {
        libc::setlocale(libc::LC_ALL, c"".as_ptr());
        libc::setlocale(libc::LC_NUMERIC, c"C".as_ptr());
    }
    true
}

/// Waits for language changes on a thread of its own and hands the new
/// variables to `changed` on the main loop.
pub(crate) fn follow(handle: LoopHandle, changed: fn(HashMap<String, String>)) {
    let Ok(connection) = Connection::session() else { return };
    std::thread::Builder::new()
        .name("language".into())
        .spawn(move || {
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
                let Some(variables) = environment(&connection) else { continue };
                if !handle.post(move || changed(variables)) {
                    break;
                }
            }
        })
        .ok();
}
