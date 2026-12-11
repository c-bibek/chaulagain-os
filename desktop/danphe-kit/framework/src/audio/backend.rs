// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The PipeWire daemon's audio cards, nodes and streams, read on the calling
//! thread's event loop, with the default sink and source from its metadata.
//! Reconnects a second after the daemon goes.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::ffi::{CStr, CString};
use std::ptr;
use std::rc::{Rc, Weak};
use std::sync::Once;
use std::time::Duration;

use danphe_base::event_loop::{READABLE, WatchId};
use danphe_base::{EventLoop, Signal, Subscription};
use libc::{c_char, c_int, c_void};

use super::audio_object::{AudioObject, INVALID_ID, Kind, State};
use super::pipewire::*;
use super::spa::{PodBuilder, json_name, json_name_document, read_dict};
use crate::i18n::tr;
use crate::timer::Timer;

struct Binding {
    backend: *const Backend,
    object: Rc<AudioObject>,
    proxy: *mut pw_proxy,
    listener: spa_hook,
    permissions: u32,
    enum_sequence: i32,
    param_flags: BTreeMap<u32, u32>,
    _card_changed: Option<Subscription>,
}

// The last backend's loop and context, for the next one on the thread. A
// context's modules allocate on load what unloading them never frees, so a
// page that comes and goes would otherwise leak with each context.
thread_local! {
    static SPARE: Cell<Option<(*mut pw_loop, *mut pw_context)>> = const { Cell::new(None) };
    static SHARED: RefCell<Weak<Backend>> = const { RefCell::new(Weak::new()) };
}

pub struct Backend {
    this: Weak<Backend>,
    event_loop: Option<EventLoop>,
    loop_: Cell<*mut pw_loop>,
    context: Cell<*mut pw_context>,
    core: Cell<*mut pw_core>,
    registry: Cell<*mut pw_registry>,
    metadata: Cell<*mut pw_metadata>,
    core_listener: RefCell<spa_hook>,
    registry_listener: RefCell<spa_hook>,
    metadata_listener: RefCell<spa_hook>,
    metadata_id: Cell<u32>,
    metadata_permissions: Cell<u32>,
    watch: Cell<Option<WatchId>>,
    retry: Timer,
    failure: Timer,
    bindings: RefCell<BTreeMap<u32, Box<Binding>>>,
    links: RefCell<BTreeMap<u32, (u32, u32)>>,
    default_sink: RefCell<String>,
    default_source: RefCell<String>,
    connected: Cell<bool>,
    iterating: Cell<bool>,
    failure_pending: Cell<bool>,

    pub object_added: Signal<Rc<AudioObject>>,
    /// Before the backend lets go of the object.
    pub object_removed: Signal<Rc<AudioObject>>,
    pub defaults_changed: Signal<()>,
    pub connected_changed: Signal<()>,
    pub disconnecting: Signal<()>,
    pub operation_failed: Signal<String>,
}

fn cstr_lossy(ptr: *const c_char) -> String {
    if ptr.is_null() {
        String::new()
    } else {
        unsafe { CStr::from_ptr(ptr) }.to_string_lossy().into_owned()
    }
}

fn strerror(errno: i32) -> String {
    unsafe { CStr::from_ptr(libc::strerror(errno)) }.to_string_lossy().into_owned()
}

unsafe extern "C" fn on_core_info(data: *mut c_void, _info: *const pw_core_info) {
    let backend = unsafe { &*data.cast::<Backend>() };
    if !backend.connected.get() {
        backend.connected.set(true);
        backend.connected_changed.emit(&());
    }
}

unsafe extern "C" fn on_core_error(data: *mut c_void, id: u32, _seq: c_int, result: c_int, message: *const c_char) {
    let backend = unsafe { &*data.cast::<Backend>() };
    backend.operation_failed.emit(&cstr_lossy(message));
    if id == PW_ID_CORE && (result == -libc::EPIPE || result == -libc::ECONNRESET) && !backend.failure_pending.get() {
        backend.failure_pending.set(true);
        // Not from inside the daemon's own event.
        backend.failure.start();
    }
}

static CORE_EVENTS: pw_core_events = pw_core_events {
    version: PW_VERSION_CORE_EVENTS,
    info: Some(on_core_info),
    done: None,
    ping: None,
    error: Some(on_core_error),
    remove_id: None,
    bound_id: None,
    add_mem: None,
    remove_mem: None,
    bound_props: None,
};

