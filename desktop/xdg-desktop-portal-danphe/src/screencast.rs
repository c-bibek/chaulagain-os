// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! org.freedesktop.impl.portal.ScreenCast: sessions whose Start asks the
//! user through danphe-services' permission prompt, then shares the chosen
//! monitors and windows as PipeWire streams.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap};
use std::rc::{Rc, Weak};
use std::time::Duration;

use danphe_base::EventLoop;
use zbus::zvariant::{Array, ObjectPath, StructureBuilder, Type, Value};

use crate::bus::{Bus, Interface, Method, MethodCall, NameWatch, ObjectHandle, PendingCall};
use crate::options::{Options, option_uint, signature, to_string_list, vardict, vardict_array};
use crate::pipewire_core::PipeWireCore;
use crate::request::{ACCESS_DENIED, REQUEST_PREFIX, export_request, watch_requester};
use crate::stream::{CaptureTarget, ScreenCastStream, TargetKind};
use crate::wayland_capture::{CaptureOutput, CaptureToplevel, WaylandCapture};

pub const INTERFACE: &str = "org.freedesktop.impl.portal.ScreenCast";
pub const PATH: &str = "/org/freedesktop/portal/desktop";
pub const SESSION_INTERFACE: &str = "org.freedesktop.impl.portal.Session";
const SESSION_PREFIX: &str = "/org/freedesktop/portal/desktop/session/";

const SOURCE_MONITOR: u32 = 1;
const SOURCE_WINDOW: u32 = 2;
const CURSOR_HIDDEN: u32 = 1;
const CURSOR_EMBEDDED: u32 = 2;
const PERSIST_NONE: u32 = 0;
const PERSIST_UNTIL_REVOKED: u32 = 2;
// Monitors and windows; the compositor exposes no virtual sources.
const AVAILABLE_SOURCE_TYPES: u32 = SOURCE_MONITOR | SOURCE_WINDOW;
// Hidden or embedded; cursor metadata is not produced.
const AVAILABLE_CURSOR_MODES: u32 = CURSOR_HIDDEN | CURSOR_EMBEDDED;

const SESSION_ARGUMENTS: &[(&str, &str)] =
    &[("handle", "o"), ("sessionHandle", "o"), ("appId", "s"), ("options", "a{sv}")];
const RESULTS: &[(&str, &str)] = &[("response", "u"), ("results", "a{sv}")];
const METHODS: &[Method] = &[
    Method { name: "CreateSession", inputs: SESSION_ARGUMENTS, outputs: RESULTS },
    Method { name: "SelectSources", inputs: SESSION_ARGUMENTS, outputs: RESULTS },
    Method {
        name: "Start",
        inputs: &[("handle", "o"), ("sessionHandle", "o"), ("appId", "s"), ("parentWindow", "s"), ("options", "a{sv}")],
        outputs: RESULTS,
    },
];
const SESSION_METHODS: &[Method] = &[Method { name: "Close", inputs: &[], outputs: &[] }];

type Results = BTreeMap<String, Value<'static>>;

// The value a "v" holds.
fn unwrapped<'a>(value: &'a Value<'a>) -> &'a Value<'a> {
    match value {
        Value::Value(inner) => inner,
        other => other,
    }
}

/// An a{sv}'s entries, each the value its "v" holds; None for any other type.
fn dictionary(value: &Value) -> Option<BTreeMap<String, Value<'static>>> {
    let Value::Dict(dict) = value else { return None };
    if signature(value) != "a{sv}" {
        return None;
    }
    let mut entries = BTreeMap::new();
    for (key, element) in dict.iter() {
        let Value::Str(key) = key else { return None };
        entries.insert(key.to_string(), unwrapped(element).try_to_owned().ok()?.into());
    }
    Some(entries)
}

