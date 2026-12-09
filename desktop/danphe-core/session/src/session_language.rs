// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Follows the session language danphe-services keeps: when the person
//! picks another one, the session's language variables and locale are set
//! again, so what it starts from then on, and its own notifications, are in
//! the new language.

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;

use futures_lite::{StreamExt, future};
use zbus::message::Type;
use zbus::{Connection, MatchRule, MessageStream};

use crate::calls;
use crate::task::{self, NameOwners, Task};

const SERVICE: &str = "org.danphe.Services";
const PATH: &str = "/org/danphe/Services/Language";
const INTERFACE: &str = "org.danphe.Services.Language";

/// The C library's locale from the environment, with the C numeric
/// formats the session's own text needs.
pub fn set_process_locale() {
    // SAFETY: on the main thread, which alone changes the locale.
    unsafe {
        libc::setlocale(libc::LC_ALL, c"".as_ptr());
        libc::setlocale(libc::LC_NUMERIC, c"C".as_ptr());
    }
}

/// Sets LANG, LANGUAGE and the LC_ variables (an empty value removes one),
/// then the locale; false when nothing differed.
pub fn apply(variables: &HashMap<String, String>) -> bool {
    let differs = variables.iter().any(|(name, value)| {
        let current = std::env::var_os(name);
        if value.is_empty() { current.is_some() } else { current.is_none_or(|current| current != value.as_str()) }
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
    set_process_locale();
    true
}

type Pending = Pin<Box<dyn Future<Output = Option<HashMap<String, String>>>>>;

async fn environment(connection: Connection) -> Option<HashMap<String, String>> {
    calls::language_environment(&connection).await
}

enum Event {
    Signal(Option<zbus::Message>),
    Owner(Option<String>),
    Answer(Option<HashMap<String, String>>),
}

/// Follows languageChanged from the owner of danphe-services' name: each
/// one asks for the new variables, and an answer still awaited when the
/// next one comes is dropped.
pub fn follow(connection: Connection) -> Task {
    task::spawn(async move {
        let rule = MatchRule::builder()
            .msg_type(Type::Signal)
            .sender(SERVICE)
            .and_then(|rule| rule.path(PATH))
            .and_then(|rule| rule.interface(INTERFACE))
            .and_then(|rule| rule.member("languageChanged"))
            .map(|rule| rule.build());
        let mut owners = NameOwners::new(&connection, SERVICE).await;
        let Ok(rule) = rule else { return };
        let Ok(mut signals) = MessageStream::for_match_rule(rule, &connection, None).await else { return };
        // Until the owner is known the signals wait.
        let mut owner: Option<String> = None;
        let mut held: Vec<zbus::Message> = Vec::new();
        let mut owners_open = true;
        let mut pending: Option<Pending> = None;
        loop {
            let signal = async { Event::Signal(signals.next().await.and_then(Result::ok)) };
            let next_owner = async {
                if owners_open { Event::Owner(owners.next().await) } else { future::pending().await }
            };
            let answer = async {
                match pending.as_mut() {
                    Some(call) => Event::Answer(call.await),
                    None => future::pending().await,
                }
            };
            let event = future::or(future::or(next_owner, signal), answer).await;
            let mut ask = false;
            match event {
                Event::Owner(None) => owners_open = false,
                Event::Owner(Some(new)) => {
                    let first = owner.is_none();
                    if first {
                        ask = !new.is_empty() && held.iter().any(|message| sent_by(message, &new));
                        held.clear();
                    }
                    owner = Some(new);
                }
                Event::Signal(None) => return,
                Event::Signal(Some(message)) => match &owner {
                    None => held.push(message),
                    Some(current) => ask = !current.is_empty() && sent_by(&message, current),
                },
                Event::Answer(variables) => {
                    pending = None;
                    if let Some(variables) = variables {
                        apply(&variables);
                    }
                }
            }
            if ask {
                pending = Some(Box::pin(environment(connection.clone())));
            }
        }
    })
}

fn sent_by(message: &zbus::Message, owner: &str) -> bool {
    message.header().sender().is_some_and(|sender| sender.as_str() == owner)
}
