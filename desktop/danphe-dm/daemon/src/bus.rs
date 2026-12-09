// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The system bus: org.danphe.DisplayManager, which the session and its
//! services call, and what the daemon asks the bus and logind.
//!
//! The calls arrive on the bus connection's own thread. Each is handed to
//! the daemon's loop in the order it came, and answered from there, as the
//! loop decides; SwitchToGreeter only once the login screen is up. The
//! interface is written out by hand, so that a call of the wrong signature
//! is answered as the system's bus library answers it, and introspection
//! lists the arguments without names, as it always has.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::fmt::Write;
use std::os::fd::OwnedFd;
use std::rc::{Rc, Weak};
use std::time::Duration;

use async_trait::async_trait;
use danphe_base::LoopHandle;
use futures_lite::FutureExt;
use zbus::message::{Flags, Header, Message};
use zbus::names::{InterfaceName, MemberName};
use zbus::object_server::{DispatchResult, Interface, SignalEmitter};
use zbus::zvariant::{OwnedValue, Value};
use zbus::{Connection, DBusError, ObjectServer, connection, fdo};

pub const BUS_NAME: &str = "org.danphe.DisplayManager";
pub const OBJECT_PATH: &str = "/org/danphe/DisplayManager";
pub const INTERFACE: &str = "org.danphe.DisplayManager";

const LOGIN1: &str = "org.freedesktop.login1";
const DRIVER: &str = "org.freedesktop.DBus";
const INVALID_ARGS: &str = "org.freedesktop.DBus.Error.InvalidArgs";
const UNKNOWN_METHOD: &str = "org.freedesktop.DBus.Error.UnknownMethod";

// The bus's default for a call's answer.
const CALL_TIMEOUT: Duration = Duration::from_secs(25);

// RequestName: neither replace an owner nor queue behind one.
const DO_NOT_QUEUE: u32 = 4;
const PRIMARY_OWNER: u32 = 1;
const ALREADY_OWNER: u32 = 4;

// The methods as introspection lists them, by name: (name, input signature).
const METHODS: &[(&str, &str)] = &[
    ("SetBackgroundColor", "s"),
    ("SetBackgroundPicture", "h"),
    ("SetLanguage", "a{ss}"),
    ("SwitchToGreeter", ""),
];

/// What a call asks for.
#[derive(Debug)]
pub enum Request {
    SwitchToGreeter,
    SetBackgroundPicture(OwnedFd),
    SetBackgroundColor(String),
    SetLanguage(BTreeMap<String, String>),
}

/// One call, on the daemon's loop until it is answered.
pub struct Call {
    connection: Connection,
    message: Message,
    pub request: Request,
}

impl Call {
    /// The caller's unique name.
    pub fn sender(&self) -> Option<String> {
        self.message.header().sender().map(|sender| sender.to_string())
    }

    fn answers(&self) -> bool {
        !self.message.primary_header().flags().contains(Flags::NoReplyExpected)
    }

    pub fn reply(&self) {
        if self.answers() {
            let header = self.message.header();
            let _ = async_io::block_on(self.connection.reply(&header, &()));
        }
    }

    pub fn reply_error(&self, name: &str, message: &str) {
        if self.answers() {
            let header = self.message.header();
            let _ = async_io::block_on(self.connection.reply_error(&header, name, &message));
        }
    }
}

thread_local! {
    // Who takes the calls on this thread's loop.
    static RECEIVERS: RefCell<HashMap<u64, Weak<dyn Fn(Call)>>> = RefCell::new(HashMap::new());
    static NEXT_RECEIVER: std::cell::Cell<u64> = const { std::cell::Cell::new(1) };
}

/// Hands the calls the bus thread receives to `receiver` on this thread,
/// for as long as it lives.
pub fn add_receiver(receiver: &Rc<dyn Fn(Call)>) -> u64 {
    let id = NEXT_RECEIVER.with(|next| next.replace(next.get() + 1));
    RECEIVERS.with(|receivers| receivers.borrow_mut().insert(id, Rc::downgrade(receiver)));
    id
}

