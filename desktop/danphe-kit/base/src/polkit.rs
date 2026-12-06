// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Asking polkit whether the program on the other end of a D-Bus call may
//! do something, as Danphe's system services do before acting for it.

use std::collections::HashMap;
use std::time::Duration;

use zbus::zvariant::Value;

/// May polkit ask the person (for a password) before it answers?
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Interaction {
    /// No: a caller the policy doesn't allow outright is refused.
    None,
    /// Yes: polkit's agent may ask, which can take a while.
    Allowed,
}

/// polkit's answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Authorization {
    pub authorized: bool,
    /// Not authorized, but would be after the person answered a challenge.
    pub challenge: bool,
    pub details: HashMap<String, String>,
}

/// How long polkit may take by default.
pub const TIMEOUT: Duration = Duration::from_secs(30);

/// Whether the bus client `sender` (a unique name such as ":1.42") may do
/// `action`, an action id from a polkit policy file; [`TIMEOUT`] for an
/// answer.
pub async fn check(
    connection: &zbus::Connection,
    sender: &str,
    action: &str,
    interaction: Interaction,
) -> zbus::Result<Authorization> {
    check_with_timeout(connection, sender, action, interaction, TIMEOUT).await
}

/// [`check`], waiting up to `timeout` for the answer: an interactive check
/// waits for the person to type a password, which a service may allow
/// minutes for.
pub async fn check_with_timeout(
    connection: &zbus::Connection,
    sender: &str,
    action: &str,
    interaction: Interaction,
    timeout: Duration,
) -> zbus::Result<Authorization> {
    let mut details: HashMap<&str, Value> = HashMap::new();
    details.insert("name", Value::from(sender));
    let subject = ("system-bus-name", details);
    let flags: u32 = match interaction {
        Interaction::None => 0,
        Interaction::Allowed => 1,
    };
    let proxy = zbus::Proxy::new(
        connection,
        "org.freedesktop.PolicyKit1",
        "/org/freedesktop/PolicyKit1/Authority",
        "org.freedesktop.PolicyKit1.Authority",
    )
    .await?;
    let arguments = (subject, action, HashMap::<&str, &str>::new(), flags, "");
    let call = proxy.call::<_, _, (bool, bool, HashMap<String, String>)>("CheckAuthorization", &arguments);
    let (authorized, challenge, details) = with_timeout(call, timeout).await?;
    Ok(Authorization { authorized, challenge, details })
}

// The call, or an error once `limit` has passed, in the words the C++
// services logged then (sd-bus's).
async fn with_timeout<T>(call: impl std::future::Future<Output = zbus::Result<T>>, limit: Duration) -> zbus::Result<T> {
    use futures_lite::FutureExt;
    let timeout = async {
        async_io::Timer::after(limit).await;
        Err(zbus::Error::Failure("Method call timed out".into()))
    };
    call.or(timeout).await
}
