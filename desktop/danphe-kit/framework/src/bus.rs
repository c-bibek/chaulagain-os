// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The session and system buses as the clients use them, on the program's
//! event loop.
//!
//! Each connection reads its socket on a thread of its own; what arrives
//! for the clients (replies, signals) is handed to the loop the connection
//! was made on in the order it arrived, and their callbacks run there, one
//! at a time: a signal the service sent before its reply is seen before the
//! reply. A call the client waits for blocks the loop until its answer;
//! signals and replies that come meanwhile wait their turn.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use danphe_base::{EventLoop, LoopHandle};
use futures_lite::{FutureExt, StreamExt};
use zbus::message::{Flags, Message, Type};
use zbus::zvariant::{DynamicType, OwnedValue, Value};
use zbus::{MatchRule as ZMatchRule, MessageStream};

use crate::variant::{self, Arguments, VariantMap};

/// How long a call waits for its answer when nothing else is said.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(25);

const DBUS_SERVICE: &str = "org.freedesktop.DBus";
const DBUS_PATH: &str = "/org/freedesktop/DBus";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";
const NO_REPLY: &str = "org.freedesktop.DBus.Error.NoReply";
const FAILED: &str = "org.freedesktop.DBus.Error.Failed";
const NO_CONNECTION: &str = "org.freedesktop.DBus.Error.Disconnected";

/// A call's error: its D-Bus name and message.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Error {
    pub name: String,
    pub message: String,
}

impl Error {
    pub fn new(name: &str, message: &str) -> Self {
        Error { name: name.to_owned(), message: message.to_owned() }
    }

    pub fn is_set(&self) -> bool {
        !self.name.is_empty()
    }
}

impl From<zbus::Error> for Error {
    fn from(error: zbus::Error) -> Self {
        match error {
            zbus::Error::MethodError(name, message, _) => {
                Error { name: name.to_string(), message: message.unwrap_or_default() }
            }
            zbus::Error::FDO(error) => {
                let name = zbus::DBusError::name(error.as_ref()).to_string();
                let message = zbus::DBusError::description(error.as_ref()).unwrap_or_default().to_owned();
                Error { name, message }
            }
            other => Error { name: FAILED.to_owned(), message: other.to_string() },
        }
    }
}

/// A method call's answer: the reply, or an error.
pub type Reply = Result<Message, Error>;

/// The reply's body as `T`; nothing for an error or another type.
pub fn read<T>(reply: &Reply) -> Option<T>
where
    T: for<'d> zbus::zvariant::DynamicDeserialize<'d>,
{
    reply.as_ref().ok()?.body().deserialize::<T>().ok()
}

/// The reply's argument at `index` as `T`, strictly by its D-Bus type.
pub fn value<T: variant::FromVariant>(reply: &Reply, index: usize) -> Option<T> {
    variant::argument(reply.as_ref().ok()?, index)
}

/// The reply's error, empty for a reply.
pub fn error_of_reply(reply: &Reply) -> Error {
    match reply {
        Ok(_) => Error::default(),
        Err(error) => error.clone(),
    }
}

/// Properties by name, as GetAll and PropertiesChanged give them.
pub type PropertyMap = VariantMap;

type ReplyCallback = Box<dyn FnOnce(Reply)>;
type MessageCallback = Rc<RefCell<dyn FnMut(&Message)>>;

// A call waiting for its answer: the connection and serial it went with.
struct PendingReply {
    callback: ReplyCallback,
    connection: u64,
    serial: u32,
}

// A subscription: the connection, the rule and what it calls.
struct Subscribed {
    connection: u64,
    rule: ZMatchRule<'static>,
    callback: MessageCallback,
}

static NEXT_CONNECTION: AtomicU64 = AtomicU64::new(1);

thread_local! {
    static REPLIES: RefCell<HashMap<u64, PendingReply>> = RefCell::new(HashMap::new());
    static SERIALS: RefCell<HashMap<(u64, u32), u64>> = RefCell::new(HashMap::new());
    // In the order they were made, as they are called.
    static MATCHES: RefCell<BTreeMap<u64, Subscribed>> = RefCell::new(BTreeMap::new());
    static SERVED: RefCell<HashMap<u64, Box<dyn FnOnce(bool)>>> = RefCell::new(HashMap::new());
    static NEXT_ID: Cell<u64> = const { Cell::new(1) };
    static SESSION: RefCell<Option<Bus>> = const { RefCell::new(None) };
    static SYSTEM: RefCell<Option<Bus>> = const { RefCell::new(None) };
    // Whether the shared bus was looked for on this thread's loop already.
    static SESSION_TRIED: Cell<bool> = const { Cell::new(false) };
    static SYSTEM_TRIED: Cell<bool> = const { Cell::new(false) };
}

