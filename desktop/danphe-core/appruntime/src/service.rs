// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! org.danphe.AppRuntime on the session bus, at /AppRuntime.
//!
//! launchApplication and launchCommand come in two forms each, with and
//! without the caller's activation token, told apart by the signature of
//! the call: (sas) and (sass), (sass) and (sasss). The object server takes
//! one method per name from an interface it generates, so this interface is
//! written out by hand: it answers each call by its signature. Introspection
//! lists the forms with the token only, as the runtime always has; the
//! shorter forms are answered all the same.

use std::collections::HashMap;
use std::fmt::Write;
use std::process::ExitCode;
use std::sync::Arc;

use async_trait::async_trait;
use futures_lite::future;
use zbus::message::{Flags, Message};
use zbus::names::{InterfaceName, MemberName};
use zbus::object_server::{DispatchResult, Interface, SignalEmitter};
use zbus::zvariant::{OwnedValue, Value};
use zbus::{Connection, ObjectServer, connection, fdo};

use crate::runtime::{AppRuntime, BUS_NAME, INTERFACE, OBJECT_PATH};

const INVALID_ARGS: &str = "org.freedesktop.DBus.Error.InvalidArgs";
const UNKNOWN_METHOD: &str = "org.freedesktop.DBus.Error.UnknownMethod";

// A method's arguments, (name, type), in and out.
struct Method {
    name: &'static str,
    inputs: &'static [(&'static str, &'static str)],
    outputs: &'static [(&'static str, &'static str)],
}

const APP_ID: (&str, &str) = ("appId", "s");
const PID_IN: (&str, &str) = ("pid", "u");
const PID_OUT: (&str, &str) = ("pid", "u");
const RESULT: (&str, &str) = ("result", "b");
const TOKEN: (&str, &str) = ("activationToken", "s");

// Every method as introspection lists it: the overloaded ones in their form
// with the activation token, which is also the form a call of the wrong
// signature is told to use. Their shorter forms are answered in dispatch().
const METHODS: &[Method] = &[
    Method { name: "forceQuitByPid", inputs: &[PID_IN], outputs: &[RESULT] },
    Method { name: "isRunning", inputs: &[APP_ID], outputs: &[RESULT] },
    Method { name: "launchApplication", inputs: &[APP_ID, ("arguments", "as"), TOKEN], outputs: &[PID_OUT] },
    Method {
        name: "launchCommand",
        inputs: &[APP_ID, ("command", "as"), ("workingDirectory", "s"), TOKEN],
        outputs: &[PID_OUT],
    },
    Method { name: "pidsForApplication", inputs: &[APP_ID], outputs: &[("pids", "au")] },
    Method { name: "quitAll", inputs: &[], outputs: &[RESULT] },
    Method { name: "quitApplication", inputs: &[APP_ID], outputs: &[RESULT] },
    Method { name: "quitByPid", inputs: &[PID_IN], outputs: &[RESULT] },
    Method { name: "runningApplications", inputs: &[], outputs: &[("appIds", "as")] },
];

const SIGNALS: &[(&str, &[(&str, &str)])] =
    &[("applicationLaunched", &[APP_ID, ("pid", "u")]), ("applicationQuit", &[APP_ID, ("pid", "u")])];

fn signature(arguments: &[(&str, &str)]) -> String {
    arguments.iter().map(|(_, kind)| *kind).collect()
}

// The signature of the call's body as it came: "sas" and a single "(sas)"
// are different calls, which the parsed signature does not tell apart.
fn raw_body_signature(message: &Message) -> Option<String> {
    let bytes: &[u8] = message.data().bytes();
    let little = match bytes.first()? {
        b'l' => true,
        b'B' => false,
        _ => return None,
    };
    let number = |at: usize| -> Option<u32> {
        let field: [u8; 4] = bytes.get(at..at + 4)?.try_into().ok()?;
        Some(if little { u32::from_le_bytes(field) } else { u32::from_be_bytes(field) })
    };
    let align = |at: usize, to: usize| at.div_ceil(to) * to;
    let fields_end = 16 + number(12)? as usize;
    let mut at = 16;
    while at < fields_end {
        at = align(at, 8);
        let code = *bytes.get(at)?;
        let type_length = *bytes.get(at + 1)? as usize;
        let kind = bytes.get(at + 2..at + 2 + type_length)?;
        at += 2 + type_length + 1;
        match kind {
            b"g" => {
                let length = *bytes.get(at)? as usize;
                let value = bytes.get(at + 1..at + 1 + length)?;
                if code == 8 {
                    return String::from_utf8(value.to_vec()).ok();
                }
                at += 1 + length + 1;
            }
            b"s" | b"o" => {
                at = align(at, 4);
                at += 4 + number(at)? as usize + 1;
            }
            b"u" => at = align(at, 4) + 4,
            _ => return None,
        }
    }
    // No signature field: an empty body.
    Some(String::new())
}

