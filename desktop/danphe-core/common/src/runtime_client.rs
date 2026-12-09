// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The session's application runtime, org.danphe.AppRuntime, as the other
//! core programs use it. A call waits at most five seconds: a runtime that
//! stops answering must not hold its caller for the bus's half minute.
//!
//! Each call comes as a future, for callers on an executor, and in
//! [`blocking`], for callers on a loop of their own. A blocking call must
//! not be made on the thread that reads the connection.

use std::ffi::OsStr;
use std::time::Duration;

use futures_lite::future;
use zbus::Connection;
use zbus::message::Message;

use crate::detached_process::start_detached;
use crate::environment::{Environment, process_environment};
use crate::{language, proxy};

pub const SERVICE: &str = "org.danphe.AppRuntime";
pub const PATH: &str = "/AppRuntime";
pub const INTERFACE: &str = "org.danphe.AppRuntime";
/// How long a call waits for the runtime's answer.
pub const TIMEOUT: Duration = Duration::from_secs(5);

/// What an application is started in when the runtime does not start it:
/// this process's environment without its Wayland connection or
/// activation token, with `activation_token` when there is one, and with
/// the person's languages and proxy.
pub fn application_environment(activation_token: &str) -> Environment {
    // A WAYLAND_SOCKET this process inherited is its own connection, and may
    // be a privileged one; nothing it launches may share it.
    let mut environment = process_environment();
    environment.remove(OsStr::new("WAYLAND_SOCKET"));
    environment.remove(OsStr::new("XDG_ACTIVATION_TOKEN"));
    if !activation_token.is_empty() {
        environment.insert("XDG_ACTIVATION_TOKEN".into(), activation_token.into());
    }
    language::apply(&mut environment);
    proxy::apply(&mut environment);
    environment
}

// The runtime's answer, or nothing when it failed, was an error or did not
// come in time.
async fn call<B>(connection: &Connection, method: &str, body: &B) -> Option<Message>
where
    B: serde::Serialize + zbus::zvariant::DynamicType,
{
    let answer = async { connection.call_method(Some(SERVICE), PATH, Some(INTERFACE), method, body).await.ok() };
    let timeout = async {
        async_io::Timer::after(TIMEOUT).await;
        None
    };
    future::or(answer, timeout).await
}

fn argument<T>(reply: Option<Message>) -> Option<T>
where
    T: for<'d> serde::Deserialize<'d> + zbus::zvariant::Type,
{
    reply?.body().deserialize::<T>().ok()
}

/// Asks the runtime to start `command` (the program and its arguments) in
/// `working_directory`, and starts it here, detached, when the runtime does
/// not. `app_id` is only a hint for the runtime: the key an instance is
/// tracked and can later be quit under. False for an empty command or one
/// that cannot be started.
pub async fn launch_command(
    connection: Option<&Connection>,
    command: &[String],
    working_directory: &str,
    app_id: &str,
) -> bool {
    if command.first().is_none_or(String::is_empty) {
        return false;
    }
    if let Some(connection) = connection {
        let reply = call(connection, "launchCommand", &(app_id, command, working_directory, "")).await;
        if argument::<u32>(reply).unwrap_or(0) != 0 {
            return true;
        }
    }
    start_detached(command, working_directory, &application_environment("")) > 0
}

/// Asks the runtime to start an application, by its desktop entry's id or
/// path; false without the runtime.
pub async fn launch_application(connection: &Connection, app_id: &str, arguments: &[String]) -> bool {
    if app_id.is_empty() {
        return false;
    }
    let reply = call(connection, "launchApplication", &(app_id, arguments, "")).await;
    argument::<u32>(reply).unwrap_or(0) != 0
}

pub async fn quit_application(connection: &Connection, app_id: &str) -> bool {
    if app_id.is_empty() {
        return false;
    }
    argument::<bool>(call(connection, "quitApplication", &(app_id,)).await).unwrap_or(false)
}

pub async fn quit_all(connection: &Connection) -> bool {
    argument::<bool>(call(connection, "quitAll", &()).await).unwrap_or(false)
}

pub async fn running_applications(connection: &Connection) -> Vec<String> {
    argument::<Vec<String>>(call(connection, "runningApplications", &()).await).unwrap_or_default()
}

/// The same calls, waiting for the answer on the calling thread.
pub mod blocking {
    use zbus::Connection;

    pub fn launch_command(
        connection: Option<&Connection>,
        command: &[String],
        working_directory: &str,
        app_id: &str,
    ) -> bool {
        async_io::block_on(super::launch_command(connection, command, working_directory, app_id))
    }

    pub fn launch_application(connection: &Connection, app_id: &str, arguments: &[String]) -> bool {
        async_io::block_on(super::launch_application(connection, app_id, arguments))
    }

    pub fn quit_application(connection: &Connection, app_id: &str) -> bool {
        async_io::block_on(super::quit_application(connection, app_id))
    }

    pub fn quit_all(connection: &Connection) -> bool {
        async_io::block_on(super::quit_all(connection))
    }

    pub fn running_applications(connection: &Connection) -> Vec<String> {
        async_io::block_on(super::running_applications(connection))
    }
}
