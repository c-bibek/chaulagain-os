// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Every call the session makes on other services, with the types those
//! services take and answer, as read on a running system with busctl
//! introspect: the user manager, logind, the login screen, the compositor's
//! application list, the notification server and danphe-services. The
//! application runtime's calls are in danphe-core-common.

use std::collections::HashMap;
use std::time::Duration;

use zbus::Connection;
use zbus::message::{Flags, Message};
use zbus::zvariant::{OwnedObjectPath, Value};

use crate::bus::{self, DEFAULT_TIMEOUT};

/// (ssssssouso): a unit as the user manager lists it.
pub type UnitInfo = (String, String, String, String, String, String, OwnedObjectPath, u32, String, OwnedObjectPath);

const SYSTEMD: &str = "org.freedesktop.systemd1";
const SYSTEMD_PATH: &str = "/org/freedesktop/systemd1";
const SYSTEMD_MANAGER: &str = "org.freedesktop.systemd1.Manager";

/// The user manager's environment: the Environment property, as.
pub async fn systemd_environment(connection: &Connection) -> Option<Vec<String>> {
    bus::property::<Vec<String>>(connection, SYSTEMD, SYSTEMD_PATH, SYSTEMD_MANAGER, "Environment").await.ok()
}

/// The applications' scopes that are still up: ListUnitsByPatterns (asas)
/// -> a(ssssssouso). Nothing without an answer of that type.
pub async fn application_units(connection: &Connection) -> Option<Vec<UnitInfo>> {
    let reply = bus::call(
        connection,
        SYSTEMD,
        SYSTEMD_PATH,
        SYSTEMD_MANAGER,
        "ListUnitsByPatterns",
        &(vec!["active", "activating", "deactivating"], vec!["app-*.scope"]),
        DEFAULT_TIMEOUT,
    )
    .await
    .ok()?;
    reply.body().deserialize().ok()
}

/// The compositor asks every application to quit: QuitAll () -> ss, the
/// outcome ("quit", "cancelled", ...) and the application that kept the
/// session. No time limit: the person may take as long as they like over
/// an unsaved document. Nothing without an answer of that type.
pub async fn quit_all_applications(connection: &Connection) -> Option<(String, String)> {
    let reply = bus::call(
        connection,
        "org.danphe.Applications1",
        "/org/danphe/Applications1",
        "org.danphe.Applications1",
        "QuitAll",
        &(),
        Duration::from_millis(i32::MAX as u64),
    )
    .await
    .ok()?;
    reply.body().deserialize().ok()
}

/// Brings the login screen up before the session ends: the display
/// manager's SwitchToGreeter (), waited for 15 seconds.
pub async fn switch_to_greeter(system: &Connection) -> Result<(), bus::Error> {
    bus::call(
        system,
        "org.danphe.DisplayManager",
        "/org/danphe/DisplayManager",
        "org.danphe.DisplayManager",
        "SwitchToGreeter",
        &(),
        Duration::from_secs(15),
    )
    .await
    .map(|_| ())
}

/// logind's Reboot, PowerOff or Suspend (b), interactive: polkit may ask
/// for a password instead of refusing outright.
pub async fn logind(system: &Connection, method: &str) -> Result<(), bus::Error> {
    bus::call(
        system,
        "org.freedesktop.login1",
        "/org/freedesktop/login1",
        "org.freedesktop.login1.Manager",
        method,
        &(true,),
        DEFAULT_TIMEOUT,
    )
    .await
    .map(|_| ())
}

/// danphe-services' language variables: the environment property of
/// org.danphe.Services.Language, a{ss}.
pub async fn language_environment(connection: &Connection) -> Option<HashMap<String, String>> {
    bus::property::<HashMap<String, String>>(
        connection,
        "org.danphe.Services",
        "/org/danphe/Services/Language",
        "org.danphe.Services.Language",
        "environment",
    )
    .await
    .ok()
}

/// A notification from the session: Notify (susssasa{sv}i), urgency
/// normal, kept until dismissed, sent without waiting for an answer and
/// only to a notification server that runs already.
pub fn notification(sender: &str, icon: &str, summary: &str, body: &str) -> zbus::Result<Message> {
    let mut hints: HashMap<&str, Value<'_>> = HashMap::new();
    hints.insert("urgency", Value::U8(1));
    Message::method_call("/org/freedesktop/Notifications", "Notify")?
        .destination("org.freedesktop.Notifications")?
        .interface("org.freedesktop.Notifications")?
        .with_flags(Flags::NoAutoStart)?
        .with_flags(Flags::NoReplyExpected)?
        .build(&(sender, 0u32, icon, summary, body, Vec::<String>::new(), hints, -1i32))
}