pub fn remove_receiver(id: u64) {
    RECEIVERS.with(|receivers| receivers.borrow_mut().remove(&id));
}

fn deliver(id: u64, call: Call) {
    let receiver = RECEIVERS.with(|receivers| receivers.borrow().get(&id).and_then(Weak::upgrade));
    if let Some(receiver) = receiver {
        receiver(call);
    }
}

// The signature of the call's body as it came: "s" and a single "(s)" are
// different calls, which the parsed signature does not tell apart.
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
pub struct DisplayManagerInterface {
    handle: LoopHandle,
    receiver: u64,
}

impl DisplayManagerInterface {
    async fn dispatch(&self, connection: &Connection, message: &Message, member: &str) -> zbus::Result<()> {
        let header = message.header();
        let no_reply = message.primary_header().flags().contains(Flags::NoReplyExpected);
        let signature = body_signature(message);
        let body = message.body();

        // Each request, or what a call of the right signature that cannot be
        // read is told.
        let request = match (member, signature.as_str()) {
            ("SwitchToGreeter", "") => Some(Ok(Request::SwitchToGreeter)),
            ("SetBackgroundPicture", "h") => Some(
                body.deserialize::<zbus::zvariant::OwnedFd>()
                    .ok()
                    .and_then(|fd| OwnedFd::from(fd).try_clone().ok())
                    .map(Request::SetBackgroundPicture)
                    .ok_or("Expected the picture's file descriptor"),
            ),
            ("SetBackgroundColor", "s") => {
                Some(body.deserialize::<String>().map(Request::SetBackgroundColor).map_err(|_| "Expected a colour"))
            }
            ("SetLanguage", "a{ss}") => Some(
                body.deserialize::<HashMap<String, String>>()
                    .map(|environment| Request::SetLanguage(environment.into_iter().collect()))
                    .map_err(|_| "Expected language variables"),
            ),
            _ => None,
        };
        match request {
            Some(Ok(request)) => {
                let call = Call { connection: connection.clone(), message: message.clone(), request };
                let receiver = self.receiver;
                self.handle.post(move || deliver(receiver, call));
                return Ok(());
            }
            Some(Err(_)) if no_reply => return Ok(()),
            Some(Err(text)) => return connection.reply_error(&header, INVALID_ARGS, &text).await.map(|_| ()),
            None if no_reply => return Ok(()),
            None => {}
        }
        match METHODS.iter().find(|(name, _)| *name == member) {
            // As the system's bus library answers a call of the wrong signature.
            Some((_, expected)) => {
                let text = format!("Invalid arguments '{signature}' to call {INTERFACE}.{member}(), expecting '{expected}'.");
                connection.reply_error(&header, INVALID_ARGS, &text).await.map(|_| ())
            }
            None => {
                let text = format!("Unknown method {member} or interface {INTERFACE}.");
                connection.reply_error(&header, UNKNOWN_METHOD, &text).await.map(|_| ())
            }
        }
    }
}

// As the system's bus library answers for a property no interface has.
fn unknown_property(property: &str) -> fdo::Error {
    fdo::Error::UnknownProperty(format!("Unknown interface {INTERFACE} or property {property}."))
}

#[async_trait]
impl Interface for DisplayManagerInterface {
    fn name() -> InterfaceName<'static> {
        InterfaceName::from_static_str_unchecked(INTERFACE)
    }

    // Handed to the loop one at a time, in the order they came.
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

    fn introspect_to_writer(&self, writer: &mut dyn Write, level: usize) {
        let _ = writeln!(writer, "{:level$}<interface name=\"{INTERFACE}\">", "");
        let inner = level + 2;
        let argument = level + 4;
        for (name, input) in METHODS {
            let _ = writeln!(writer, "{:inner$}<method name=\"{name}\">", "");
            if !input.is_empty() {
                let _ = writeln!(writer, "{:argument$}<arg type=\"{input}\" direction=\"in\"/>", "");
            }
            let _ = writeln!(writer, "{:inner$}</method>", "");
        }
        let _ = writeln!(writer, "{:level$}</interface>", "");
    }
}

