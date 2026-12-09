// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The portal's session bus connection, worked from its own loop the way
//! the system's bus library works one: every message that arrives is
//! handled on the loop, one at a time and in the order it came, whether a
//! call to an exported object, a reply to a call made, or a signal
//! subscribed to; and everything sent leaves in the order it was sent.
//!
//! An object is exported from the moment export() returns, and gone from
//! the moment its handle is dropped, so a call right behind the one that
//! made it finds it, and a call after it was dropped does not. Objects
//! answer Peer, Introspectable and Properties as the system's bus library
//! answers them, with its error names and texts.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeSet, HashMap};
use std::fmt::Write;
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use danphe_base::EventLoop;
use danphe_base::event_loop::TimerId;
use futures_lite::StreamExt;
use serde::Serialize;
use zbus::message::{Flags, Type};
use zbus::zvariant::{DynamicType, OwnedValue, Structure, Value};
use zbus::{Connection, Message, MessageStream};

pub const UNKNOWN_OBJECT: &str = "org.freedesktop.DBus.Error.UnknownObject";
pub const UNKNOWN_METHOD: &str = "org.freedesktop.DBus.Error.UnknownMethod";
pub const UNKNOWN_INTERFACE: &str = "org.freedesktop.DBus.Error.UnknownInterface";
pub const UNKNOWN_PROPERTY: &str = "org.freedesktop.DBus.Error.UnknownProperty";
pub const PROPERTY_READ_ONLY: &str = "org.freedesktop.DBus.Error.PropertyReadOnly";
pub const INVALID_ARGS: &str = "org.freedesktop.DBus.Error.InvalidArgs";
pub const NO_REPLY: &str = "org.freedesktop.DBus.Error.NoReply";

const PEER: &str = "org.freedesktop.DBus.Peer";
const INTROSPECTABLE: &str = "org.freedesktop.DBus.Introspectable";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";

/// The bus library's default wait for a reply.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(25);

/// A method of an exported interface: its name, and its arguments in and
/// out as (name, type).
pub struct Method {
    pub name: &'static str,
    pub inputs: &'static [(&'static str, &'static str)],
    pub outputs: &'static [(&'static str, &'static str)],
}

/// A signal an interface lists: its name and arguments.
pub struct Signal {
    pub name: &'static str,
    pub arguments: &'static [(&'static str, &'static str)],
}

/// An interface as exported: its methods, its read-only properties (each a
/// "u") and the signals it lists, each in name order.
pub struct Interface {
    pub name: &'static str,
    pub methods: &'static [Method],
    pub properties: Vec<(&'static str, u32)>,
    pub signals: &'static [Signal],
}

impl Interface {
    fn input_signature(&self, member: &str) -> Option<String> {
        self.methods
            .iter()
            .find(|method| method.name == member)
            .map(|method| method.inputs.iter().map(|(_, kind)| *kind).collect())
    }
}

type Handler = Rc<dyn Fn(&str, MethodCall)>;

struct Object {
    id: u64,
    path: String,
    interface: Interface,
    handler: Handler,
}

/// What a match rule picks out of the signals that arrive.
#[derive(Clone, Default)]
pub struct MatchRule {
    pub sender: String,
    pub path: String,
    pub interface: String,
    pub member: String,
    pub arg0: String,
}

impl MatchRule {
    fn text(&self) -> String {
        let mut rule = "type='signal'".to_owned();
        for (key, value) in [
            ("sender", &self.sender),
            ("path", &self.path),
            ("interface", &self.interface),
            ("member", &self.member),
            ("arg0", &self.arg0),
        ] {
            if !value.is_empty() {
                let _ = write!(rule, ",{key}='{}'", value.replace('\'', "'\\''"));
            }
        }
        rule
    }