// (suv): vendor, format version and private data of a restorable selection.
fn restored_monitors(value: &Value) -> Vec<String> {
    if signature(value) != "(suv)" {
        return Vec::new();
    }
    let Value::Structure(data) = value else { return Vec::new() };
    let [Value::Str(vendor), Value::U32(version), private] = data.fields() else { return Vec::new() };
    if vendor.as_str() != "Danphe" || *version != 1 {
        return Vec::new();
    }
    let map = dictionary(unwrapped(private)).unwrap_or_default();
    map.get("monitors").map(to_string_list).unwrap_or_default()
}

fn restore_data(monitors: &[String]) -> Value<'static> {
    let mut map: BTreeMap<String, Value<'static>> = BTreeMap::new();
    map.insert("monitors".into(), Value::from(monitors.to_vec()));
    // The tuple puts the dictionary in a "v", as the field type says.
    Value::from(("Danphe".to_owned(), 1u32, vardict(map)))
}

/// The streams a Start answers with: a(ua{sv}), each a node and its
/// properties.
fn stream_list(streams: Vec<(u32, BTreeMap<String, Value<'static>>)>) -> Value<'static> {
    let mut array = Array::new(<(u32, HashMap<String, Value>) as Type>::SIGNATURE);
    for (node, properties) in streams {
        if let Ok(stream) = StructureBuilder::new().add_field(node).append_field(vardict(properties)).build() {
            let _ = array.append(Value::Structure(stream));
        }
    }
    Value::Array(array)
}

fn framerate_for(output: &CaptureOutput) -> i32 {
    if output.refresh_milli_hz > 0 { (output.refresh_milli_hz as f64 / 1000.0).ceil() as i32 } else { 60 }
}

fn find_output<'a>(outputs: &'a [CaptureOutput], name: &str) -> Option<&'a CaptureOutput> {
    outputs.iter().find(|output| output.name == name)
}

/// The choices the permission dialog offers: arrays of dictionaries
/// (aa{sv}), not av, which is what it consumes.
pub fn screen_cast_source_options(types: u32, outputs: &[CaptureOutput], toplevels: &[CaptureToplevel]) -> Results {
    let mut windows: Vec<BTreeMap<String, Value<'static>>> = Vec::new();
    if types & SOURCE_WINDOW != 0 {
        for toplevel in toplevels {
            windows.push(
                [
                    ("identifier".to_owned(), Value::from(toplevel.identifier.clone())),
                    ("title".to_owned(), Value::from(toplevel.title.clone())),
                    ("app_id".to_owned(), Value::from(toplevel.app_id.clone())),
                ]
                .into_iter()
                .collect(),
            );
        }
    }
    let monitors: Vec<BTreeMap<String, Value<'static>>> = outputs
        .iter()
        .map(|output| {
            [
                ("name".to_owned(), Value::from(output.name.clone())),
                ("description".to_owned(), Value::from(output.description.clone())),
                ("x".to_owned(), Value::I32(output.logical_position.0)),
                ("y".to_owned(), Value::I32(output.logical_position.1)),
                ("width".to_owned(), Value::I32(output.logical_size.0)),
                ("height".to_owned(), Value::I32(output.logical_size.1)),
            ]
            .into_iter()
            .collect()
        })
        .collect();
    let mut options = Results::new();
    options.insert("types".into(), Value::U32(types));
    if types & SOURCE_MONITOR != 0 {
        options.insert("monitors".into(), vardict_array(monitors));
    }
    if types & SOURCE_WINDOW != 0 {
        options.insert("windows".into(), vardict_array(windows));
    }
    options
}

struct PortalInner {
    bus: Bus,
    event_loop: EventLoop,
    object: RefCell<Option<ObjectHandle>>,
    wayland: WaylandCapture,
    pipewire: PipeWireCore,
    sessions: RefCell<BTreeMap<String, Rc<Session>>>,
}

pub struct ScreenCastPortal {
    inner: Rc<PortalInner>,
}