fn next_id() -> u64 {
    NEXT_ID.with(|next| next.replace(next.get() + 1))
}

// Forgets a pending call; its callback, if it was still waiting.
// The tables may be gone already when a call is dropped as the thread ends.
fn take_reply(id: u64) -> Option<ReplyCallback> {
    let pending = REPLIES.try_with(|replies| replies.borrow_mut().remove(&id)).ok().flatten()?;
    let _ = SERIALS.try_with(|serials| serials.borrow_mut().remove(&(pending.connection, pending.serial)));
    Some(pending.callback)
}

fn deliver_reply(id: u64, reply: Reply) {
    if let Some(callback) = take_reply(id) {
        callback(reply);
    }
}

// What the connection `connection` received, on the loop, in order.
fn dispatch(connection: u64, message: Message) {
    match message.message_type() {
        Type::MethodReturn | Type::Error => {
            let Some(serial) = message.header().reply_serial() else { return };
            let id = SERIALS.with(|serials| serials.borrow().get(&(connection, serial.get())).copied());
            let Some(id) = id else { return };
            let reply = match message.message_type() {
                Type::Error => Err(error_of(&message)),
                _ => Ok(message),
            };
            deliver_reply(id, reply);
        }
        Type::Signal => {
            let targets: Vec<u64> = MATCHES.with(|matches| {
                matches
                    .borrow()
                    .iter()
                    .filter(|(_, subscribed)| {
                        subscribed.connection == connection && subscribed.rule.matches(&message).unwrap_or(false)
                    })
                    .map(|(id, _)| *id)
                    .collect()
            });
            for id in targets {
                // One called before may have ended this one.
                let callback = MATCHES.with(|matches| matches.borrow().get(&id).map(|s| s.callback.clone()));
                if let Some(callback) = callback {
                    (callback.borrow_mut())(&message);
                }
            }
        }
        _ => {}
    }
}

/// A call whose answer is awaited: dropping it forgets the callback.
#[derive(Default)]
#[must_use = "dropping the pending call forgets its callback"]
pub struct PendingCall {
    id: Option<u64>,
}

impl PendingCall {
    /// Keeps the callback until the answer comes, however long that is.
    pub fn detach(mut self) {
        self.id = None;
    }

    pub fn is_pending(&self) -> bool {
        self.id.is_some_and(|id| REPLIES.with(|replies| replies.borrow().contains_key(&id)))
    }

    pub fn is_null(&self) -> bool {
        self.id.is_none()
    }

    pub fn reset(&mut self) {
        if let Some(id) = self.id.take() {
            take_reply(id);
        }
    }
}

impl Drop for PendingCall {
    fn drop(&mut self) {
        self.reset();
    }
}

/// A signal subscription: dropping it unsubscribes.
#[derive(Default)]
#[must_use = "dropping the match unsubscribes"]
pub struct Match {
    id: Option<u64>,
    // The connection and the rule to take back from the bus.
    remove: Option<(zbus::Connection, String)>,
    // A watch of the sender's owner, for a well-known sender.
    owner: Option<Box<NameWatch>>,
}

impl Match {
    pub fn is_null(&self) -> bool {
        self.id.is_none()
    }

    pub fn reset(&mut self) {
        if let Some(id) = self.id.take() {
            // Gone already when the match is dropped as the thread ends.
            let _ = MATCHES.try_with(|matches| matches.borrow_mut().remove(&id));
        }
        if let Some((connection, rule)) = self.remove.take() {
            // Nobody waits for the bus to forget the rule.
            let message = Message::method_call(DBUS_PATH, "RemoveMatch")
                .and_then(|builder| builder.destination(DBUS_SERVICE))
                .and_then(|builder| builder.interface(DBUS_SERVICE))
                .and_then(|builder| builder.with_flags(Flags::NoReplyExpected))
                .and_then(|builder| builder.build(&(rule.as_str(),)));
            if let Ok(message) = message {
                let sender = connection.clone();
                connection.executor().spawn(async move { let _ = sender.send(&message).await; }, "remove match").detach();
            }
        }
        self.owner.take();
    }
}

impl Drop for Match {
    fn drop(&mut self) {
        self.reset();
    }
}

/// A name's owner, followed: dropping it stops.
#[derive(Default)]
#[must_use = "dropping the watch stops it"]
pub struct NameWatch {
    _changes: Match,
    _initial: PendingCall,
}

/// Selects the signals a subscription receives; empty fields match anything.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MatchRule {
    pub sender: String,
    pub path: String,
    /// The path and everything below it.
    pub path_namespace: String,
    pub interface: String,
    pub member: String,
    pub arg0: String,
}

