// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! What the tests share: a bus of their own, stand-ins for the system's
//! services on it, and running the client's loop until something holds.
//!
//! A stand-in serves objects with properties and methods whose D-Bus types
//! are declared with it, the real services' types (see interfaces.rs); a
//! call or property of another type is refused as the real service would
//! refuse it, and every call is recorded.

#![allow(dead_code)]

pub mod interfaces;

use std::collections::{BTreeMap, HashMap};
use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use danphe_base::EventLoop;
use danphe_framework::bus::Bus;
use danphe_framework::variant::{self, Arguments, VariantMap};
use zbus::message::{Message, Type};
use zbus::zvariant::{OwnedValue, Structure, Value};

/// A dbus-daemon of the test's own, gone with it.
pub struct TestBus {
    child: Child,
    pub address: String,
    _directory: tempfile::TempDir,
}

const CONFIG: &str = r#"<!DOCTYPE busconfig PUBLIC "-//freedesktop//DTD D-Bus Bus Configuration 1.0//EN"
 "http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd">
<busconfig>
  <type>session</type>
  <keep_umask/>
  <listen>unix:dir=DIRECTORY</listen>
  <auth>EXTERNAL</auth>
  <policy context="default">
    <allow send_destination="*" eavesdrop="true"/>
    <allow eavesdrop="true"/>
    <allow own="*"/>
  </policy>
</busconfig>
"#;

impl TestBus {
    /// None when there is no dbus-daemon to start: the test is skipped.
    pub fn start() -> Option<TestBus> {
        let directory = tempfile::tempdir().ok()?;
        let config = directory.path().join("bus.conf");
        std::fs::write(&config, CONFIG.replace("DIRECTORY", &directory.path().display().to_string())).ok()?;
        let mut child = match Command::new("dbus-daemon")
            .arg(format!("--config-file={}", config.display()))
            .arg("--nofork")
            .arg("--print-address=1")
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
        {
            Ok(child) => child,
            Err(_) => {
                eprintln!("skipped: no dbus-daemon");
                return None;
            }
        };
        let mut line = String::new();
        BufReader::new(child.stdout.take()?).read_line(&mut line).ok()?;
        Some(TestBus { child, address: line.trim().to_owned(), _directory: directory })
    }

    /// A client connection on the current loop.
    pub fn client(&self) -> Bus {
        Bus::open_address(&self.address).expect("connects to the test bus")
    }
}

impl Drop for TestBus {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Runs the loop until `condition` holds, for at most two seconds.
pub fn wait_for(event_loop: &EventLoop, mut condition: impl FnMut() -> bool) -> bool {
    wait_for_at_most(event_loop, Duration::from_secs(2), &mut condition)
}

pub fn wait_for_at_most(event_loop: &EventLoop, limit: Duration, condition: &mut dyn FnMut() -> bool) -> bool {
    let deadline = Instant::now() + limit;
    while !condition() {
        if Instant::now() > deadline {
            return false;
        }
        event_loop.turn(Some(Duration::from_millis(5)));
    }
    true
}

/// Runs the loop for `time`.
pub fn run_for(event_loop: &EventLoop, time: Duration) {
    let deadline = Instant::now() + time;
    while Instant::now() < deadline {
        event_loop.turn(Some(Duration::from_millis(5)));
    }
}

/// A call a stand-in received.
#[derive(Clone, Debug)]
pub struct Call {
    pub path: String,
    pub interface: String,
    pub member: String,
    pub signature: String,
    pub arguments: Arguments,
    pub sender: String,
    /// The call let the service ask for authorization.
    pub interactive: bool,
}

impl Call {
    pub fn argument<T: variant::FromVariant>(&self, index: usize) -> Option<T> {
        self.arguments.get(index).and_then(|value| variant::get(value))
    }