unsafe extern "C" fn on_registry_global(
    data: *mut c_void,
    id: u32,
    permissions: u32,
    kind: *const c_char,
    version: u32,
    properties: *const spa_dict,
) {
    let backend = unsafe { &*data.cast::<Backend>() };
    unsafe { backend.add_global(id, permissions, kind, version, properties) };
}

unsafe extern "C" fn on_registry_global_remove(data: *mut c_void, id: u32) {
    let backend = unsafe { &*data.cast::<Backend>() };
    backend.remove_global(id);
}

static REGISTRY_EVENTS: pw_registry_events = pw_registry_events {
    version: PW_VERSION_REGISTRY_EVENTS,
    global: Some(on_registry_global),
    global_remove: Some(on_registry_global_remove),
};

unsafe extern "C" fn on_node_info(data: *mut c_void, info: *const pw_node_info) {
    let binding = unsafe { &mut *data.cast::<Binding>() };
    let Some(info) = (unsafe { info.as_ref() }) else { return };
    // The object may be dropped by what its signals run.
    let object = binding.object.clone();
    let backend = unsafe { &*binding.backend };
    unsafe { object.update_properties_dict(info.props) };
    if (info.change_mask & PW_NODE_CHANGE_MASK_STATE) != 0 {
        let state = match info.state {
            PW_NODE_STATE_RUNNING => State::RunningState,
            PW_NODE_STATE_IDLE => State::IdleState,
            PW_NODE_STATE_SUSPENDED => State::SuspendedState,
            _ => State::UnknownState,
        };
        object.set_state(state);
    }
    if (info.change_mask & PW_NODE_CHANGE_MASK_PARAMS) != 0 && !info.params.is_null() {
        let params = unsafe { std::slice::from_raw_parts(info.params, info.n_params as usize) };
        let mut writable = false;
        for p in params {
            if p.id == SPA_PARAM_PROPS {
                writable = (p.flags & SPA_PARAM_INFO_WRITE) != 0 && (binding.permissions & PW_PERM_W) != 0;
            }
        }
        object.set_writable(writable);
    }
    object.changed.emit(&());
    backend.update_defaults();
}

unsafe extern "C" fn on_node_param(
    data: *mut c_void,
    _seq: c_int,
    id: u32,
    _index: u32,
    _next: u32,
    param: *const spa_pod,
) {
    let binding = unsafe { &*data.cast::<Binding>() };
    // The card's cached route still holds the previous volume at this point;
    // applying it here would flash the old value.
    if id == SPA_PARAM_PROPS {
        let object = binding.object.clone();
        unsafe { object.update_volume(param) };
    }
}

static NODE_EVENTS: pw_node_events = pw_node_events {
    version: PW_VERSION_NODE_EVENTS,
    info: Some(on_node_info),
    param: Some(on_node_param),
};

unsafe extern "C" fn on_device_info(data: *mut c_void, info: *const pw_device_info) {
    let binding = unsafe { &mut *data.cast::<Binding>() };
    let Some(info) = (unsafe { info.as_ref() }) else { return };
    let object = binding.object.clone();
    unsafe { object.update_properties_dict(info.props) };
    if (info.change_mask & PW_DEVICE_CHANGE_MASK_PARAMS) == 0 || info.params.is_null() {
        return;
    }
    let params = unsafe { std::slice::from_raw_parts(info.params, info.n_params as usize) };
    for param in params {
        if binding.param_flags.get(&param.id).copied() == Some(param.flags) {
            continue;
        }
        binding.param_flags.insert(param.id, param.flags);
        if (param.flags & SPA_PARAM_INFO_READ) == 0 {
            continue;
        }
        if param.id == SPA_PARAM_ENUM_PROFILE {
            object.clear_profiles();
        } else if param.id == SPA_PARAM_ENUM_ROUTE {
            object.clear_routes();
        } else if param.id != SPA_PARAM_ROUTE && param.id != SPA_PARAM_PROFILE {
            continue;
        }
        binding.enum_sequence += 1;
        unsafe {
            pw_device_enum_params(binding.proxy.cast(), binding.enum_sequence, param.id, 0, u32::MAX, ptr::null());
        }
    }
    object.changed.emit(&());
}

