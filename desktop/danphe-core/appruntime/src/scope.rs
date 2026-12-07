// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Transient systemd scopes for launched applications, named
//! app-danphe-<AppID>-<pid>.scope as the desktop entry specification asks,
//! which is how xdg-desktop-portal learns the app id of a host application.

use zbus::Connection;
use zbus::message::{Flags, Message};
use zbus::zvariant::{OwnedObjectPath, Value};

use crate::calls::call_detached;

const PREFIX: &str = "app-danphe-";
const SYSTEMD: &str = "org.freedesktop.systemd1";
const MANAGER_PATH: &str = "/org/freedesktop/systemd1";
const MANAGER: &str = "org.freedesktop.systemd1.Manager";

// (ssssssouso): a unit as the manager lists it; only the name is read.
type UnitInfo = (String, String, String, String, String, String, OwnedObjectPath, u32, String, OwnedObjectPath);

// systemd's unit name escaping: [a-zA-Z0-9:_.] pass, a leading '.' and
// everything else become \xNN of the UTF-8 byte.
fn escape(text: &str) -> String {
    let mut result = String::with_capacity(text.len());
    for (i, &c) in text.as_bytes().iter().enumerate() {
        if c.is_ascii_alphanumeric() || c == b':' || c == b'_' || (c == b'.' && i > 0) {
            result.push(c as char);
        } else {
            result.push_str(&format!("\\x{c:02x}"));
        }
    }
    result
}

/// The unit name, with the app id escaped the way systemd escapes unit names.
pub fn unit_name(app_id: &str, pid: u32) -> String {
    format!("{PREFIX}{}-{pid}.scope", escape(app_id))
}

/// Whether `unit_name` is the scope adopt() names for `pid`, whatever its
/// app id.
pub fn names_process(unit_name: &str, pid: u32) -> bool {
    let suffix = format!("-{pid}.scope");
    if unit_name.len() <= PREFIX.len() + suffix.len() || !unit_name.starts_with(PREFIX) || !unit_name.ends_with(&suffix) {
        return false;
    }
    // escape() leaves no dash in the app id.
    !unit_name[PREFIX.len()..unit_name.len() - suffix.len()].contains('-')
}

// The manager's units in those states whose names match the pattern;
// `then` gets their names, and nothing is done when they cannot be listed.
async fn list_units<F>(
    connection: &Connection,
    states: &'static [&'static str],
    pattern: String,
    then: impl FnOnce(Connection, Vec<String>) -> F + Send + 'static,
) where
    F: std::future::Future<Output = ()> + Send + 'static,
{
    let caller = connection.clone();
    let call = async move {
        let body = (states, vec![pattern]);
        caller.call_method(Some(SYSTEMD), MANAGER_PATH, Some(MANAGER), "ListUnitsByPatterns", &body).await
    };
    let sender = connection.clone();
    call_detached(connection, call, move |reply| async move {
        let units = reply.and_then(|reply| reply.body().deserialize::<Vec<UnitInfo>>().map_err(|_| String::new()));
        match units {
            Ok(units) => then(sender, units.into_iter().map(|unit| unit.0).collect()).await,
            Err(message) => warning!("AppRuntime: cannot list the application scopes: {message}"),
        }
    })
    .await;
}