impl MatchRule {
    fn build(&self) -> Option<ZMatchRule<'static>> {
        let mut builder = ZMatchRule::builder().msg_type(Type::Signal);
        if !self.sender.is_empty() {
            builder = builder.sender(self.sender.clone()).ok()?;
        }
        if !self.path.is_empty() {
            builder = builder.path(self.path.clone()).ok()?;
        }
        if !self.path_namespace.is_empty() {
            builder = builder.path_namespace(self.path_namespace.clone()).ok()?;
        }
        if !self.interface.is_empty() {
            builder = builder.interface(self.interface.clone()).ok()?;
        }
        if !self.member.is_empty() {
            builder = builder.member(self.member.clone()).ok()?;
        }
        if !self.arg0.is_empty() {
            builder = builder.arg(0, self.arg0.clone()).ok()?;
        }
        Some(builder.build())
    }
}

/// Where a call goes.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Target {
    pub service: String,
    pub path: String,
    pub interface: String,
}

impl Target {
    pub fn new(service: &str, path: &str, interface: &str) -> Self {
        Target { service: service.to_owned(), path: path.to_owned(), interface: interface.to_owned() }
    }
}

/// How a call goes.
#[derive(Clone, Copy, Debug)]
pub struct CallOptions {
    pub timeout: Duration,
    /// Only a running service answers; none is started for the call.
    pub no_auto_start: bool,
    /// The service may ask the user to authorize the call (polkit).
    pub interactive: bool,
}

impl Default for CallOptions {
    fn default() -> Self {
        CallOptions { timeout: DEFAULT_TIMEOUT, no_auto_start: false, interactive: false }
    }
}

impl CallOptions {
    pub fn with_timeout(timeout: Duration) -> Self {
        CallOptions { timeout, ..CallOptions::default() }
    }

    pub fn interactive(timeout: Duration) -> Self {
        CallOptions { timeout, interactive: true, ..CallOptions::default() }
    }
}

/// Which of the two buses.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum BusKind {
    Session,
    System,
}

// A change to the objects a connection serves, made on its own thread.
type ServerChange = std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>>;

/// A connection to a bus, dispatched on one event loop. Cheap to clone:
/// clones are the same connection.
#[derive(Clone)]
pub struct Bus {
    connection: zbus::Connection,
    handle: LoopHandle,
    // Tells this connection's replies and signals apart on the loop.
    id: u64,
    // Objects added and removed later go one at a time, in order, on the
    // connection's thread.
    server_changes: async_channel::Sender<ServerChange>,
    // Ends the reading of the connection with the last clone.
    _reader: Arc<async_channel::Sender<()>>,
}

impl Bus {
    /// A bus for `connection`, whose replies and signals go to the loop
    /// behind `handle`.
    pub fn new(connection: zbus::Connection, handle: LoopHandle) -> Bus {
        let (server_changes, changes) = async_channel::unbounded::<ServerChange>();
        connection
            .executor()
            .spawn(
                async move {
                    while let Ok(change) = changes.recv().await {
                        change.await;
                    }
                },
                "object changes",
            )
            .detach();
        let id = NEXT_CONNECTION.fetch_add(1, Ordering::Relaxed);
        // Everything the connection receives, handed to the loop in order.
        let (reader, stop) = async_channel::bounded::<()>(1);
        let mut messages = MessageStream::from(&connection);
        let loop_handle = handle.clone();
        connection
            .executor()
            .spawn(
                async move {
                    loop {
                        let next = async { Some(messages.next().await) };
                        let stopped = async {
                            let _ = stop.recv().await;
                            None
                        };
                        let Some(Some(message)) = next.or(stopped).await else { break };
                        let Ok(message) = message else { continue };
                        if message.message_type() == Type::MethodCall {
                            continue;
                        }
                        if !loop_handle.post(move || dispatch(id, message)) {
                            break;
                        }
                    }
                },
                "dispatch",
            )
            .detach();
        Bus { connection, handle, id, server_changes, _reader: Arc::new(reader) }
    }

    /// A connection of its own to the session or system bus, for the
    /// current loop; nothing without a loop or a bus.
    pub fn open(kind: BusKind) -> Option<Bus> {
        let event_loop = EventLoop::current()?;
        let connection = match kind {
            BusKind::Session => async_io::block_on(zbus::Connection::session()),
            BusKind::System => async_io::block_on(zbus::Connection::system()),
        }
        .ok()?;
        Some(Bus::new(connection, event_loop.handle()))
    }