    /// The call as one line of text, for comparing.
    pub fn line(&self) -> String {
        let arguments: Vec<String> = self.arguments.iter().map(|value| describe(value)).collect();
        format!("{} {}.{}({}) {}", self.path, self.interface, self.member, self.signature, arguments.join(", "))
    }
}

/// A value as text, dictionaries in key order.
pub fn describe(value: &Value<'_>) -> String {
    match value {
        Value::Value(inner) => format!("<{}>", describe(inner)),
        Value::Str(s) => format!("{:?}", s.as_str()),
        Value::ObjectPath(p) => format!("o{:?}", p.as_str()),
        Value::Array(array) => {
            if array.element_signature().to_string() == "y" {
                let bytes: Vec<u8> = array.inner().iter().filter_map(|v| u8::try_from(v).ok()).collect();
                return format!("b{:?}", String::from_utf8_lossy(&bytes));
            }
            let items: Vec<String> = array.inner().iter().map(describe).collect();
            format!("[{}]", items.join(", "))
        }
        Value::Dict(dict) => {
            let mut items: Vec<(String, String)> = dict.iter().map(|(k, v)| (describe(k), describe(v))).collect();
            items.sort();
            let items: Vec<String> = items.into_iter().map(|(k, v)| format!("{k}: {v}")).collect();
            format!("{{{}}}", items.join(", "))
        }
        Value::Structure(structure) => {
            let items: Vec<String> = structure.fields().iter().map(describe).collect();
            format!("({})", items.join(", "))
        }
        Value::F64(f) => format!("{f}"),
        other => format!("{other}"),
    }
}

/// A D-Bus error a stand-in answers with.
#[derive(Clone, Debug)]
pub struct Refusal {
    pub name: String,
    pub message: String,
}

impl Refusal {
    pub fn new(name: &str, message: &str) -> Self {
        Refusal { name: name.to_owned(), message: message.to_owned() }
    }
}

/// What a method handler answers.
pub enum Answer {
    Reply(Arguments),
    Error(Refusal),
    /// Answered later with [`StandIn::reply_later`], by the token given.
    Later(u64),
}

pub type Handler = Arc<dyn Fn(&mut Context<'_>, &Call) -> Answer + Send + Sync>;
pub type Setter = Arc<dyn Fn(&mut Context<'_>, &str, &OwnedValue) -> Result<(), Refusal> + Send + Sync>;

struct Method {
    input: String,
    handler: Handler,
}

/// The declared types of one interface.
#[derive(Default, Clone)]
pub struct InterfaceTypes {
    /// Method → (in signature, out signature).
    pub methods: BTreeMap<String, (String, String)>,
    /// Property → (signature, writable).
    pub properties: BTreeMap<String, (String, bool)>,
    /// Signal → signature.
    pub signals: BTreeMap<String, String>,
}

/// What a stand-in serves.
#[derive(Default)]
pub struct State {
    /// Path → interface → property values.
    pub objects: BTreeMap<String, BTreeMap<String, VariantMap>>,
    pub calls: Vec<Call>,
    /// Anything the test keeps beside the objects.
    pub values: HashMap<String, OwnedValue>,
    pub flags: HashMap<String, bool>,
}

impl State {
    pub fn count(&self, member: &str) -> usize {
        self.calls.iter().filter(|call| call.member == member).count()
    }

    pub fn last(&self, member: &str) -> Option<Call> {
        self.calls.iter().rev().find(|call| call.member == member).cloned()
    }

    pub fn property(&self, path: &str, interface: &str, name: &str) -> Option<OwnedValue> {
        self.objects.get(path)?.get(interface)?.get(name).cloned()
    }

    pub fn property_map(&self, path: &str, interface: &str) -> VariantMap {
        self.objects.get(path).and_then(|object| object.get(interface)).cloned().unwrap_or_default()
    }

    pub fn flag(&self, name: &str) -> bool {
        self.flags.get(name).copied().unwrap_or(false)
    }
}

/// A signal waiting to go out once the call at hand is answered.
struct Outgoing {
    path: String,
    interface: String,
    member: String,
    arguments: Arguments,
}

/// A handler's view of the stand-in.
pub struct Context<'a> {
    pub state: &'a mut State,
    outgoing: Vec<Outgoing>,
    after_reply: Vec<Outgoing>,
    timed: Vec<(Duration, Timed)>,
    later: &'a mut Vec<(u64, Message)>,
    next_token: &'a mut u64,
    message: Option<&'a Message>,
    types: &'a BTreeMap<String, InterfaceTypes>,
    pub sender: String,
}

impl Context<'_> {
    /// Sends a signal, before the answer to the call at hand.
    pub fn emit(&mut self, path: &str, interface: &str, member: &str, arguments: Arguments) {
        self.outgoing.push(Outgoing { path: path.into(), interface: interface.into(), member: member.into(), arguments });
    }

    /// Sets a property and announces it, as the service does.
    pub fn set(&mut self, path: &str, interface: &str, name: &str, value: OwnedValue) {
        self.state.objects.entry(path.into()).or_default().entry(interface.into()).or_default().insert(name.into(), value.clone());
        let mut changed = VariantMap::new();
        changed.insert(name.into(), value);
        self.emit(path, "org.freedesktop.DBus.Properties", "PropertiesChanged", vec![
            variant::string(interface),
            variant::map(&changed),
            variant::string_list(&[]),
        ]);
    }

    /// Answers the call later: the handler returns [`Answer::Later`] with this.
    pub fn defer(&mut self) -> u64 {
        *self.next_token += 1;
        if let Some(message) = self.message {
            self.later.push((*self.next_token, message.clone()));
        }
        *self.next_token
    }

    pub fn types(&self, interface: &str) -> Option<&InterfaceTypes> {
        self.types.get(interface)
    }
}

struct Inner {
    state: State,
    methods: HashMap<(String, String), Method>,
    setters: HashMap<(String, String), Setter>,
    types: BTreeMap<String, InterfaceTypes>,
    later: Vec<(u64, Message)>,
    next_token: u64,
    // Where ObjectManager's GetManagedObjects answers, and for which paths.
    object_manager: Option<String>,
}

/// A service on the test bus, answering on a thread of its own.
#[derive(Clone)]
pub struct StandIn {
    connection: zbus::blocking::Connection,
    inner: Arc<Mutex<Inner>>,
}

impl StandIn {
    /// Connects to `bus`; serve() takes the name.
    pub fn new(bus: &TestBus) -> StandIn {
        StandIn::at_address(&bus.address)
    }