unsafe extern "C" fn on_device_param(
    data: *mut c_void,
    _seq: c_int,
    id: u32,
    _index: u32,
    _next: u32,
    param: *const spa_pod,
) {
    if param.is_null() {
        return;
    }
    let binding = unsafe { &*data.cast::<Binding>() };
    let object = binding.object.clone();
    let backend = unsafe { &*binding.backend };
    if id == SPA_PARAM_ENUM_PROFILE || id == SPA_PARAM_PROFILE {
        unsafe { object.update_profile(param, id == SPA_PARAM_PROFILE) };
    } else if id == SPA_PARAM_ENUM_ROUTE || id == SPA_PARAM_ROUTE {
        let device = unsafe { object.update_route(param, id == SPA_PARAM_ROUTE) };
        if device < 0 {
            return;
        }
        let card_id = object.index();
        // Only that device's nodes: the card's other routes may still hold the
        // previous volume of a node that has already changed.
        for node in backend.objects() {
            if node.kind() != Kind::Card && node.card_index() == card_id && node.profile_device() == device {
                backend.update_route_volume(&node);
            }
        }
    }
}

static DEVICE_EVENTS: pw_device_events = pw_device_events {
    version: PW_VERSION_DEVICE_EVENTS,
    info: Some(on_device_info),
    param: Some(on_device_param),
};

unsafe extern "C" fn on_metadata_property(
    data: *mut c_void,
    subject: u32,
    key: *const c_char,
    _kind: *const c_char,
    value: *const c_char,
) -> c_int {
    if subject != PW_ID_CORE {
        return 0;
    }
    let backend = unsafe { &*data.cast::<Backend>() };
    let key_str = if key.is_null() { None } else { Some(cstr_lossy(key)) };
    let val_str = if value.is_null() { None } else { Some(cstr_lossy(value)) };
    let name = json_name(val_str.as_deref());
    if key_str.is_none() || key_str.as_deref() == Some("default.audio.sink") {
        *backend.default_sink.borrow_mut() = name.clone();
    }
    if key_str.is_none() || key_str.as_deref() == Some("default.audio.source") {
        *backend.default_source.borrow_mut() = name;
    }
    backend.update_defaults();
    0
}

static METADATA_EVENTS: pw_metadata_events =
    pw_metadata_events { version: PW_VERSION_METADATA_EVENTS, property: Some(on_metadata_property) };

impl Backend {
    /// Shared by everyone on the thread who asks while one is alive.
    pub fn shared() -> Rc<Backend> {
        SHARED.with(|slot| {
            if let Some(backend) = slot.borrow().upgrade() {
                return backend;
            }
            let backend = Backend::new();
            *slot.borrow_mut() = Rc::downgrade(&backend);
            backend
        })
    }

    pub fn new() -> Rc<Backend> {
        // Once per process, never undone: the spare context outlives every backend.
        static INITIALIZED: Once = Once::new();
        INITIALIZED.call_once(|| unsafe { pw_init(ptr::null_mut(), ptr::null_mut()) });

        let backend = Rc::new_cyclic(|this| Backend {
            this: this.clone(),
            event_loop: EventLoop::current(),
            loop_: Cell::new(ptr::null_mut()),
            context: Cell::new(ptr::null_mut()),
            core: Cell::new(ptr::null_mut()),
            registry: Cell::new(ptr::null_mut()),
            metadata: Cell::new(ptr::null_mut()),
            core_listener: RefCell::new(spa_hook::default()),
            registry_listener: RefCell::new(spa_hook::default()),
            metadata_listener: RefCell::new(spa_hook::default()),
            metadata_id: Cell::new(INVALID_ID),
            metadata_permissions: Cell::new(0),
            watch: Cell::new(None),
            retry: Timer::new(),
            failure: Timer::new(),
            bindings: RefCell::new(BTreeMap::new()),
            links: RefCell::new(BTreeMap::new()),
            default_sink: RefCell::new(String::new()),
            default_source: RefCell::new(String::new()),
            connected: Cell::new(false),
            iterating: Cell::new(false),
            failure_pending: Cell::new(false),
            object_added: Signal::new(),
            object_removed: Signal::new(),
            defaults_changed: Signal::new(),
            connected_changed: Signal::new(),
            disconnecting: Signal::new(),
            operation_failed: Signal::new(),
        });

        let weak = Rc::downgrade(&backend);
        backend.retry.set_single_shot(true);
        backend.retry.set_on_timeout(move || {
            if let Some(b) = weak.upgrade() {
                b.connect_to_daemon();
            }
        });
        let weak = Rc::downgrade(&backend);
        backend.failure.set_single_shot(true);
        backend.failure.set_interval(Duration::ZERO);
        backend.failure.set_on_timeout(move || {
            if let Some(b) = weak.upgrade() {
                b.fail();
            }
        });
        // The first attempt right away; retries a second apart.
        backend.retry.set_interval(Duration::ZERO);
        backend.retry.start();
        backend.retry.set_interval(Duration::from_secs(1));
        backend
    }