// The text of a call's error, as the bus said it.
pub fn error_message(error: &zbus::Error) -> String {
    match error {
        zbus::Error::MethodError(_, Some(message), _) => message.clone(),
        zbus::Error::MethodError(name, None, _) => name.to_string(),
        zbus::Error::FDO(error) => match error.as_ref() {
            fdo::Error::ZBus(error) => error_message(error),
            other => other.description().unwrap_or_default().to_owned(),
        },
        other => other.to_string(),
    }
}

// Waits for a call's answer on the calling thread, at most as long as the
// bus's default.
fn wait<T>(future: impl std::future::Future<Output = zbus::Result<T>>) -> zbus::Result<T> {
    async_io::block_on(future.or(async {
        async_io::Timer::after(CALL_TIMEOUT).await;
        Err(zbus::Error::InputOutput(std::sync::Arc::new(std::io::Error::from_raw_os_error(libc::ETIMEDOUT))))
    }))
}

/// The daemon's connection to the system bus: the one its object is on,
/// or, when that could not be made, one made when it is first needed.
#[derive(Default)]
pub struct SystemBus {
    connection: RefCell<Option<Connection>>,
}

impl SystemBus {
    pub fn new() -> Rc<SystemBus> {
        Rc::new(SystemBus::default())
    }

    /// Puts org.danphe.DisplayManager on the bus, its calls handed to the
    /// receiver `receiver` on the loop `handle` posts to; whether the object
    /// is up and the name is ours.
    pub fn serve(&self, handle: LoopHandle, receiver: u64) -> bool {
        let interface = DisplayManagerInterface { handle, receiver };
        let built = async_io::block_on(async {
            connection::Builder::system()?.serve_at(OBJECT_PATH, interface)?.build().await
        });
        let Ok(connection) = built else { return false };
        *self.connection.borrow_mut() = Some(connection.clone());
        // Neither replace an owner nor queue behind one.
        let reply: zbus::Result<u32> = wait(async {
            connection
                .call_method(Some(DRIVER), "/org/freedesktop/DBus", Some(DRIVER), "RequestName", &(BUS_NAME, DO_NOT_QUEUE))
                .await?
                .body()
                .deserialize()
        });
        matches!(reply, Ok(PRIMARY_OWNER | ALREADY_OWNER))
    }

    fn connection(&self) -> Option<Connection> {
        if let Some(connection) = self.connection.borrow().as_ref() {
            return Some(connection.clone());
        }
        let connection = async_io::block_on(async { connection::Builder::system()?.build().await }).ok()?;
        *self.connection.borrow_mut() = Some(connection.clone());
        Some(connection)
    }

    /// The user id of the connection `sender`; none when it cannot be told.
    pub fn caller_uid(&self, sender: &str) -> Option<u32> {
        let connection = self.connection()?;
        wait(async {
            connection
                .call_method(Some(DRIVER), "/org/freedesktop/DBus", Some(DRIVER), "GetConnectionUnixUser", &(sender,))
                .await?
                .body()
                .deserialize::<u32>()
        })
        .ok()
    }

    /// logind's ActivateSession; the bus's error message when it fails.
    pub fn activate_session(&self, session_id: &str) -> Result<(), String> {
        let Some(connection) = self.connection() else { return Err("No bus connection".into()) };
        wait(async {
            connection
                .call_method(
                    Some(LOGIN1),
                    "/org/freedesktop/login1",
                    Some("org.freedesktop.login1.Manager"),
                    "ActivateSession",
                    &(session_id,),
                )
                .await
                .map(|_| ())
        })
        .map_err(|error| error_message(&error))
    }
}
