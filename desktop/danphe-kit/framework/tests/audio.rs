// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Audio client tests: unit tests for scale and SPA POD parsing, plus live
//! tests against a private PipeWire and WirePlumber session.

#![cfg(feature = "audio")]

mod support;

use std::cell::Cell;
use std::collections::BTreeMap;
use std::ffi::{CStr, CString};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::ptr;
use std::rc::Rc;
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use danphe_base::EventLoop;
use danphe_framework::audio::pipewire::*;
use danphe_framework::audio::spa::{
    PodBuilder, find_prop, object_props, pod_array_f32, pod_bool, pod_int, raw_format_words_stereo,
};
use danphe_framework::audio::{AudioModel, AudioObject, Availability, Backend, INVALID_ID, Kind, VolumeMonitor};
use libc::{c_char, c_int, c_void};
use support::{TestBus, run_for, wait_for_at_most};

static SUITE_LOCK: Mutex<()> = Mutex::new(());

fn near(a: f64, b: f64) -> bool {
    (a - b).abs() < 0.0001
}

fn find_program(name: &str) -> Option<String> {
    let out = Command::new("which").arg(name).output().ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim().to_owned()).filter(|s| !s.is_empty())
}

struct ManagedChild {
    child: Option<Child>,
}

impl ManagedChild {
    fn start(program: &str, args: &[&str], env: &[(&str, &str)], log_path: &Path) -> Option<Self> {
        let log = std::fs::OpenOptions::new().create(true).append(true).open(log_path).ok()?;
        let log_err = log.try_clone().ok()?;
        let mut cmd = Command::new(program);
        cmd.args(args).stdout(Stdio::from(log)).stderr(Stdio::from(log_err));
        for (k, v) in env {
            cmd.env(k, v);
        }
        cmd.env_remove("PIPEWIRE_CONFIG_NAME");
        cmd.env_remove("PIPEWIRE_CONFIG_DIR");
        cmd.env_remove("WIREPLUMBER_CONFIG_DIR");
        let child = cmd.spawn().ok()?;
        Some(ManagedChild { child: Some(child) })
    }