    pub fn is_connected(&self) -> bool {
        self.connected.get()
    }

    /// By id.
    pub fn objects(&self) -> Vec<Rc<AudioObject>> {
        self.bindings.borrow().values().map(|b| b.object.clone()).collect()
    }

    pub fn object(&self, id: u32) -> Option<Rc<AudioObject>> {
        self.bindings.borrow().get(&id).map(|b| b.object.clone())
    }

    pub fn default_node(&self, kind: Kind) -> Option<Rc<AudioObject>> {
        if !matches!(kind, Kind::Sink | Kind::Source) {
            return None;
        }
        let name = if kind == Kind::Sink {
            self.default_sink.borrow().clone()
        } else {
            self.default_source.borrow().clone()
        };
        self.bindings
            .borrow()
            .values()
            .find(|b| b.object.kind() == kind && b.object.name() == name)
            .map(|b| b.object.clone())
    }

    pub fn core(&self) -> *mut pw_core {
        self.core.get()
    }

    fn connect_to_daemon(&self) {
        if !self.core.get().is_null() {
            return;
        }
        self.failure_pending.set(false);
        if self.loop_.get().is_null() {
            if let Some((loop_, context)) = SPARE.with(|s| s.take()) {
                self.loop_.set(loop_);
                self.context.set(context);
            }
        }
        // A context loads its modules and configuration when created; kept
        // across attempts, a retry while the daemon is away costs only the
        // connect.
        if self.loop_.get().is_null() {
            let loop_ = unsafe { pw_loop_new(ptr::null()) };
            if !loop_.is_null() {
                unsafe { pw_loop_enter(loop_) };
                self.loop_.set(loop_);
            }
        }
        if !self.loop_.get().is_null() && self.context.get().is_null() {
            let context = unsafe { pw_context_new(self.loop_.get(), ptr::null_mut(), 0) };
            self.context.set(context);
        }
        if !self.context.get().is_null() {
            let props = unsafe { pw_properties_new(ptr::null()) };
            if !props.is_null() {
                unsafe {
                    pw_properties_set(props, PW_KEY_APP_NAME.as_ptr(), c"Danphe Audio".as_ptr());
                    pw_properties_set(props, PW_KEY_APP_ID.as_ptr(), c"org.danphe.Audio".as_ptr());
                }
            }
            let core = unsafe { pw_context_connect(self.context.get(), props, 0) };
            self.core.set(core);
        }
        let core = self.core.get();
        if core.is_null() {
            self.fail();
            return;
        }
        let self_ptr = ptr::from_ref(self).cast::<c_void>().cast_mut();
        unsafe {
            pw_core_add_listener(core, &mut *self.core_listener.borrow_mut(), &CORE_EVENTS, self_ptr);
        }
        let registry = unsafe { pw_core_get_registry(core, PW_VERSION_REGISTRY, 0) };
        self.registry.set(registry);
        if registry.is_null() {
            self.fail();
            return;
        }
        unsafe {
            pw_registry_add_listener(registry, &mut *self.registry_listener.borrow_mut(), &REGISTRY_EVENTS, self_ptr);
        }
        if let Some(event_loop) = &self.event_loop {
            let weak = self.this.clone();
            let fd = unsafe { pw_loop_get_fd(self.loop_.get()) };
            self.watch.set(
                event_loop
                    .watch(fd, READABLE, move |_| {
                        if let Some(backend) = weak.upgrade() {
                            backend.iterate();
                        }
                    })
                    .ok(),
            );
        }
    }

    fn iterate(&self) {
        let loop_ = self.loop_.get();
        if loop_.is_null() || self.iterating.get() {
            return;
        }
        let _keep_alive = self.this.upgrade();
        self.iterating.set(true);
        let result = unsafe { pw_loop_iterate(loop_, 0) };
        self.iterating.set(false);
        if result < 0 && result != -libc::EINTR {
            // A loop that failed is not reused.
            self.disconnect_from_daemon();
            self.release_context();
            self.retry.start();
        }
    }

