// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Screen casts from start to finish: the portal program against a
//! compositor of the test's own, which offers the capture protocols the way
//! the real one does and paints into shared memory; a PipeWire daemon the
//! test starts; a stand-in for danphe-services' permission prompt; and a
//! PipeWire consumer the test links to the portal's stream, as an
//! application's would be.
//!
//! Without pipewire, pw-link or dbus-daemon the tests say so and pass. No
//! GPU is at hand, so the buffers are shared memory; DMA-BUFs are checked
//! against a live session.
//!
//! PORTAL_UNDER_TEST names another build of the portal to run instead.
//!
//!   cargo test --test screencast [filter]

use std::collections::BTreeMap;
use std::fs;
use std::io::{BufRead, BufReader};
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use danphe_portal::ffi::pipewire::{pw_buffer, pw_properties, pw_stream, pw_stream_events};
use danphe_portal::ffi::spa::*;
use futures_lite::StreamExt;
use libc::{c_char, c_int, c_void};
use wayland_server::backend::{ClientData, ClientId, DisconnectReason};
use wayland_server::protocol::wl_buffer::{self, WlBuffer};
use wayland_server::protocol::wl_output::{self, WlOutput};
use wayland_server::protocol::wl_shm::{self, WlShm};
use wayland_server::protocol::wl_shm_pool::{self, WlShmPool};
use wayland_server::{
    Client, DataInit, Dispatch, Display, DisplayHandle, GlobalDispatch, ListeningSocket, New, Resource, WEnum,
};
use zbus::message::Type as MessageType;
use zbus::zvariant::{ObjectPath, OwnedValue, Value};
use zbus::{Connection, MatchRule, Message, MessageStream, connection, interface};

#[allow(clippy::all)]
mod protocols {
    include!(concat!(env!("OUT_DIR"), "/server_protocols.rs"));
}

use protocols::ext_foreign_toplevel_list_v1::ext_foreign_toplevel_handle_v1::{self, ExtForeignToplevelHandleV1};
use protocols::ext_foreign_toplevel_list_v1::ext_foreign_toplevel_list_v1::{self, ExtForeignToplevelListV1};
use protocols::ext_image_capture_source_v1::ext_foreign_toplevel_image_capture_source_manager_v1::{
    self as toplevel_sources, ExtForeignToplevelImageCaptureSourceManagerV1,
};
use protocols::ext_image_capture_source_v1::ext_image_capture_source_v1::{self, ExtImageCaptureSourceV1};
use protocols::ext_image_capture_source_v1::ext_output_image_capture_source_manager_v1::{
    self as output_sources, ExtOutputImageCaptureSourceManagerV1,
};
use protocols::ext_image_copy_capture_v1::ext_image_copy_capture_frame_v1::{self, ExtImageCopyCaptureFrameV1};
use protocols::ext_image_copy_capture_v1::ext_image_copy_capture_manager_v1::{
    self, ExtImageCopyCaptureManagerV1, Options as CaptureOptions,
};
use protocols::ext_image_copy_capture_v1::ext_image_copy_capture_session_v1::{self, ExtImageCopyCaptureSessionV1};
use protocols::linux_dmabuf_v1::zwp_linux_dmabuf_v1::{self, ZwpLinuxDmabufV1};
use protocols::xdg_output_unstable_v1::zxdg_output_manager_v1::{self, ZxdgOutputManagerV1};
use protocols::xdg_output_unstable_v1::zxdg_output_v1::{self, ZxdgOutputV1};

const SERVICE: &str = "org.freedesktop.impl.portal.desktop.danphe";
const PATH: &str = "/org/freedesktop/portal/desktop";
const SCREEN_CAST: &str = "org.freedesktop.impl.portal.ScreenCast";
const SESSION_INTERFACE: &str = "org.freedesktop.impl.portal.Session";
const REQUEST: &str = "/org/freedesktop/portal/desktop/request/test/";
const SESSION: &str = "/org/freedesktop/portal/desktop/session/test/";
const OUTPUT: &str = "TEST-1";
const WINDOW: &str = "danphe-7";
const SIZE: (i32, i32) = (64, 48);
// What the compositor paints, a pixel of ARGB8888 with the frame's number in blue.
const PAINT: u32 = 0xff12_3400;

type Options = BTreeMap<String, Value<'static>>;
type Results = BTreeMap<String, OwnedValue>;

fn block<T>(future: impl std::future::Future<Output = T>) -> T {
    async_io::block_on(future)
}