// A call to the manager that asks for no reply.
fn without_reply(builder: zbus::Result<zbus::message::Builder<'_>>) -> zbus::Result<zbus::message::Builder<'_>> {
    builder
        .and_then(|builder| builder.destination(SYSTEMD))
        .and_then(|builder| builder.interface(MANAGER))
        .and_then(|builder| builder.with_flags(Flags::NoReplyExpected))
}

/// Moves the process into its own scope under the user manager. Failure
/// is logged and otherwise ignored: the application runs either way.
pub async fn adopt(connection: &Connection, app_id: &str, pid: u32) {
    if app_id.is_empty() || pid == 0 {
        return;
    }
    let caller = connection.clone();
    let unit = unit_name(app_id, pid);
    let call = async move {
        let properties: Vec<(&str, Value<'_>)> =
            vec![("PIDs", Value::from(vec![pid])), ("CollectMode", Value::from("inactive-or-failed"))];
        let auxiliary: Vec<(&str, Vec<(&str, Value<'_>)>)> = Vec::new();
        let body = (unit.as_str(), "fail", properties, auxiliary);
        caller.call_method(Some(SYSTEMD), MANAGER_PATH, Some(MANAGER), "StartTransientUnit", &body).await
    };
    let app_id = app_id.to_owned();
    call_detached(connection, call, move |reply| async move {
        if let Err(message) = reply {
            warning!("AppRuntime: no systemd scope for {app_id} {pid} {message}");
        }
    })
    .await;
}

/// Sends SIGKILL to every process left in the scope. A scope that already
/// went with its last process is no failure.
pub async fn kill_all(connection: &Connection, unit_name: &str) {
    let message = without_reply(Message::method_call(MANAGER_PATH, "KillUnit"))
        .and_then(|builder| builder.build(&(unit_name, "all", libc::SIGKILL)));
    if let Ok(message) = message {
        let _ = connection.send(&message).await;
    }
}

/// kill_all() for the scope adopt() made for `pid`, found by its unit
/// name, so the app id need not be known.
pub async fn kill_all_of(connection: &Connection, pid: u32) -> bool {
    let pattern = format!("{PREFIX}*-{pid}.scope");
    list_units(connection, &["active", "activating", "deactivating"], pattern, move |sender, units| async move {
        for unit in units.iter().filter(|unit| names_process(unit, pid)) {
            kill_all(&sender, unit).await;
        }
    })
    .await;
    true
}

/// Asks the user manager to stop every application scope that is up: the
/// ones adopt() made and those applications moved themselves into, which
/// the runtime no longer tracks. systemd ends their processes as the end
/// of a session does, SIGTERM first and SIGKILL after its timeout.
pub async fn stop_all(connection: &Connection) {
    list_units(connection, &["active", "activating"], "app-*.scope".to_owned(), |sender, units| async move {
        for unit in units {
            let message = without_reply(Message::method_call(MANAGER_PATH, "StopUnit"))
                .and_then(|builder| builder.build(&(unit.as_str(), "replace")));
            if let Ok(message) = message {
                let _ = sender.send(&message).await;
            }
        }
    })
    .await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_follow_the_desktop_entry_specification() {
        assert_eq!(unit_name("org.example.Studio", 4242), "app-danphe-org.example.Studio-4242.scope");
        // Dashes must not be mistaken for the launcher and random separators.
        assert_eq!(unit_name("danphe-filemanager", 7), "app-danphe-danphe\\x2dfilemanager-7.scope");
        assert_eq!(unit_name(".hidden app", 1), "app-danphe-\\x2ehidden\\x20app-1.scope");
        assert_eq!(
            unit_name("org.example.Mail-alarm-notify", 2437),
            "app-danphe-org.example.Mail\\x2dalarm\\x2dnotify-2437.scope"
        );
        assert_eq!(unit_name("caf\u{e9}", 3), "app-danphe-caf\\xc3\\xa9-3.scope");
    }

    #[test]
    fn unit_names_match_only_their_own_process() {
        assert!(names_process(&unit_name("org.example.Studio", 123), 123));
        assert!(names_process(&unit_name("danphe-filemanager", 123), 123));
        assert!(!names_process(&unit_name("org.example.Studio", 9123), 123));
        assert!(!names_process(&unit_name("org.example.Studio", 1234), 123));
        assert!(!names_process(&unit_name("org.example.Studio", 123), 23));
        assert!(!names_process("app-danphe-org.example.Studio-0123.scope", 123));
        assert!(!names_process("app-danphe-org.example.Studio-123.service", 123));
        // Only the runtime's scopes, which always carry an app id.
        assert!(!names_process("app-other-org.example.Terminal-123.scope", 123));
        assert!(!names_process("app-danphe--123.scope", 123));
        assert!(!names_process("app-danphe-123.scope", 123));
        // A dash the escaping would have removed is a different unit.
        assert!(!names_process("app-danphe-org.example.Studio-9-123.scope", 123));
    }
}