    /// A connection of its own to the bus at `address`, for the current loop.
    pub fn open_address(address: &str) -> Option<Bus> {
        let event_loop = EventLoop::current()?;
        let builder = zbus::connection::Builder::address(address).ok()?;
        let connection = async_io::block_on(builder.build()).ok()?;
        Some(Bus::new(connection, event_loop.handle()))
    }

    /// The current loop's shared session bus, made on first use and closed
    /// with the loop. Nothing when it cannot be reached.
    pub fn session() -> Option<Bus> {
        Self::shared(BusKind::Session)
    }

    /// The current loop's shared system bus.
    pub fn system() -> Option<Bus> {
        Self::shared(BusKind::System)
    }

    fn shared(kind: BusKind) -> Option<Bus> {
        let (slot, tried) = match kind {
            BusKind::Session => (&SESSION, &SESSION_TRIED),
            BusKind::System => (&SYSTEM, &SYSTEM_TRIED),
        };
        if let Some(bus) = slot.with(|bus| bus.borrow().clone()) {
            return Some(bus);
        }
        if tried.with(Cell::get) {
            return None;
        }
        let event_loop = EventLoop::current()?;
        tried.with(|tried| tried.set(true));
        let bus = Bus::open(kind);
        slot.with(|slot| *slot.borrow_mut() = bus.clone());
        // The loop may go as the thread ends, after these.
        event_loop.add_destroy_hook(move || {
            let _ = slot.try_with(|slot| slot.borrow_mut().take());
            let _ = tried.try_with(|tried| tried.set(false));
        });
        bus
    }

    /// Makes `bus` the shared session bus from now on, as tests do; None
    /// forgets it, and the next use opens the real one.
    pub fn set_session(bus: Option<Bus>) {
        SESSION.with(|slot| *slot.borrow_mut() = bus.clone());
        SESSION_TRIED.with(|tried| tried.set(bus.is_some()));
    }

    pub fn set_system(bus: Option<Bus>) {
        SYSTEM.with(|slot| *slot.borrow_mut() = bus.clone());
        SYSTEM_TRIED.with(|tried| tried.set(bus.is_some()));
    }

    pub fn connection(&self) -> &zbus::Connection {
        &self.connection
    }

    pub fn handle(&self) -> &LoopHandle {
        &self.handle
    }

    pub fn unique_name(&self) -> String {
        self.connection.unique_name().map(|name| name.to_string()).unwrap_or_default()
    }

    /// Whether both are the same connection.
    pub fn same(&self, other: &Bus) -> bool {
        self.unique_name() == other.unique_name()
    }

    /// Becomes the name's primary owner, without queueing; true when this
    /// connection owns it, already or now.
    pub fn request_name(&self, name: &str) -> bool {
        use zbus::fdo::{RequestNameFlags, RequestNameReply};
        let Ok(name) = zbus::names::WellKnownName::try_from(name.to_owned()) else { return false };
        matches!(
            async_io::block_on(self.connection.request_name_with_flags(name, RequestNameFlags::DoNotQueue.into())),
            Ok(RequestNameReply::PrimaryOwner | RequestNameReply::AlreadyOwner)
        )
    }

    pub fn release_name(&self, name: &str) {
        if let Ok(name) = zbus::names::WellKnownName::try_from(name.to_owned()) {
            let _ = async_io::block_on(self.connection.release_name(name));
        }
    }