fn wait_until(timeout: Duration, mut condition: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        if condition() {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn path(text: &str) -> ObjectPath<'static> {
    ObjectPath::try_from(text.to_owned()).unwrap()
}

fn have(program: &str) -> bool {
    Command::new("sh")
        .args(["-c", &format!("command -v {program}")])
        .stdout(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

// The compositor.

#[derive(Default)]
struct Report {
    sessions: usize,
    paint_cursors: Vec<bool>,
    frames: usize,
    // Each capture's damage_buffer rectangles.
    damage: Vec<Vec<(i32, i32, i32, i32)>>,
    destroyed_sessions: usize,
    dmabuf_params: usize,
}

struct Pool {
    pixels: *mut u8,
    size: usize,
}

// SAFETY: the mapping is only touched from the compositor's thread.
unsafe impl Send for Pool {}
unsafe impl Sync for Pool {}

impl Drop for Pool {
    fn drop(&mut self) {
        // SAFETY: the mapping made in create_pool.
        unsafe { libc::munmap(self.pixels.cast(), self.size) };
    }
}

struct BufferData {
    pool: Arc<Pool>,
    offset: i32,
    width: i32,
    height: i32,
    stride: i32,
}

#[derive(Default)]
struct FrameData {
    buffer: Option<WlBuffer>,
    damage: Vec<(i32, i32, i32, i32)>,
}

struct Compositor {
    report: Arc<Mutex<Report>>,
    // Frames after which the capture sessions are told they stopped.
    stop_after: Option<usize>,
    // A DMA-BUF device and format offered for every capture.
    dmabuf: bool,
    pending: Vec<ExtImageCopyCaptureFrameV1>,
    sessions: Vec<ExtImageCopyCaptureSessionV1>,
}

struct ClientState;

impl ClientData for ClientState {
    fn initialized(&self, _: ClientId) {}
    fn disconnected(&self, _: ClientId, _: DisconnectReason) {}
}

impl Compositor {
    fn answer(&mut self) {
        for frame in std::mem::take(&mut self.pending) {
            let (buffer, damage) = {
                let data = frame.data::<Mutex<FrameData>>().unwrap();
                let mut data = data.lock().unwrap();
                (data.buffer.clone(), std::mem::take(&mut data.damage))
            };
            let mut report = self.report.lock().unwrap();
            let pixel = PAINT | (report.frames as u32 % 256);
            let painted = buffer.as_ref().and_then(|buffer| buffer.data::<BufferData>()).is_some_and(|data| {
                let fits = data.offset as usize + data.stride as usize * data.height as usize <= data.pool.size;
                if fits && (data.width, data.height) == SIZE {
                    for y in 0..data.height as usize {
                        for x in 0..data.width as usize {
                            // SAFETY: within the client's pool, checked above.
                            unsafe {
                                let at = data.pool.pixels.add(data.offset as usize + y * data.stride as usize + x * 4);
                                at.cast::<u32>().write_unaligned(pixel);
                            }
                        }
                    }
                }
                fits
            });
            if !painted {
                frame.failed(ext_image_copy_capture_frame_v1::FailureReason::BufferConstraints);
                continue;
            }
            report.damage.push(damage);
            frame.transform(wl_output::Transform::Normal);
            frame.damage(0, 0, SIZE.0, SIZE.1);
            frame.presentation_time(0, 1, report.frames as u32);
            frame.ready();
            report.frames += 1;
            if self.stop_after == Some(report.frames) {
                for session in &self.sessions {
                    session.stopped();
                }
            }
        }
    }
}

struct CompositorRun {
    socket: PathBuf,
    report: Arc<Mutex<Report>>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl CompositorRun {
    fn start(folder: &Path, stop_after: Option<usize>, dmabuf: bool) -> CompositorRun {
        let socket = folder.join("wayland-test");
        let listener = ListeningSocket::bind_absolute(socket.clone()).unwrap();
        let report = Arc::new(Mutex::new(Report::default()));
        let stop = Arc::new(AtomicBool::new(false));
        let (thread_report, thread_stop) = (report.clone(), stop.clone());
        let thread = std::thread::spawn(move || {
            let mut display = Display::<Compositor>::new().unwrap();
            let handle = display.handle();
            handle.create_global::<Compositor, WlShm, ()>(1, ());
            handle.create_global::<Compositor, WlOutput, ()>(4, ());
            handle.create_global::<Compositor, ZxdgOutputManagerV1, ()>(3, ());
            handle.create_global::<Compositor, ExtOutputImageCaptureSourceManagerV1, ()>(1, ());
            handle.create_global::<Compositor, ExtForeignToplevelImageCaptureSourceManagerV1, ()>(1, ());
            handle.create_global::<Compositor, ExtImageCopyCaptureManagerV1, ()>(1, ());
            handle.create_global::<Compositor, ExtForeignToplevelListV1, ()>(1, ());
            if dmabuf {
                handle.create_global::<Compositor, ZwpLinuxDmabufV1, ()>(4, ());
            }
            let mut state =
                Compositor { report: thread_report, stop_after, dmabuf, pending: Vec::new(), sessions: Vec::new() };
            let mut last_frame = Instant::now();
            while !thread_stop.load(Ordering::SeqCst) {
                let mut polls = [
                    libc::pollfd { fd: display.backend().poll_fd().as_raw_fd(), events: libc::POLLIN, revents: 0 },
                    libc::pollfd { fd: listener.as_raw_fd(), events: libc::POLLIN, revents: 0 },
                ];
                // SAFETY: two descriptors of ours.
                unsafe { libc::poll(polls.as_mut_ptr(), 2, 4) };
                if let Ok(Some(stream)) = listener.accept() {
                    let _ = display.handle().insert_client(stream, Arc::new(ClientState));
                }
                let _ = display.dispatch_clients(&mut state);
                // About sixty frames a second.
                if last_frame.elapsed() >= Duration::from_millis(16) && !state.pending.is_empty() {
                    last_frame = Instant::now();
                    state.answer();
                }
                let _ = display.flush_clients();
            }
        });
        CompositorRun { socket, report, stop, thread: Some(thread) }
    }

    fn report<T>(&self, read: impl FnOnce(&Report) -> T) -> T {
        read(&self.report.lock().unwrap())
    }
}

impl Drop for CompositorRun {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl GlobalDispatch<WlShm, ()> for Compositor {
    fn bind(_: &mut Self, _: &DisplayHandle, _: &Client, resource: New<WlShm>, _: &(), init: &mut DataInit<'_, Self>) {
        let shm = init.init(resource, ());
        shm.format(wl_shm::Format::Argb8888);
        shm.format(wl_shm::Format::Xrgb8888);
    }
}

impl Dispatch<WlShm, ()> for Compositor {
    fn request(
        _: &mut Self,
        _: &Client,
        _: &WlShm,
        request: wl_shm::Request,
        _: &(),
        _: &DisplayHandle,
        init: &mut DataInit<'_, Self>,
    ) {
        if let wl_shm::Request::CreatePool { id, fd, size } = request {
            // SAFETY: maps the client's memory, unmapped with the pool.
            let pixels = unsafe {
                libc::mmap(
                    std::ptr::null_mut(),
                    size as usize,
                    libc::PROT_READ | libc::PROT_WRITE,
                    libc::MAP_SHARED,
                    fd.as_raw_fd(),
                    0,
                )
            };
            assert_ne!(pixels, libc::MAP_FAILED);
            init.init(id, Arc::new(Pool { pixels: pixels.cast(), size: size as usize }));
        }
    }
}

impl Dispatch<WlShmPool, Arc<Pool>> for Compositor {
    fn request(
        _: &mut Self,
        _: &Client,
        _: &WlShmPool,
        request: wl_shm_pool::Request,
        pool: &Arc<Pool>,
        _: &DisplayHandle,
        init: &mut DataInit<'_, Self>,
    ) {
        if let wl_shm_pool::Request::CreateBuffer { id, offset, width, height, stride, format } = request {
            assert_eq!(format, WEnum::Value(wl_shm::Format::Argb8888));
            init.init(id, BufferData { pool: pool.clone(), offset, width, height, stride });
        }
    }
}

impl Dispatch<WlBuffer, BufferData> for Compositor {
    fn request(
        _: &mut Self,
        _: &Client,
        _: &WlBuffer,
        _: wl_buffer::Request,
        _: &BufferData,
        _: &DisplayHandle,
        _: &mut DataInit<'_, Self>,
    ) {
    }
}

impl GlobalDispatch<WlOutput, ()> for Compositor {
    fn bind(
        _: &mut Self,
        _: &DisplayHandle,
        _: &Client,
        resource: New<WlOutput>,
        _: &(),
        init: &mut DataInit<'_, Self>,
    ) {
        let output = init.init(resource, ());
        output.geometry(
            0,
            0,
            300,
            200,
            wl_output::Subpixel::Unknown,
            "".into(),
            "".into(),
            wl_output::Transform::Normal,
        );
        output.mode(wl_output::Mode::Current, SIZE.0, SIZE.1, 59_940);
        output.scale(1);
        output.name(OUTPUT.into());
        output.description("Test output".into());
        output.done();
    }
}

impl Dispatch<WlOutput, ()> for Compositor {
    fn request(
        _: &mut Self,
        _: &Client,
        _: &WlOutput,
        _: wl_output::Request,
        _: &(),
        _: &DisplayHandle,
        _: &mut DataInit<'_, Self>,
    ) {
    }
}

impl GlobalDispatch<ZxdgOutputManagerV1, ()> for Compositor {
    fn bind(
        _: &mut Self,
        _: &DisplayHandle,
        _: &Client,
        resource: New<ZxdgOutputManagerV1>,
        _: &(),
        init: &mut DataInit<'_, Self>,
    ) {
        init.init(resource, ());
    }
}

impl Dispatch<ZxdgOutputManagerV1, ()> for Compositor {
    fn request(
        _: &mut Self,
        _: &Client,
        _: &ZxdgOutputManagerV1,
        request: zxdg_output_manager_v1::Request,
        _: &(),
        _: &DisplayHandle,
        init: &mut DataInit<'_, Self>,
    ) {
        if let zxdg_output_manager_v1::Request::GetXdgOutput { id, output: wl_output } = request {
            let output = init.init(id, ());
            output.logical_position(100, 20);
            output.logical_size(32, 24);
            // Version 3 folds this into wl_output.done.
            if output.version() >= 3 {
                wl_output.done();
            } else {
                output.done();
            }
        }
    }
}

impl Dispatch<ZxdgOutputV1, ()> for Compositor {
    fn request(
        _: &mut Self,
        _: &Client,
        _: &ZxdgOutputV1,
        _: zxdg_output_v1::Request,
        _: &(),
        _: &DisplayHandle,
        _: &mut DataInit<'_, Self>,
    ) {
    }
}

impl GlobalDispatch<ExtForeignToplevelListV1, ()> for Compositor {
    fn bind(
        _: &mut Self,
        handle: &DisplayHandle,
        client: &Client,
        resource: New<ExtForeignToplevelListV1>,
        _: &(),
        init: &mut DataInit<'_, Self>,
    ) {
        let list = init.init(resource, ());
        let toplevel =
            client.create_resource::<ExtForeignToplevelHandleV1, (), Compositor>(handle, list.version(), ()).unwrap();
        list.toplevel(&toplevel);
        toplevel.title("A window".into());
        toplevel.app_id("org.example.Window".into());
        toplevel.identifier(WINDOW.into());
        toplevel.done();
    }
}

impl Dispatch<ExtForeignToplevelListV1, ()> for Compositor {
    fn request(
        _: &mut Self,
        _: &Client,
        _: &ExtForeignToplevelListV1,
        _: ext_foreign_toplevel_list_v1::Request,
        _: &(),
        _: &DisplayHandle,
        _: &mut DataInit<'_, Self>,
    ) {
    }
}

impl Dispatch<ExtForeignToplevelHandleV1, ()> for Compositor {
    fn request(
        _: &mut Self,
        _: &Client,
        _: &ExtForeignToplevelHandleV1,
        _: ext_foreign_toplevel_handle_v1::Request,
        _: &(),
        _: &DisplayHandle,
        _: &mut DataInit<'_, Self>,
    ) {
    }
}

macro_rules! plain_global {
    ($($interface:ty),*) => {
        $(impl GlobalDispatch<$interface, ()> for Compositor {
            fn bind(_: &mut Self, _: &DisplayHandle, _: &Client, resource: New<$interface>, _: &(), init: &mut DataInit<'_, Self>) {
                init.init(resource, ());
            }
        })*
    };
}

plain_global!(
    ExtOutputImageCaptureSourceManagerV1,
    ExtForeignToplevelImageCaptureSourceManagerV1,
    ExtImageCopyCaptureManagerV1,
    ZwpLinuxDmabufV1
);

impl Dispatch<ZwpLinuxDmabufV1, ()> for Compositor {
    fn request(
        state: &mut Self,
        _: &Client,
        _: &ZwpLinuxDmabufV1,
        request: zwp_linux_dmabuf_v1::Request,
        _: &(),
        _: &DisplayHandle,
        _: &mut DataInit<'_, Self>,
    ) {
        // Destroyed when the portal ends; nothing else is asked for.
        if matches!(request, zwp_linux_dmabuf_v1::Request::CreateParams { .. }) {
            state.report.lock().unwrap().dmabuf_params += 1;
        }
    }
}

impl Dispatch<ExtOutputImageCaptureSourceManagerV1, ()> for Compositor {
    fn request(
        _: &mut Self,
        _: &Client,
        _: &ExtOutputImageCaptureSourceManagerV1,
        request: output_sources::Request,
        _: &(),
        _: &DisplayHandle,
        init: &mut DataInit<'_, Self>,
    ) {
        if let output_sources::Request::CreateSource { source, .. } = request {
            init.init(source, ());
        }
    }
}

impl Dispatch<ExtForeignToplevelImageCaptureSourceManagerV1, ()> for Compositor {
    fn request(
        _: &mut Self,
        _: &Client,
        _: &ExtForeignToplevelImageCaptureSourceManagerV1,
        request: toplevel_sources::Request,
        _: &(),
        _: &DisplayHandle,
        init: &mut DataInit<'_, Self>,
    ) {
        if let toplevel_sources::Request::CreateSource { source, .. } = request {
            init.init(source, ());
        }
    }
}

impl Dispatch<ExtImageCaptureSourceV1, ()> for Compositor {
    fn request(
        _: &mut Self,
        _: &Client,
        _: &ExtImageCaptureSourceV1,
        _: ext_image_capture_source_v1::Request,
        _: &(),
        _: &DisplayHandle,
        _: &mut DataInit<'_, Self>,
    ) {
    }
}

impl Dispatch<ExtImageCopyCaptureManagerV1, ()> for Compositor {
    fn request(
        state: &mut Self,
        _: &Client,
        _: &ExtImageCopyCaptureManagerV1,
        request: ext_image_copy_capture_manager_v1::Request,
        _: &(),
        _: &DisplayHandle,
        init: &mut DataInit<'_, Self>,
    ) {
        if let ext_image_copy_capture_manager_v1::Request::CreateSession { session, options, .. } = request {
            let session = init.init(session, ());
            {
                let mut report = state.report.lock().unwrap();
                report.sessions += 1;
                report.paint_cursors.push(options == WEnum::Value(CaptureOptions::PaintCursors));
            }
            session.buffer_size(SIZE.0 as u32, SIZE.1 as u32);
            session.shm_format(wl_shm::Format::Argb8888);
            if state.dmabuf {
                // A render node this machine does not have.
                session.dmabuf_device(libc::makedev(226, 199).to_ne_bytes().to_vec());
                session.dmabuf_format(u32::from_le_bytes(*b"XR24"), 0u64.to_ne_bytes().to_vec());
            }
            session.done();
            state.sessions.push(session);
        }
    }
}

impl Dispatch<ExtImageCopyCaptureSessionV1, ()> for Compositor {
    fn request(
        state: &mut Self,
        _: &Client,
        session: &ExtImageCopyCaptureSessionV1,
        request: ext_image_copy_capture_session_v1::Request,
        _: &(),
        _: &DisplayHandle,
        init: &mut DataInit<'_, Self>,
    ) {
        match request {
            ext_image_copy_capture_session_v1::Request::CreateFrame { frame } => {
                init.init(frame, Mutex::new(FrameData::default()));
            }
            ext_image_copy_capture_session_v1::Request::Destroy => {
                state.sessions.retain(|known| known != session);
                state.report.lock().unwrap().destroyed_sessions += 1;
            }
            #[allow(unreachable_patterns)]
            _ => {}
        }
    }
}

impl Dispatch<ExtImageCopyCaptureFrameV1, Mutex<FrameData>> for Compositor {
    fn request(
        state: &mut Self,
        _: &Client,
        frame: &ExtImageCopyCaptureFrameV1,
        request: ext_image_copy_capture_frame_v1::Request,
        data: &Mutex<FrameData>,
        _: &DisplayHandle,
        _: &mut DataInit<'_, Self>,
    ) {
        match request {
            ext_image_copy_capture_frame_v1::Request::AttachBuffer { buffer } => {
                data.lock().unwrap().buffer = Some(buffer)
            }
            ext_image_copy_capture_frame_v1::Request::DamageBuffer { x, y, width, height } => {
                data.lock().unwrap().damage.push((x, y, width, height))
            }
            ext_image_copy_capture_frame_v1::Request::Capture => state.pending.push(frame.clone()),
            ext_image_copy_capture_frame_v1::Request::Destroy => state.pending.retain(|known| known != frame),
            #[allow(unreachable_patterns)]
            _ => {}
        }
    }
}

// PipeWire: the daemon, and a consumer an application would be.

struct PipeWire {
    child: Child,
}

impl PipeWire {
    fn start() -> PipeWire {
        let child = Command::new("pipewire").stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap();
        let socket = Path::new(&std::env::var("XDG_RUNTIME_DIR").unwrap()).join("pipewire-0");
        assert!(wait_until(Duration::from_secs(5), || socket.exists()), "pipewire did not start");
        PipeWire { child }
    }
}

impl Drop for PipeWire {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[repr(C)]
struct pw_thread_loop {
    _private: [u8; 0],
}
#[repr(C)]
struct pw_loop {
    _private: [u8; 0],
}

#[link(name = "pipewire-0.3")]
unsafe extern "C" {
    fn pw_init(argc: *mut c_int, argv: *mut *mut *mut c_char);
    fn pw_thread_loop_new(name: *const c_char, properties: *const c_void) -> *mut pw_thread_loop;
    fn pw_thread_loop_get_loop(thread_loop: *mut pw_thread_loop) -> *mut pw_loop;
    fn pw_thread_loop_lock(thread_loop: *mut pw_thread_loop);
    fn pw_thread_loop_unlock(thread_loop: *mut pw_thread_loop);
    fn pw_thread_loop_start(thread_loop: *mut pw_thread_loop) -> c_int;
    fn pw_thread_loop_stop(thread_loop: *mut pw_thread_loop);
    fn pw_thread_loop_destroy(thread_loop: *mut pw_thread_loop);
    fn pw_properties_new(key: *const c_char, ...) -> *mut pw_properties;
    fn pw_stream_new_simple(
        main_loop: *mut pw_loop,
        name: *const c_char,
        properties: *mut pw_properties,
        events: *const pw_stream_events,
        data: *mut c_void,
    ) -> *mut pw_stream;
    fn pw_stream_connect(
        stream: *mut pw_stream,
        direction: c_int,
        target_id: u32,
        flags: c_int,
        params: *mut *const spa_pod,
        param_count: u32,
    ) -> c_int;
    fn pw_stream_destroy(stream: *mut pw_stream);
    fn pw_stream_dequeue_buffer(stream: *mut pw_stream) -> *mut pw_buffer;
    fn pw_stream_queue_buffer(stream: *mut pw_stream, buffer: *mut pw_buffer) -> c_int;
}

#[derive(Default)]
struct Seen {
    format: Option<VideoInfoRaw>,
    frames: usize,
    pixels: Vec<u32>,
    sizes: Vec<u32>,
    sequences: Vec<u64>,
    damage: Vec<(i32, i32, u32, u32)>,
    states: Vec<c_int>,
    kinds: Vec<u32>,
}

struct Consumer {
    thread_loop: *mut pw_thread_loop,
    stream: *mut pw_stream,
    seen: Arc<Mutex<Seen>>,
    _data: Box<Arc<Mutex<Seen>>>,
}

unsafe extern "C" fn consumer_state(data: *mut c_void, _: c_int, state: c_int, _: *const c_char) {
    let seen = unsafe { &*(data as *const Arc<Mutex<Seen>>) };
    seen.lock().unwrap().states.push(state);
}

unsafe extern "C" fn consumer_param(data: *mut c_void, id: u32, param: *const spa_pod) {
    if id != SPA_PARAM_FORMAT || param.is_null() {
        return;
    }
    let seen = unsafe { &*(data as *const Arc<Mutex<Seen>>) };
    let mut info = VideoInfoRaw::default();
    if format_video_raw_parse(unsafe { pod_bytes(param) }, &mut info) >= 0 {
        seen.lock().unwrap().format = Some(info);
    }
}

static mut CONSUMER_STREAM: *mut pw_stream = std::ptr::null_mut();

unsafe extern "C" fn consumer_process(data: *mut c_void) {
    let seen = unsafe { &*(data as *const Arc<Mutex<Seen>>) };
    // SAFETY: the one consumer's stream, set before it connects.
    let stream = unsafe { CONSUMER_STREAM };
    unsafe {
        let buffer = pw_stream_dequeue_buffer(stream);
        if buffer.is_null() {
            return;
        }
        let spa = (*buffer).buffer;
        let data = &*(*spa).datas;
        let mut seen = seen.lock().unwrap();
        seen.frames += 1;
        if !data.data.is_null() {
            seen.pixels.push((data.data as *const u32).read_unaligned());
        }
        seen.sizes.push((*data.chunk).size);
        seen.kinds.push(data.kind);
        let header = find_meta_data(spa, SPA_META_HEADER, size_of::<spa_meta_header>()) as *const spa_meta_header;
        if !header.is_null() {
            seen.sequences.push((*header).seq);
        }
        let meta = find_meta(spa, SPA_META_VIDEO_DAMAGE);
        if !meta.is_null() && (*meta).size as usize >= size_of::<spa_meta_region>() {
            let region = &(*((*meta).data as *const spa_meta_region)).region;
            seen.damage.push((region.position.x, region.position.y, region.size.width, region.size.height));
        }
        drop(seen);
        pw_stream_queue_buffer(stream, buffer);
    }
}

static CONSUMER_EVENTS: pw_stream_events = pw_stream_events {
    version: 2,
    destroy: None,
    state_changed: Some(consumer_state),
    control_info: None,
    io_changed: None,
    param_changed: Some(consumer_param),
    add_buffer: None,
    remove_buffer: None,
    process: Some(consumer_process),
    drained: None,
    command: None,
    trigger_done: None,
};

impl Consumer {
    // A video input stream, as an application reading a screen cast makes one.
    fn connect() -> Consumer {
        let seen = Arc::new(Mutex::new(Seen::default()));
        let data = Box::new(seen.clone());
        // SAFETY: PipeWire's set-up; the stream and loop are destroyed in Drop.
        unsafe {
            pw_init(std::ptr::null_mut(), std::ptr::null_mut());
            let thread_loop = pw_thread_loop_new(c"test-consumer".as_ptr(), std::ptr::null());
            let properties = pw_properties_new(
                c"media.type".as_ptr(),
                c"Video".as_ptr(),
                c"media.category".as_ptr(),
                c"Capture".as_ptr(),
                c"media.role".as_ptr(),
                c"Screen".as_ptr(),
                c"node.name".as_ptr(),
                c"test-consumer".as_ptr(),
                std::ptr::null::<c_char>(),
            );
            pw_thread_loop_lock(thread_loop);
            let stream = pw_stream_new_simple(
                pw_thread_loop_get_loop(thread_loop),
                c"test-consumer".as_ptr(),
                properties,
                &CONSUMER_EVENTS,
                &*data as *const Arc<Mutex<Seen>> as *mut c_void,
            );
            CONSUMER_STREAM = stream;
            let mut b = PodBuilder::new();
            b.push_object(SPA_TYPE_OBJECT_FORMAT, SPA_PARAM_ENUM_FORMAT);
            b.add_id(SPA_FORMAT_MEDIA_TYPE, SPA_MEDIA_TYPE_VIDEO);
            b.add_id(SPA_FORMAT_MEDIA_SUBTYPE, SPA_MEDIA_SUBTYPE_RAW);
            b.add_choice_ids(
                SPA_FORMAT_VIDEO_FORMAT,
                SPA_CHOICE_ENUM,
                &[SPA_VIDEO_FORMAT_BGRX, SPA_VIDEO_FORMAT_BGRX, SPA_VIDEO_FORMAT_BGRA],
            );
            b.prop(SPA_FORMAT_VIDEO_SIZE, 0);
            b.push_choice(SPA_CHOICE_RANGE, 0);
            b.rectangle(320, 240);
            b.rectangle(1, 1);
            b.rectangle(8192, 8192);
            b.pop();
            b.add_choice_fractions(SPA_FORMAT_VIDEO_FRAMERATE, SPA_CHOICE_RANGE, &[(0, 1), (0, 1), (240, 1)]);
            let at = b.pop();
            let mut params = [b.pod(at).as_ptr().cast::<spa_pod>()];
            // AUTOCONNECT and MAP_BUFFERS; linked by hand below, there being
            // no session manager.
            let result = pw_stream_connect(stream, 0, u32::MAX, 1 | 4, params.as_mut_ptr(), 1);
            assert!(result >= 0, "the consumer cannot connect: {result}");
            assert!(pw_thread_loop_start(thread_loop) >= 0);
            pw_thread_loop_unlock(thread_loop);
            Consumer { thread_loop, stream, seen, _data: data }
        }
    }

    fn seen<T>(&self, read: impl FnOnce(&Seen) -> T) -> T {
        read(&self.seen.lock().unwrap())
    }
}

impl Drop for Consumer {
    fn drop(&mut self) {
        // SAFETY: what connect() made, gone in reverse.
        unsafe {
            pw_thread_loop_lock(self.thread_loop);
            pw_stream_destroy(self.stream);
            CONSUMER_STREAM = std::ptr::null_mut();
            pw_thread_loop_unlock(self.thread_loop);
            pw_thread_loop_stop(self.thread_loop);
            pw_thread_loop_destroy(self.thread_loop);
        }
    }
}

// The ports a node has, as pw-link lists them.
fn ports(direction: &str, node: &str) -> Vec<String> {
    let output = Command::new("pw-link").arg(direction).output().unwrap();
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(str::trim)
        .filter(|port| port.starts_with(&format!("{node}:")))
        .map(str::to_owned)
        .collect()
}

// What a session manager does: the portal's stream to the consumer.
fn link_to_consumer() {
    let mut pair = (Vec::new(), Vec::new());
    assert!(wait_until(Duration::from_secs(5), || {
        pair = (ports("-o", "danphe-screencast"), ports("-i", "test-consumer"));
        !pair.0.is_empty() && !pair.1.is_empty()
    }));
    let status = Command::new("pw-link").arg(&pair.0[0]).arg(&pair.1[0]).status().unwrap();
    assert!(status.success());
}

// The bus, the permission prompt, and the portal.

struct Daemon {
    child: Child,
    address: String,
}

impl Daemon {
    fn start(folder: &Path) -> Daemon {
        let config = folder.join("bus.conf");
        fs::write(
            &config,
            format!(
                "<!DOCTYPE busconfig PUBLIC \"-//freedesktop//DTD D-Bus Bus Configuration 1.0//EN\" \
                 \"http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd\">\n<busconfig>\n<type>session</type>\n\
                 <listen>unix:path={}</listen>\n<auth>EXTERNAL</auth>\n<policy context=\"default\">\n\
                 <allow send_destination=\"*\" eavesdrop=\"true\"/>\n<allow eavesdrop=\"true\"/>\n<allow own=\"*\"/>\n\
                 </policy>\n</busconfig>\n",
                folder.join("bus").display()
            ),
        )
        .unwrap();
        let mut child = Command::new("dbus-daemon")
            .arg(format!("--config-file={}", config.display()))
            .args(["--nofork", "--print-address"])
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut address = String::new();
        BufReader::new(child.stdout.take().unwrap()).read_line(&mut address).unwrap();
        Daemon { child, address: address.trim().to_owned() }
    }

    fn connect(&self) -> Connection {
        block(connection::Builder::address(self.address.as_str()).unwrap().build()).unwrap()
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[derive(Default)]
struct PromptState {
    // The answer: a response and its results; none waits until dismissed.
    answer: Option<(u32, Vec<(&'static str, Vec<String>)>)>,
    prompts: Vec<(String, String, String, String, Results)>,
    dismissed: Vec<String>,
    waiting: Option<async_channel::Receiver<()>>,
}

#[derive(Clone, Default)]
struct Permissions {
    state: Arc<Mutex<PromptState>>,
}

// org.danphe.Services.Permissions, with the laptop's types:
// Prompt(ssssa{sv}) -> ua{sv}, Dismiss(s).
#[interface(name = "org.danphe.Services.Permissions")]
impl Permissions {
    async fn prompt(
        &self,
        id: String,
        kind: String,
        app_id: String,
        parent: String,
        options: Results,
    ) -> (u32, Results) {
        let (answer, waiting) = {
            let mut state = self.state.lock().unwrap();
            state.prompts.push((id, kind, app_id, parent, options));
            (state.answer.clone(), state.waiting.clone())
        };
        let Some((response, lists)) = answer else {
            if let Some(waiting) = waiting {
                let _ = waiting.recv().await;
            }
            return (2, Results::new());
        };
        let results = lists
            .into_iter()
            .map(|(key, list)| (key.to_owned(), OwnedValue::try_from(Value::from(list)).unwrap()))
            .collect();
        (response, results)
    }

    fn dismiss(&self, id: String) {
        self.state.lock().unwrap().dismissed.push(id);
    }
}

fn program() -> String {
    std::env::var("PORTAL_UNDER_TEST")
        .ok()
        .filter(|program| !program.is_empty())
        .unwrap_or_else(|| env!("CARGO_BIN_EXE_xdg-desktop-portal-danphe").to_owned())
}

struct Setup {
    _pipewire: PipeWire,
    compositor: CompositorRun,
    daemon: Daemon,
    client: Connection,
    permissions: Permissions,
    _services: Connection,
    portal: Child,
    log: PathBuf,
    folder: tempfile::TempDir,
}

impl Setup {
    fn start(stop_after: Option<usize>) -> Setup {
        Setup::start_with(stop_after, false)
    }

    fn start_with(stop_after: Option<usize>, dmabuf: bool) -> Setup {
        let folder = tempfile::tempdir().unwrap();
        let pipewire = PipeWire::start();
        let compositor = CompositorRun::start(folder.path(), stop_after, dmabuf);
        let daemon = Daemon::start(folder.path());
        let client = daemon.connect();
        let permissions = Permissions::default();
        let services = block(
            connection::Builder::address(daemon.address.as_str())
                .unwrap()
                .serve_at("/org/danphe/Services/Permissions", permissions.clone())
                .unwrap()
                .name("org.danphe.Services")
                .unwrap()
                .build(),
        )
        .unwrap();
        let log = folder.path().join("portal.log");
        let portal = Command::new(program())
            .env("DBUS_SESSION_BUS_ADDRESS", &daemon.address)
            .env("WAYLAND_DISPLAY", &compositor.socket)
            .stderr(fs::File::create(&log).unwrap())
            .spawn()
            .unwrap();
        let setup = Setup {
            _pipewire: pipewire,
            compositor,
            daemon,
            client,
            permissions,
            _services: services,
            portal,
            log,
            folder,
        };
        assert!(wait_until(Duration::from_secs(10), || setup.owned(SERVICE)), "the portal did not start");
        setup
    }

    fn owned(&self, name: &str) -> bool {
        let reply = block(self.client.call_method(
            Some("org.freedesktop.DBus"),
            "/org/freedesktop/DBus",
            Some("org.freedesktop.DBus"),
            "NameHasOwner",
            &(name,),
        ));
        reply.ok().and_then(|reply| reply.body().deserialize::<bool>().ok()).unwrap_or(false)
    }

    fn call<B>(&self, method: &str, body: &B) -> (u32, Results)
    where
        B: serde::Serialize + zbus::zvariant::DynamicType,
    {
        let reply = block(self.client.call_method(Some(SERVICE), PATH, Some(SCREEN_CAST), method, body)).unwrap();
        assert_eq!(reply.body().signature().to_string_no_parens(), "ua{sv}");
        reply.body().deserialize().unwrap()
    }

    fn create(&self, name: &str) {
        let body = (
            path(&format!("{REQUEST}{name}c")),
            path(&format!("{SESSION}{name}")),
            "org.test.Recorder",
            Options::new(),
        );
        assert_eq!(self.call("CreateSession", &body).0, 0);
    }

    fn select(&self, name: &str, options: Options) -> u32 {
        let body =
            (path(&format!("{REQUEST}{name}s")), path(&format!("{SESSION}{name}")), "org.test.Recorder", options);
        self.call("SelectSources", &body).0
    }

    fn start_cast(&self, name: &str) -> (u32, Results) {
        let body = (
            path(&format!("{REQUEST}{name}")),
            path(&format!("{SESSION}{name}")),
            "org.test.Recorder",
            "x11:1",
            Options::new(),
        );
        self.call("Start", &body)
    }

    fn answer(&self, response: u32, lists: Vec<(&'static str, Vec<String>)>) {
        self.permissions.state.lock().unwrap().answer = Some((response, lists));
    }

    fn prompts(&self) -> usize {
        self.permissions.state.lock().unwrap().prompts.len()
    }

    fn log(&self) -> String {
        fs::read_to_string(&self.log).unwrap_or_default()
    }
}

impl Drop for Setup {
    fn drop(&mut self) {
        // SAFETY: a signal to our own child.
        unsafe { libc::kill(self.portal.id() as i32, libc::SIGTERM) };
        let _ = self.portal.wait();
    }
}

// A value written plainly: numbers and strings as they are, structures in
// parentheses, arrays in brackets and dictionaries in braces, sorted.
fn plain(value: &Value) -> String {
    match value {
        Value::U8(n) => n.to_string(),
        Value::Bool(b) => b.to_string(),
        Value::I16(n) => n.to_string(),
        Value::U16(n) => n.to_string(),
        Value::I32(n) => n.to_string(),
        Value::U32(n) => n.to_string(),
        Value::I64(n) => n.to_string(),
        Value::U64(n) => n.to_string(),
        Value::F64(n) => n.to_string(),
        Value::Str(text) => format!("{:?}", text.as_str()),
        Value::ObjectPath(path) => path.to_string(),
        Value::Value(inner) => plain(inner),
        Value::Structure(structure) => {
            format!("({})", structure.fields().iter().map(plain).collect::<Vec<_>>().join(", "))
        }
        Value::Array(array) => format!("[{}]", array.inner().iter().map(plain).collect::<Vec<_>>().join(", ")),
        Value::Dict(dict) => {
            let mut entries: Vec<String> =
                dict.iter().map(|(key, value)| format!("{}: {}", plain(key), plain(value))).collect();
            entries.sort();
            format!("{{{}}}", entries.join(", "))
        }
        other => format!("{other:?}"),
    }
}

// (node id, properties) of each stream a Start answered with.
fn streams(results: &Results) -> Vec<(u32, BTreeMap<String, String>)> {
    assert_eq!(results["streams"].value_signature().to_string(), "a(ua{sv})");
    let Value::Array(array) = &*results["streams"] else { panic!("streams as {:?}", results["streams"]) };
    array
        .inner()
        .iter()
        .map(|stream| {
            let Value::Structure(stream) = stream else { panic!("a stream as {stream:?}") };
            let [Value::U32(node), Value::Dict(properties)] = stream.fields() else { panic!("a stream as {stream:?}") };
            let described = properties
                .iter()
                .map(|(key, value)| {
                    let value = match value {
                        Value::Value(inner) => &**inner,
                        other => other,
                    };
                    let Value::Str(key) = key else { panic!("a key as {key:?}") };
                    (key.to_string(), format!("{} {}", value.value_signature(), plain(value)))
                })
                .collect();
            (*node, described)
        })
        .collect()
}

fn monitor_stream_delivers_frames() {
    let setup = Setup::start(None);
    setup.create("one");
    let mut options = Options::new();
    options.insert("types".into(), Value::U32(1));
    options.insert("cursor_mode".into(), Value::U32(2));
    assert_eq!(setup.select("one", options), 0);
    setup.answer(0, vec![("monitors", vec![OUTPUT.to_owned()])]);
    let (code, results) = setup.start_cast("one");
    assert_eq!(code, 0, "{}", setup.log());
    // What the permission dialog was shown.
    {
        let state = setup.permissions.state.lock().unwrap();
        let (id, kind, app_id, parent, options) = &state.prompts[0];
        assert_eq!(
            (id.as_str(), kind.as_str(), app_id.as_str(), parent.as_str()),
            (&*format!("{REQUEST}one"), "screen-recording", "org.test.Recorder", "x11:1")
        );
        assert_eq!(*options["types"], Value::U32(1));
        assert_eq!(options["monitors"].value_signature().to_string(), "aa{sv}");
        assert_eq!(
            plain(&options["monitors"]),
            "[{\"description\": \"Test output\", \"height\": 24, \"name\": \"TEST-1\", \"width\": 32, \"x\": 100, \"y\": 20}]"
        );
        assert!(!options.contains_key("windows"));
    }
    assert_eq!(*results["persist_mode"], Value::U32(0));
    assert!(!results.contains_key("restore_data"));
    let streams = streams(&results);
    assert_eq!(streams.len(), 1);
    let (node, properties) = &streams[0];
    assert_ne!(*node, 0);
    assert_eq!(properties["source_type"], "u 1");
    assert_eq!(properties["position"], "(ii) (100, 20)");
    assert_eq!(properties["size"], "(ii) (32, 24)");
    assert_eq!(setup.compositor.report(|report| report.paint_cursors.clone()), vec![true]);

    let consumer = Consumer::connect();
    link_to_consumer();
    assert!(wait_until(Duration::from_secs(10), || consumer.seen(|seen| seen.frames >= 5)), "{}", setup.log());
    consumer.seen(|seen| {
        let format = seen.format.unwrap();
        assert_eq!(format.size, (SIZE.0 as u32, SIZE.1 as u32));
        assert!(matches!(format.format, SPA_VIDEO_FORMAT_BGRA | SPA_VIDEO_FORMAT_BGRX));
        assert!(seen.pixels.iter().all(|pixel| pixel & 0xffff_ff00 == PAINT), "{:x?}", seen.pixels);
        assert!(seen.sizes.iter().all(|size| *size == (SIZE.0 * SIZE.1 * 4) as u32));
        assert!(seen.sequences.windows(2).all(|pair| pair[1] > pair[0]), "{:?}", seen.sequences);
        assert!(seen.damage.iter().all(|damage| *damage == (0, 0, SIZE.0 as u32, SIZE.1 as u32)), "{:?}", seen.damage);
    });
    // A fresh buffer is captured whole; one filled before, only where it
    // missed something, which is the whole frame each time here.
    setup.compositor.report(|report| {
        assert!(
            report.damage.iter().all(|damage| damage.is_empty() || *damage == vec![(0, 0, SIZE.0, SIZE.1)]),
            "{:?}",
            report.damage
        );
        assert!(report.damage[0] == vec![(0, 0, SIZE.0, SIZE.1)]);
    });

    // Closing the session ends the stream and the capture.
    let closed = block(setup.client.call_method(
        Some(SERVICE),
        format!("{SESSION}one").as_str(),
        Some(SESSION_INTERFACE),
        "Close",
        &(),
    ));
    assert!(closed.is_ok());
    assert!(wait_until(Duration::from_secs(5), || setup.compositor.report(|report| report.destroyed_sessions == 1)));
    assert!(wait_until(Duration::from_secs(5), || ports("-o", "danphe-screencast").is_empty()));
    drop(consumer);
}

fn persisted_monitors_skip_the_prompt() {
    let setup = Setup::start(None);
    setup.create("first");
    let mut options = Options::new();
    options.insert("persist_mode".into(), Value::U32(2));
    assert_eq!(setup.select("first", options), 0);
    setup.answer(0, vec![("monitors", vec![OUTPUT.to_owned(), OUTPUT.to_owned()])]);
    let (code, results) = setup.start_cast("first");
    assert_eq!(code, 0, "{}", setup.log());
    assert_eq!(*results["persist_mode"], Value::U32(2));
    assert_eq!(results["restore_data"].value_signature().to_string(), "(suv)");
    assert_eq!(plain(&results["restore_data"]), "(\"Danphe\", 1, {\"monitors\": [\"TEST-1\"]})");
    // The same monitor twice is one stream.
    assert_eq!(streams(&results).len(), 1);
    assert_eq!(setup.prompts(), 1);

    setup.create("again");
    let mut options = Options::new();
    options.insert("persist_mode".into(), Value::U32(2));
    options.insert("restore_data".into(), Value::from(results["restore_data"].try_clone().unwrap()));
    assert_eq!(setup.select("again", options), 0);
    let (code, results) = setup.start_cast("again");
    assert_eq!(code, 0, "{}", setup.log());
    assert_eq!(setup.prompts(), 1);
    assert_eq!(*results["persist_mode"], Value::U32(2));
    assert_eq!(streams(&results).len(), 1);

    // A token naming a monitor that is gone asks again.
    setup.create("gone");
    let mut restore = Options::new();
    restore.insert("monitors".into(), Value::from(vec!["NOPE-1"]));
    let mut options = Options::new();
    options.insert(
        "restore_data".into(),
        Value::from(("Danphe".to_owned(), 1u32, Value::Dict(zbus::zvariant::Dict::from(restore)))),
    );
    assert_eq!(setup.select("gone", options), 0);
    setup.answer(1, Vec::new());
    assert_eq!(setup.start_cast("gone").0, 1);
    assert_eq!(setup.prompts(), 2);
}

fn a_window_is_cast_and_never_persisted() {
    let setup = Setup::start(None);
    setup.create("window");
    let mut options = Options::new();
    options.insert("types".into(), Value::U32(3));
    options.insert("persist_mode".into(), Value::U32(2));
    assert_eq!(setup.select("window", options), 0);
    setup.answer(0, vec![("windows", vec![WINDOW.to_owned()]), ("monitors", vec!["NOPE-1".to_owned()])]);
    let (code, results) = setup.start_cast("window");
    assert_eq!(code, 0, "{}", setup.log());
    {
        let state = setup.permissions.state.lock().unwrap();
        let options = &state.prompts[0].4;
        assert_eq!(
            plain(&options["windows"]),
            "[{\"app_id\": \"org.example.Window\", \"identifier\": \"danphe-7\", \"title\": \"A window\"}]"
        );
    }
    assert_eq!(*results["persist_mode"], Value::U32(0));
    assert!(!results.contains_key("restore_data"));
    let streams = streams(&results);
    assert_eq!(streams.len(), 1);
    assert_eq!(streams[0].1["source_type"], "u 2");
    assert_eq!(streams[0].1["size"], format!("(ii) ({}, {})", SIZE.0, SIZE.1));
    assert!(!streams[0].1.contains_key("position"));
    assert_eq!(setup.compositor.report(|report| report.paint_cursors.clone()), vec![false]);
}

fn a_capture_the_compositor_stops_closes_the_session() {
    let setup = Setup::start(Some(4));
    let mut closed = block(MessageStream::for_match_rule(
        MatchRule::builder()
            .msg_type(MessageType::Signal)
            .interface(SESSION_INTERFACE)
            .unwrap()
            .member("Closed")
            .unwrap()
            .build(),
        &setup.client,
        None,
    ))
    .unwrap();
    setup.create("stops");
    assert_eq!(setup.select("stops", Options::new()), 0);
    setup.answer(0, vec![("monitors", vec![OUTPUT.to_owned()])]);
    assert_eq!(setup.start_cast("stops").0, 0, "{}", setup.log());
    let consumer = Consumer::connect();
    link_to_consumer();
    let signal: Option<Message> = block(async {
        futures_lite::future::or(async { closed.next().await.and_then(Result::ok) }, async {
            async_io::Timer::after(Duration::from_secs(10)).await;
            None
        })
        .await
    });
    let signal = signal.expect("Closed");
    assert_eq!(signal.header().path().unwrap().as_str(), format!("{SESSION}stops"));
    assert!(consumer.seen(|seen| seen.frames) >= 1);
    drop(consumer);
}

fn without_a_device_dmabufs_give_way_to_shared_memory() {
    let setup = Setup::start_with(None, true);
    setup.create("memory");
    assert_eq!(setup.select("memory", Options::new()), 0);
    setup.answer(0, vec![("monitors", vec![OUTPUT.to_owned()])]);
    assert_eq!(setup.start_cast("memory").0, 0, "{}", setup.log());
    let consumer = Consumer::connect();
    link_to_consumer();
    assert!(wait_until(Duration::from_secs(10), || consumer.seen(|seen| seen.frames >= 3)), "{}", setup.log());
    consumer.seen(|seen| {
        assert!(seen.kinds.iter().all(|kind| *kind == SPA_DATA_MEMFD), "{:?}", seen.kinds);
        assert!(seen.pixels.iter().all(|pixel| pixel & 0xffff_ff00 == PAINT));
    });
    setup.compositor.report(|report| {
        assert_eq!(report.dmabuf_params, 0, "no DMA-BUF is made without a device");
    });
    drop(consumer);
}

fn the_prompts_answers() {
    let setup = Setup::start(None);
    setup.create("cancelled");
    assert_eq!(setup.select("cancelled", Options::new()), 0);
    setup.answer(1, Vec::new());
    assert_eq!(setup.start_cast("cancelled"), (1, Results::new()));
    setup.create("refused");
    assert_eq!(setup.select("refused", Options::new()), 0);
    setup.answer(2, Vec::new());
    assert_eq!(setup.start_cast("refused").0, 2);
    setup.create("nothing");
    assert_eq!(setup.select("nothing", Options::new()), 0);
    setup.answer(0, Vec::new());
    assert_eq!(setup.start_cast("nothing").0, 2);

    // Closed while the user decides: the dialog is dismissed.
    setup.create("closed");
    assert_eq!(setup.select("closed", Options::new()), 0);
    let (_sender, receiver) = async_channel::bounded::<()>(1);
    {
        let mut state = setup.permissions.state.lock().unwrap();
        state.answer = None;
        state.waiting = Some(receiver);
    }
    let client = setup.client.clone();
    let start = std::thread::spawn(move || {
        let body = (
            path(&format!("{REQUEST}closed")),
            path(&format!("{SESSION}closed")),
            "org.test.Recorder",
            "",
            Options::new(),
        );
        let reply = block(client.call_method(Some(SERVICE), PATH, Some(SCREEN_CAST), "Start", &body)).unwrap();
        reply.body().deserialize::<(u32, Results)>().unwrap()
    });
    assert!(wait_until(Duration::from_secs(5), || setup.prompts() == 4));
    let close = block(setup.client.call_method(
        Some(SERVICE),
        format!("{REQUEST}closed").as_str(),
        Some("org.freedesktop.impl.portal.Request"),
        "Close",
        &(),
    ));
    assert!(close.is_ok());
    assert_eq!(start.join().unwrap().0, 1);
    assert!(wait_until(Duration::from_secs(5), || {
        setup.permissions.state.lock().unwrap().dismissed == vec![format!("{REQUEST}closed")]
    }));
    let _ = &setup.folder;
    let _ = &setup.daemon;
}

fn main() {
    let session = tempfile::tempdir().unwrap();
    let runtime = session.path().join("runtime");
    fs::create_dir(&runtime).unwrap();
    fs::set_permissions(&runtime, std::os::unix::fs::PermissionsExt::from_mode(0o700)).unwrap();
    // SAFETY: before any thread of this program starts.
    unsafe {
        std::env::set_var("XDG_RUNTIME_DIR", &runtime);
        for variable in ["WAYLAND_DISPLAY", "WAYLAND_SOCKET", "DISPLAY", "DBUS_SESSION_BUS_ADDRESS", "PIPEWIRE_REMOTE"]
        {
            std::env::remove_var(variable);
        }
    }
    for program in ["pipewire", "pw-link", "dbus-daemon"] {
        if !have(program) {
            println!("skipped: {program} is not installed");
            return;
        }
    }
    let tests: &[(&str, fn())] = &[
        ("monitor_stream_delivers_frames", monitor_stream_delivers_frames),
        ("persisted_monitors_skip_the_prompt", persisted_monitors_skip_the_prompt),
        ("a_window_is_cast_and_never_persisted", a_window_is_cast_and_never_persisted),
        ("a_capture_the_compositor_stops_closes_the_session", a_capture_the_compositor_stops_closes_the_session),
        ("the_prompts_answers", the_prompts_answers),
        ("without_a_device_dmabufs_give_way_to_shared_memory", without_a_device_dmabufs_give_way_to_shared_memory),
    ];
    let filter = std::env::args().skip(1).find(|argument| !argument.starts_with('-'));
    let mut failed = Vec::new();
    let mut ran = 0;
    for (name, test) in tests {
        if filter.as_deref().is_some_and(|filter| !name.contains(filter)) {
            continue;
        }
        ran += 1;
        let outcome = std::panic::catch_unwind(test);
        println!("test {name} ... {}", if outcome.is_ok() { "ok" } else { "FAILED" });
        if outcome.is_err() {
            failed.push(*name);
        }
    }
    println!(
        "\ntest result: {}. {} passed; {} failed",
        if failed.is_empty() { "ok" } else { "FAILED" },
        ran - failed.len(),
        failed.len()
    );
    if !failed.is_empty() {
        println!("failures: {}", failed.join(", "));
        std::process::exit(101);
    }
}