    fn fail(&self) {
        self.disconnect_from_daemon();
        self.retry.start();
    }

    fn disconnect_from_daemon(&self) {
        self.disconnecting.emit(&());
        if let (Some(event_loop), Some(watch)) = (&self.event_loop, self.watch.take()) {
            event_loop.unwatch(watch);
        }
        let ids: Vec<u32> = self.bindings.borrow().keys().copied().collect();
        for id in ids {
            self.remove_global(id);
        }
        self.release_metadata();
        let registry = self.registry.replace(ptr::null_mut());
        if !registry.is_null() {
            unsafe {
                spa_hook_remove(&mut *self.registry_listener.borrow_mut());
                pw_proxy_destroy(registry.cast());
            }
        }
        let core = self.core.replace(ptr::null_mut());
        if !core.is_null() {
            unsafe {
                spa_hook_remove(&mut *self.core_listener.borrow_mut());
                pw_core_disconnect(core);
            }
        }
        self.links.borrow_mut().clear();
        self.default_sink.borrow_mut().clear();
        self.default_source.borrow_mut().clear();
        if self.connected.replace(false) {
            self.connected_changed.emit(&());
        }
        self.update_defaults();
    }

    fn release_context(&self) {
        let context = self.context.replace(ptr::null_mut());
        if !context.is_null() {
            unsafe { pw_context_destroy(context) };
        }
        let loop_ = self.loop_.replace(ptr::null_mut());
        if !loop_.is_null() {
            unsafe {
                pw_loop_leave(loop_);
                pw_loop_destroy(loop_);
            }
        }
    }

    fn release_metadata(&self) {
        let metadata = self.metadata.replace(ptr::null_mut());
        if !metadata.is_null() {
            unsafe {
                spa_hook_remove(&mut *self.metadata_listener.borrow_mut());
                pw_proxy_destroy(metadata.cast());
            }
        }
        self.metadata_id.set(INVALID_ID);
        self.metadata_permissions.set(0);
    }