struct Session {
    this: Weak<Session>,
    portal: Weak<PortalInner>,
    bus: Bus,
    path: String,
    owner: String,
    app_id: String,
    object: RefCell<Option<ObjectHandle>>,
    owner_watch: RefCell<NameWatch>,
    cursor_mode: Cell<u32>,
    persist_mode: Cell<u32>,
    started: Cell<bool>,
    closed: Cell<bool>,
    types: Cell<u32>,
    restore: RefCell<Vec<String>>,
    streams: RefCell<Vec<ScreenCastStream>>,
    request: RefCell<Option<Weak<StartRequest>>>,
    // Last, so they go first while the session is whole.
    requests: RefCell<Vec<Rc<StartRequest>>>,
}

// The Start request: the permission prompt, then the streams, then one reply.
struct StartRequest {
    this: Weak<StartRequest>,
    bus: Bus,
    event_loop: EventLoop,
    call: MethodCall,
    requester: String,
    path: String,
    session: Weak<Session>,
    wayland: WaylandCapture,
    pipewire: PipeWireCore,
    object: RefCell<Option<ObjectHandle>>,
    pending_prompt: RefCell<PendingCall>,
    pending: RefCell<Vec<ScreenCastStream>>,
    granted: Cell<u32>,
    prompting: Cell<bool>,
    finished: Cell<bool>,
}

fn permissions_call<B: serde::Serialize + zbus::zvariant::DynamicType>(
    bus: &Bus,
    method: &str,
    body: &B,
) -> Option<zbus::Message> {
    bus.method_call(
        "org.danphe.Services",
        "/org/danphe/Services/Permissions",
        "org.danphe.Services.Permissions",
        method,
        &[],
        body,
    )
}

impl ScreenCastPortal {
    pub fn new(bus: &Bus, event_loop: &EventLoop) -> ScreenCastPortal {
        ScreenCastPortal {
            inner: Rc::new(PortalInner {
                bus: bus.clone(),
                event_loop: event_loop.clone(),
                object: RefCell::new(None),
                wayland: WaylandCapture::new(event_loop),
                pipewire: PipeWireCore::new(event_loop),
                sessions: RefCell::new(BTreeMap::new()),
            }),
        }
    }

    pub fn version(&self) -> u32 {
        4
    }

    pub fn publish(&self) -> bool {
        let interface = Interface {
            name: INTERFACE,
            methods: METHODS,
            properties: vec![
                ("AvailableCursorModes", AVAILABLE_CURSOR_MODES),
                ("AvailableSourceTypes", AVAILABLE_SOURCE_TYPES),
                ("version", self.version()),
            ],
            signals: &[],
        };
        let weak = Rc::downgrade(&self.inner);
        let object = self.inner.bus.export(PATH, interface, move |member, call| {
            let Some(portal) = weak.upgrade() else { return };
            match member {
                "CreateSession" => create_session(&portal, call),
                "SelectSources" => select_sources(&portal, call),
                _ => start(&portal, call),
            }
        });
        let published = object.is_some();
        *self.inner.object.borrow_mut() = object;
        published
    }
}

impl Drop for PortalInner {
    fn drop(&mut self) {
        // Streams go before the connections they use.
        let sessions = std::mem::take(&mut *self.sessions.borrow_mut());
        drop(sessions);
        self.pipewire.shut_down();
        self.wayland.shut_down();
    }
}

impl PortalInner {
    fn session(&self, path: &str, sender: &str) -> Option<Rc<Session>> {
        self.sessions.borrow().get(path).filter(|session| session.owner == sender).cloned()
    }
}

// Destroys the session on the next loop turn.
fn delete_session_later(session: &Session) {
    let portal = session.portal.clone();
    let path = session.path.clone();
    let this = session as *const Session;
    danphe_base::event_loop::post(move || {
        let Some(portal) = portal.upgrade() else { return };
        let removed = {
            let mut sessions = portal.sessions.borrow_mut();
            if sessions.get(&path).is_some_and(|session| Rc::as_ptr(session) == this) {
                sessions.remove(&path)
            } else {
                None
            }
        };
        drop(removed);
    });
}

