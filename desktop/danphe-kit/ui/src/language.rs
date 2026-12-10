// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Follows the session language and region Danphe's services keep: when the
//! person picks another one, the program's language variables, locale and
//! regional formats are set again and [`crate::Application::language_changed`]
//! fires, for texts to be translated again.

use std::collections::HashMap;

use danphe_base::LoopHandle;
use danphe_base::session_language::SessionLanguage;
use zbus::blocking::{Connection, MessageIterator, Proxy};
use zbus::{MatchRule, message};

const SERVICE: &str = "org.danphe.Services";
const PATH: &str = "/org/danphe/Services/Language";
const INTERFACE: &str = "org.danphe.Services.Language";

thread_local! {
    // The main thread's: made when the application starts following, which
    // applies the session's region to the formats at once.
    static SESSION: SessionLanguage = SessionLanguage::without_bus();
}

fn environment(connection: &Connection) -> Option<HashMap<String, String>> {
    let proxy = Proxy::new(connection, SERVICE, PATH, INTERFACE).ok()?;
    proxy.get_property::<HashMap<String, String>>("environment").ok()
}

/// Sets LANG, LANGUAGE and the LC_ variables (an empty value removes one),
/// the C library's locale and the session's region; false when nothing
/// differed.
pub(crate) fn apply(variables: &HashMap<String, String>) -> bool {
    SESSION.with(|session| session.language_changed(Some(variables)))
}

/// Waits for language changes on a thread of its own and hands the new
/// variables to `changed` on the main loop; none when they could not be
/// read, so that a change of region alone still counts.
pub(crate) fn follow(handle: LoopHandle, changed: fn(HashMap<String, String>)) {
    SESSION.with(|_| ());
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
                let variables = environment(&connection).unwrap_or_default();
                if !handle.post(move || changed(variables)) {
                    break;
                }
            }
        })
        .ok();
}