    /// Serves `interface` at `path` from now on, in order with the other
    /// changes; `done` runs on the loop with whether it was added.
    pub fn serve_later<I>(&self, path: &str, interface: I, done: impl FnOnce(bool) + 'static)
    where
        I: zbus::object_server::Interface,
    {
        let id = next_id();
        SERVED.with(|served| served.borrow_mut().insert(id, Box::new(done)));
        let handle = self.handle.clone();
        let path = path.to_owned();
        let connection = self.connection.clone();
        let change: ServerChange = Box::pin(async move {
            let added = matches!(connection.object_server().at(path.as_str(), interface).await, Ok(true));
            handle.post(move || {
                let done = SERVED.with(|served| served.borrow_mut().remove(&id));
                if let Some(done) = done {
                    done(added);
                }
            });
        });
        let _ = self.server_changes.try_send(change);
    }

    /// Stops serving `I` at `path`, in order with the other changes.
    pub fn unserve_later<I>(&self, path: &str)
    where
        I: zbus::object_server::Interface,
    {
        let path = path.to_owned();
        let connection = self.connection.clone();
        let change: ServerChange = Box::pin(async move {
            let _ = connection.object_server().remove::<I, _>(path.as_str()).await;
        });
        let _ = self.server_changes.try_send(change);
    }

    fn message<B>(target: &Target, method: &str, body: &B, flags: &[Flags]) -> zbus::Result<Message>
    where
        B: serde::Serialize + DynamicType,
    {
        let mut builder = Message::method_call(target.path.as_str(), method)?;
        if !target.service.is_empty() {
            builder = builder.destination(target.service.as_str())?;
        }
        if !target.interface.is_empty() {
            builder = builder.interface(target.interface.as_str())?;
        }
        for flag in flags {
            builder = builder.with_flags(*flag)?;
        }
        builder.build(body)
    }

    // The message for a call with arguments of their own types.
    fn dynamic_message(target: &Target, method: &str, arguments: &[OwnedValue], flags: &[Flags]) -> zbus::Result<Message> {
        match variant::body(arguments) {
            Some(body) => Self::message(target, method, &body, flags),
            None => Self::message(target, method, &(), flags),
        }
    }

    fn flags(options: CallOptions) -> Vec<Flags> {
        let mut flags = Vec::new();
        if options.no_auto_start {
            flags.push(Flags::NoAutoStart);
        }
        if options.interactive {
            flags.push(Flags::AllowInteractiveAuth);
        }
        flags
    }

    // The call as a future that sends it and waits for its answer, on any
    // thread; the message is made here, so its serial number is too.
    fn send_future(
        &self,
        message: zbus::Result<Message>,
        timeout: Duration,
    ) -> impl std::future::Future<Output = Reply> + Send + 'static {
        let connection = self.connection.clone();
        async move {
            let message = message.map_err(Error::from)?;
            let serial = message.primary_header().serial_num();
            // Listening before the call goes, so the answer can't pass by.
            let mut replies = MessageStream::from(&connection);
            connection.send(&message).await.map_err(Error::from)?;
            let wait = async {
                while let Some(reply) = replies.next().await {
                    let Ok(reply) = reply else { continue };
                    if reply.header().reply_serial() != Some(serial) {
                        continue;
                    }
                    return match reply.message_type() {
                        Type::Error => Err(error_of(&reply)),
                        _ => Ok(reply),
                    };
                }
                Err(Error::new(NO_REPLY, "The connection closed"))
            };
            wait.or(async {
                async_io::Timer::after(timeout).await;
                Err(Error::new(NO_REPLY, "Method call timed out"))
            })
            .await
        }
    }

    fn wait(&self, message: zbus::Result<Message>, timeout: Duration) -> Reply {
        async_io::block_on(self.send_future(message, timeout))
    }

    fn wait_async(&self, message: zbus::Result<Message>, timeout: Duration, done: impl FnOnce(Reply) + 'static) -> PendingCall {
        let id = next_id();
        let handle = self.handle.clone();
        let message = match message {
            Ok(message) => message,
            Err(error) => {
                // Answered on a later turn, as a reply would be.
                let error = Error::from(error);
                REPLIES.with(|replies| {
                    replies.borrow_mut().insert(id, PendingReply { callback: Box::new(done), connection: self.id, serial: 0 })
                });
                handle.post(move || deliver_reply(id, Err(error)));
                return PendingCall { id: Some(id) };
            }
        };
        let serial = message.primary_header().serial_num().get();
        REPLIES.with(|replies| {
            replies.borrow_mut().insert(id, PendingReply { callback: Box::new(done), connection: self.id, serial })
        });
        SERIALS.with(|serials| serials.borrow_mut().insert((self.id, serial), id));
        // Sent now, in order with what this thread sends next; the answer
        // comes through the connection's reader, in order with its signals.
        if let Err(error) = async_io::block_on(self.connection.send(&message)) {
            let error = Error::from(error);
            handle.post(move || deliver_reply(id, Err(error)));
            return PendingCall { id: Some(id) };
        }
        self.connection
            .executor()
            .spawn(
                async move {
                    async_io::Timer::after(timeout).await;
                    handle.post(move || deliver_reply(id, Err(Error::new(NO_REPLY, "Method call timed out"))));
                },
                "call timeout",
            )
            .detach();
        PendingCall { id: Some(id) }
    }

    /// Calls and waits for the answer, the loop with it.
    pub fn call<B>(&self, target: &Target, method: &str, body: &B, options: CallOptions) -> Reply
    where
        B: serde::Serialize + DynamicType,
    {
        self.wait(Self::message(target, method, body, &Self::flags(options)), options.timeout)
    }

    /// Calls; `done` runs on the loop with the answer, unless the pending
    /// call was dropped first.
    pub fn call_async<B>(
        &self,
        target: &Target,
        method: &str,
        body: &B,
        options: CallOptions,
        done: impl FnOnce(Reply) + 'static,
    ) -> PendingCall
    where
        B: serde::Serialize + DynamicType,
    {
        self.wait_async(Self::message(target, method, body, &Self::flags(options)), options.timeout, done)
    }