fn create_session(portal: &Rc<PortalInner>, call: MethodCall) {
    let body = call.message().body();
    let Ok((_handle, session_handle, app_id, _options)) =
        body.deserialize::<(ObjectPath, ObjectPath, String, Options)>()
    else {
        return;
    };
    let path = session_handle.to_string();
    if !path.starts_with(SESSION_PREFIX) || portal.sessions.borrow().contains_key(&path) {
        call.reply(&(2u32, Results::new()));
        return;
    }
    let session = Rc::new_cyclic(|this| Session {
        this: this.clone(),
        portal: Rc::downgrade(portal),
        bus: portal.bus.clone(),
        path: path.clone(),
        owner: call.sender(),
        app_id,
        object: RefCell::new(None),
        owner_watch: RefCell::new(NameWatch::default()),
        cursor_mode: Cell::new(CURSOR_HIDDEN),
        persist_mode: Cell::new(PERSIST_NONE),
        started: Cell::new(false),
        closed: Cell::new(false),
        types: Cell::new(SOURCE_MONITOR),
        restore: RefCell::new(Vec::new()),
        streams: RefCell::new(Vec::new()),
        request: RefCell::new(None),
        requests: RefCell::new(Vec::new()),
    });
    if !session.export_object() {
        call.reply(&(2u32, Results::new()));
        return;
    }
    portal.sessions.borrow_mut().insert(path.clone(), session);
    let id = path.rsplit('/').next().unwrap_or("").to_owned();
    let mut results = Results::new();
    results.insert("session_id".into(), Value::from(id));
    call.reply(&(0u32, results));
}

fn select_sources(portal: &Rc<PortalInner>, call: MethodCall) {
    let body = call.message().body();
    let Ok((_handle, session_handle, _app_id, options)) =
        body.deserialize::<(ObjectPath, ObjectPath, String, Options)>()
    else {
        return;
    };
    let session = portal.session(session_handle.as_str(), &call.sender());
    let Some(session) =
        session.filter(|session| !session.started.get() && !session.closed.get() && session.request.borrow().is_none())
    else {
        call.reply(&(2u32, Results::new()));
        return;
    };
    let types = option_uint(&options, "types", SOURCE_MONITOR);
    let cursor_mode = option_uint(&options, "cursor_mode", CURSOR_HIDDEN);
    let persist_mode = option_uint(&options, "persist_mode", PERSIST_NONE);
    if types & AVAILABLE_SOURCE_TYPES == 0
        || cursor_mode & !AVAILABLE_CURSOR_MODES != 0
        || cursor_mode == 0
        || persist_mode > PERSIST_UNTIL_REVOKED
    {
        session.close(true);
        call.reply(&(2u32, Results::new()));
        return;
    }
    session.types.set(types & AVAILABLE_SOURCE_TYPES);
    session.cursor_mode.set(cursor_mode);
    session.persist_mode.set(persist_mode);
    *session.restore.borrow_mut() =
        options.get("restore_data").map(|value| restored_monitors(value)).unwrap_or_default();
    call.reply(&(0u32, Results::new()));
}

fn start(portal: &Rc<PortalInner>, call: MethodCall) {
    let body = call.message().body();
    let Ok((handle, session_handle, _app_id, parent_window, _options)) =
        body.deserialize::<(ObjectPath, ObjectPath, String, String, Options)>()
    else {
        return;
    };
    let session = portal.session(session_handle.as_str(), &call.sender());
    // One Start at a time: a second would leave the first without its reply.
    let Some(session) = session.filter(|session| {
        !session.started.get()
            && !session.closed.get()
            && session.request.borrow().is_none()
            && handle.as_str().starts_with(REQUEST_PREFIX)
    }) else {
        call.reply(&(2u32, Results::new()));
        return;
    };
    let request = Rc::new_cyclic(|this| StartRequest {
        this: this.clone(),
        bus: portal.bus.clone(),
        event_loop: portal.event_loop.clone(),
        requester: call.sender(),
        call: call.clone(),
        path: handle.to_string(),
        session: Rc::downgrade(&session),
        wayland: portal.wayland.clone(),
        pipewire: portal.pipewire.clone(),
        object: RefCell::new(None),
        pending_prompt: RefCell::new(PendingCall::default()),
        pending: RefCell::new(Vec::new()),
        granted: Cell::new(PERSIST_NONE),
        prompting: Cell::new(false),
        finished: Cell::new(false),
    });
    *session.request.borrow_mut() = Some(Rc::downgrade(&request));
    if !request.export_object() {
        call.reply(&(2u32, Results::new()));
        return;
    }
    session.requests.borrow_mut().push(request.clone());
    request.run(&parent_window);
}