    // Locally, as the bus library matches: a well-known sender cannot be
    // told from a message, so any sender passes for one.
    fn matches(&self, message: &Message) -> bool {
        let header = message.header();
        let sender = header.sender().map_or("", |name| name.as_str());
        if (self.sender.starts_with(':') || self.sender == "org.freedesktop.DBus") && self.sender != sender {
            return false;
        }
        let field = |rule: &str, value: Option<&str>| rule.is_empty() || value == Some(rule);
        if !field(&self.path, header.path().map(|path| path.as_str()))
            || !field(&self.interface, header.interface().map(|name| name.as_str()))
            || !field(&self.member, header.member().map(|name| name.as_str()))
        {
            return false;
        }
        if !self.arg0.is_empty() {
            let first = arguments(message).into_iter().next();
            return matches!(first.as_deref(), Some(Value::Str(text)) if text.as_str() == self.arg0);
        }
        true
    }
}

struct Subscription {
    id: u64,
    rule: MatchRule,
    callback: Rc<dyn Fn(&Message)>,
}

struct Waiter {
    done: Box<dyn FnOnce(Reply)>,
    timer: Option<TimerId>,
}

struct Inner {
    connection: Connection,
    event_loop: EventLoop,
    outgoing: async_channel::Sender<Message>,
    // Messages sent and not yet written.
    unwritten: Arc<AtomicUsize>,
    objects: RefCell<Vec<Rc<Object>>>,
    subscriptions: RefCell<Vec<Rc<Subscription>>>,
    waiters: RefCell<HashMap<u32, Waiter>>,
    next_id: Cell<u64>,
    disconnected: RefCell<Vec<Box<dyn FnOnce()>>>,
}

/// The connection, as the loop holds it. Cheap to clone.
#[derive(Clone)]
pub struct Bus {
    inner: Rc<Inner>,
}

/// A reply, or the error a call ended with.
#[derive(Clone)]
pub struct Reply {
    message: Option<Message>,
    error: Option<(String, String)>,
}

impl Reply {
    fn error(name: &str, text: &str) -> Reply {
        Reply { message: None, error: Some((name.to_owned(), text.to_owned())) }
    }

    fn from_message(message: Message) -> Reply {
        if message.message_type() == Type::Error {
            let name = message.header().error_name().map_or_else(String::new, |name| name.to_string());
            let text = match arguments(&message).into_iter().next().as_deref() {
                Some(Value::Str(text)) => text.to_string(),
                _ => String::new(),
            };
            return Reply { message: Some(message), error: Some((name, text)) };
        }
        Reply { message: Some(message), error: None }
    }

    pub fn is_error(&self) -> bool {
        self.error.is_some()
    }

    pub fn error_name(&self) -> &str {
        self.error.as_ref().map_or("", |(name, _)| name)
    }

    pub fn error_message(&self) -> &str {
        self.error.as_ref().map_or("", |(_, text)| text)
    }

    /// The reply's body signature, as sent.
    pub fn signature(&self) -> String {
        self.message.as_ref().map_or_else(String::new, raw_body_signature)
    }

    /// The arguments; none for an error.
    pub fn arguments(&self) -> Vec<OwnedValue> {
        match (&self.message, &self.error) {
            (Some(message), None) => arguments(message),
            _ => Vec::new(),
        }
    }
}

/// A call to an exported object, to be answered once.
#[derive(Clone)]
pub struct MethodCall {
    message: Message,
    bus: Bus,
    replied: Rc<Cell<bool>>,
}

impl MethodCall {
    pub fn message(&self) -> &Message {
        &self.message
    }

    pub fn sender(&self) -> String {
        self.message.header().sender().map_or_else(String::new, |name| name.to_string())
    }

    pub fn is_replied(&self) -> bool {
        self.replied.get()
    }

