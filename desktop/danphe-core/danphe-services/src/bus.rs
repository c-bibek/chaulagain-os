// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The services' buses, as the parts on the main loop use them.
//!
//! Each connection reads its socket on a thread of its own; what arrives
//! for the parts (replies, signals) is handed to the main loop, where the
//! parts live, and their callbacks run there, one at a time. A call the
//! parts wait for blocks the main loop until its answer, as before; signals
//! and calls that come meanwhile wait their turn.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

use danphe_base::LoopHandle;
use futures_lite::{FutureExt, StreamExt, future};
use zbus::message::{Flags, Message, Type};
use zbus::zvariant::{DynamicType, OwnedValue};
use zbus::{MatchRule, MessageStream};

/// How long a call waits for its answer, as the bus library has it.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(25);

const DBUS_SERVICE: &str = "org.freedesktop.DBus";
const DBUS_PATH: &str = "/org/freedesktop/DBus";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";
const NO_REPLY: &str = "org.freedesktop.DBus.Error.NoReply";
const FAILED: &str = "org.freedesktop.DBus.Error.Failed";

/// A call's error: its D-Bus name and message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Error {
    pub name: String,
    pub message: String,
}

impl Error {
    pub fn new(name: &str, message: &str) -> Self {
        Error { name: name.to_owned(), message: message.to_owned() }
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

/// A method call's answer.
pub type Reply = Result<Message, Error>;

/// Reads a reply's body as `T`; None for an error or another type.
pub fn read<T>(reply: &Reply) -> Option<T>
where
    T: for<'d> zbus::zvariant::DynamicDeserialize<'d>,
{
    reply.as_ref().ok()?.body().deserialize::<T>().ok()
}

/// Properties by name, as GetAll and PropertiesChanged give them.
pub type PropertyMap = HashMap<String, OwnedValue>;

type ReplyCallback = Box<dyn FnOnce(Reply)>;
type MessageCallback = Rc<RefCell<dyn FnMut(&Message)>>;

thread_local! {
    static REPLIES: RefCell<HashMap<u64, ReplyCallback>> = RefCell::new(HashMap::new());
    static MATCHES: RefCell<HashMap<u64, MessageCallback>> = RefCell::new(HashMap::new());
    static SERVED: RefCell<HashMap<u64, Box<dyn FnOnce(bool)>>> = RefCell::new(HashMap::new());
    static NEXT_ID: Cell<u64> = const { Cell::new(1) };
}

fn next_id() -> u64 {
    NEXT_ID.with(|next| next.replace(next.get() + 1))
}

fn deliver_reply(id: u64, reply: Reply) {
    let callback = REPLIES.with(|replies| replies.borrow_mut().remove(&id));
    if let Some(callback) = callback {
        callback(reply);
    }
}

fn deliver_message(id: u64, message: Message) {
    let callback = MATCHES.with(|matches| matches.borrow().get(&id).cloned());
    if let Some(callback) = callback {
        (callback.borrow_mut())(&message);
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

    pub fn reset(&mut self) {
        if let Some(id) = self.id.take() {
            REPLIES.with(|replies| replies.borrow_mut().remove(&id));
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
    task: Option<zbus::Task<()>>,
}

impl Match {
    pub fn is_null(&self) -> bool {
        self.id.is_none()
    }
}

impl Drop for Match {
    fn drop(&mut self) {
        if let Some(id) = self.id.take() {
            MATCHES.with(|matches| matches.borrow_mut().remove(&id));
        }
        // Dropping the task drops its stream, which removes the rule.
        self.task.take();
    }
}

/// A name's owner, followed: dropping it stops.
#[derive(Default)]
#[must_use = "dropping the watch stops it"]
pub struct NameWatch {
    _changes: Match,
    _initial: PendingCall,
}

/// Where a call goes.
#[derive(Clone, Debug)]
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

// A change to the objects a connection serves, made on its own thread.
type ServerChange = std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>>;

/// A connection to a bus, for the main loop's parts. Cheap to clone.
#[derive(Clone)]
pub struct Bus {
    connection: zbus::Connection,
    handle: LoopHandle,
    // Objects added and removed later go one at a time, in order, on the
    // connection's thread: a reader of properties holds the object tree
    // while it waits for the main loop, so the main loop never waits for
    // the tree.
    server_changes: async_channel::Sender<ServerChange>,
}

thread_local! {
    static SESSION: RefCell<Option<Bus>> = const { RefCell::new(None) };
    static SYSTEM: RefCell<Option<Bus>> = const { RefCell::new(None) };
}

impl Bus {
    pub fn new(connection: zbus::Connection, handle: LoopHandle) -> Bus {
        let (server_changes, changes) = async_channel::unbounded::<ServerChange>();
        // It ends with the last clone of the bus.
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
        Bus { connection, handle, server_changes }
    }

    /// Serves `interface` at `path` from now on, in order with the other
    /// changes; `done` runs on the main loop with whether it was added.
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

    /// The session bus the parts share, once the program set it.
    pub fn session() -> Option<Bus> {
        SESSION.with(|bus| bus.borrow().clone())
    }

    pub fn system() -> Option<Bus> {
        SYSTEM.with(|bus| bus.borrow().clone())
    }

    pub fn set_session(bus: Option<Bus>) {
        SESSION.with(|slot| *slot.borrow_mut() = bus);
    }

    pub fn set_system(bus: Option<Bus>) {
        SYSTEM.with(|slot| *slot.borrow_mut() = bus);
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

    fn message<B>(target: &Target, method: &str, body: &B, flags: &[Flags]) -> zbus::Result<Message>
    where
        B: serde::Serialize + DynamicType,
    {
        let mut builder = Message::method_call(target.path.as_str(), method)?
            .destination(target.service.as_str())?
            .interface(target.interface.as_str())?;
        for flag in flags {
            builder = builder.with_flags(*flag)?;
        }
        builder.build(body)
    }

    // The call as a future that sends it and waits for its answer, on any
    // thread; the message is made here, so its serial number is too.
    fn call_future<B>(
        &self,
        target: &Target,
        method: &str,
        body: &B,
        options: CallOptions,
    ) -> impl std::future::Future<Output = Reply> + Send + 'static
    where
        B: serde::Serialize + DynamicType,
    {
        let mut flags = Vec::new();
        if options.no_auto_start {
            flags.push(Flags::NoAutoStart);
        }
        if options.interactive {
            flags.push(Flags::AllowInteractiveAuth);
        }
        let message = Self::message(target, method, body, &flags);
        let connection = self.connection.clone();
        let timeout = options.timeout;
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

    /// Calls and waits for the answer, the main loop with it.
    pub fn call<B>(&self, target: &Target, method: &str, body: &B) -> Reply
    where
        B: serde::Serialize + DynamicType,
    {
        self.call_with(target, method, body, CallOptions::default())
    }

    pub fn call_with<B>(&self, target: &Target, method: &str, body: &B, options: CallOptions) -> Reply
    where
        B: serde::Serialize + DynamicType,
    {
        async_io::block_on(self.call_future(target, method, body, options))
    }

    /// Calls; `done` runs on the main loop with the answer, unless the
    /// pending call was dropped first.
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
        let id = next_id();
        REPLIES.with(|replies| replies.borrow_mut().insert(id, Box::new(done)));
        let handle = self.handle.clone();
        let call = self.call_future(target, method, body, options);
        let mut task = Box::pin(async move {
            let reply = call.await;
            handle.post(move || deliver_reply(id, reply));
        });
        // Polled once here, which sends it in order with what this thread
        // sends next; the answer is awaited on the connection's thread.
        if async_io::block_on(future::poll_once(&mut task)).is_none() {
            self.connection.executor().spawn(task, "call").detach();
        }
        PendingCall { id: Some(id) }
    }

    /// Sends a method call whose answer nobody waits for.
    pub fn send<B>(&self, target: &Target, method: &str, body: &B) -> bool
    where
        B: serde::Serialize + DynamicType,
    {
        self.send_with(target, method, body, false)
    }

    pub fn send_with<B>(&self, target: &Target, method: &str, body: &B, no_auto_start: bool) -> bool
    where
        B: serde::Serialize + DynamicType,
    {
        let mut flags = vec![Flags::NoReplyExpected];
        if no_auto_start {
            flags.push(Flags::NoAutoStart);
        }
        match Self::message(target, method, body, &flags) {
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

    /// Sends PropertiesChanged for `interface` at `path` with these values.
    pub fn emit_properties_changed(&self, path: &str, interface: &str, changed: HashMap<&str, zbus::zvariant::Value<'_>>) -> bool {
        let invalidated: Vec<&str> = Vec::new();
        self.emit_signal(path, PROPERTIES, "PropertiesChanged", &(interface, changed, invalidated))
    }

    /// Calls `callback` on the main loop with each message `rule` selects,
    /// until the match is dropped.
    pub fn subscribe(&self, rule: MatchRule<'static>, callback: impl FnMut(&Message) + 'static) -> Match {
        let stream = async_io::block_on(MessageStream::for_match_rule(rule, &self.connection, None));
        let Ok(mut stream) = stream else { return Match::default() };
        let id = next_id();
        let callback: MessageCallback = Rc::new(RefCell::new(callback));
        MATCHES.with(|matches| matches.borrow_mut().insert(id, callback));
        let handle = self.handle.clone();
        let task = self.connection.executor().spawn(
            async move {
                while let Some(message) = stream.next().await {
                    let Ok(message) = message else { continue };
                    if !handle.post(move || deliver_message(id, message)) {
                        break;
                    }
                }
            },
            "match",
        );
        Match { id: Some(id), task: Some(task) }
    }

    /// A signal from `service`'s object.
    pub fn on_signal(&self, target: &Target, member: &str, callback: impl FnMut(&Message) + 'static) -> Match {
        let rule = MatchRule::builder()
            .msg_type(Type::Signal)
            .sender(target.service.clone())
            .and_then(|rule| rule.path(target.path.clone()))
            .and_then(|rule| rule.interface(target.interface.clone()))
            .and_then(|rule| rule.member(member.to_owned()))
            .map(|rule| rule.build());
        match rule {
            Ok(rule) => self.subscribe(rule, callback),
            Err(_) => Match::default(),
        }
    }

    /// PropertiesChanged for the target's interface: what changed and what
    /// was invalidated.
    pub fn on_properties_changed(
        &self,
        target: &Target,
        mut callback: impl FnMut(&PropertyMap, &[String]) + 'static,
    ) -> Match {
        let rule = MatchRule::builder()
            .msg_type(Type::Signal)
            .sender(target.service.clone())
            .and_then(|rule| rule.path(target.path.clone()))
            .and_then(|rule| rule.interface(PROPERTIES))
            .and_then(|rule| rule.member("PropertiesChanged"))
            .and_then(|rule| rule.arg(0, target.interface.clone()))
            .map(|rule| rule.build());
        let Ok(rule) = rule else { return Match::default() };
        self.subscribe(rule, move |message| {
            if let Ok((_, changed, invalidated)) = message.body().deserialize::<(String, PropertyMap, Vec<String>)>() {
                callback(&changed, &invalidated);
            }
        })
    }

    /// Calls back with the name's owner at once (from the bus's answer) and
    /// on every change; the owner is empty while there is none.
    pub fn watch_name(&self, name: &str, callback: impl Fn(&str) + 'static) -> NameWatch {
        let callback = Rc::new(callback);
        let changed = Rc::new(Cell::new(false));
        let rule = MatchRule::builder()
            .msg_type(Type::Signal)
            .sender(DBUS_SERVICE)
            .and_then(|rule| rule.path(DBUS_PATH))
            .and_then(|rule| rule.interface(DBUS_SERVICE))
            .and_then(|rule| rule.member("NameOwnerChanged"))
            .and_then(|rule| rule.arg(0, name.to_owned()))
            .map(|rule| rule.build());
        let changes = match rule {
            Ok(rule) => {
                let (callback, changed) = (callback.clone(), changed.clone());
                self.subscribe(rule, move |message| {
                    let Ok((_, _, owner)) = message.body().deserialize::<(String, String, String)>() else { return };
                    changed.set(true);
                    callback(&owner);
                })
            }
            Err(_) => Match::default(),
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
        read::<String>(&self.call(&target, "GetNameOwner", &(name,))).unwrap_or_default()
    }

    /// All of the target's properties, asked now.
    pub fn get_all(&self, target: &Target) -> Result<PropertyMap, Error> {
        self.get_all_with(target, CallOptions::default())
    }

    pub fn get_all_with(&self, target: &Target, options: CallOptions) -> Result<PropertyMap, Error> {
        let properties = Target::new(&target.service, &target.path, PROPERTIES);
        let reply = self.call_with(&properties, "GetAll", &(target.interface.as_str(),), options)?;
        reply.body().deserialize::<PropertyMap>().map_err(|error| Error::new(FAILED, &error.to_string()))
    }

    pub fn get_all_async(&self, target: &Target, done: impl FnOnce(Result<PropertyMap, Error>) + 'static) -> PendingCall {
        let properties = Target::new(&target.service, &target.path, PROPERTIES);
        self.call_async(&properties, "GetAll", &(target.interface.as_str(),), CallOptions::default(), move |reply| {
            done(reply.and_then(|reply| {
                reply.body().deserialize::<PropertyMap>().map_err(|error| Error::new(FAILED, &error.to_string()))
            }))
        })
    }

    /// One property, asked now.
    pub fn get_property(&self, target: &Target, name: &str) -> Result<OwnedValue, Error> {
        let properties = Target::new(&target.service, &target.path, PROPERTIES);
        let reply = self.call(&properties, "Get", &(target.interface.as_str(), name))?;
        reply.body().deserialize::<OwnedValue>().map_err(|error| Error::new(FAILED, &error.to_string()))
    }

    pub fn set_property_async(
        &self,
        target: &Target,
        name: &str,
        value: zbus::zvariant::Value<'_>,
        options: CallOptions,
        done: impl FnOnce(Reply) + 'static,
    ) -> PendingCall {
        let properties = Target::new(&target.service, &target.path, PROPERTIES);
        self.call_async(&properties, "Set", &(target.interface.as_str(), name, value), options, done)
    }
}

// The error an error reply carries.
fn error_of(reply: &Message) -> Error {
    let name = reply.header().error_name().map(|name| name.to_string()).unwrap_or_else(|| FAILED.to_owned());
    let body = reply.body();
    let message = body.deserialize::<(String,)>().map(|(message,)| message).unwrap_or_default();
    Error { name, message }
}

/// A property's value as `T`, from a map of them; None when missing or of
/// another type.
pub fn property<T>(properties: &PropertyMap, name: &str) -> Option<T>
where
    T: TryFrom<OwnedValue>,
{
    let value = properties.get(name)?.try_clone().ok()?;
    T::try_from(value).ok()
}

/// A boolean property, or `fallback` when missing; false when of another type.
pub fn flag(properties: &PropertyMap, name: &str, fallback: bool) -> bool {
    match properties.get(name) {
        None => fallback,
        Some(value) => bool::try_from(value).unwrap_or(false),
    }
}