impl Session {
    fn export_object(self: &Rc<Self>) -> bool {
        let interface = Interface {
            name: SESSION_INTERFACE,
            methods: SESSION_METHODS,
            properties: vec![("version", 1)],
            signals: &[],
        };
        let weak = Rc::downgrade(self);
        let object = self.bus.export(&self.path, interface, move |_, call| {
            if let Some(session) = weak.upgrade() {
                session.close_call(&call);
            }
            if !call.is_replied() {
                call.reply_empty();
            }
        });
        let Some(object) = object else { return false };
        *self.object.borrow_mut() = Some(object);
        let weak = Rc::downgrade(self);
        *self.owner_watch.borrow_mut() = watch_requester(&self.bus, &self.owner, move || {
            if let Some(session) = weak.upgrade() {
                session.close(false);
            }
        });
        true
    }

    fn close_call(&self, call: &MethodCall) {
        if call.sender() != self.owner {
            call.reply_error(ACCESS_DENIED, "Only the requesting service may close this session");
            return;
        }
        self.close(false);
    }

    fn current_request(&self) -> Option<Rc<StartRequest>> {
        self.request.borrow().as_ref().and_then(Weak::upgrade)
    }

    /// Frees the exported path and the streams. The frontend learns about a
    /// close it did not ask for through Closed.
    fn close(&self, notify: bool) {
        if self.closed.replace(true) {
            return;
        }
        if let Some(request) = self.current_request() {
            request.finish(1, Results::new());
        }
        let streams = std::mem::take(&mut *self.streams.borrow_mut());
        drop(streams);
        if notify {
            self.bus.emit_signal(&self.path, SESSION_INTERFACE, "Closed", &());
        }
        drop(self.object.borrow_mut().take());
        delete_session_later(self);
    }

    fn delete_request_later(&self, finished: &StartRequest) {
        let this = finished as *const StartRequest;
        let session = self.this.clone();
        danphe_base::event_loop::post(move || {
            let Some(session) = session.upgrade() else { return };
            let removed = {
                let mut requests = session.requests.borrow_mut();
                requests.iter().position(|request| Rc::as_ptr(request) == this).map(|index| requests.remove(index))
            };
            drop(removed);
        });
    }
}

impl StartRequest {
    fn export_object(self: &Rc<Self>) -> bool {
        let weak = Rc::downgrade(self);
        let object = export_request(&self.bus, &self.path, move |close| {
            if let Some(request) = weak.upgrade() {
                request.close_call(close);
            }
        });
        let exported = object.is_some();
        *self.object.borrow_mut() = object;
        exported
    }

    fn close_call(&self, close: &MethodCall) {
        if close.sender() != self.requester {
            close.reply_error(ACCESS_DENIED, "Only the requesting service may close this request");
            return;
        }
        self.finish(1, Results::new());
    }