    fn stop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let pid = child.id() as libc::pid_t;
            unsafe { libc::kill(pid, libc::SIGTERM) };
            for _ in 0..300 {
                if matches!(child.try_wait(), Ok(Some(_))) {
                    return;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

impl Drop for ManagedChild {
    fn drop(&mut self) {
        self.stop();
    }
}

// --- TestStream ---

struct TestStream {
    core: *mut pw_core,
    stream: *mut pw_stream,
    state: Box<TestStreamState>,
}

struct TestStreamState {
    stream: *mut pw_stream,
    listener: spa_hook,
    capture: bool,
    level: f32,
    streaming: Cell<bool>,
}

unsafe extern "C" fn test_stream_state_changed(
    data: *mut c_void,
    _old: c_int,
    state: c_int,
    _error: *const c_char,
) {
    let st = unsafe { &*data.cast::<TestStreamState>() };
    st.streaming.set(state == PW_STREAM_STATE_STREAMING);
}

unsafe extern "C" fn test_stream_process(data: *mut c_void) {
    let st = unsafe { &*data.cast::<TestStreamState>() };
    let buffer = unsafe { pw_stream_dequeue_buffer(st.stream) };
    if buffer.is_null() {
        return;
    }
    unsafe {
        if !st.capture && !(*buffer).buffer.is_null() && (*(*buffer).buffer).n_datas > 0 {
            let d = &mut *(*(*buffer).buffer).datas;
            if !d.data.is_null() && !d.chunk.is_null() {
                let stride: u32 = 2 * 4;
                let max_frames = d.maxsize / stride;
                let frames = if (*buffer).requested > 0 {
                    ((*buffer).requested as u32).min(max_frames)
                } else {
                    max_frames
                };
                let slice = std::slice::from_raw_parts_mut(d.data.cast::<f32>(), (frames * 2) as usize);
                slice.fill(st.level);
                (*d.chunk).offset = 0;
                (*d.chunk).size = frames * stride;
                (*d.chunk).stride = stride as i32;
                (*buffer).size = frames as u64;
            }
        }
        pw_stream_queue_buffer(st.stream, buffer);
    }
}

static TEST_STREAM_EVENTS: pw_stream_events = pw_stream_events {
    version: PW_VERSION_STREAM_EVENTS,
    destroy: None,
    state_changed: Some(test_stream_state_changed),
    control_info: None,
    io_changed: None,
    param_changed: None,
    add_buffer: None,
    remove_buffer: None,
    process: Some(test_stream_process),
    drained: None,
    command: None,
    trigger_done: None,
};

impl TestStream {
    fn new(core: *mut pw_core, name: &str, target: &str, capture: bool, level: f32) -> Option<Self> {
        let m_core = unsafe { pw_context_connect(pw_core_get_context(core), ptr::null_mut(), 0) };
        if m_core.is_null() {
            return None;
        }
        let name_c = CString::new(name).unwrap();
        let target_c = CString::new(target).unwrap();
        let cat = if capture { c"Capture" } else { c"Playback" };
        let props = unsafe { pw_properties_new(ptr::null()) };
        unsafe {
            pw_properties_set(props, PW_KEY_NODE_NAME.as_ptr(), name_c.as_ptr());
            pw_properties_set(props, PW_KEY_MEDIA_TYPE.as_ptr(), c"Audio".as_ptr());
            pw_properties_set(props, PW_KEY_MEDIA_CATEGORY.as_ptr(), cat.as_ptr());
            pw_properties_set(props, PW_KEY_APP_NAME.as_ptr(), name_c.as_ptr());
            pw_properties_set(props, PW_KEY_TARGET_OBJECT.as_ptr(), target_c.as_ptr());
        }
        let stream = unsafe { pw_stream_new(m_core, name_c.as_ptr(), props) };
        if stream.is_null() {
            unsafe { pw_core_disconnect(m_core) };
            return None;
        }
        let mut state = Box::new(TestStreamState {
            stream,
            listener: spa_hook::default(),
            capture,
            level,
            streaming: Cell::new(false),
        });
        let state_ptr: *mut TestStreamState = &mut *state;
        unsafe {
            pw_stream_add_listener(stream, &mut (*state_ptr).listener, &TEST_STREAM_EVENTS, state_ptr.cast());
        }
        let words = raw_format_words_stereo(SPA_PARAM_ENUM_FORMAT, SPA_AUDIO_FORMAT_F32, 48000);
        let aligned: Vec<u64> = words
            .chunks(2)
            .map(|c| (c[0] as u64) | ((*c.get(1).unwrap_or(&0) as u64) << 32))
            .collect();
        let mut params = [aligned.as_ptr().cast::<spa_pod>()];
        let dir = if capture { PW_DIRECTION_INPUT } else { PW_DIRECTION_OUTPUT };
        let res = unsafe {
            pw_stream_connect(
                stream,
                dir,
                PW_ID_ANY,
                PW_STREAM_FLAG_AUTOCONNECT | PW_STREAM_FLAG_MAP_BUFFERS,
                params.as_mut_ptr(),
                1,
            )
        };
        if res < 0 {
            unsafe {
                spa_hook_remove(&mut (*state_ptr).listener);
                pw_stream_destroy(stream);
                pw_core_disconnect(m_core);
            }
            return None;
        }
        Some(TestStream { core: m_core, stream, state })
    }

    fn streaming(&self) -> bool {
        self.state.streaming.get()
    }
}

impl Drop for TestStream {
    fn drop(&mut self) {
        unsafe {
            spa_hook_remove(&mut self.state.listener);
            pw_stream_destroy(self.stream);
            pw_core_disconnect(self.core);
        }
    }
}

// --- FakeAudioDevice ---

const SPA_TYPE_INTERFACE_DEVICE: &CStr = c"Spa:Pointer:Interface:Device";
const SPA_DEVICE_CHANGE_MASK_PARAMS: u64 = 1 << 2;
const SPA_PARAM_INFO_SERIAL: u32 = 1 << 0;
const SPA_PARAM_INFO_READWRITE: u32 = SPA_PARAM_INFO_READ | SPA_PARAM_INFO_WRITE;
const SPA_RESULT_TYPE_DEVICE_PARAMS: u32 = 1;

#[repr(C)]
struct spa_device_info {
    version: u32,
    change_mask: u64,
    flags: u64,
    props: *const spa_dict,
    params: *mut spa_param_info,
    n_params: u32,
}

#[repr(C)]
struct spa_result_device_params {
    id: u32,
    index: u32,
    next: u32,
    param: *mut spa_pod,
}

#[repr(C)]
struct spa_device_events {
    version: u32,
    info: Option<unsafe extern "C" fn(data: *mut c_void, info: *const spa_device_info)>,
    result: Option<unsafe extern "C" fn(data: *mut c_void, seq: c_int, res: c_int, kind: u32, result: *const c_void)>,
    event: Option<unsafe extern "C" fn(data: *mut c_void, event: *const c_void)>,
    object_info: Option<unsafe extern "C" fn(data: *mut c_void, id: u32, info: *const c_void)>,
}

#[repr(C)]
struct spa_device_methods {
    version: u32,
    add_listener: Option<
        unsafe extern "C" fn(
            object: *mut c_void,
            listener: *mut spa_hook,
            events: *const spa_device_events,
            data: *mut c_void,
        ) -> c_int,
    >,
    sync: Option<unsafe extern "C" fn(object: *mut c_void, seq: c_int) -> c_int>,
    enum_params: Option<
        unsafe extern "C" fn(
            object: *mut c_void,
            seq: c_int,
            id: u32,
            index: u32,
            max: u32,
            filter: *const spa_pod,
        ) -> c_int,
    >,
    set_param: Option<
        unsafe extern "C" fn(object: *mut c_void, id: u32, flags: u32, param: *const spa_pod) -> c_int,
    >,
}

#[repr(C)]
struct FakeAudioDeviceInner {
    iface: spa_interface,
    params: [spa_param_info; 4],
    listeners: Vec<(*mut spa_hook, *const spa_device_events, *mut c_void)>,
    profile: i32,
    route: i32,
    volumes: [f32; 2],
    muted: bool,
    saved: bool,
    writes: i32,
    proxy: *mut pw_proxy,
    core: *mut pw_core,
}

struct FakeAudioDevice {
    inner: Box<FakeAudioDeviceInner>,
}

unsafe extern "C" fn fake_dev_add_listener(
    object: *mut c_void,
    listener: *mut spa_hook,
    events: *const spa_device_events,
    data: *mut c_void,
) -> c_int {
    let dev = unsafe { &mut *object.cast::<FakeAudioDeviceInner>() };
    unsafe {
        *listener = spa_hook::default();
        (*listener).cb = spa_callbacks { funcs: events.cast(), data };
        (*listener).priv_ = object;
        (*listener).removed = Some(fake_dev_hook_removed);
    }
    dev.listeners.push((listener, events, data));
    let info = spa_device_info {
        version: 0,
        change_mask: SPA_DEVICE_CHANGE_MASK_PARAMS,
        flags: 0,
        props: ptr::null(),
        params: dev.params.as_mut_ptr(),
        n_params: 4,
    };
    unsafe {
        if let Some(on_info) = (*events).info {
            on_info(data, &info);
        }
    }
    0
}

unsafe extern "C" fn fake_dev_hook_removed(hook: *mut spa_hook) {
    unsafe {
        let obj = (*hook).priv_.cast::<FakeAudioDeviceInner>();
        if !obj.is_null() {
            (*obj).listeners.retain(|&(h, _, _)| h != hook);
        }
    }
}

unsafe extern "C" fn fake_dev_sync(object: *mut c_void, seq: c_int) -> c_int {
    let dev = unsafe { &*object.cast::<FakeAudioDeviceInner>() };
    for &(_, events, data) in &dev.listeners {
        unsafe {
            if let Some(on_result) = (*events).result {
                on_result(data, seq, 0, 0, ptr::null());
            }
        }
    }
    0
}

unsafe extern "C" fn fake_dev_enum_params(
    object: *mut c_void,
    seq: c_int,
    id: u32,
    start: u32,
    max: u32,
    _filter: *const spa_pod,
) -> c_int {
    let dev = unsafe { &*object.cast::<FakeAudioDeviceInner>() };
    let count = if id == SPA_PARAM_ENUM_PROFILE || id == SPA_PARAM_ENUM_ROUTE { 2 } else { 1 };
    for i in start..count {
        if i - start >= max {
            break;
        }
        let mut builder = PodBuilder::new();
        if id == SPA_PARAM_ENUM_PROFILE || id == SPA_PARAM_PROFILE {
            let index = if id == SPA_PARAM_PROFILE { dev.profile } else { 7 + i as i32 };
            let name = if index == 7 { "stereo" } else { "surround" };
            let desc = if index == 7 { "Stereo" } else { "Surround" };
            let prio = if index == 7 { 100 } else { 50 };
            builder.build_object(SPA_TYPE_OBJECT_PARAM_PROFILE, id, |b| {
                b.prop_int(SPA_PARAM_PROFILE_INDEX, index);
                prop_str(b, SPA_PARAM_PROFILE_NAME, name);
                prop_str(b, SPA_PARAM_PROFILE_DESCRIPTION, desc);
                b.prop_int(SPA_PARAM_PROFILE_PRIORITY, prio);
                b.prop_id(SPA_PARAM_PROFILE_AVAILABLE, SPA_PARAM_AVAILABILITY_YES);
            });
        } else if id == SPA_PARAM_ENUM_ROUTE || id == SPA_PARAM_ROUTE {
            let index = if id == SPA_PARAM_ROUTE { dev.route } else { 9 + i as i32 };
            let name = if index == 9 { "speakers" } else { "headphones" };
            let desc = if index == 9 { "Speakers" } else { "Headphones" };
            let prio = if index == 9 { 100 } else { 50 };
            let mut props_builder = PodBuilder::new();
            let props_bytes = props_builder
                .build_object(SPA_TYPE_OBJECT_PROPS, SPA_PARAM_PROPS, |b| {
                    b.prop_array_f32(SPA_PROP_CHANNEL_VOLUMES, &dev.volumes);
                    b.prop_array_id(SPA_PROP_CHANNEL_MAP, &[SPA_AUDIO_CHANNEL_FL, SPA_AUDIO_CHANNEL_FR]);
                    b.prop_bool(SPA_PROP_MUTE, dev.muted);
                })
                .to_vec();
            builder.build_object(SPA_TYPE_OBJECT_PARAM_ROUTE, id, |b| {
                b.prop_int(SPA_PARAM_ROUTE_INDEX, index);
                b.prop_int(SPA_PARAM_ROUTE_DEVICE, 3);
                prop_str(b, SPA_PARAM_ROUTE_NAME, name);
                prop_str(b, SPA_PARAM_ROUTE_DESCRIPTION, desc);
                b.prop_id(SPA_PARAM_ROUTE_DIRECTION, SPA_DIRECTION_OUTPUT);
                b.prop_int(SPA_PARAM_ROUTE_PRIORITY, prio);
                b.prop_id(SPA_PARAM_ROUTE_AVAILABLE, SPA_PARAM_AVAILABILITY_YES);
                b.prop_array_i32(SPA_PARAM_ROUTE_DEVICES, &[3]);
                b.prop_array_i32(SPA_PARAM_ROUTE_PROFILES, &[7, 8]);
                b.prop_pod(SPA_PARAM_ROUTE_PROPS, &props_bytes);
            });
        } else {
            return -libc::ENOENT;
        }
        let result = spa_result_device_params { id, index: i, next: i + 1, param: builder.as_pod().cast_mut() };
        for &(_, events, data) in &dev.listeners {
            unsafe {
                if let Some(on_result) = (*events).result {
                    on_result(data, seq, 0, SPA_RESULT_TYPE_DEVICE_PARAMS, (&result as *const spa_result_device_params).cast());
                }
            }
        }
    }
    0
}

fn prop_str(b: &mut danphe_framework::audio::spa::ObjectBuilder<'_>, key: u32, s: &str) {
    let mut bytes = s.as_bytes().to_vec();
    bytes.push(0);
    let len = bytes.len();
    while bytes.len() % 8 != 0 {
        bytes.push(0);
    }
    let mut pod = Vec::with_capacity(8 + bytes.len());
    pod.extend_from_slice(&(len as u32).to_ne_bytes());
    pod.extend_from_slice(&SPA_TYPE_STRING.to_ne_bytes());
    pod.extend_from_slice(&bytes);
    b.prop_pod(key, &pod);
}

unsafe extern "C" fn fake_dev_set_param(
    object: *mut c_void,
    id: u32,
    _flags: u32,
    param: *const spa_pod,
) -> c_int {
    let dev = unsafe { &mut *object.cast::<FakeAudioDeviceInner>() };
    let Some(bytes) = (unsafe { danphe_framework::audio::spa::pod_bytes(param) }) else {
        return -libc::EINVAL;
    };
    let Some((_, _, props)) = object_props(bytes) else {
        return -libc::EINVAL;
    };
    if id == SPA_PARAM_PROFILE {
        let Some(index) = find_prop(&props, SPA_PARAM_PROFILE_INDEX).and_then(pod_int) else {
            return -libc::EINVAL;
        };
        dev.profile = index;
        if let Some(saved) = find_prop(&props, SPA_PARAM_PROFILE_SAVE).and_then(pod_bool) {
            dev.saved = saved;
        }
    } else if id == SPA_PARAM_ROUTE {
        let Some(index) = find_prop(&props, SPA_PARAM_ROUTE_INDEX).and_then(pod_int) else {
            return -libc::EINVAL;
        };
        let Some(device) = find_prop(&props, SPA_PARAM_ROUTE_DEVICE).and_then(pod_int) else {
            return -libc::EINVAL;
        };
        if device != 3 {
            return -libc::EINVAL;
        }
        dev.route = index;
        if let Some(saved) = find_prop(&props, SPA_PARAM_ROUTE_SAVE).and_then(pod_bool) {
            dev.saved = saved;
        }
        if let Some(route_props) = find_prop(&props, SPA_PARAM_ROUTE_PROPS) {
            if let Some((_, _, rprops)) = object_props(route_props) {
                if let Some(v) = find_prop(&rprops, SPA_PROP_CHANNEL_VOLUMES) {
                    let vals = pod_array_f32(v);
                    if vals.len() >= 2 {
                        dev.volumes = [vals[0], vals[1]];
                    }
                }
                if let Some(m) = find_prop(&rprops, SPA_PROP_MUTE).and_then(pod_bool) {
                    dev.muted = m;
                }
            }
        }
    } else {
        return -libc::ENOENT;
    }
    dev.writes += 1;
    dev.notify();
    0
}

static FAKE_DEVICE_METHODS: spa_device_methods = spa_device_methods {
    version: 0,
    add_listener: Some(fake_dev_add_listener),
    sync: Some(fake_dev_sync),
    enum_params: Some(fake_dev_enum_params),
    set_param: Some(fake_dev_set_param),
};

impl FakeAudioDeviceInner {
    fn notify(&mut self) {
        self.params[1].flags ^= SPA_PARAM_INFO_SERIAL;
        self.params[3].flags ^= SPA_PARAM_INFO_SERIAL;
        let info = spa_device_info {
            version: 0,
            change_mask: SPA_DEVICE_CHANGE_MASK_PARAMS,
            flags: 0,
            props: ptr::null(),
            params: self.params.as_mut_ptr(),
            n_params: 4,
        };
        for &(_, events, data) in &self.listeners {
            unsafe {
                if let Some(on_info) = (*events).info {
                    on_info(data, &info);
                }
            }
        }
    }
}

impl FakeAudioDevice {
    fn new() -> Self {
        let mut inner = Box::new(FakeAudioDeviceInner {
            iface: spa_interface {
                kind: SPA_TYPE_INTERFACE_DEVICE.as_ptr(),
                version: 0,
                cb: spa_callbacks { funcs: (&raw const FAKE_DEVICE_METHODS).cast(), data: ptr::null_mut() },
            },
            params: [
                spa_param_info { id: SPA_PARAM_ENUM_PROFILE, flags: SPA_PARAM_INFO_READ, user: 0, seq: 0, padding: [0; 4] },
                spa_param_info { id: SPA_PARAM_PROFILE, flags: SPA_PARAM_INFO_READWRITE, user: 0, seq: 0, padding: [0; 4] },
                spa_param_info { id: SPA_PARAM_ENUM_ROUTE, flags: SPA_PARAM_INFO_READ, user: 0, seq: 0, padding: [0; 4] },
                spa_param_info { id: SPA_PARAM_ROUTE, flags: SPA_PARAM_INFO_READWRITE, user: 0, seq: 0, padding: [0; 4] },
            ],
            listeners: Vec::new(),
            profile: 7,
            route: 9,
            volumes: [1.0, 1.0],
            muted: false,
            saved: false,
            writes: 0,
            proxy: ptr::null_mut(),
            core: ptr::null_mut(),
        });
        inner.iface.cb.data = (&mut *inner as *mut FakeAudioDeviceInner).cast();
        FakeAudioDevice { inner }
    }

    fn export_to(&mut self, core: *mut pw_core) -> bool {
        let m_core = unsafe { pw_context_connect(pw_core_get_context(core), ptr::null_mut(), 0) };
        if m_core.is_null() {
            return false;
        }
        self.inner.core = m_core;
        let items = [
            spa_dict_item { key: c"device.name".as_ptr(), value: c"test-card".as_ptr() },
            spa_dict_item { key: c"device.description".as_ptr(), value: c"Test Audio Card".as_ptr() },
            spa_dict_item { key: PW_KEY_MEDIA_CLASS.as_ptr(), value: c"Audio/Device".as_ptr() },
        ];
        let dict = spa_dict { flags: 0, n_items: items.len() as u32, items: items.as_ptr() };
        let iface_ptr: *mut c_void = (&mut self.inner.iface as *mut spa_interface).cast();
        self.inner.proxy = unsafe {
            pw_core_export(m_core, SPA_TYPE_INTERFACE_DEVICE.as_ptr(), &dict, iface_ptr, 0)
        };
        !self.inner.proxy.is_null()
    }
}

impl Drop for FakeAudioDevice {
    fn drop(&mut self) {
        unsafe {
            if !self.inner.proxy.is_null() {
                pw_proxy_destroy(self.inner.proxy);
            }
            if !self.inner.core.is_null() {
                pw_core_disconnect(self.inner.core);
            }
        }
    }
}

// --- Suite harness ---

const ENV_VARS: &[&str] = &[
    "XDG_RUNTIME_DIR",
    "PIPEWIRE_RUNTIME_DIR",
    "PIPEWIRE_REMOTE",
    "XDG_CONFIG_HOME",
    "XDG_STATE_HOME",
    "XDG_CACHE_HOME",
    "DBUS_SESSION_BUS_ADDRESS",
];

struct AudioSuite {
    _guard: MutexGuard<'static, ()>,
    _runtime: tempfile::TempDir,
    _bus: TestBus,
    pipewire_bin: String,
    wireplumber_bin: String,
    pw_cli_bin: String,
    pw_conf: String,
    server: Option<ManagedChild>,
    policy: Option<ManagedChild>,
    drivers: Vec<TestStream>,
    loop_: EventLoop,
    backend: Rc<Backend>,
    saved_env: BTreeMap<String, Option<String>>,
}

impl AudioSuite {
    fn start() -> Option<Self> {
        let pipewire_bin = find_program("pipewire")?;
        let wireplumber_bin = find_program("wireplumber")?;
        let pw_cli_bin = find_program("pw-cli")?;
        let bus = TestBus::start()?;
        let guard = SUITE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let runtime = tempfile::tempdir().ok()?;
        let root = runtime.path();
        let data_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data");
        let pw_conf = data_dir.join("audio-pipewire.conf").to_string_lossy().into_owned();
        let wp_conf = data_dir.join("audio-wireplumber.conf");

        let fragments = root.join("config/wireplumber/wireplumber.conf.d");
        std::fs::create_dir_all(&fragments).ok()?;
        std::fs::copy(wp_conf, fragments.join("50-danphe-test.conf")).ok()?;

        let mut saved_env = BTreeMap::new();
        for &key in ENV_VARS {
            saved_env.insert(key.to_owned(), std::env::var(key).ok());
        }
        unsafe {
            std::env::set_var("XDG_RUNTIME_DIR", root);
            std::env::set_var("PIPEWIRE_RUNTIME_DIR", root);
            std::env::set_var("PIPEWIRE_REMOTE", "danphe-audio-test");
            std::env::set_var("XDG_CONFIG_HOME", root.join("config"));
            std::env::set_var("XDG_STATE_HOME", root.join("state"));
            std::env::set_var("XDG_CACHE_HOME", root.join("cache"));
            std::env::set_var("DBUS_SESSION_BUS_ADDRESS", &bus.address);
            std::env::remove_var("PIPEWIRE_CONFIG_NAME");
            std::env::remove_var("PIPEWIRE_CONFIG_DIR");
            std::env::remove_var("WIREPLUMBER_CONFIG_DIR");
        }

        let loop_ = EventLoop::new().unwrap();
        let backend = Backend::shared();
        run_for(&loop_, Duration::from_millis(50));
        assert!(!backend.is_connected());

        let mut suite = AudioSuite {
            _guard: guard,
            _runtime: runtime,
            _bus: bus,
            pipewire_bin,
            wireplumber_bin,
            pw_cli_bin,
            pw_conf,
            server: None,
            policy: None,
            drivers: Vec::new(),
            loop_,
            backend,
            saved_env,
        };
        suite.start_servers();
        assert!(suite.until(Duration::from_secs(10), || suite.backend.is_connected()));
        assert!(suite.until(Duration::from_secs(10), || {
            suite.find("test-output-a").is_some()
                && suite.find("test-output-b").is_some()
                && suite.find("test-input").is_some()
        }));
        assert!(suite.until(Duration::from_secs(10), || suite.backend.default_node(Kind::Sink).is_some()));
        suite.activate_devices();
        Some(suite)
    }

    fn start_servers(&mut self) {
        let log = self._runtime.path().join("servers.log");
        let root_str = self._runtime.path().to_string_lossy().into_owned();
        let cfg = root_str.clone() + "/config";
        let st = root_str.clone() + "/state";
        let ca = root_str.clone() + "/cache";
        let env = [
            ("XDG_RUNTIME_DIR", root_str.as_str()),
            ("PIPEWIRE_RUNTIME_DIR", root_str.as_str()),
            ("PIPEWIRE_REMOTE", "danphe-audio-test"),
            ("XDG_CONFIG_HOME", cfg.as_str()),
            ("XDG_STATE_HOME", st.as_str()),
            ("XDG_CACHE_HOME", ca.as_str()),
            ("DBUS_SESSION_BUS_ADDRESS", self._bus.address.as_str()),
        ];
        self.server = ManagedChild::start(&self.pipewire_bin, &["-c", &self.pw_conf], &env, &log);
        assert!(self.server.is_some());
        let sock = self._runtime.path().join("danphe-audio-test");
        assert!(self.until(Duration::from_secs(5), || sock.exists()));
        self.policy = ManagedChild::start(&self.wireplumber_bin, &["--profile=policy"], &env, &log);
        assert!(self.policy.is_some());
    }

    fn stop_servers(&mut self) {
        self.drivers.clear();
        if let Some(mut p) = self.policy.take() {
            p.stop();
        }
        if let Some(mut s) = self.server.take() {
            s.stop();
        }
        let _ = std::fs::remove_file(self._runtime.path().join("danphe-audio-test"));
    }

    fn activate_devices(&mut self) {
        for name in ["test-output-a", "test-output-b", "test-input"] {
            assert!(self.until(Duration::from_secs(10), || self.find(name).is_some()));
            let node = self.find(name).unwrap();
            let serial = node.property("object.serial");
            let stream = TestStream::new(
                self.backend.core(),
                &format!("danphe.internal.test-{name}"),
                &serial,
                node.kind() == Kind::Source,
                0.0,
            )
            .expect("driver stream connects");
            assert!(wait_for_at_most(&self.loop_, Duration::from_secs(5), &mut || stream.streaming()));
            self.drivers.push(stream);
        }
    }

    fn find(&self, name: &str) -> Option<Rc<AudioObject>> {
        self.backend.objects().into_iter().find(|o| o.name() == name)
    }

    fn until(&self, timeout: Duration, mut cond: impl FnMut() -> bool) -> bool {
        wait_for_at_most(&self.loop_, timeout, &mut cond)
    }
}

impl Drop for AudioSuite {
    fn drop(&mut self) {
        self.drivers.clear();
        self.policy = None;
        self.server = None;
        for (k, v) in &self.saved_env {
            unsafe {
                match v {
                    Some(val) => std::env::set_var(k, val),
                    None => std::env::remove_var(k),
                }
            }
        }
    }
}

// --- Unit tests (no daemon) ---

#[test]
fn volume_scale() {
    assert_eq!(AudioObject::from_linear(0.125), 0.5);
    assert_eq!(AudioObject::to_linear(0.5), 0.125);
    assert_eq!(AudioObject::to_linear(-1.0), 0.0);
    assert_eq!(AudioObject::to_linear(100.0), 3.375);
    assert_eq!(AudioObject::to_linear(f64::INFINITY), 0.0);
    assert_eq!(AudioObject::from_linear(f32::NAN), 0.0);
    for value in [0.0, 0.01, 0.25, 0.75, 1.0, 1.5] {
        assert!((AudioObject::from_linear(AudioObject::to_linear(value)) - value).abs() < 0.000001);
    }
}

#[test]
fn parse_properties() {
    let object = AudioObject::new(None, 42, Kind::Sink);
    assert!(!object.has_volume());
    assert_eq!(object.active_port_index(), -1);
    let mut builder = PodBuilder::new();
    let pod = builder.build_object(SPA_TYPE_OBJECT_PROPS, SPA_PARAM_PROPS, |b| {
        b.prop_array_f32(SPA_PROP_CHANNEL_VOLUMES, &[0.125, 1.0]);
        b.prop_array_id(SPA_PROP_CHANNEL_MAP, &[SPA_AUDIO_CHANNEL_FL, SPA_AUDIO_CHANNEL_FR]);
        b.prop_bool(SPA_PROP_MUTE, true);
    });
    object.update_volume_bytes(pod);
    assert!(object.has_volume());
    assert!(object.muted());
    assert_eq!(object.volume(), 1.0);
    assert_eq!(object.channel_volumes(), vec![0.5, 1.0]);
    assert_eq!(object.channels(), vec!["FL".to_owned(), "FR".to_owned()]);
    object.set_channel_volume(-1, 0.5);
    object.set_channel_volume(2, 0.5);
    unsafe { object.update_volume(ptr::null()) };
    assert_eq!(object.volume(), 1.0);

    let items = [
        spa_dict_item { key: c"node.name".as_ptr(), value: c"test".as_ptr() },
        spa_dict_item { key: c"node.description".as_ptr(), value: c"Test speaker".as_ptr() },
    ];
    let dict = spa_dict { flags: 0, n_items: 2, items: items.as_ptr() };
    unsafe { object.update_properties_dict(&dict) };
    assert_eq!(object.description(), "Test speaker");
    assert_eq!(object.display_name(), "Test speaker");
    assert_eq!(object.card_index(), INVALID_ID);
}

#[test]
fn parse_profiles_and_routes() {
    let card = AudioObject::new(None, 99, Kind::Card);
    let mut builder = PodBuilder::new();
    let profile = builder.build_object(SPA_TYPE_OBJECT_PARAM_PROFILE, SPA_PARAM_ENUM_PROFILE, |b| {
        b.prop_int(SPA_PARAM_PROFILE_INDEX, 7);
        prop_str(b, SPA_PARAM_PROFILE_NAME, "stereo");
        prop_str(b, SPA_PARAM_PROFILE_DESCRIPTION, "Stereo");
        b.prop_id(SPA_PARAM_PROFILE_AVAILABLE, SPA_PARAM_AVAILABILITY_YES);
    });
    card.update_profile_bytes(profile, false);
    card.update_profile_bytes(profile, false);
    card.update_profile_bytes(profile, true);
    assert_eq!(card.profiles().len(), 1);
    assert_eq!(card.active_profile_index(), 0);
    assert_eq!(card.profiles()[0].availability, Availability::Available);

    let route = builder.build_object(SPA_TYPE_OBJECT_PARAM_ROUTE, SPA_PARAM_ENUM_ROUTE, |b| {
        b.prop_int(SPA_PARAM_ROUTE_INDEX, 9);
        b.prop_int(SPA_PARAM_ROUTE_DEVICE, 3);
        b.prop_id(SPA_PARAM_ROUTE_DIRECTION, SPA_DIRECTION_OUTPUT);
        prop_str(b, SPA_PARAM_ROUTE_NAME, "headphones");
        b.prop_array_i32(SPA_PARAM_ROUTE_DEVICES, &[3]);
        b.prop_array_i32(SPA_PARAM_ROUTE_PROFILES, &[7]);
        b.prop_id(SPA_PARAM_ROUTE_AVAILABLE, SPA_PARAM_AVAILABILITY_NO);
    });
    card.update_route_bytes(route, false);
    card.update_route_bytes(route, true);
    assert_eq!(card.routes().len(), 1);
    assert_eq!(card.active_routes().get(&3).copied(), Some(9));
    assert_eq!(card.routes()[0].availability, Availability::Unavailable);
}

// --- Live PipeWire + WirePlumber tests ---

#[test]
fn discovery_and_models() {
    let Some(suite) = AudioSuite::start() else { return };
    let sinks = AudioModel::new(Kind::Sink, suite.backend.clone());
    let sources = AudioModel::new(Kind::Source, suite.backend.clone());
    assert_eq!(sinks.count(), 2);
    assert_eq!(sources.count(), 1);
    assert_eq!(sources.objects()[0].name(), "test-input");
    assert!(Rc::ptr_eq(&sinks.default_node().unwrap(), &suite.backend.default_node(Kind::Sink).unwrap()));
}

#[test]
fn volume_and_mute() {
    let Some(suite) = AudioSuite::start() else { return };
    let sink = suite.find("test-output-a").unwrap();
    assert!(suite.until(Duration::from_secs(5), || sink.volume_writable()));
    sink.set_volume(0.42);
    assert!(suite.until(Duration::from_secs(5), || near(sink.volume(), 0.42)));
    sink.set_muted(true);
    assert!(suite.until(Duration::from_secs(5), || sink.muted()));
    sink.set_muted(false);
    assert!(suite.until(Duration::from_secs(5), || !sink.muted()));
    sink.set_channel_volumes(&[0.25, 0.5]);
    assert!(suite.until(Duration::from_secs(5), || near(sink.channel_volumes()[0], 0.25)));
    sink.set_volume(1.0);
    assert!(suite.until(Duration::from_secs(5), || near(sink.volume(), 1.0)));
    assert!(near(sink.channel_volumes()[0], 0.5));
    sink.set_volume(f64::NAN);
    sink.set_channel_volumes(&[0.1]);
    sink.set_channel_volume(-1, 0.0);
    run_for(&suite.loop_, Duration::from_millis(30));
    assert!(near(sink.volume(), 1.0));
    sink.set_volume(-1.0);
    assert!(suite.until(Duration::from_secs(5), || sink.volume() == 0.0));
    sink.set_volume(5.0);
    assert!(suite.until(Duration::from_secs(5), || near(sink.volume(), 1.5)));
    sink.set_volume(0.5);
    assert!(suite.until(Duration::from_secs(5), || near(sink.volume(), 0.5)));

    let source = suite.find("test-input").unwrap();
    assert!(suite.until(Duration::from_secs(5), || source.volume_writable()));
    source.set_muted(true);
    assert!(suite.until(Duration::from_secs(5), || source.muted()));
    source.set_muted(false);
    assert!(suite.until(Duration::from_secs(5), || !source.muted()));
}

#[test]
fn external_changes() {
    let Some(suite) = AudioSuite::start() else { return };
    let sink = suite.find("test-output-a").unwrap();
    let status = Command::new(&suite.pw_cli_bin)
        .args([
            "set-param",
            &sink.index().to_string(),
            "Props",
            "{ channelVolumes: [ 0.064 0.064 ], mute: true }",
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .unwrap();
    assert_eq!(status.code(), Some(0));
    assert!(suite.until(Duration::from_secs(5), || near(sink.volume(), 0.4)));
    assert!(suite.until(Duration::from_secs(5), || sink.muted()));
    sink.set_muted(false);
    assert!(suite.until(Duration::from_secs(5), || !sink.muted()));
}

#[test]
fn default_devices() {
    let Some(suite) = AudioSuite::start() else { return };
    let first = suite.find("test-output-a").unwrap();
    let second = suite.find("test-output-b").unwrap();
    second.set_default(true);
    assert!(suite.until(Duration::from_secs(5), || {
        suite.backend.default_node(Kind::Sink).is_some_and(|n| Rc::ptr_eq(&n, &second))
    }));
    assert!(second.is_default());
    assert!(!first.is_default());
    first.set_default(true);
    assert!(suite.until(Duration::from_secs(5), || {
        suite.backend.default_node(Kind::Sink).is_some_and(|n| Rc::ptr_eq(&n, &first))
    }));
    suite.find("test-input").unwrap().set_default(true);
    assert!(suite.until(Duration::from_secs(5), || {
        suite.backend.default_node(Kind::Source).is_some_and(|n| n.name() == "test-input")
    }));
}

#[test]
fn hotplug() {
    let Some(suite) = AudioSuite::start() else { return };
    let sinks = AudioModel::new(Kind::Sink, suite.backend.clone());
    let items = [
        spa_dict_item { key: c"factory.name".as_ptr(), value: c"support.null-audio-sink".as_ptr() },
        spa_dict_item { key: PW_KEY_NODE_NAME.as_ptr(), value: c"hotplug-output".as_ptr() },
        spa_dict_item { key: PW_KEY_MEDIA_CLASS.as_ptr(), value: c"Audio/Sink".as_ptr() },
        spa_dict_item { key: c"audio.position".as_ptr(), value: c"[ FL FR ]".as_ptr() },
    ];
    let dict = spa_dict { flags: 0, n_items: items.len() as u32, items: items.as_ptr() };
    let proxy = unsafe {
        pw_core_create_object(
            suite.backend.core(),
            c"adapter".as_ptr(),
            PW_TYPE_INTERFACE_Node.as_ptr(),
            PW_VERSION_NODE,
            &dict,
            0,
        )
    }
    .cast::<pw_proxy>();
    assert!(!proxy.is_null());
    assert!(suite.until(Duration::from_secs(5), || sinks.count() == 3));
    let device = Rc::downgrade(&suite.find("hotplug-output").unwrap());
    device.upgrade().unwrap().set_default(true);
    assert!(suite.until(Duration::from_secs(5), || {
        suite.backend.default_node(Kind::Sink).is_some_and(|n| n.name() == "hotplug-output")
    }));
    unsafe { pw_proxy_destroy(proxy) };
    assert!(suite.until(Duration::from_secs(5), || sinks.count() == 2));
    assert!(suite.until(Duration::from_secs(5), || device.strong_count() == 0));
    assert!(suite.until(Duration::from_secs(5), || suite.backend.default_node(Kind::Sink).is_some()));
}

#[test]
fn hardware_routes() {
    let Some(suite) = AudioSuite::start() else { return };
    let mut device = FakeAudioDevice::new();
    assert!(device.export_to(suite.backend.core()));
    assert!(suite.until(Duration::from_secs(5), || suite.find("test-card").is_some()));
    let card = suite.find("test-card").unwrap();
    assert!(suite.until(Duration::from_secs(5), || card.profiles().len() == 2));
    assert!(suite.until(Duration::from_secs(5), || card.active_profile_index() >= 0));
    card.set_active_profile_index(1);
    assert!(suite.until(Duration::from_secs(5), || device.inner.profile == 8));
    assert!(suite.until(Duration::from_secs(5), || card.active_profile_index() == 1));
    assert!(device.inner.saved);

    let card_id = CString::new(card.index().to_string()).unwrap();
    let items = [
        spa_dict_item { key: c"factory.name".as_ptr(), value: c"support.null-audio-sink".as_ptr() },
        spa_dict_item { key: PW_KEY_NODE_NAME.as_ptr(), value: c"test-card-output".as_ptr() },
        spa_dict_item { key: PW_KEY_MEDIA_CLASS.as_ptr(), value: c"Audio/Sink".as_ptr() },
        spa_dict_item { key: PW_KEY_DEVICE_ID.as_ptr(), value: card_id.as_ptr() },
        spa_dict_item { key: c"card.profile.device".as_ptr(), value: c"3".as_ptr() },
        spa_dict_item { key: c"audio.position".as_ptr(), value: c"[ FL FR ]".as_ptr() },
    ];
    let dict = spa_dict { flags: 0, n_items: items.len() as u32, items: items.as_ptr() };
    let proxy = unsafe {
        pw_core_create_object(
            suite.backend.core(),
            c"adapter".as_ptr(),
            PW_TYPE_INTERFACE_Node.as_ptr(),
            PW_VERSION_NODE,
            &dict,
            0,
        )
    }
    .cast::<pw_proxy>();
    assert!(!proxy.is_null());
    assert!(suite.until(Duration::from_secs(5), || suite.find("test-card-output").is_some()));
    let sink = suite.find("test-card-output").unwrap();
    assert!(suite.until(Duration::from_secs(5), || sink.volume_writable()));
    assert!(suite.until(Duration::from_secs(5), || sink.ports().len() == 2));
    sink.set_active_port_index(1);
    assert!(suite.until(Duration::from_secs(5), || device.inner.route == 10));
    assert!(suite.until(Duration::from_secs(5), || sink.active_port_index() == 1));
    assert_eq!(sink.display_name(), "Headphones");
    sink.set_channel_volumes(&[0.5, 0.5]);
    assert!(suite.until(Duration::from_secs(5), || device.inner.volumes == [0.125, 0.125]));
    assert!(suite.until(Duration::from_secs(5), || near(sink.volume(), 0.5)));
    assert!(device.inner.saved);
    sink.set_volume(0.25);
    assert!(suite.until(Duration::from_secs(5), || device.inner.volumes[0] == 0.015625));
    assert!(suite.until(Duration::from_secs(5), || near(sink.volume(), 0.25)));
    sink.set_muted(true);
    assert!(suite.until(Duration::from_secs(5), || device.inner.muted));
    assert!(suite.until(Duration::from_secs(5), || sink.muted()));
    let writes = device.inner.writes;
    sink.set_active_port_index(-1);
    card.set_active_profile_index(999);
    run_for(&suite.loop_, Duration::from_millis(30));
    assert_eq!(device.inner.writes, writes);

    device.inner.volumes = [0.064, 0.064];
    device.inner.muted = false;
    device.inner.notify();
    assert!(suite.until(Duration::from_secs(5), || near(sink.volume(), 0.4)));
    assert!(suite.until(Duration::from_secs(5), || !sink.muted()));
    unsafe { pw_proxy_destroy(proxy) };
    assert!(suite.until(Duration::from_secs(5), || suite.find("test-card-output").is_none()));
}

#[test]
fn stream_routing() {
    let Some(suite) = AudioSuite::start() else { return };
    let first = suite.find("test-output-a").unwrap();
    let second = suite.find("test-output-b").unwrap();
    let playback = TestStream::new(suite.backend.core(), "test-playback", &first.property("object.serial"), false, 0.0)
        .unwrap();
    assert!(suite.until(Duration::from_secs(5), || playback.streaming()));
    assert!(suite.until(Duration::from_secs(5), || suite.find("test-playback").is_some()));
    let stream = suite.find("test-playback").unwrap();
    assert_eq!(stream.kind(), Kind::Playback);
    assert!(suite.until(Duration::from_secs(5), || stream.device_index() == first.index()));
    assert!(suite.until(Duration::from_secs(5), || stream.volume_writable()));
    stream.set_volume(0.25);
    assert!(suite.until(Duration::from_secs(5), || near(stream.volume(), 0.25)));
    stream.set_muted(true);
    assert!(suite.until(Duration::from_secs(5), || stream.muted()));
    stream.set_device_index(second.index());
    assert!(suite.until(Duration::from_secs(5), || stream.device_index() == second.index()));
    stream.set_device_index(suite.find("test-input").unwrap().index());
    run_for(&suite.loop_, Duration::from_millis(30));
    assert_eq!(stream.device_index(), second.index());
    first.switch_streams();
    assert!(suite.until(Duration::from_secs(5), || stream.device_index() == first.index()));

    let input = suite.find("test-input").unwrap();
    input.set_default(true);
    assert!(suite.until(Duration::from_secs(5), || {
        suite.backend.default_node(Kind::Source).is_some_and(|n| Rc::ptr_eq(&n, &input))
    }));
    let recording =
        TestStream::new(suite.backend.core(), "test-recording", &input.property("object.serial"), true, 0.0).unwrap();
    assert!(suite.until(Duration::from_secs(5), || recording.streaming()));
    assert!(suite.until(Duration::from_secs(5), || suite.find("test-recording").is_some()));
    assert_eq!(suite.find("test-recording").unwrap().kind(), Kind::Capture);
    assert!(suite.until(Duration::from_secs(5), || {
        suite.find("test-recording").unwrap().device_index() == input.index()
    }));

    let items = [
        spa_dict_item { key: c"factory.name".as_ptr(), value: c"audiotestsrc".as_ptr() },
        spa_dict_item { key: PW_KEY_NODE_NAME.as_ptr(), value: c"second-input".as_ptr() },
        spa_dict_item { key: PW_KEY_MEDIA_CLASS.as_ptr(), value: c"Audio/Source".as_ptr() },
        spa_dict_item { key: c"audio.position".as_ptr(), value: c"[ FL FR ]".as_ptr() },
    ];
    let dict = spa_dict { flags: 0, n_items: items.len() as u32, items: items.as_ptr() };
    let proxy = unsafe {
        pw_core_create_object(
            suite.backend.core(),
            c"adapter".as_ptr(),
            PW_TYPE_INTERFACE_Node.as_ptr(),
            PW_VERSION_NODE,
            &dict,
            0,
        )
    }
    .cast::<pw_proxy>();
    assert!(!proxy.is_null());
    assert!(suite.until(Duration::from_secs(5), || suite.find("second-input").is_some()));
    let second_in = suite.find("second-input").unwrap();
    second_in.set_default(true);
    assert!(suite.until(Duration::from_secs(5), || {
        suite.backend.default_node(Kind::Source).is_some_and(|n| Rc::ptr_eq(&n, &second_in))
    }));
    suite.find("test-recording").unwrap().set_device_index(second_in.index());
    assert!(suite.until(Duration::from_secs(5), || {
        suite.find("test-recording").unwrap().device_index() == second_in.index()
    }));
    suite.find("test-recording").unwrap().set_device_index(input.index());
    assert!(suite.until(Duration::from_secs(5), || {
        suite.find("test-recording").unwrap().device_index() == input.index()
    }));
    unsafe { pw_proxy_destroy(proxy) };
    assert!(suite.until(Duration::from_secs(5), || suite.find("second-input").is_none()));
    assert!(suite.until(Duration::from_secs(5), || {
        suite.backend.default_node(Kind::Source).is_some_and(|n| n.name() == "test-input")
    }));
}

#[test]
fn monitor() {
    let Some(suite) = AudioSuite::start() else { return };
    let sink = suite.find("test-output-a").unwrap();
    sink.set_volume(1.0);
    assert!(suite.until(Duration::from_secs(5), || near(sink.volume(), 1.0)));
    let monitor = VolumeMonitor::new(suite.backend.clone());
    monitor.set_target(Some(sink.clone()));
    let peak = Rc::new(Cell::new(0.0f64));
    let peak_ref = peak.clone();
    let mon_weak = Rc::downgrade(&monitor);
    let _sub = monitor.volume_changed.connect(move |_| {
        if let Some(m) = mon_weak.upgrade() {
            peak_ref.set(peak_ref.get().max(m.volume()));
        }
    });
    let _tone =
        TestStream::new(suite.backend.core(), "test-tone", &sink.property("object.serial"), false, 0.5).unwrap();
    assert!(suite.until(Duration::from_secs(2), || monitor.is_available()));
    assert!(suite.until(Duration::from_secs(2), || peak.get() > 0.01));
    monitor.set_target(None);
    assert_eq!(monitor.volume(), 0.0);
    assert!(!monitor.is_available());
}

#[test]
fn reconnect() {
    let Some(mut suite) = AudioSuite::start() else { return };
    let sinks = AudioModel::new(Kind::Sink, suite.backend.clone());
    let previous = Rc::downgrade(&suite.find("test-output-a").unwrap());
    let monitor = VolumeMonitor::new(suite.backend.clone());
    monitor.set_target(previous.upgrade());
    suite.stop_servers();
    assert!(suite.until(Duration::from_secs(5), || !suite.backend.is_connected()));
    assert_eq!(sinks.count(), 0);
    assert!(suite.backend.default_node(Kind::Sink).is_none());
    assert!(suite.until(Duration::from_secs(5), || previous.strong_count() == 0));
    assert!(monitor.target().is_none());
    suite.start_servers();
    assert!(suite.until(Duration::from_secs(10), || suite.backend.is_connected()));
    assert!(suite.until(Duration::from_secs(10), || sinks.count() == 2));
    assert!(suite.until(Duration::from_secs(10), || suite.backend.default_node(Kind::Sink).is_some()));
    suite.activate_devices();
    let sink = suite.find("test-output-a").unwrap();
    assert!(suite.until(Duration::from_secs(5), || sink.volume_writable()));
    sink.set_volume(0.3);
    assert!(suite.until(Duration::from_secs(5), || near(sink.volume(), 0.3)));
}

#[test]
fn last_backend_comes_and_goes() {
    let Some(mut suite) = AudioSuite::start() else { return };
    suite.drivers.clear();
    let mut backend = Backend::shared();
    drop(std::mem::replace(&mut suite.backend, backend));
    for _ in 0..5 {
        backend = Backend::shared();
        assert!(wait_for_at_most(&suite.loop_, Duration::from_secs(10), &mut || {
            backend.is_connected() && backend.objects().into_iter().any(|o| o.name() == "test-output-a")
        }));
        drop(backend);
    }
    backend = Backend::shared();
    assert!(wait_for_at_most(&suite.loop_, Duration::from_secs(10), &mut || {
        backend.is_connected() && backend.objects().into_iter().any(|o| o.name() == "test-output-a")
    }));
    suite.backend = backend;
}