fn body_signature(message: &Message) -> String {
    raw_body_signature(message).unwrap_or_else(|| message.body().signature().to_string_no_parens())
}

/// The interface the object server dispatches to.
pub struct AppRuntimeInterface {
    runtime: Arc<AppRuntime>,
}

impl AppRuntimeInterface {
    pub fn new(runtime: Arc<AppRuntime>) -> Self {
        AppRuntimeInterface { runtime }
    }

    async fn dispatch(&self, connection: &Connection, message: &Message, member: &str) -> zbus::Result<()> {
        let header = message.header();
        let no_reply = message.primary_header().flags().contains(Flags::NoReplyExpected);
        let signature = body_signature(message);
        let body = message.body();
        let runtime = &self.runtime;

        // Each form's answer; the error reply for a call no form takes.
        macro_rules! reply {
            ($value:expr) => {{
                let value = $value;
                if no_reply { Ok(()) } else { connection.reply(&header, &value).await.map(|_| ()) }
            }};
        }
        macro_rules! arguments {
            ($kind:ty) => {
                match body.deserialize::<$kind>() {
                    Ok(arguments) => arguments,
                    Err(_) => return self.invalid_arguments(connection, &header, no_reply, &signature, member).await,
                }
            };
        }

        match (member, signature.as_str()) {
            ("launchApplication", "sas") => {
                let (app_id, arguments) = arguments!((String, Vec<String>));
                reply!(runtime.launch_application(connection, &app_id, &arguments, "").await)
            }
            ("launchApplication", "sass") => {
                let (app_id, arguments, token) = arguments!((String, Vec<String>, String));
                reply!(runtime.launch_application(connection, &app_id, &arguments, &token).await)
            }
            ("launchCommand", "sass") => {
                let (app_id, command, folder) = arguments!((String, Vec<String>, String));
                reply!(runtime.launch_command(connection, &app_id, &command, &folder, "").await)
            }
            ("launchCommand", "sasss") => {
                let (app_id, command, folder, token) = arguments!((String, Vec<String>, String, String));
                reply!(runtime.launch_command(connection, &app_id, &command, &folder, &token).await)
            }
            ("quitApplication", "s") => {
                let app_id: String = arguments!(String);
                reply!(runtime.quit_application(connection, &app_id))
            }
            ("quitAll", "") => reply!(runtime.quit_all(connection).await),
            ("quitByPid", "u") => {
                let pid: u32 = arguments!(u32);
                reply!(runtime.quit_by_pid(connection, pid))
            }
            ("forceQuitByPid", "u") => {
                let pid: u32 = arguments!(u32);
                reply!(runtime.force_quit_by_pid(connection, pid).await)
            }
            ("isRunning", "s") => {
                let app_id: String = arguments!(String);
                reply!(runtime.is_running(&app_id))
            }
            ("runningApplications", "") => reply!(runtime.running_applications()),
            ("pidsForApplication", "s") => {
                let app_id: String = arguments!(String);
                reply!(runtime.pids_for_application(&app_id))
            }
            _ if METHODS.iter().any(|method| method.name == member) => {
                self.invalid_arguments(connection, &header, no_reply, &signature, member).await
            }
            _ => {
                let text = format!("Unknown method {member} or interface {INTERFACE}.");
                if no_reply { Ok(()) } else { connection.reply_error(&header, UNKNOWN_METHOD, &text).await.map(|_| ()) }
            }
        }
    }

    // As the system's bus library answers a call of the wrong signature,
    // naming the form with the activation token.
    async fn invalid_arguments(
        &self,
        connection: &Connection,
        header: &zbus::message::Header<'_>,
        no_reply: bool,
        signature: &str,
        member: &str,
    ) -> zbus::Result<()> {
        if no_reply {
            return Ok(());
        }
        let expected = METHODS.iter().find(|method| method.name == member).map_or(String::new(), signature_of);
        let text = format!("Invalid arguments '{signature}' to call {INTERFACE}.{member}(), expecting '{expected}'.");
        connection.reply_error(header, INVALID_ARGS, &text).await.map(|_| ())
    }
}

fn signature_of(method: &Method) -> String {
    signature(method.inputs)
}