    fn run(self: &Rc<Self>, parent_window: &str) {
        let Some(session) = self.session.upgrade() else { return };
        if !self.wayland.connect_to_display() || !self.wayland.capture_available() {
            warning!("Screen capture is unavailable on this Wayland display");
            self.finish(2, Results::new());
            return;
        }
        let outputs = self.wayland.outputs();
        if outputs.is_empty() {
            self.finish(2, Results::new());
            return;
        }
        // The only thing that skips the chooser is the application's own
        // restore token naming monitors that still exist. Windows are
        // chosen afresh every time, their identifiers being good for one
        // lifetime.
        let restore = session.restore.borrow().clone();
        if session.types.get() & SOURCE_MONITOR != 0
            && !restore.is_empty()
            && restore.iter().all(|name| find_output(&outputs, name).is_some())
        {
            let targets: Vec<CaptureTarget> =
                restore.into_iter().map(|name| CaptureTarget { kind: TargetKind::Monitor, name }).collect();
            self.start_streams(&targets, session.persist_mode.get());
            return;
        }
        let options = screen_cast_source_options(session.types.get(), &outputs, &self.wayland.toplevels());
        let prompt = permissions_call(
            &self.bus,
            "Prompt",
            &(self.path.as_str(), "screen-recording", session.app_id.as_str(), parent_window, options),
        );
        let Some(prompt) = prompt else { return };
        // The user answers in their own time.
        self.prompting.set(true);
        let weak = Rc::downgrade(self);
        let pending = self.bus.call(prompt, Some(Duration::from_millis(i32::MAX as u64)), move |reply| {
            let Some(request) = weak.upgrade() else { return };
            request.prompting.set(false);
            if request.finished.get() {
                return;
            }
            let arguments = reply.arguments();
            let answer = match arguments.as_slice() {
                [response, results, ..] if !reply.is_error() => match (&**response, dictionary(results)) {
                    (Value::U32(response), Some(results)) => Some((*response, results)),
                    _ => None,
                },
                _ => None,
            };
            let Some((response, results)) = answer else {
                warning!("Permission prompt failed: {}", reply.error_message());
                request.finish(2, Results::new());
                return;
            };
            request.answered(response, &results);
        });
        *self.pending_prompt.borrow_mut() = pending;
    }

    fn finish(&self, response: u32, results: Results) {
        if self.finished.replace(true) {
            return;
        }
        let session = self.session.upgrade();
        if let Some(session) = &session {
            let current = session.request.borrow().as_ref().is_some_and(|request| std::ptr::eq(request.as_ptr(), self));
            if current {
                *session.request.borrow_mut() = None;
            }
        }
        drop(self.object.borrow_mut().take());
        self.call.reply(&(response, results));
        if self.prompting.get() {
            if let Some(dismiss) = permissions_call(&self.bus, "Dismiss", &(self.path.as_str(),)) {
                self.bus.send(dismiss);
            }
        }
        if response != 0 {
            let pending = std::mem::take(&mut *self.pending.borrow_mut());
            drop(pending);
        }
        if let Some(session) = session {
            session.delete_request_later(self);
        }
    }

    fn answered(self: &Rc<Self>, response: u32, results: &BTreeMap<String, Value<'static>>) {
        if response != 0 {
            self.finish(if response == 1 { 1 } else { 2 }, Results::new());
            return;
        }
        let list = |key: &str| results.get(key).map(to_string_list).unwrap_or_default();
        let monitors = list("monitors");
        let windows = list("windows");
        let mut targets: Vec<CaptureTarget> =
            monitors.into_iter().map(|name| CaptureTarget { kind: TargetKind::Monitor, name }).collect();
        targets.extend(windows.iter().map(|name| CaptureTarget { kind: TargetKind::Window, name: name.clone() }));
        // A token can only name monitors, so a window choice gets none.
        let persist = match self.session.upgrade() {
            Some(session) if windows.is_empty() => session.persist_mode.get(),
            _ => PERSIST_NONE,
        };
        self.start_streams(&targets, persist);
    }