    /// [`Bus::call`] with arguments of their own types.
    pub fn call_arguments(&self, target: &Target, method: &str, arguments: &[OwnedValue], options: CallOptions) -> Reply {
        self.wait(Self::dynamic_message(target, method, arguments, &Self::flags(options)), options.timeout)
    }

    /// [`Bus::call_async`] with arguments of their own types.
    pub fn call_arguments_async(
        &self,
        target: &Target,
        method: &str,
        arguments: &[OwnedValue],
        options: CallOptions,
        done: impl FnOnce(Reply) + 'static,
    ) -> PendingCall {
        self.wait_async(Self::dynamic_message(target, method, arguments, &Self::flags(options)), options.timeout, done)
    }

    /// Sends a method call whose answer nobody waits for.
    pub fn send<B>(&self, target: &Target, method: &str, body: &B) -> bool
    where
        B: serde::Serialize + DynamicType,
    {
        match Self::message(target, method, body, &[Flags::NoReplyExpected]) {
            Ok(message) => async_io::block_on(self.connection.send(&message)).is_ok(),
            Err(_) => false,
        }
    }

    /// Sends a signal from `path`.
    pub fn emit_signal<B>(&self, path: &str, interface: &str, member: &str, body: &B) -> bool
    where
        B: serde::Serialize + DynamicType,
    {
        async_io::block_on(self.connection.emit_signal(None::<&str>, path, interface, member, body)).is_ok()
    }

    /// Calls `callback` on the loop with each signal `rule` selects, until
    /// the match is dropped.
    pub fn subscribe(&self, rule: &MatchRule, callback: impl FnMut(&Message) + 'static) -> Match {
        let Some(rule) = rule.build() else { return Match::default() };
        self.subscribe_rule(rule, callback)
    }

    fn subscribe_rule(&self, rule: ZMatchRule<'static>, callback: impl FnMut(&Message) + 'static) -> Match {
        // The bus sends what matches from the moment it answers.
        let text = rule.to_string();
        let target = Target::new(DBUS_SERVICE, DBUS_PATH, DBUS_SERVICE);
        if self.call(&target, "AddMatch", &(text.as_str(),), CallOptions::default()).is_err() {
            return Match::default();
        }
        let id = next_id();
        let callback: MessageCallback = Rc::new(RefCell::new(callback));
        MATCHES.with(|matches| matches.borrow_mut().insert(id, Subscribed { connection: self.id, rule, callback }));
        Match { id: Some(id), remove: Some((self.connection.clone(), text)), owner: None }
    }

    /// Calls back with the name's owner at once (from the bus's answer) and
    /// on every change; the owner is empty while there is none.
    pub fn watch_name(&self, name: &str, callback: impl Fn(&str) + 'static) -> NameWatch {
        let callback = Rc::new(callback);
        let changed = Rc::new(Cell::new(false));
        let rule = MatchRule {
            sender: DBUS_SERVICE.into(),
            path: DBUS_PATH.into(),
            interface: DBUS_SERVICE.into(),
            member: "NameOwnerChanged".into(),
            arg0: name.into(),
            ..MatchRule::default()
        };
        let changes = {
            let (callback, changed) = (callback.clone(), changed.clone());
            self.subscribe(&rule, move |message| {
                let Ok((_, _, owner)) = message.body().deserialize::<(String, String, String)>() else { return };
                changed.set(true);
                callback(&owner);
            })
        };
        let target = Target::new(DBUS_SERVICE, DBUS_PATH, DBUS_SERVICE);
        let initial = self.call_async(&target, "GetNameOwner", &(name,), CallOptions::default(), move |reply| {
            if changed.get() {
                return;
            }
            callback(&read::<String>(&reply).unwrap_or_default());
        });
        NameWatch { _changes: changes, _initial: initial }
    }

    /// The owner of `name`, asked now; empty without one.
    pub fn name_owner(&self, name: &str) -> String {
        let target = Target::new(DBUS_SERVICE, DBUS_PATH, DBUS_SERVICE);
        read::<String>(&self.call(&target, "GetNameOwner", &(name,), CallOptions::default())).unwrap_or_default()
    }
}

// The error an error reply carries.
fn error_of(reply: &Message) -> Error {
    let name = reply.header().error_name().map(|name| name.to_string()).unwrap_or_else(|| FAILED.to_owned());
    let body = reply.body();
    let message = body.deserialize::<(String,)>().map(|(message,)| message).unwrap_or_default();
    Error { name, message }
}

fn no_connection() -> Error {
    Error::new(NO_CONNECTION, "Not connected to the bus")
}