    pub fn at_address(address: &str) -> StandIn {
        let connection = zbus::blocking::connection::Builder::address(address).unwrap().build().unwrap();
        let inner = Arc::new(Mutex::new(Inner {
            state: State::default(),
            methods: HashMap::new(),
            setters: HashMap::new(),
            types: BTreeMap::new(),
            later: Vec::new(),
            next_token: 0,
            object_manager: None,
        }));
        let stand_in = StandIn { connection, inner };
        let worker = stand_in.clone();
        let messages = zbus::blocking::MessageIterator::from(&stand_in.connection);
        std::thread::spawn(move || {
            for message in messages {
                let Ok(message) = message else { break };
                if message.message_type() == Type::MethodCall {
                    worker.dispatch(&message);
                }
            }
        });
        stand_in
    }

    pub fn unique_name(&self) -> String {
        self.connection.unique_name().map(|n| n.to_string()).unwrap_or_default()
    }

    /// Takes the service's name.
    pub fn serve(&self, name: &str) -> bool {
        self.connection.request_name(name.to_owned()).is_ok()
    }

    pub fn release(&self, name: &str) {
        let _ = self.connection.release_name(name.to_owned());
    }

    /// Declares an interface's types, as the real service has them.
    pub fn declare(&self, interface: &str, types: InterfaceTypes) {
        self.lock().types.insert(interface.into(), types);
    }