    unsafe fn add_global(
        &self,
        id: u32,
        permissions: u32,
        kind: *const c_char,
        version: u32,
        properties: *const spa_dict,
    ) {
        if properties.is_null() || kind.is_null() {
            return;
        }
        let iface_str = cstr_lossy(kind);
        let props = unsafe { read_dict(properties) };
        let prop = |key: &str| -> Option<&str> {
            props.iter().rfind(|(k, _)| k == key).and_then(|(_, v)| v.as_deref())
        };

        if iface_str == PW_TYPE_INTERFACE_Metadata.to_str().unwrap() {
            let name = prop(PW_KEY_METADATA_NAME.to_str().unwrap());
            if !self.metadata.get().is_null() || name != Some("default") {
                return;
            }
            let metadata = unsafe {
                pw_registry_bind(
                    self.registry.get(),
                    id,
                    kind,
                    version.min(PW_VERSION_METADATA),
                    0,
                )
            }
            .cast::<pw_metadata>();
            if !metadata.is_null() {
                self.metadata.set(metadata);
                self.metadata_id.set(id);
                self.metadata_permissions.set(permissions);
                let self_ptr = ptr::from_ref(self).cast::<c_void>().cast_mut();
                unsafe {
                    pw_metadata_add_listener(
                        metadata,
                        &mut *self.metadata_listener.borrow_mut(),
                        &METADATA_EVENTS,
                        self_ptr,
                    );
                }
            }
            return;
        }

        if iface_str == PW_TYPE_INTERFACE_Link.to_str().unwrap() {
            let out_id = prop(PW_KEY_LINK_OUTPUT_NODE.to_str().unwrap()).and_then(|s| s.parse::<u32>().ok());
            let in_id = prop(PW_KEY_LINK_INPUT_NODE.to_str().unwrap()).and_then(|s| s.parse::<u32>().ok());
            if let (Some(out_id), Some(in_id)) = (out_id, in_id) {
                self.links.borrow_mut().insert(id, (out_id, in_id));
                self.update_links();
            }
            return;
        }

        let Some(media_class) = prop(PW_KEY_MEDIA_CLASS.to_str().unwrap()) else { return };
        if self.bindings.borrow().contains_key(&id) {
            return;
        }
        if let Some(node_name) = prop(PW_KEY_NODE_NAME.to_str().unwrap()) {
            // WirePlumber's "Dummy Output", which stands in while no real sink exists.
            if node_name.starts_with("danphe.internal.") || node_name == "auto_null" {
                return;
            }
        }

        let (obj_kind, bind_version) = if iface_str == PW_TYPE_INTERFACE_Node.to_str().unwrap() {
            let k = match media_class {
                "Audio/Sink" => Kind::Sink,
                "Audio/Source" | "Audio/Source/Virtual" => Kind::Source,
                "Stream/Output/Audio" => Kind::Playback,
                "Stream/Input/Audio" => Kind::Capture,
                _ => return,
            };
            (k, PW_VERSION_NODE)
        } else if iface_str == PW_TYPE_INTERFACE_Device.to_str().unwrap() && media_class == "Audio/Device" {
            (Kind::Card, PW_VERSION_DEVICE)
        } else {
            return;
        };

        let proxy = unsafe {
            pw_registry_bind(self.registry.get(), id, kind, version.min(bind_version), 0)
        }
        .cast::<pw_proxy>();
        if proxy.is_null() {
            return;
        }

        let object = AudioObject::new(Some(self.this.clone()), id, obj_kind);
        object.update_properties(&props);

        let card_changed = if obj_kind == Kind::Card {
            let weak = self.this.clone();
            Some(object.changed.connect(move |_| {
                if let Some(backend) = weak.upgrade() {
                    for node in backend.objects() {
                        if node.kind() != Kind::Card && node.card_index() == id {
                            node.changed.emit(&());
                        }
                    }
                }
            }))
        } else {
            None
        };

        let mut binding = Box::new(Binding {
            backend: ptr::from_ref(self),
            object: object.clone(),
            proxy,
            listener: spa_hook::default(),
            permissions,
            enum_sequence: 0,
            param_flags: BTreeMap::new(),
            _card_changed: card_changed,
        });
        let binding_ptr: *mut Binding = &mut *binding;
        self.bindings.borrow_mut().insert(id, binding);

        if obj_kind == Kind::Card {
            unsafe {
                pw_device_add_listener(
                    proxy.cast(),
                    &mut (*binding_ptr).listener,
                    &DEVICE_EVENTS,
                    binding_ptr.cast(),
                );
            }
        } else {
            unsafe {
                pw_node_add_listener(
                    proxy.cast(),
                    &mut (*binding_ptr).listener,
                    &NODE_EVENTS,
                    binding_ptr.cast(),
                );
                let params = [SPA_PARAM_PROPS];
                pw_node_subscribe_params(proxy.cast(), params.as_ptr(), 1);
            }
        }

        self.object_added.emit(&object);
        self.update_defaults();
        self.update_links();
    }

    fn remove_global(&self, id: u32) {
        if id == self.metadata_id.get() && !self.metadata.get().is_null() {
            self.release_metadata();
            self.default_sink.borrow_mut().clear();
            self.default_source.borrow_mut().clear();
            self.update_defaults();
        }
        let removed = self.bindings.borrow_mut().remove(&id);
        if let Some(mut binding) = removed {
            unsafe {
                spa_hook_remove(&mut binding.listener);
                pw_proxy_destroy(binding.proxy);
            }
            self.update_defaults();
            self.object_removed.emit(&binding.object);
            binding.object.detach();
            for node in self.objects() {
                if node.card_index() == id {
                    node.changed.emit(&());
                }
            }
        }
        self.links.borrow_mut().remove(&id);
        self.update_links();
    }

    fn update_defaults(&self) {
        self.defaults_changed.emit(&());
        for object in self.objects() {
            if matches!(object.kind(), Kind::Sink | Kind::Source) {
                object.changed.emit(&());
            }
        }
    }

    fn update_links(&self) {
        let streams = self.objects();
        let links: Vec<(u32, u32)> = self.links.borrow().values().copied().collect();
        for stream in streams {
            if !matches!(stream.kind(), Kind::Playback | Kind::Capture) {
                continue;
            }
            let playback = stream.kind() == Kind::Playback;
            let mut target = INVALID_ID;
            for &(out_id, in_id) in &links {
                let matches = if playback { out_id == stream.index() } else { in_id == stream.index() };
                if !matches {
                    continue;
                }
                let peer_id = if playback { in_id } else { out_id };
                if let Some(node) = self.object(peer_id) {
                    if node.kind() == (if playback { Kind::Sink } else { Kind::Source }) {
                        target = node.index();
                        break;
                    }
                }
            }
            if stream.device_index() != target {
                stream.set_device_id(target);
                stream.changed.emit(&());
            }
        }
    }