    // The first answer counts; none is sent to a caller that wants none.
    fn answer(&self, build: impl FnOnce(&zbus::message::Header<'_>) -> zbus::Result<Message>) {
        if self.replied.replace(true) {
            return;
        }
        if self.message.primary_header().flags().contains(Flags::NoReplyExpected) {
            return;
        }
        if let Ok(reply) = build(&self.message.header()) {
            self.bus.send(reply);
        }
    }

    pub fn reply<B: Serialize + DynamicType>(&self, body: &B) {
        self.answer(|header| Message::method_return(header)?.build(body));
    }

    pub fn reply_empty(&self) {
        self.answer(|header| Message::method_return(header)?.build(&()));
    }

    pub fn reply_error(&self, name: &str, text: &str) {
        self.answer(|header| Message::error(header, name)?.build(&(text,)));
    }
}

/// An exported object; dropping it takes the object off the bus.
pub struct ObjectHandle {
    bus: Weak<Inner>,
    id: u64,
}

impl Drop for ObjectHandle {
    fn drop(&mut self) {
        if let Some(inner) = self.bus.upgrade() {
            inner.objects.borrow_mut().retain(|object| object.id != self.id);
        }
    }
}

/// A call awaiting its reply; dropping it forgets the reply.
#[derive(Default)]
pub struct PendingCall {
    bus: Weak<Inner>,
    serial: u32,
}

impl Drop for PendingCall {
    fn drop(&mut self) {
        if let Some(inner) = self.bus.upgrade() {
            let waiter = inner.waiters.borrow_mut().remove(&self.serial);
            if let Some(timer) = waiter.and_then(|waiter| waiter.timer) {
                inner.event_loop.stop_timer(timer);
            }
        }
    }
}

/// A signal subscription; dropping it unsubscribes.
#[derive(Default)]
pub struct Match {
    bus: Weak<Inner>,
    id: u64,
}

impl Drop for Match {
    fn drop(&mut self) {
        let Some(inner) = self.bus.upgrade() else { return };
        let removed = {
            let mut subscriptions = inner.subscriptions.borrow_mut();
            let index = subscriptions.iter().position(|subscription| subscription.id == self.id);
            index.map(|index| subscriptions.remove(index))
        };
        if let Some(subscription) = removed {
            Bus { inner }.send_bus_call("RemoveMatch", &(subscription.rule.text(),));
        }
    }
}

/// Watches who owns a name.
#[derive(Default)]
pub struct NameWatch {
    _match: Match,
    _state: Option<Rc<NameWatchState>>,
}

/// A service's signal subscribed to; dropping it unsubscribes.
#[derive(Default)]
pub struct SignalSubscription {
    // The match first: its callback holds the owner's state.
    _match: Match,
    _watch: NameWatch,
}

struct NameWatchState {
    changed: Cell<bool>,
    initial: RefCell<Option<PendingCall>>,
    callback: Rc<dyn Fn(&str)>,
}

// The signature of the body as it came: "ss" and a single "(ss)" are
// different, which the parsed signature does not tell apart.
pub fn raw_body_signature(message: &Message) -> String {
    raw_signature(message).unwrap_or_else(|| message.body().signature().to_string_no_parens())
}

fn raw_signature(message: &Message) -> Option<String> {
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

// The index after the complete type at `at`; None when it is malformed.
fn skip_complete_type(signature: &[u8], at: usize) -> Option<usize> {
    match *signature.get(at)? {
        b'a' => skip_complete_type(signature, at + 1),
        open @ (b'(' | b'{') => {
            let close = if open == b'(' { b')' } else { b'}' };
            let mut at = at + 1;
            while *signature.get(at)? != close {
                at = skip_complete_type(signature, at)?;
            }
            Some(at + 1)
        }
        b')' | b'}' => None,
        _ => Some(at + 1),
    }
}

fn count_complete_types(signature: &str) -> Option<usize> {
    let bytes = signature.as_bytes();
    let (mut at, mut count) = (0, 0);
    while at < bytes.len() {
        at = skip_complete_type(bytes, at)?;
        count += 1;
    }
    Some(count)
}

/// The value a reply's first argument holds, when that argument is a "v".
pub fn first_variant(reply: &Reply) -> Option<Value<'static>> {
    let signature = reply.signature();
    let end = skip_complete_type(signature.as_bytes(), 0)?;
    if &signature[..end] != "v" {
        return None;
    }
    let first = reply.arguments().into_iter().next()?;
    let value: Value<'static> = first.into();
    Some(match value {
        Value::Value(inner) => *inner,
        other => other,
    })
}

/// A message's arguments, each with its own type.
pub fn arguments(message: &Message) -> Vec<OwnedValue> {
    let signature = raw_body_signature(message);
    if signature.is_empty() {
        return Vec::new();
    }
    let body = message.body();
    let Ok(structure) = body.deserialize::<Structure>() else {
        return Vec::new();
    };
    let values: Vec<Value> = if count_complete_types(&signature) == Some(1) && signature.starts_with('(') {
        vec![Value::Structure(structure)]
    } else {
        structure.into_fields()
    };
    values.into_iter().filter_map(|value| OwnedValue::try_from(value).ok()).collect()
}

const DOCTYPE: &str = "<!DOCTYPE node PUBLIC \"-//freedesktop//DTD D-BUS Object Introspection 1.0//EN\"\n\
\"https://www.freedesktop.org/standards/dbus/1.0/introspect.dtd\">\n";

const STANDARD_INTERFACES: &str = " <interface name=\"org.freedesktop.DBus.Peer\">
  <method name=\"Ping\"/>
  <method name=\"GetMachineId\">
   <arg type=\"s\" name=\"machine_uuid\" direction=\"out\"/>
  </method>
 </interface>
 <interface name=\"org.freedesktop.DBus.Introspectable\">
  <method name=\"Introspect\">
   <arg name=\"xml_data\" type=\"s\" direction=\"out\"/>
  </method>
 </interface>
 <interface name=\"org.freedesktop.DBus.Properties\">
  <method name=\"Get\">
   <arg name=\"interface_name\" direction=\"in\" type=\"s\"/>
   <arg name=\"property_name\" direction=\"in\" type=\"s\"/>
   <arg name=\"value\" direction=\"out\" type=\"v\"/>
  </method>
  <method name=\"GetAll\">
   <arg name=\"interface_name\" direction=\"in\" type=\"s\"/>
   <arg name=\"props\" direction=\"out\" type=\"a{sv}\"/>
  </method>
  <method name=\"Set\">
   <arg name=\"interface_name\" direction=\"in\" type=\"s\"/>
   <arg name=\"property_name\" direction=\"in\" type=\"s\"/>
   <arg name=\"value\" direction=\"in\" type=\"v\"/>
  </method>
  <signal name=\"PropertiesChanged\">
   <arg type=\"s\" name=\"interface_name\"/>
   <arg type=\"a{sv}\" name=\"changed_properties\"/>
   <arg type=\"as\" name=\"invalidated_properties\"/>
  </signal>
 </interface>
";

fn write_interface(xml: &mut String, interface: &Interface) {
    let _ = writeln!(xml, " <interface name=\"{}\">", interface.name);
    for method in interface.methods {
        let _ = writeln!(xml, "  <method name=\"{}\">", method.name);
        for (name, kind) in method.inputs {
            let _ = writeln!(xml, "   <arg type=\"{kind}\" name=\"{name}\" direction=\"in\"/>");
        }
        for (name, kind) in method.outputs {
            let _ = writeln!(xml, "   <arg type=\"{kind}\" name=\"{name}\" direction=\"out\"/>");
        }
        xml.push_str("  </method>\n");
    }
    for (name, _) in &interface.properties {
        let _ = writeln!(xml, "  <property name=\"{name}\" type=\"u\" access=\"read\">\n  </property>");
    }
    for signal in interface.signals {
        let _ = writeln!(xml, "  <signal name=\"{}\">", signal.name);
        for (name, kind) in signal.arguments {
            let _ = writeln!(xml, "   <arg type=\"{kind}\" name=\"{name}\"/>");
        }
        xml.push_str("  </signal>\n");
    }
    xml.push_str(" </interface>\n");
}

fn machine_id() -> String {
    std::fs::read_to_string("/etc/machine-id").map(|text| text.trim().to_owned()).unwrap_or_default()
}

impl Bus {
    /// Works `connection` from `event_loop`; the connection's own thread
    /// only reads and writes the socket.
    pub fn new(connection: Connection, event_loop: &EventLoop) -> Bus {
        let (outgoing, queue) = async_channel::unbounded::<Message>();
        let unwritten = Arc::new(AtomicUsize::new(0));
        let writer = connection.clone();
        let written = unwritten.clone();
        connection
            .executor()
            .spawn(
                async move {
                    while let Ok(message) = queue.recv().await {
                        let _ = writer.send(&message).await;
                        written.fetch_sub(1, Ordering::AcqRel);
                    }
                },
                "portal-outgoing",
            )
            .detach();
        let bus = Bus {
            inner: Rc::new(Inner {
                connection: connection.clone(),
                event_loop: event_loop.clone(),
                outgoing,
                unwritten,
                objects: RefCell::new(Vec::new()),
                subscriptions: RefCell::new(Vec::new()),
                waiters: RefCell::new(HashMap::new()),
                next_id: Cell::new(1),
                disconnected: RefCell::new(Vec::new()),
            }),
        };
        let mut incoming = MessageStream::from(&connection);
        let weak = Rc::downgrade(&bus.inner);
        event_loop.spawn_local(async move {
            while let Some(message) = incoming.next().await {
                let Some(inner) = weak.upgrade() else { return };
                if let Ok(message) = message {
                    Bus { inner }.dispatch(message);
                }
            }
            if let Some(inner) = weak.upgrade() {
                let callbacks = inner.disconnected.take();
                for callback in callbacks {
                    callback();
                }
            }
        });
        bus
    }