/// A remote object's interface.
#[derive(Clone, Default)]
pub struct Proxy {
    bus: Option<Bus>,
    target: Target,
    timeout: Option<Duration>,
    interactive: bool,
}

impl Proxy {
    pub fn new(bus: Option<&Bus>, service: &str, path: &str, interface: &str) -> Proxy {
        Proxy { bus: bus.cloned(), target: Target::new(service, path, interface), timeout: None, interactive: false }
    }

    pub fn is_valid(&self) -> bool {
        self.bus.is_some()
    }

    pub fn bus(&self) -> Option<&Bus> {
        self.bus.as_ref()
    }

    pub fn service(&self) -> &str {
        &self.target.service
    }

    pub fn path(&self) -> &str {
        &self.target.path
    }

    pub fn interface(&self) -> &str {
        &self.target.interface
    }

    pub fn target(&self) -> &Target {
        &self.target
    }

    /// None is the bus's default, 25 seconds.
    pub fn set_timeout(&mut self, timeout: Option<Duration>) {
        self.timeout = timeout;
    }

    /// Every call of the proxy, properties included, lets the service ask
    /// the user to authorize it (polkit). Allow a long timeout for the dialog.
    pub fn set_interactive_authorization_allowed(&mut self, allow: bool) {
        self.interactive = allow;
    }

    fn options(&self) -> CallOptions {
        CallOptions { timeout: self.timeout.unwrap_or(DEFAULT_TIMEOUT), interactive: self.interactive, no_auto_start: false }
    }

    fn properties(&self) -> Target {
        Target::new(&self.target.service, &self.target.path, PROPERTIES)
    }

    pub fn call<B>(&self, method: &str, body: &B) -> Reply
    where
        B: serde::Serialize + DynamicType,
    {
        match &self.bus {
            Some(bus) => bus.call(&self.target, method, body, self.options()),
            None => Err(no_connection()),
        }
    }