// As the system's bus library answers for a property no interface has.
fn unknown_property(property: &str) -> fdo::Error {
    fdo::Error::UnknownProperty(format!("Unknown interface {INTERFACE} or property {property}."))
}

#[async_trait]
impl Interface for AppRuntimeInterface {
    fn name() -> InterfaceName<'static> {
        InterfaceName::from_static_str_unchecked(INTERFACE)
    }

    // One call at a time, in the order they came, as the runtime has always
    // answered them.
    fn spawn_tasks_for_methods(&self) -> bool {
        false
    }

    // The interface has no properties.
    async fn get(
        &self,
        property: &str,
        _server: &ObjectServer,
        _connection: &Connection,
        _header: Option<&zbus::message::Header<'_>>,
        _emitter: &SignalEmitter<'_>,
    ) -> Option<fdo::Result<OwnedValue>> {
        Some(Err(unknown_property(property)))
    }

    async fn get_all(
        &self,
        _server: &ObjectServer,
        _connection: &Connection,
        _header: Option<&zbus::message::Header<'_>>,
        _emitter: &SignalEmitter<'_>,
    ) -> fdo::Result<HashMap<String, OwnedValue>> {
        Ok(HashMap::new())
    }

    async fn set_mut(
        &mut self,
        property: &str,
        _value: &Value<'_>,
        _server: &ObjectServer,
        _connection: &Connection,
        _header: Option<&zbus::message::Header<'_>>,
        _emitter: &SignalEmitter<'_>,
    ) -> Option<fdo::Result<()>> {
        Some(Err(unknown_property(property)))
    }

    fn call<'call>(
        &'call self,
        _server: &'call ObjectServer,
        connection: &'call Connection,
        message: &'call Message,
        name: MemberName<'call>,
    ) -> DispatchResult<'call> {
        DispatchResult::Async(Box::pin(async move { self.dispatch(connection, message, name.as_str()).await }))
    }

    fn call_mut<'call>(
        &'call mut self,
        _server: &'call ObjectServer,
        _connection: &'call Connection,
        _message: &'call Message,
        _name: MemberName<'call>,
    ) -> DispatchResult<'call> {
        DispatchResult::NotFound
    }

    fn introspect_to_writer(&self, writer: &mut dyn Write, level: usize) {
        let _ = writeln!(writer, "{:level$}<interface name=\"{INTERFACE}\">", "");
        let inner = level + 2;
        let argument = level + 4;
        for method in METHODS {
            let _ = writeln!(writer, "{:inner$}<method name=\"{}\">", "", method.name);
            for (name, kind) in method.inputs {
                let _ = writeln!(writer, "{:argument$}<arg name=\"{name}\" type=\"{kind}\" direction=\"in\"/>", "");
            }
            for (name, kind) in method.outputs {
                let _ = writeln!(writer, "{:argument$}<arg name=\"{name}\" type=\"{kind}\" direction=\"out\"/>", "");
            }
            let _ = writeln!(writer, "{:inner$}</method>", "");
        }
        for (name, arguments) in SIGNALS {
            let _ = writeln!(writer, "{:inner$}<signal name=\"{name}\">", "");
            for (argument_name, kind) in *arguments {
                let _ = writeln!(writer, "{:argument$}<arg name=\"{argument_name}\" type=\"{kind}\"/>", "");
            }
            let _ = writeln!(writer, "{:inner$}</signal>", "");
        }
        let _ = writeln!(writer, "{:level$}</interface>", "");
    }
}

/// Serves the runtime on the session bus until the process ends; the exit
/// status when it cannot.
pub async fn serve_on_session_bus(runtime: Arc<AppRuntime>) -> ExitCode {
    let connection = match connect(&runtime).await {
        Ok(connection) => connection,
        Err(zbus::Error::NameTaken) => {
            warning!("Another application runtime is already running");
            return ExitCode::FAILURE;
        }
        Err(_) => {
            warning!("Cannot connect to the session bus");
            return ExitCode::FAILURE;
        }
    };
    connection.executor().spawn(runtime.clone().run_reaper(connection.clone()), "reaper").detach();
    future::pending().await
}

// The name is asked for once the object takes calls, without replacing an
// owner or queueing behind one.
async fn connect(runtime: &Arc<AppRuntime>) -> zbus::Result<Connection> {
    connection::Builder::session()?
        .serve_at(OBJECT_PATH, AppRuntimeInterface::new(runtime.clone()))?
        .name(BUS_NAME)?
        .allow_name_replacements(false)
        .replace_existing_names(false)
        .build()
        .await
}
