// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! org.danphe.Session at /Session, written out by hand so that it answers
//! as the session always has: one call at a time, in the order they came,
//! each once the session's loop has run it, and a call with arguments or
//! of a member the interface lacks refused in the system bus library's
//! words, without anything run.

use std::collections::HashMap;
use std::fmt::Write as _;

use async_trait::async_trait;
use danphe_base::LoopHandle;
use zbus::message::{Flags, Header, Message};
use zbus::names::{InterfaceName, MemberName};
use zbus::object_server::{DispatchResult, Interface, SignalEmitter};
use zbus::zvariant::{OwnedValue, Value};
use zbus::{Connection, ObjectServer, fdo};

pub const INTERFACE: &str = "org.danphe.Session";

const INVALID_ARGS: &str = "org.freedesktop.DBus.Error.InvalidArgs";
const UNKNOWN_METHOD: &str = "org.freedesktop.DBus.Error.UnknownMethod";

/// What a call asks the session to do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Logout,
    Reboot,
    PowerOff,
    Suspend,
    StartDesktopProcess,
}

// Every method, none with arguments; only suspend answers, with "result".
const METHODS: [(&str, Action); 5] = [
    ("logout", Action::Logout),
    ("powerOff", Action::PowerOff),
    ("reboot", Action::Reboot),
    ("startDesktopProcess", Action::StartDesktopProcess),
    ("suspend", Action::Suspend),
];

/// Runs an action on the session's loop; suspend's answer, false for the
/// others.
pub type Runner = fn(Action) -> bool;

pub struct SessionInterface {
    handle: LoopHandle,
    runner: Runner,
}

impl SessionInterface {
    pub fn new(handle: LoopHandle, runner: Runner) -> SessionInterface {
        SessionInterface { handle, runner }
    }

    // The answer once the loop ran it; nothing when the loop is gone.
    async fn run(&self, action: Action) -> Option<bool> {
        let (sender, receiver) = async_channel::bounded(1);
        let runner = self.runner;
        let posted = self.handle.post(move || {
            let _ = sender.try_send(runner(action));
        });
        if !posted {
            return None;
        }
        receiver.recv().await.ok()
    }

    async fn dispatch(&self, connection: &Connection, message: &Message, member: &str) -> zbus::Result<()> {
        let header = message.header();
        let no_reply = message.primary_header().flags().contains(Flags::NoReplyExpected);
        let Some(&(_, action)) = METHODS.iter().find(|(name, _)| *name == member) else {
            if no_reply {
                return Ok(());
            }
            let text = format!("Unknown method {member} or interface {INTERFACE}.");
            return connection.reply_error(&header, UNKNOWN_METHOD, &text).await.map(|_| ());
        };
        let signature = body_signature(message);
        if !signature.is_empty() {
            if no_reply {
                return Ok(());
            }
            let text = format!("Invalid arguments '{signature}' to call {INTERFACE}.{member}(), expecting ''.");
            return connection.reply_error(&header, INVALID_ARGS, &text).await.map(|_| ());
        }
        let Some(answer) = self.run(action).await else { return Ok(()) };
        if no_reply {
            return Ok(());
        }
        if action == Action::Suspend {
            connection.reply(&header, &answer).await.map(|_| ())
        } else {
            connection.reply(&header, &()).await.map(|_| ())
        }
    }
}

// The signature of the call's body as it came: a single "(s)" is not "s".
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

// As the system's bus library answers for a property no interface has.
fn unknown_property(property: &str) -> fdo::Error {
    fdo::Error::UnknownProperty(format!("Unknown interface {INTERFACE} or property {property}."))
}

#[async_trait]
impl Interface for SessionInterface {
    fn name() -> InterfaceName<'static> {
        InterfaceName::from_static_str_unchecked(INTERFACE)
    }

    fn spawn_tasks_for_methods(&self) -> bool {
        false
    }

    async fn get(
        &self,
        property: &str,
        _server: &ObjectServer,
        _connection: &Connection,
        _header: Option<&Header<'_>>,
        _emitter: &SignalEmitter<'_>,
    ) -> Option<fdo::Result<OwnedValue>> {
        Some(Err(unknown_property(property)))
    }

    async fn get_all(
        &self,
        _server: &ObjectServer,
        _connection: &Connection,
        _header: Option<&Header<'_>>,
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
        _header: Option<&Header<'_>>,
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

    fn introspect_to_writer(&self, writer: &mut dyn std::fmt::Write, level: usize) {
        let mut text = String::new();
        let _ = writeln!(text, "{:level$}<interface name=\"{INTERFACE}\">", "");
        let inner = level + 2;
        let argument = level + 4;
        for (name, action) in METHODS {
            let _ = writeln!(text, "{:inner$}<method name=\"{name}\">", "");
            if action == Action::Suspend {
                let _ = writeln!(text, "{:argument$}<arg type=\"b\" name=\"result\" direction=\"out\"/>", "");
            }
            let _ = writeln!(text, "{:inner$}</method>", "");
        }
        let _ = writeln!(text, "{:level$}</interface>", "");
        let _ = writer.write_str(&text);
    }
}