    /// Answers ObjectManager.GetManagedObjects at `path`.
    pub fn manage_objects(&self, path: &str) {
        self.lock().object_manager = Some(path.into());
    }

    /// Handles a method; the call must have the declared in signature.
    pub fn method(&self, interface: &str, member: &str, handler: impl Fn(&mut Context<'_>, &Call) -> Answer + Send + Sync + 'static) {
        let mut inner = self.lock();
        let input = inner
            .types
            .get(interface)
            .and_then(|types| types.methods.get(member))
            .map(|(input, _)| input.clone())
            .unwrap_or_else(|| panic!("{interface}.{member} is not declared"));
        inner.methods.insert((interface.into(), member.into()), Method { input, handler: Arc::new(handler) });
    }

    /// Decides what a Set does; without one, the value is stored and announced.
    pub fn setter(&self, interface: &str, name: &str, setter: impl Fn(&mut Context<'_>, &str, &OwnedValue) -> Result<(), Refusal> + Send + Sync + 'static) {
        self.lock().setters.insert((interface.into(), name.into()), Arc::new(setter));
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Reads or changes what the stand-in serves, from the test.
    pub fn with<R>(&self, f: impl FnOnce(&mut State) -> R) -> R {
        f(&mut self.lock().state)
    }

    /// Changes the state and sends what the change announces.
    pub fn act<R>(&self, f: impl FnOnce(&mut Context<'_>) -> R) -> R {
        let (result, outgoing) = {
            let mut guard = self.lock();
            let inner = &mut *guard;
            let mut context = Context {
                state: &mut inner.state,
                outgoing: Vec::new(),
                timed: Vec::new(),
                after_reply: Vec::new(),
                later: &mut inner.later,
                next_token: &mut inner.next_token,
                message: None,
                types: &inner.types,
                sender: String::new(),
            };
            let result = f(&mut context);
            (result, (context.outgoing, context.timed, context.after_reply))
        };
        self.send_all(outgoing.0);
        self.send_all(outgoing.2);
        self.run_timed(outgoing.1);
        result
    }

    /// Sets a property and announces it.
    pub fn set(&self, path: &str, interface: &str, name: &str, value: OwnedValue) {
        self.act(|context| context.set(path, interface, name, value));
    }

    /// Sends a signal now.
    pub fn emit(&self, path: &str, interface: &str, member: &str, arguments: Arguments) {
        self.send_all(vec![Outgoing { path: path.into(), interface: interface.into(), member: member.into(), arguments }]);
    }

    /// Answers a call deferred with [`Context::defer`].
    pub fn reply_later(&self, token: u64, answer: Result<Arguments, Refusal>) {
        let message = {
            let mut inner = self.lock();
            let index = inner.later.iter().position(|(t, _)| *t == token);
            index.map(|index| inner.later.remove(index).1)
        };
        if let Some(message) = message {
            self.answer(&message, Answer::from(answer));
        }
    }

    pub fn calls(&self) -> Vec<Call> {
        self.with(|state| state.calls.clone())
    }

    pub fn count(&self, member: &str) -> usize {
        self.with(|state| state.count(member))
    }

    pub fn last(&self, member: &str) -> Option<Call> {
        self.with(|state| state.last(member))
    }

    /// Calls a method of another connection, as a service calls an agent.
    pub fn call(&self, destination: &str, path: &str, interface: &str, member: &str, arguments: &[OwnedValue]) -> Result<Arguments, Refusal> {
        let reply = match variant::body(arguments) {
            Some(body) => self.connection.call_method(Some(destination), path, Some(interface), member, &body),
            None => self.connection.call_method(Some(destination), path, Some(interface), member, &()),
        };
        match reply {
            Ok(message) => Ok(variant::arguments(&message)),
            Err(zbus::Error::MethodError(name, message, _)) => Err(Refusal::new(name.as_str(), &message.unwrap_or_default())),
            Err(other) => Err(Refusal::new("org.freedesktop.DBus.Error.Failed", &other.to_string())),
        }
    }

    // A stand-in that sent another type than the real service would make
    // the tests pass for the wrong reason: that is the test's own error.
    fn check_signal(&self, signal: &Outgoing) {
        let declared = self.lock().types.get(&signal.interface).and_then(|types| types.signals.get(&signal.member).cloned());
        if let Some(declared) = declared {
            let sent = signature_of(&signal.arguments);
            assert_eq!(sent, declared, "{}.{} is sent as ({sent}), the real one is ({declared})", signal.interface, signal.member);
        }
    }

    fn check_reply(&self, message: &Message, answer: &Answer) {
        let Answer::Reply(arguments) = answer else { return };
        let header = message.header();
        let interface = header.interface().map(|i| i.to_string()).unwrap_or_default();
        let member = header.member().map(|m| m.to_string()).unwrap_or_default();
        let declared = self.lock().types.get(&interface).and_then(|types| types.methods.get(&member).cloned());
        if let Some((_, output)) = declared {
            let sent = signature_of(arguments);
            assert_eq!(sent, output, "{interface}.{member} answers ({sent}), the real one ({output})");
        }
    }

    fn send_all(&self, outgoing: Vec<Outgoing>) {
        for signal in outgoing {
            if signal.interface != "org.freedesktop.DBus.Properties" {
                self.check_signal(&signal);
            } else {
                self.check_properties_changed(&signal);
            }
            let result = match variant::body(&signal.arguments) {
                Some(body) => self.connection.emit_signal(None::<&str>, signal.path.as_str(), signal.interface.as_str(), signal.member.as_str(), &body),
                None => self.connection.emit_signal(None::<&str>, signal.path.as_str(), signal.interface.as_str(), signal.member.as_str(), &()),
            };
            result.expect("the stand-in sends its signal");
        }
    }

    fn check_properties_changed(&self, signal: &Outgoing) {
        let interface = signal.arguments.first().and_then(|v| variant::get::<String>(v)).unwrap_or_default();
        let Some(changed) = signal.arguments.get(1).and_then(|v| variant::to_map(v)) else { return };
        for (name, value) in &changed {
            self.check_property(&interface, name, value);
        }
    }

    fn check_property(&self, interface: &str, name: &str, value: &OwnedValue) {
        let declared = self.lock().types.get(interface).map(|types| types.properties.get(name).cloned());
        match declared {
            // An interface without declared types is the test's own.
            None => {}
            Some(None) => panic!("{interface} has no property {name}"),
            Some(Some((signature, _))) => {
                let served = variant::signature(value);
                assert_eq!(served, signature, "{interface}.{name} is served as {served}, the real one is {signature}");
            }
        }
    }

    fn answer(&self, message: &Message, answer: Answer) {
        self.check_reply(message, &answer);
        let header = message.header();
        match answer {
            Answer::Reply(arguments) => {
                let _ = match variant::body(&arguments) {
                    Some(body) => self.connection.reply(&header, &body),
                    None => self.connection.reply(&header, &()),
                };
            }
            Answer::Error(refusal) => {
                let name = zbus::names::ErrorName::try_from(refusal.name.as_str()).unwrap();
                let _ = self.connection.reply_error(&header, name, &(refusal.message.as_str(),));
            }
            Answer::Later(_) => {}
        }
    }

    fn dispatch(&self, message: &Message) {
        let header = message.header();
        let path = header.path().map(|p| p.to_string()).unwrap_or_default();
        let interface = header.interface().map(|i| i.to_string()).unwrap_or_default();
        let member = header.member().map(|m| m.to_string()).unwrap_or_default();
        let signature = message.body().signature().to_string_no_parens();
        let call = Call {
            path: path.clone(),
            interface: interface.clone(),
            member: member.clone(),
            signature: signature.clone(),
            arguments: variant::arguments(message),
            sender: header.sender().map(|s| s.to_string()).unwrap_or_default(),
            interactive: message.primary_header().flags().contains(zbus::message::Flags::AllowInteractiveAuth),
        };
        let (answer, outgoing) = {
            let mut guard = self.lock();
            let inner = &mut *guard;
            inner.state.calls.push(call.clone());
            let handler = inner.methods.get(&(interface.clone(), member.clone())).map(|m| (m.input.clone(), m.handler.clone()));
            let setter = if interface == "org.freedesktop.DBus.Properties" && member == "Set" {
                let iface = call.argument::<String>(0).unwrap_or_default();
                let name = call.argument::<String>(1).unwrap_or_default();
                inner.setters.get(&(iface, name)).cloned()
            } else {
                None
            };
            let mut context = Context {
                state: &mut inner.state,
                outgoing: Vec::new(),
                timed: Vec::new(),
                after_reply: Vec::new(),
                later: &mut inner.later,
                next_token: &mut inner.next_token,
                message: Some(message),
                types: &inner.types,
                sender: call.sender.clone(),
            };
            let overridden = (interface == "org.freedesktop.DBus.Properties" || interface == "org.freedesktop.DBus.ObjectManager")
                && handler.is_some();
            let answer = match (interface.as_str(), member.as_str()) {
                // A stand-in of its own for reading properties, as one whose
                // objects go away once read.
                _ if overridden => (handler.clone().unwrap().1)(&mut context, &call),
                ("org.freedesktop.DBus.Properties", "Get") => properties_get(&mut context, &call),
                ("org.freedesktop.DBus.Properties", "GetAll") => properties_get_all(&mut context, &call),
                ("org.freedesktop.DBus.Properties", "Set") => properties_set(&mut context, &call, setter),
                ("org.freedesktop.DBus.ObjectManager", "GetManagedObjects") => {
                    let manager = inner.object_manager.clone();
                    managed_objects(&mut context, &call, manager)
                }
                ("org.freedesktop.DBus.Peer", "Ping") => Answer::Reply(vec![]),
                _ => match handler {
                    Some((input, handler)) => {
                        if input != signature {
                            Answer::Error(Refusal::new(
                                "org.freedesktop.DBus.Error.InvalidArgs",
                                &format!("{member} takes ({input}), not ({signature})"),
                            ))
                        } else if !context.state.objects.contains_key(&path) && !context.state.flag("any path") {
                            Answer::Error(Refusal::new("org.freedesktop.DBus.Error.UnknownObject", &format!("No object at {path}")))
                        } else {
                            handler(&mut context, &call)
                        }
                    }
                    None => Answer::Error(Refusal::new(
                        "org.freedesktop.DBus.Error.UnknownMethod",
                        &format!("No method {interface}.{member}"),
                    )),
                },
            };
            (answer, (context.outgoing, context.timed, context.after_reply))
        };
        // As a service that sends as it goes: what the handler sent goes
        // before its answer, what it sends after answering after it.
        self.send_all(outgoing.0);
        self.answer(message, answer);
        self.send_all(outgoing.2);
        self.run_timed(outgoing.1);
    }
}

impl From<Result<Arguments, Refusal>> for Answer {
    fn from(result: Result<Arguments, Refusal>) -> Self {
        match result {
            Ok(arguments) => Answer::Reply(arguments),
            Err(refusal) => Answer::Error(refusal),
        }
    }
}

pub fn properties_get(context: &mut Context<'_>, call: &Call) -> Answer {
    if call.signature != "ss" {
        return Answer::Error(Refusal::new("org.freedesktop.DBus.Error.InvalidArgs", "Get takes (ss)"));
    }
    let interface = call.argument::<String>(0).unwrap_or_default();
    let name = call.argument::<String>(1).unwrap_or_default();
    match context.state.property(&call.path, &interface, &name) {
        Some(value) => {
            let mut one = VariantMap::new();
            one.insert(name.clone(), value.clone());
            check_served(context, &interface, &one);
            Answer::Reply(vec![variant::wrapped(&value)])
        }
        None => Answer::Error(Refusal::new("org.freedesktop.DBus.Error.UnknownProperty", &format!("No property {name}"))),
    }
}

pub fn properties_get_all(context: &mut Context<'_>, call: &Call) -> Answer {
    if call.signature != "s" {
        return Answer::Error(Refusal::new("org.freedesktop.DBus.Error.InvalidArgs", "GetAll takes (s)"));
    }
    let interface = call.argument::<String>(0).unwrap_or_default();
    match context.state.objects.get(&call.path) {
        None => Answer::Error(Refusal::new("org.freedesktop.DBus.Error.UnknownObject", &format!("No object at {}", call.path))),
        Some(interfaces) => match interfaces.get(&interface) {
            Some(values) => {
                check_served(context, &interface, values);
                Answer::Reply(vec![variant::map(values)])
            }
            None => Answer::Error(Refusal::new("org.freedesktop.DBus.Error.UnknownInterface", &format!("No interface {interface}"))),
        },
    }
}

fn properties_set(context: &mut Context<'_>, call: &Call, setter: Option<Setter>) -> Answer {
    if call.signature != "ssv" {
        return Answer::Error(Refusal::new("org.freedesktop.DBus.Error.InvalidArgs", "Set takes (ssv)"));
    }
    let interface = call.argument::<String>(0).unwrap_or_default();
    let name = call.argument::<String>(1).unwrap_or_default();
    let Some(value) = call.argument::<OwnedValue>(2) else {
        return Answer::Error(Refusal::new("org.freedesktop.DBus.Error.InvalidArgs", "No value"));
    };
    let declared = context.types(&interface).and_then(|types| types.properties.get(&name)).cloned();
    match declared {
        None => return Answer::Error(Refusal::new("org.freedesktop.DBus.Error.UnknownProperty", &format!("No property {name}"))),
        Some((_, false)) => {
            return Answer::Error(Refusal::new("org.freedesktop.DBus.Error.PropertyReadOnly", &format!("{name} is read-only")));
        }
        Some((signature, true)) if signature != variant::signature(&value) => {
            return Answer::Error(Refusal::new(
                "org.freedesktop.DBus.Error.InvalidArgs",
                &format!("{name} is {signature}, not {}", variant::signature(&value)),
            ));
        }
        _ => {}
    }
    let path = call.path.clone();
    let result = match setter {
        Some(setter) => setter(context, &path, &value),
        None => {
            context.set(&path, &interface, &name, value);
            Ok(())
        }
    };
    match result {
        Ok(()) => Answer::Reply(vec![]),
        Err(refusal) => Answer::Error(refusal),
    }
}

pub fn managed_objects(context: &mut Context<'_>, call: &Call, manager: Option<String>) -> Answer {
    if manager.as_deref() != Some(call.path.as_str()) {
        return Answer::Error(Refusal::new("org.freedesktop.DBus.Error.UnknownMethod", "No object manager here"));
    }
    // a{oa{sa{sv}}}, every object below the manager.
    let prefix = if call.path == "/" { "/".to_owned() } else { format!("{}/", call.path) };
    let mut objects = zbus::zvariant::Dict::new(
        &zbus::zvariant::Signature::ObjectPath,
        &zbus::zvariant::Signature::Dict {
            key: zbus::zvariant::Signature::Str.into(),
            value: zbus::zvariant::Signature::Dict {
                key: zbus::zvariant::Signature::Str.into(),
                value: zbus::zvariant::Signature::Variant.into(),
            }
            .into(),
        },
    );
    for (path, interfaces) in &context.state.objects {
        if !path.starts_with(&prefix) {
            continue;
        }
        let interfaces: BTreeMap<String, VariantMap> = interfaces.clone();
        for (interface, values) in &interfaces {
            check_served(context, interface, values);
        }
        let value = variant::map_map(&interfaces);
        let path = zbus::zvariant::ObjectPath::try_from(path.clone()).unwrap();
        let _ = objects.append(Value::ObjectPath(path), Value::try_from(value).unwrap());
    }
    Answer::Reply(vec![Value::Dict(objects).try_to_owned().unwrap()])
}

/// Arguments for a stand-in's signal or reply, from values.
pub fn args(values: Vec<OwnedValue>) -> Arguments {
    values
}

/// The arguments of a message as one structure, for checking a body.
pub fn structure(arguments: &[OwnedValue]) -> Option<Structure<'static>> {
    variant::body(arguments)
}

/// The signature of a list of arguments.
pub fn signature_of(arguments: &[OwnedValue]) -> String {
    arguments.iter().map(|value| variant::signature(value)).collect()
}

// Served properties have the real types; see StandIn::check_property.
fn check_served(context: &Context<'_>, interface: &str, values: &VariantMap) {
    let Some(types) = context.types(interface) else { return };
    for (name, value) in values {
        let Some((signature, _)) = types.properties.get(name) else {
            panic!("{interface} has no property {name}");
        };
        let served = variant::signature(value);
        assert_eq!(&served, signature, "{interface}.{name} is served as {served}, the real one is {signature}");
    }
}

/// Something a handler does a little later, on a thread of its own.
pub type Timed = Box<dyn FnOnce(&StandIn) + Send>;

impl Context<'_> {
    /// Runs `action` after `delay`, as a service that waits for polkit or
    /// hardware answers later.
    pub fn after(&mut self, delay: Duration, action: impl FnOnce(&StandIn) + Send + 'static) {
        self.timed.push((delay, Box::new(action)));
    }

    /// The call at hand, for answering it later with [`StandIn::reply_later`].
    pub fn defer_answer(&mut self) -> Answer {
        Answer::Later(self.defer())
    }
}

impl StandIn {
    fn run_timed(&self, timed: Vec<(Duration, Timed)>) {
        for (delay, action) in timed {
            let stand_in = self.clone();
            std::thread::spawn(move || {
                std::thread::sleep(delay);
                action(&stand_in);
            });
        }
    }
}

impl Context<'_> {
    /// Sends a signal after the answer to the call at hand.
    pub fn emit_after_reply(&mut self, path: &str, interface: &str, member: &str, arguments: Arguments) {
        self.after_reply.push(Outgoing { path: path.into(), interface: interface.into(), member: member.into(), arguments });
    }

    /// Sets a property and announces it after the answer.
    pub fn set_after_reply(&mut self, path: &str, interface: &str, name: &str, value: OwnedValue) {
        let before = self.outgoing.len();
        self.set(path, interface, name, value);
        let moved: Vec<Outgoing> = self.outgoing.drain(before..).collect();
        self.after_reply.extend(moved);
    }
}

/// The answer to a call a stand-in makes on a thread of its own: nothing
/// until it comes.
pub type Asked = Arc<Mutex<Option<Result<Arguments, Refusal>>>>;

impl StandIn {
    /// Calls a method of another connection without waiting, as a service
    /// asks an agent while the agent's loop runs on the test's thread.
    pub fn ask(&self, destination: &str, path: &str, interface: &str, member: &str, arguments: Vec<OwnedValue>) -> Asked {
        let asked: Asked = Arc::new(Mutex::new(None));
        let (stand_in, slot) = (self.clone(), asked.clone());
        let (destination, path, interface, member) = (destination.to_owned(), path.to_owned(), interface.to_owned(), member.to_owned());
        std::thread::spawn(move || {
            let answer = stand_in.call(&destination, &path, &interface, &member, &arguments);
            *slot.lock().unwrap() = Some(answer);
        });
        asked
    }
}

/// Whether an asked call has its answer.
pub fn answered(asked: &Asked) -> bool {
    asked.lock().unwrap().is_some()
}

/// The asked call's answer, once it came.
pub fn answer(asked: &Asked) -> Option<Result<Arguments, Refusal>> {
    asked.lock().unwrap().clone()
}