    fn start_streams(self: &Rc<Self>, targets: &[CaptureTarget], persist: u32) {
        let Some(session) = self.session.upgrade() else { return };
        let outputs = self.wayland.outputs();
        let toplevels = self.wayland.toplevels();
        // A window is painted at its output's rate; the fastest is close enough.
        let window_framerate = outputs.iter().map(framerate_for).fold(1, i32::max);
        let mut selected: Vec<CaptureTarget> = Vec::new();
        for target in targets {
            let mut framerate = window_framerate;
            match target.kind {
                TargetKind::Monitor => {
                    let Some(output) = find_output(&outputs, &target.name) else { continue };
                    framerate = framerate_for(output);
                }
                TargetKind::Window => {
                    if !toplevels.iter().any(|toplevel| toplevel.identifier == target.name) {
                        continue;
                    }
                }
            }
            if selected.contains(target) {
                continue;
            }
            selected.push(target.clone());
            let stream = ScreenCastStream::new(
                &self.wayland,
                &self.pipewire,
                target.clone(),
                session.cursor_mode.get() == CURSOR_EMBEDDED,
                framerate,
                &self.event_loop,
            );
            let weak = self.this.clone();
            let failed: Rc<dyn Fn()> = Rc::new(move || {
                if let Some(request) = weak.upgrade() {
                    request.finish(2, Results::new());
                }
            });
            stream.set_on_failed(Some(failed.clone()));
            stream.set_on_stopped(Some(failed));
            let weak = self.this.clone();
            stream.set_on_ready(Some(Rc::new(move || {
                if let Some(request) = weak.upgrade() {
                    request.deliver();
                }
            })));
            let started = stream.start();
            self.pending.borrow_mut().push(stream);
            if !started {
                self.finish(2, Results::new());
                return;
            }
        }
        if selected.is_empty() {
            self.finish(2, Results::new());
            return;
        }
        self.granted.set(persist);
    }