    pub fn call_async<B>(&self, method: &str, body: &B, done: impl FnOnce(Reply) + 'static) -> PendingCall
    where
        B: serde::Serialize + DynamicType,
    {
        match &self.bus {
            Some(bus) => bus.call_async(&self.target, method, body, self.options(), done),
            None => PendingCall::default(),
        }
    }

    pub fn call_arguments_async(&self, method: &str, arguments: &Arguments, done: impl FnOnce(Reply) + 'static) -> PendingCall {
        match &self.bus {
            Some(bus) => bus.call_arguments_async(&self.target, method, arguments, self.options(), done),
            None => PendingCall::default(),
        }
    }

    /// Calls without waiting for or keeping the reply.
    pub fn send<B>(&self, method: &str, body: &B) -> bool
    where
        B: serde::Serialize + DynamicType,
    {
        self.bus.as_ref().is_some_and(|bus| bus.send(&self.target, method, body))
    }

    /// org.freedesktop.DBus.Properties.Get on the proxy's interface.
    pub fn get_property(&self, name: &str) -> Result<OwnedValue, Error> {
        let Some(bus) = &self.bus else { return Err(no_connection()) };
        let reply = bus.call(&self.properties(), "Get", &(self.target.interface.as_str(), name), self.options())?;
        reply.body().deserialize::<OwnedValue>().map_err(|error| Error::new(FAILED, &error.to_string()))
    }

    /// The property as `T`, strictly by its D-Bus type.
    pub fn property<T: variant::FromVariant>(&self, name: &str) -> Option<T> {
        let value = self.get_property(name).ok()?;
        variant::get(&value)
    }

    pub fn get_property_async(&self, name: &str, done: impl FnOnce(Result<OwnedValue, Error>) + 'static) -> PendingCall {
        let Some(bus) = &self.bus else { return PendingCall::default() };
        bus.call_async(&self.properties(), "Get", &(self.target.interface.as_str(), name), self.options(), move |reply| {
            done(reply.and_then(|reply| {
                reply.body().deserialize::<OwnedValue>().map_err(|error| Error::new(FAILED, &error.to_string()))
            }))
        })
    }

    /// All of the interface's properties, asked now.
    pub fn get_all(&self) -> Result<VariantMap, Error> {
        let Some(bus) = &self.bus else { return Err(no_connection()) };
        let reply = bus.call(&self.properties(), "GetAll", &(self.target.interface.as_str(),), self.options())?;
        reply.body().deserialize::<VariantMap>().map_err(|error| Error::new(FAILED, &error.to_string()))
    }

    pub fn get_all_async(&self, done: impl FnOnce(Result<VariantMap, Error>) + 'static) -> PendingCall {
        let Some(bus) = &self.bus else { return PendingCall::default() };
        bus.call_async(&self.properties(), "GetAll", &(self.target.interface.as_str(),), self.options(), move |reply| {
            done(reply.and_then(|reply| {
                reply.body().deserialize::<VariantMap>().map_err(|error| Error::new(FAILED, &error.to_string()))
            }))
        })
    }

    pub fn set_property(&self, name: &str, value: &OwnedValue) -> Reply {
        let Some(bus) = &self.bus else { return Err(no_connection()) };
        let value = Value::from(value.clone());
        bus.call(&self.properties(), "Set", &(self.target.interface.as_str(), name, value), self.options())
    }

    pub fn set_property_async(&self, name: &str, value: &OwnedValue, done: impl FnOnce(Reply) + 'static) -> PendingCall {
        let Some(bus) = &self.bus else { return PendingCall::default() };
        let value = Value::from(value.clone());
        bus.call_async(&self.properties(), "Set", &(self.target.interface.as_str(), name, value), self.options(), done)
    }

    /// Signals of the proxy's object. For a well-known service name only
    /// what its current owner sends gets through: other connections'
    /// objects at the same path are not heard. Signals arriving before the
    /// owner is known wait for it.
    pub fn on_signal(&self, member: &str, callback: impl FnMut(&Message) + 'static) -> Match {
        let Some(bus) = &self.bus else { return Match::default() };
        let rule = MatchRule {
            sender: self.target.service.clone(),
            path: self.target.path.clone(),
            interface: self.target.interface.clone(),
            member: member.to_owned(),
            ..MatchRule::default()
        };
        subscribe_from_owner(bus, &rule, &self.target.service, callback)
    }

    /// PropertiesChanged for the proxy's interface: what changed and what
    /// was invalidated.
    pub fn on_properties_changed(&self, mut callback: impl FnMut(&VariantMap, &[String]) + 'static) -> Match {
        let Some(bus) = &self.bus else { return Match::default() };
        let rule = MatchRule {
            sender: self.target.service.clone(),
            path: self.target.path.clone(),
            interface: PROPERTIES.to_owned(),
            member: "PropertiesChanged".to_owned(),
            arg0: self.target.interface.clone(),
            ..MatchRule::default()
        };
        subscribe_from_owner(bus, &rule, &self.target.service, move |message| {
            if let Ok((_, changed, invalidated)) = message.body().deserialize::<(String, VariantMap, Vec<String>)>() {
                callback(&changed, &invalidated);
            }
        })
    }
}

// Passes on only what the current owner of a well-known name sends: the bus
// delivers a signal once per connection, and every local match on its path
// and interface then sees it, whatever its sender.
pub(crate) fn subscribe_from_owner(
    bus: &Bus,
    rule: &MatchRule,
    service: &str,
    callback: impl FnMut(&Message) + 'static,
) -> Match {
    if service.is_empty() || service.starts_with(':') || service == DBUS_SERVICE {
        return bus.subscribe(rule, callback);
    }
    let state = Rc::new(RefCell::new(FromOwner { callback: Box::new(callback), owner: None, held: Vec::new() }));
    let weak = Rc::downgrade(&state);
    let watch = bus.watch_name(service, move |owner| {
        let Some(state) = weak.upgrade() else { return };
        let first = state.borrow().owner.is_none();
        state.borrow_mut().owner = Some(owner.to_owned());
        if !first {
            return;
        }
        let held = std::mem::take(&mut state.borrow_mut().held);
        for message in held {
            if !owner.is_empty() && sender_of(&message) == owner {
                call_from_owner(&state, &message);
            }
        }
    });
    let mut subscription = bus.subscribe(rule, move |message| {
        let owner = state.borrow().owner.clone();
        match owner {
            None => state.borrow_mut().held.push(message.clone()),
            Some(owner) => {
                if !owner.is_empty() && sender_of(message) == owner {
                    call_from_owner(&state, message);
                }
            }
        }
    });
    if !subscription.is_null() {
        subscription.owner = Some(Box::new(watch));
    }
    subscription
}

// What a subscription from a name's owner keeps.
struct FromOwner {
    callback: Box<dyn FnMut(&Message)>,
    owner: Option<String>,
    // Until the owner is known.
    held: Vec<Message>,
}

// Calls the subscription's callback without holding its state borrowed:
// the callback may end the subscription.
fn call_from_owner(state: &Rc<RefCell<FromOwner>>, message: &Message) {
    let mut callback = std::mem::replace(&mut state.borrow_mut().callback, Box::new(|_| {}));
    callback(message);
    state.borrow_mut().callback = callback;
}

fn sender_of(message: &Message) -> String {
    message.header().sender().map(|s| s.to_string()).unwrap_or_default()
}