    fn check_result(&self, result: c_int, operation: &str) {
        if result < 0 {
            let err = strerror(-result);
            let msg = danphe_base::i18n::format(&tr("{operation}: {error}"), &[("operation", &tr(operation)), ("error", &err)]);
            self.operation_failed.emit(&msg);
        }
    }

    fn update_route_volume(&self, node: &Rc<AudioObject>) {
        let Some(card) = self.object(node.card_index()) else { return };
        if card.kind() != Kind::Card {
            return;
        }
        if let Some(pod) = card.route_property_pod(node.profile_device()) {
            node.update_volume_bytes(&pod);
        }
    }

    fn set_node_param(&self, node: &Rc<AudioObject>, param: &[u8], param_ptr: *const spa_pod) {
        let (node_proxy, card_info) = {
            let bindings = self.bindings.borrow();
            let Some(binding) = bindings.get(&node.index()) else { return };
            if !Rc::ptr_eq(&binding.object, node) || !node.writable() || node.kind() == Kind::Card {
                return;
            }
            let device = node.profile_device();
            let card_info = bindings.get(&node.card_index()).and_then(|card| {
                let route = card.object.active_route(device)?;
                card.object.route_property_pod(device)?;
                Some((card.proxy, card.permissions, route, device))
            });
            (binding.proxy, card_info)
        };

        if let Some((card_proxy, card_perms, route, device)) = card_info {
            if (card_perms & PW_PERM_W) == 0 {
                self.check_result(-libc::EACCES, "Set device volume");
                return;
            }
            let mut builder = PodBuilder::new();
            builder.build_object(SPA_TYPE_OBJECT_PARAM_ROUTE, SPA_PARAM_ROUTE, |b| {
                b.prop_int(SPA_PARAM_ROUTE_INDEX, route);
                b.prop_int(SPA_PARAM_ROUTE_DEVICE, device);
                b.prop_pod(SPA_PARAM_ROUTE_PROPS, param);
                b.prop_bool(SPA_PARAM_ROUTE_SAVE, true);
            });
            let res = unsafe { pw_device_set_param(card_proxy.cast(), SPA_PARAM_ROUTE, 0, builder.as_pod()) };
            self.check_result(res, "Set device volume");
            return;
        }

        let res = unsafe { pw_node_set_param(node_proxy.cast(), SPA_PARAM_PROPS, 0, param_ptr) };
        self.check_result(res, "Set audio properties");
    }

    pub(crate) fn set_volume(&self, node: &Rc<AudioObject>, volumes: &[f32]) {
        if volumes.is_empty() || volumes.len() > SPA_AUDIO_MAX_CHANNELS {
            return;
        }
        let mut builder = PodBuilder::new();
        builder.build_object(SPA_TYPE_OBJECT_PROPS, SPA_PARAM_PROPS, |b| {
            if node.channel_volume() {
                b.prop_array_f32(SPA_PROP_CHANNEL_VOLUMES, volumes);
            } else {
                b.prop_float(SPA_PROP_VOLUME, volumes[0]);
            }
        });
        self.set_node_param(node, builder.as_bytes(), builder.as_pod());
    }

    pub(crate) fn set_mute(&self, node: &Rc<AudioObject>, mute: bool) {
        let mut builder = PodBuilder::new();
        builder.build_object(SPA_TYPE_OBJECT_PROPS, SPA_PARAM_PROPS, |b| {
            b.prop_bool(SPA_PROP_MUTE, mute);
        });
        self.set_node_param(node, builder.as_bytes(), builder.as_pod());
    }