    fn deliver(&self) {
        if self.finished.get() {
            return;
        }
        let Some(session) = self.session.upgrade() else { return };
        if self.pending.borrow().iter().any(|stream| stream.node_id() == 0) {
            return;
        }
        let outputs = self.wayland.outputs();
        let mut streams: Vec<(u32, BTreeMap<String, Value<'static>>)> = Vec::new();
        let mut monitors = Vec::new();
        for stream in self.pending.borrow().iter() {
            let target = stream.target();
            let mut properties: BTreeMap<String, Value<'static>> = BTreeMap::new();
            if target.kind == TargetKind::Monitor {
                monitors.push(target.name.clone());
                properties.insert("source_type".into(), Value::U32(SOURCE_MONITOR));
                if let Some(output) = find_output(&outputs, &target.name) {
                    properties.insert("position".into(), Value::from(output.logical_position));
                    properties.insert("size".into(), Value::from(output.logical_size));
                }
            } else {
                properties.insert("source_type".into(), Value::U32(SOURCE_WINDOW));
                properties.insert("size".into(), Value::from(stream.size()));
            }
            streams.push((stream.node_id(), properties));
        }
        let mut results = Results::new();
        results.insert("streams".into(), stream_list(streams));
        results.insert("persist_mode".into(), Value::U32(self.granted.get()));
        if self.granted.get() != PERSIST_NONE {
            results.insert("restore_data".into(), restore_data(&monitors));
        }
        // The session owns the streams from here; a stream ending closes it.
        let pending = std::mem::take(&mut *self.pending.borrow_mut());
        for stream in &pending {
            stream.set_on_ready(None);
            stream.set_on_failed(None);
            let weak = Rc::downgrade(&session);
            stream.set_on_stopped(Some(Rc::new(move || {
                if let Some(session) = weak.upgrade() {
                    session.close(true);
                }
            })));
        }
        *session.streams.borrow_mut() = pending;
        session.started.set(true);
        self.finish(0, results);
    }
}

impl Drop for StartRequest {
    fn drop(&mut self) {
        if let Some(session) = self.session.upgrade() {
            let current = session.request.borrow().as_ref().is_some_and(|request| std::ptr::eq(request.as_ptr(), self));
            if current {
                *session.request.borrow_mut() = None;
            }
        }
    }
}

// HashMap is how a call's options arrive; kept here for the tests.
#[allow(dead_code)]
fn options_of(entries: &[(&str, Value<'static>)]) -> Options {
    let map: HashMap<String, zbus::zvariant::OwnedValue> =
        entries.iter().map(|(key, value)| ((*key).to_owned(), value.try_to_owned().unwrap())).collect();
    map
}

#[cfg(test)]
mod tests {
    use super::*;

    fn outputs() -> Vec<CaptureOutput> {
        vec![
            CaptureOutput {
                name: "DP-4".into(),
                description: "Desk monitor".into(),
                logical_position: (0, 0),
                logical_size: (1920, 1080),
                refresh_milli_hz: 144000,
            },
            CaptureOutput {
                name: "DP-6".into(),
                description: "Side monitor".into(),
                logical_position: (1920, 0),
                logical_size: (1920, 1080),
                refresh_milli_hz: 144001,
            },
        ]
    }

    #[test]
    fn choices_match_the_permission_dialogs_contract() {
        let windows =
            vec![CaptureToplevel { identifier: "42".into(), title: "Chat".into(), app_id: "org.example.Chat".into() }];
        let options = screen_cast_source_options(3, &outputs(), &windows);
        assert_eq!(signature(&options["monitors"]), "aa{sv}");
        assert_eq!(signature(&options["windows"]), "aa{sv}");
        assert_eq!(options["types"], Value::U32(3));
        let Value::Array(monitors) = &options["monitors"] else { panic!() };
        assert_eq!(monitors.len(), 2);
        let first = dictionary(&monitors.inner()[0]).unwrap();
        assert_eq!(first["name"], Value::from("DP-4"));
        let second = dictionary(&monitors.inner()[1]).unwrap();
        assert_eq!(second["x"], Value::I32(1920));
        let Value::Array(choices) = &options["windows"] else { panic!() };
        assert_eq!(dictionary(&choices.inner()[0]).unwrap()["identifier"], Value::from("42"));
        assert!(!screen_cast_source_options(1, &outputs(), &windows).contains_key("windows"));
        assert!(!screen_cast_source_options(2, &outputs(), &windows).contains_key("monitors"));
        let empty = screen_cast_source_options(3, &[], &[]);
        assert_eq!(signature(&empty["monitors"]), "aa{sv}");
        assert_eq!(signature(&empty["windows"]), "aa{sv}");
    }

    #[test]
    fn restore_data_round_trips_and_takes_only_its_own() {
        let data = restore_data(&["eDP-1".to_owned()]);
        assert_eq!(signature(&data), "(suv)");
        assert_eq!(restored_monitors(&data), vec!["eDP-1"]);
        let other = Value::from(("Other".to_owned(), 1u32, Value::from("x")));
        assert!(restored_monitors(&other).is_empty());
        let version = Value::from(("Danphe".to_owned(), 2u32, Value::from("x")));
        assert!(restored_monitors(&version).is_empty());
        assert!(restored_monitors(&Value::from("Danphe")).is_empty());
    }

    #[test]
    fn stream_properties_have_the_frontends_types() {
        let mut properties: BTreeMap<String, Value<'static>> = BTreeMap::new();
        properties.insert("position".into(), Value::from((1, 2)));
        properties.insert("source_type".into(), Value::U32(1));
        let streams = stream_list(vec![(7u32, properties)]);
        assert_eq!(signature(&streams), "a(ua{sv})");
        assert_eq!(signature(&Value::from((1, 2))), "(ii)");
    }

    #[test]
    fn framerates_round_up_and_default_to_sixty() {
        assert_eq!(framerate_for(&outputs()[0]), 144);
        assert_eq!(framerate_for(&outputs()[1]), 145);
        assert_eq!(framerate_for(&CaptureOutput::default()), 60);
    }

    #[test]
    fn options_arrive_as_values() {
        let options = options_of(&[("types", Value::U32(2))]);
        assert_eq!(option_uint(&options, "types", 1), 2);
    }
}