    pub fn connection(&self) -> &Connection {
        &self.inner.connection
    }

    pub fn unique_name(&self) -> String {
        self.inner.connection.unique_name().map_or_else(String::new, |name| name.to_string())
    }

    /// Runs `callback` once the connection is gone.
    pub fn on_disconnected(&self, callback: impl FnOnce() + 'static) {
        self.inner.disconnected.borrow_mut().push(Box::new(callback));
    }

    fn next_id(&self) -> u64 {
        let id = self.inner.next_id.get();
        self.inner.next_id.set(id + 1);
        id
    }

    /// Sends a message, after everything sent before it.
    pub fn send(&self, message: Message) {
        self.inner.unwritten.fetch_add(1, Ordering::AcqRel);
        if self.inner.outgoing.try_send(message).is_err() {
            self.inner.unwritten.fetch_sub(1, Ordering::AcqRel);
        }
    }

    /// Waits up to `timeout` for what was sent to be written.
    pub fn flush(&self, timeout: Duration) {
        let deadline = Instant::now() + timeout;
        while self.inner.unwritten.load(Ordering::Acquire) > 0 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    /// Sends a method call and hands its reply, or the error it ended
    /// with, to `done` on the loop; never once the PendingCall is dropped.
    /// No reply within `timeout` ends it with NoReply.
    pub fn call(&self, message: Message, timeout: Option<Duration>, done: impl FnOnce(Reply) + 'static) -> PendingCall {
        let serial = message.primary_header().serial_num().get();
        let timer = timeout.map(|timeout| {
            let weak = Rc::downgrade(&self.inner);
            self.inner.event_loop.start_timer(timeout, false, move || {
                let Some(inner) = weak.upgrade() else { return };
                let waiter = inner.waiters.borrow_mut().remove(&serial);
                if let Some(waiter) = waiter {
                    (waiter.done)(Reply::error(NO_REPLY, "Method call timed out"));
                }
            })
        });
        self.inner.waiters.borrow_mut().insert(serial, Waiter { done: Box::new(done), timer });
        self.send(message);
        PendingCall { bus: Rc::downgrade(&self.inner), serial }
    }

    /// A method call to `destination`, with `flags`.
    pub fn method_call<B: Serialize + DynamicType>(
        &self,
        destination: &str,
        path: &str,
        interface: &str,
        member: &str,
        flags: &[Flags],
        body: &B,
    ) -> Option<Message> {
        let mut builder = Message::method_call(path, member).ok()?.destination(destination).ok()?;
        builder = builder.interface(interface).ok()?;
        for flag in flags {
            builder = builder.with_flags(*flag).ok()?;
        }
        builder.build(body).ok()
    }

    // A call to the bus itself whose answer nobody waits for.
    fn send_bus_call<B: Serialize + DynamicType>(&self, member: &str, body: &B) {
        if let Some(message) =
            self.method_call("org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus", member, &[], body)
        {
            self.send(message);
        }
    }

    /// Emits a signal from an object path.
    pub fn emit_signal<B: Serialize + DynamicType>(&self, path: &str, interface: &str, member: &str, body: &B) {
        if let Ok(message) = Message::signal(path, interface, member).and_then(|builder| builder.build(body)) {
            self.send(message);
        }
    }

    /// Exports `interface` at `path`, its calls to `handler`; None when the
    /// path already has that interface.
    pub fn export(
        &self,
        path: &str,
        interface: Interface,
        handler: impl Fn(&str, MethodCall) + 'static,
    ) -> Option<ObjectHandle> {
        if zbus::zvariant::ObjectPath::try_from(path).is_err() {
            return None;
        }
        let mut objects = self.inner.objects.borrow_mut();
        if objects.iter().any(|object| object.path == path && object.interface.name == interface.name) {
            return None;
        }
        let id = self.next_id();
        objects.push(Rc::new(Object { id, path: path.to_owned(), interface, handler: Rc::new(handler) }));
        Some(ObjectHandle { bus: Rc::downgrade(&self.inner), id })
    }

    /// Signals matching `rule`, from the moment the bus has the rule.
    pub fn subscribe(&self, rule: MatchRule, callback: impl Fn(&Message) + 'static) -> Match {
        let id = self.next_id();
        self.send_bus_call("AddMatch", &(rule.text(),));
        self.inner.subscriptions.borrow_mut().push(Rc::new(Subscription { id, rule, callback: Rc::new(callback) }));
        Match { bus: Rc::downgrade(&self.inner), id }
    }

    /// Calls back with the name's owner, at once (on a later turn) and on
    /// every change; empty when it has none.
    pub fn watch_name(&self, name: &str, callback: impl Fn(&str) + 'static) -> NameWatch {
        let state = Rc::new(NameWatchState {
            changed: Cell::new(false),
            initial: RefCell::new(None),
            callback: Rc::new(callback),
        });
        let rule = MatchRule {
            sender: "org.freedesktop.DBus".into(),
            path: "/org/freedesktop/DBus".into(),
            interface: "org.freedesktop.DBus".into(),
            member: "NameOwnerChanged".into(),
            arg0: name.to_owned(),
        };
        let weak = Rc::downgrade(&state);
        let watch_match = self.subscribe(rule, move |message| {
            let Some(state) = weak.upgrade() else { return };
            let Ok((_, _, owner)) = message.body().deserialize::<(String, String, String)>() else { return };
            state.changed.set(true);
            drop(state.initial.borrow_mut().take());
            let callback = state.callback.clone();
            callback(&owner);
        });
        let weak = Rc::downgrade(&state);
        if let Some(message) = self.method_call(
            "org.freedesktop.DBus",
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus",
            "GetNameOwner",
            &[],
            &(name,),
        ) {
            let pending = self.call(message, Some(DEFAULT_TIMEOUT), move |reply| {
                let Some(state) = weak.upgrade() else { return };
                if state.changed.get() {
                    return;
                }
                let owner = match reply.arguments().first().map(|value| &**value) {
                    Some(Value::Str(owner)) => owner.to_string(),
                    _ => String::new(),
                };
                let callback = state.callback.clone();
                callback(&owner);
            });
            *state.initial.borrow_mut() = Some(pending);
        }
        NameWatch { _match: watch_match, _state: Some(state) }
    }

    /// A service's signal, passed on only from the service's current owner:
    /// the bus delivers a signal once per connection and it is matched
    /// here on its path and interface, whatever its sender. Signals that
    /// come before the owner is known wait for it.
    pub fn on_signal(
        &self,
        service: &str,
        path: &str,
        interface: &str,
        member: &str,
        callback: impl Fn(&Message) + 'static,
    ) -> SignalSubscription {
        struct State {
            callback: Rc<dyn Fn(&Message)>,
            owner: RefCell<Option<String>>,
            held: RefCell<Vec<Message>>,
        }
        let state =
            Rc::new(State { callback: Rc::new(callback), owner: RefCell::new(None), held: RefCell::new(Vec::new()) });
        let weak = Rc::downgrade(&state);
        let watch = self.watch_name(service, move |owner| {
            let Some(state) = weak.upgrade() else { return };
            let first = state.owner.replace(Some(owner.to_owned())).is_none();
            if !first {
                return;
            }
            let held = state.held.take();
            for message in held {
                let sender = message.header().sender().map(|name| name.to_string());
                if !owner.is_empty() && sender.as_deref() == Some(owner) {
                    let callback = state.callback.clone();
                    callback(&message);
                }
            }
        });
        let rule = MatchRule {
            sender: service.to_owned(),
            path: path.to_owned(),
            interface: interface.to_owned(),
            member: member.to_owned(),
            arg0: String::new(),
        };
        let filter = state.clone();
        let signal_match = self.subscribe(rule, move |message| {
            let owner = filter.owner.borrow().clone();
            let Some(owner) = owner else {
                filter.held.borrow_mut().push(message.clone());
                return;
            };
            let sender = message.header().sender().map(|name| name.to_string());
            if !owner.is_empty() && sender.as_deref() == Some(owner.as_str()) {
                let callback = filter.callback.clone();
                callback(message);
            }
        });
        SignalSubscription { _match: signal_match, _watch: watch }
    }

    fn dispatch(&self, message: Message) {
        match message.message_type() {
            Type::MethodCall => self.dispatch_call(message),
            Type::MethodReturn | Type::Error => {
                let Some(serial) = message.header().reply_serial() else { return };
                let waiter = self.inner.waiters.borrow_mut().remove(&serial.get());
                if let Some(waiter) = waiter {
                    if let Some(timer) = waiter.timer {
                        self.inner.event_loop.stop_timer(timer);
                    }
                    (waiter.done)(Reply::from_message(message));
                }
            }
            Type::Signal => {
                let subscriptions: Vec<Rc<Subscription>> = self.inner.subscriptions.borrow().clone();
                for subscription in subscriptions {
                    // One unsubscribed by an earlier callback is skipped.
                    let live = self.inner.subscriptions.borrow().iter().any(|other| Rc::ptr_eq(other, &subscription));
                    if live && subscription.rule.matches(&message) {
                        (subscription.callback)(&message);
                    }
                }
            }
        }
    }

    fn objects_at(&self, path: &str) -> Vec<Rc<Object>> {
        // Newest first, as the bus library lists them.
        self.inner.objects.borrow().iter().rev().filter(|object| object.path == path).cloned().collect()
    }

    // The next path element of every object below `path`.
    fn children(&self, path: &str) -> BTreeSet<String> {
        let prefix = if path == "/" { "/".to_owned() } else { format!("{path}/") };
        self.inner
            .objects
            .borrow()
            .iter()
            .filter_map(|object| {
                object.path.strip_prefix(&prefix).map(|rest| rest.split('/').next().unwrap_or("").to_owned())
            })
            .filter(|child| !child.is_empty())
            .collect()
    }

    fn dispatch_call(&self, message: Message) {
        let call = MethodCall { message: message.clone(), bus: self.clone(), replied: Rc::new(Cell::new(false)) };
        let header = message.header();
        let path = header.path().map_or_else(String::new, |path| path.to_string());
        let interface = header.interface().map_or_else(String::new, |name| name.to_string());
        let member = header.member().map_or_else(String::new, |name| name.to_string());
        drop(header);
        let signature = raw_body_signature(&message);

        if interface == PEER {
            match member.as_str() {
                "Ping" => call.reply_empty(),
                "GetMachineId" => call.reply(&(machine_id(),)),
                _ => {
                    call.reply_error(UNKNOWN_METHOD, &format!("Unknown method '{member}' on interface '{interface}'."))
                }
            }
            return;
        }

        let objects = self.objects_at(&path);
        let unknown_object = || call.reply_error(UNKNOWN_OBJECT, &format!("Unknown object '{path}'."));

        if interface == INTROSPECTABLE && member == "Introspect" {
            let children = self.children(&path);
            if objects.is_empty() && children.is_empty() {
                return unknown_object();
            }
            let mut xml = String::from(DOCTYPE);
            xml.push_str("<node>\n");
            xml.push_str(STANDARD_INTERFACES);
            for object in &objects {
                write_interface(&mut xml, &object.interface);
            }
            for child in children {
                let _ = writeln!(xml, " <node name=\"{child}\"/>");
            }
            xml.push_str("</node>\n");
            return call.reply(&(xml,));
        }

        if objects.is_empty() {
            return unknown_object();
        }

        if interface == PROPERTIES {
            return self.properties(&call, &objects, &member, &signature);
        }

        let object = objects.iter().find(|object| {
            (interface.is_empty() || object.interface.name == interface)
                && object.interface.methods.iter().any(|method| method.name == member)
        });
        let Some(object) = object else {
            return call.reply_error(UNKNOWN_METHOD, &format!("Unknown method {member} or interface {interface}."));
        };
        let expected = object.interface.input_signature(&member).unwrap_or_default();
        if signature != expected {
            return call.reply_error(
                INVALID_ARGS,
                &format!(
                    "Invalid arguments '{signature}' to call {}.{member}(), expecting '{expected}'.",
                    object.interface.name
                ),
            );
        }
        let handler = object.handler.clone();
        handler(&member, call);
    }

    fn properties(&self, call: &MethodCall, objects: &[Rc<Object>], member: &str, signature: &str) {
        let expected = match member {
            "Get" => "ss",
            "GetAll" => "s",
            "Set" => "ssv",
            _ => {
                return call
                    .reply_error(UNKNOWN_METHOD, &format!("Unknown method {member} or interface {PROPERTIES}."));
            }
        };
        if signature != expected {
            return call.reply_error(
                INVALID_ARGS,
                &format!("Invalid arguments '{signature}' to call {PROPERTIES}.{member}(), expecting '{expected}'."),
            );
        }
        let arguments = arguments(call.message());
        let text = |index: usize| match arguments.get(index).map(|value| &**value) {
            Some(Value::Str(text)) => text.to_string(),
            _ => String::new(),
        };
        let (interface, property) = (text(0), text(1));
        let find = |name: &str| {
            objects.iter().find(|object| object.interface.name == interface).and_then(|object| {
                object.interface.properties.iter().find(|(property, _)| *property == name).map(|(_, value)| *value)
            })
        };
        match member {
            "Get" => match find(&property) {
                Some(value) => call.reply(&(Value::U32(value),)),
                None => call
                    .reply_error(UNKNOWN_PROPERTY, &format!("Unknown interface {interface} or property {property}.")),
            },
            "Set" => match find(&property) {
                Some(_) => call.reply_error(PROPERTY_READ_ONLY, &format!("Property '{property}' is not writable.")),
                None => call
                    .reply_error(UNKNOWN_PROPERTY, &format!("Unknown interface {interface} or property {property}.")),
            },
            _ => {
                // Each interface's in turn, newest first, as the bus library
                // lists them: an empty name asks for every interface, and a
                // name two of them have comes once for each.
                let mut all: Vec<(String, Value)> = Vec::new();
                let mut found = false;
                for object in objects {
                    if interface.is_empty() || object.interface.name == interface {
                        found = true;
                        for (name, value) in &object.interface.properties {
                            all.push(((*name).to_owned(), Value::U32(*value)));
                        }
                    }
                }
                if !found {
                    return call.reply_error(UNKNOWN_INTERFACE, &format!("Unknown interface '{interface}'."));
                }
                call.reply(&(Entries(all),));
            }
        }
    }
}

/// An a{sv} written entry by entry, in the order given, a key repeated as
/// often as it comes.
pub struct Entries<'a>(pub Vec<(String, Value<'a>)>);

impl Serialize for Entries<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap;
        let mut map = serializer.serialize_map(Some(self.0.len()))?;
        for (key, value) in &self.0 {
            map.serialize_entry(key, value)?;
        }
        map.end()
    }
}

impl zbus::zvariant::Type for Entries<'_> {
    const SIGNATURE: &'static zbus::zvariant::Signature =
        <HashMap<String, Value<'static>> as zbus::zvariant::Type>::SIGNATURE;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn complete_types_are_counted() {
        assert_eq!(count_complete_types(""), Some(0));
        assert_eq!(count_complete_types("ossua{sv}"), Some(5));
        assert_eq!(count_complete_types("(sa(us))"), Some(1));
        assert_eq!(count_complete_types("a{sa{sv}}"), Some(1));
        assert_eq!(count_complete_types("(s"), None);
        assert_eq!(count_complete_types(")"), None);
    }

    #[test]
    fn rules_are_written_as_the_bus_reads_them() {
        let rule = MatchRule {
            sender: "org.freedesktop.DBus".into(),
            member: "NameOwnerChanged".into(),
            arg0: ":1.4".into(),
            ..MatchRule::default()
        };
        assert_eq!(rule.text(), "type='signal',sender='org.freedesktop.DBus',member='NameOwnerChanged',arg0=':1.4'");
    }
}