    pub(crate) fn set_default(&self, node: &Rc<AudioObject>, enable: bool) {
        let metadata = self.metadata.get();
        if metadata.is_null() || (self.metadata_permissions.get() & PW_PERM_W) == 0 {
            return;
        }
        if !self.object(node.index()).is_some_and(|o| Rc::ptr_eq(&o, node)) {
            return;
        }
        let key = if node.kind() == Kind::Sink {
            c"default.configured.audio.sink"
        } else {
            c"default.configured.audio.source"
        };
        if enable || node.is_default() {
            let doc = if enable {
                CString::new(json_name_document(&node.name())).ok()
            } else {
                None
            };
            let val_ptr = doc.as_ref().map_or(ptr::null(), |s| s.as_ptr());
            let res = unsafe {
                pw_metadata_set_property(
                    metadata,
                    PW_ID_CORE,
                    key.as_ptr(),
                    c"Spa:String:JSON".as_ptr(),
                    val_ptr,
                )
            };
            self.check_result(res, "Set default device");
        }
    }

    pub(crate) fn set_profile(&self, card: &Rc<AudioObject>, profile: i32) {
        let proxy = {
            let bindings = self.bindings.borrow();
            let Some(binding) = bindings.get(&card.index()) else { return };
            if card.kind() != Kind::Card || (binding.permissions & PW_PERM_W) == 0 {
                return;
            }
            binding.proxy
        };
        let mut builder = PodBuilder::new();
        builder.build_object(SPA_TYPE_OBJECT_PARAM_PROFILE, SPA_PARAM_PROFILE, |b| {
            b.prop_int(SPA_PARAM_PROFILE_INDEX, profile);
            b.prop_bool(SPA_PARAM_PROFILE_SAVE, true);
        });
        let res = unsafe { pw_device_set_param(proxy.cast(), SPA_PARAM_PROFILE, 0, builder.as_pod()) };
        self.check_result(res, "Set device profile");
    }

    pub(crate) fn set_route(&self, node: &Rc<AudioObject>, route: i32) {
        let device = node.profile_device();
        if device < 0 {
            return;
        }
        let proxy = {
            let bindings = self.bindings.borrow();
            let Some(binding) = bindings.get(&node.card_index()) else { return };
            if binding.object.kind() != Kind::Card || (binding.permissions & PW_PERM_W) == 0 {
                return;
            }
            binding.proxy
        };
        let mut builder = PodBuilder::new();
        builder.build_object(SPA_TYPE_OBJECT_PARAM_ROUTE, SPA_PARAM_ROUTE, |b| {
            b.prop_int(SPA_PARAM_ROUTE_INDEX, route);
            b.prop_int(SPA_PARAM_ROUTE_DEVICE, device);
            b.prop_bool(SPA_PARAM_ROUTE_SAVE, true);
        });
        let res = unsafe { pw_device_set_param(proxy.cast(), SPA_PARAM_ROUTE, 0, builder.as_pod()) };
        self.check_result(res, "Set device route");
    }

    pub(crate) fn move_stream(&self, stream: &Rc<AudioObject>, target: u32) {
        let metadata = self.metadata.get();
        let Some(node) = self.object(target) else { return };
        if metadata.is_null() || (self.metadata_permissions.get() & PW_PERM_W) == 0 {
            return;
        }
        if !self.object(stream.index()).is_some_and(|o| Rc::ptr_eq(&o, stream)) {
            return;
        }
        if !matches!(stream.kind(), Kind::Playback | Kind::Capture) {
            return;
        }
        let want_node = if stream.kind() == Kind::Playback { Kind::Sink } else { Kind::Source };
        if node.kind() != want_node {
            return;
        }
        let serial = node.property(PW_KEY_OBJECT_SERIAL.to_str().unwrap());
        if !serial.is_empty() {
            if let Ok(serial_c) = CString::new(serial) {
                let res = unsafe {
                    pw_metadata_set_property(
                        metadata,
                        stream.index(),
                        c"target.object".as_ptr(),
                        c"Spa:Id".as_ptr(),
                        serial_c.as_ptr(),
                    )
                };
                self.check_result(res, "Move audio stream");
            }
        }
    }
}

impl Drop for Backend {
    fn drop(&mut self) {
        self.retry.stop();
        self.failure.stop();
        self.disconnect_from_daemon();
        let context = self.context.get();
        let loop_ = self.loop_.get();
        if !context.is_null() {
            let stored = SPARE.with(|slot| {
                if slot.get().is_none() {
                    slot.set(Some((loop_, context)));
                    true
                } else {
                    false
                }
            });
            if stored {
                self.loop_.set(ptr::null_mut());
                self.context.set(ptr::null_mut());
                return;
            }
        }
        self.release_context();
    }
}
