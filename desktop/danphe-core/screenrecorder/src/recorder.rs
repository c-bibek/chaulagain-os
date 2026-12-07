// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! One recording until stop(), written under a hidden name next to the file
//! and renamed once it is complete. The encoder works on a thread of its own.

use std::cell::RefCell;
use std::ffi::{CString, OsStr, OsString};
use std::io::{self, Write};
use std::os::fd::{AsFd, AsRawFd};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::PathBuf;
use std::ptr;
use std::rc::{Rc, Weak};

use danphe_base::event_loop::{HookId, READABLE, WatchId};
use danphe_base::{EventLoop, LoopHandle};
use wayland_client::backend::{Backend, WaylandError};
use wayland_client::protocol::wl_buffer::{self, WlBuffer};
use wayland_client::protocol::wl_output::{self, WlOutput};
use wayland_client::protocol::wl_registry::{self, WlRegistry};
use wayland_client::protocol::wl_shm::{self, WlShm};
use wayland_client::protocol::wl_shm_pool::{self, WlShmPool};
use wayland_client::{Connection, Dispatch, EventQueue, QueueHandle, event_created_child};

use crate::audio::{AudioCapture, monotonic_ns};
use crate::capture::{CaptureClient, CaptureSession, Frame, Memory, Signal};
use crate::encoder::Encoder;
use crate::ffi::wayland::{wl_display, wl_display_connect, wl_display_disconnect};
use crate::geometry::{Rect, RectF, Size};
use crate::image::upright;
use crate::protocols::ext_foreign_toplevel_list_v1::ext_foreign_toplevel_handle_v1::{
    self, ExtForeignToplevelHandleV1,
};
use crate::protocols::ext_foreign_toplevel_list_v1::ext_foreign_toplevel_list_v1::{self, ExtForeignToplevelListV1};
use crate::protocols::ext_image_capture_source_v1::ext_foreign_toplevel_image_capture_source_manager_v1::{
    self, ExtForeignToplevelImageCaptureSourceManagerV1,
};
use crate::protocols::ext_image_capture_source_v1::ext_image_capture_source_v1::{self, ExtImageCaptureSourceV1};
use crate::protocols::ext_image_capture_source_v1::ext_output_image_capture_source_manager_v1::{
    self, ExtOutputImageCaptureSourceManagerV1,
};
use crate::protocols::ext_image_copy_capture_v1::ext_image_copy_capture_frame_v1::{self, ExtImageCopyCaptureFrameV1};
use crate::protocols::ext_image_copy_capture_v1::ext_image_copy_capture_manager_v1::{
    self, ExtImageCopyCaptureManagerV1,
};
use crate::protocols::ext_image_copy_capture_v1::ext_image_copy_capture_session_v1::{
    self, ExtImageCopyCaptureSessionV1,
};
use crate::protocols::linux_dmabuf_v1::zwp_linux_buffer_params_v1::{self, ZwpLinuxBufferParamsV1};
use crate::protocols::linux_dmabuf_v1::zwp_linux_dmabuf_v1::{self, ZwpLinuxDmabufV1};
use crate::protocols::xdg_output_unstable_v1::zxdg_output_manager_v1::{self, ZxdgOutputManagerV1};
use crate::protocols::xdg_output_unstable_v1::zxdg_output_v1::{self, ZxdgOutputV1};
use crate::task_thread::TaskThread;

// Buffer ids travel to the encoder with the session they belong to.
const SESSION_STRIDE: i32 = 1 << 16;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Options {
    /// The output to record, by wl_output name.
    pub output: Vec<u8>,
    /// Part of that output in global logical coordinates; empty for all of it.
    pub region: Rect,
    /// Or a window, by its ext_foreign_toplevel_handle_v1 identifier.
    pub window: Vec<u8>,
    pub cursor: bool,
    pub microphone: bool,
    /// A PipeWire node name; empty for the default input.
    pub microphone_target: Vec<u8>,
    pub path: OsString,
}

/// The hidden name the recording is written under, next to the file.
pub fn partial_path(path: &OsStr) -> PathBuf {
    let bytes = path.as_bytes();
    let (directory, name): (&[u8], &[u8]) = match bytes.iter().rposition(|&c| c == b'/') {
        Some(slash) => {
            // The parent, without the separators before the name.
            let mut end = slash;
            while end > 0 && bytes[end - 1] == b'/' {
                end -= 1;
            }
            (if end == 0 { b"/" } else { &bytes[..end] }, &bytes[slash + 1..])
        }
        None => (b".", bytes),
    };
    let mut partial = directory.to_vec();
    if !partial.ends_with(b"/") {
        partial.push(b'/');
    }
    partial.push(b'.');
    partial.extend_from_slice(name);
    partial.extend_from_slice(b".part");
    PathBuf::from(OsString::from_vec(partial))
}

/// The part of a frame of `frame` size that is recorded: `region` of an
/// output at `output_geometry`, scaled to the frame.
pub fn crop_for(frame: Size, window: bool, region: Rect, output_geometry: Rect) -> Rect {
    let whole = Rect::from_size(frame);
    if window || region.is_empty() || output_geometry.is_empty() {
        return whole;
    }
    let scale = frame.width as f64 / output_geometry.width() as f64;
    let logical = region.translated(-output_geometry.x(), -output_geometry.y());
    RectF::new(
        logical.x() as f64 * scale,
        logical.y() as f64 * scale,
        logical.width() as f64 * scale,
        logical.height() as f64 * scale,
    )
    .to_enclosing_rect()
    .intersected(&whole)
}

// remove(3): a file, or an empty folder.
fn remove(path: &OsStr) {
    if let Ok(path) = CString::new(path.as_bytes()) {
        // SAFETY: a valid C string.
        unsafe { libc::remove(path.as_ptr()) };
    }
}

/// The compositor's connection, as libwayland makes it: WAYLAND_SOCKET, the
/// descriptor the shell started this program with, else the socket
/// WAYLAND_DISPLAY names; libwayland says itself what went wrong. The
/// connection stays the recorder's to close (see App's Drop).
fn connect() -> Option<(Connection, *mut wl_display)> {
    // SAFETY: libwayland's own connection, by the environment.
    let display = unsafe { wl_display_connect(ptr::null()) };
    if display.is_null() {
        return None;
    }
    // SAFETY: the display stays open until the backend and every handle of
    // it are gone, which App's Drop sees to before disconnecting.
    let backend = unsafe { Backend::from_foreign_display(display.cast()) };
    Some((Connection::from_backend(backend), display))
}

pub struct Recorder {
    options: Options,
    event_loop: EventLoop,
    main: LoopHandle,
    display: *mut wl_display,
    connection: Option<Connection>,
    qh: Option<QueueHandle<Recorder>>,
    display_watch: Option<WatchId>,
    prepare_hook: Option<HookId>,
    client: CaptureClient,
    session: Option<CaptureSession>,
    /// Replaced sessions, until the encoder is done with their buffers.
    replaced: Vec<CaptureSession>,
    memory: Memory,
    generation: i32,
    next_session: u64,
    audio: Option<AudioCapture>,
    encoder_thread: Option<TaskThread<Encoder>>,
    output_geometry: Rect,
    stopping: bool,
    done: bool,
    on_started: Option<Box<dyn FnMut()>>,
    on_finished: Option<Box<dyn FnMut(bool, &str)>>,
}

/// The recorder with its event queue, which dispatches to it.
pub struct App {
    queue: Option<EventQueue<Recorder>>,
    recorder: Recorder,
}

thread_local! {
    // The recorder of this thread's loop, for what other threads post to it.
    static CURRENT: RefCell<Weak<RefCell<App>>> = const { RefCell::new(Weak::new()) };
}

/// Runs `task` on the loop's thread, unless the recorder is gone by then.
fn to_main(main: &LoopHandle, task: impl FnOnce(&mut App) + Send + 'static) {
    main.post(move || {
        if let Some(app) = CURRENT.with(|current| current.borrow().upgrade()) {
            task(&mut app.borrow_mut());
        }
    });
}

impl Recorder {
    fn new(options: Options, event_loop: &EventLoop) -> Recorder {
        Recorder {
            options,
            event_loop: event_loop.clone(),
            main: event_loop.handle(),
            display: ptr::null_mut(),
            connection: None,
            qh: None,
            display_watch: None,
            prepare_hook: None,
            client: CaptureClient::default(),
            session: None,
            replaced: Vec::new(),
            memory: Memory::DmaBuf,
            generation: 0,
            next_session: 0,
            audio: None,
            encoder_thread: None,
            output_geometry: Rect::default(),
            stopping: false,
            done: false,
            on_started: None,
            on_finished: None,
        }
    }

    fn encode(&self, task: impl FnOnce(&mut Encoder) + Send + 'static) {
        if let Some(thread) = &self.encoder_thread {
            thread.post(task);
        }
    }

    fn partial_path(&self) -> PathBuf {
        partial_path(&self.options.path)
    }

    /// A session for the source, replacing the one there is. `queue` is
    /// there outside the event handlers, for the round trips that learn of
    /// a window mapped since.
    fn start_session(&mut self, memory: Memory, queue: Option<&mut EventQueue<Recorder>>) -> bool {
        let (Some(connection), Some(qh)) = (self.connection.clone(), self.qh.clone()) else { return false };
        let source = if self.options.window.is_empty() {
            self.client.create_output_source(&self.options.output, &qh)
        } else {
            let window = self.options.window.clone();
            self.create_window_source(&window, &qh, queue)
        };
        let Some(source) = source else { return false };

        if let Some(replaced) = self.session.take() {
            // Its DMA-BUF descriptors close with it, and encode_dmabuf calls
            // for its buffers may still be queued: the removal goes through
            // the encoder's queue and back, so it lands after every one of them.
            let id = replaced.id();
            self.replaced.push(replaced);
            let main = self.main.clone();
            self.encode(move |_| to_main(&main, move |app| app.recorder.replaced.retain(|session| session.id() != id)));
        }
        self.generation += 1;
        self.memory = memory;
        self.next_session += 1;
        // Three buffers: one being captured, one being encoded and one to spare.
        self.session = Some(CaptureSession::new(
            self.next_session,
            &connection,
            &self.client,
            Some(source),
            self.options.cursor,
            3,
            memory,
            &qh,
        ));
        true
    }

    fn create_window_source(
        &mut self,
        identifier: &[u8],
        qh: &QueueHandle<Recorder>,
        mut queue: Option<&mut EventQueue<Recorder>>,
    ) -> Option<ExtImageCaptureSourceV1> {
        if !self.client.has_window_sources() || identifier.is_empty() {
            return None;
        }
        // A window mapped since the last dispatch may not have been announced yet.
        for _ in 0..2 {
            if let Some(source) = self.client.find_window_source(identifier, qh) {
                return Some(source);
            }
            if let Some(queue) = queue.as_deref_mut() {
                self.roundtrip(queue);
            }
        }
        None
    }

    fn roundtrip(&mut self, queue: &mut EventQueue<Recorder>) {
        let _ = queue.roundtrip(self);
        self.client.drop_closed_toplevels();
    }

    pub fn stop(&mut self) {
        if self.stopping || self.done {
            return;
        }
        self.stopping = true;
        let stop_ns = monotonic_ns();
        if let Some(audio) = &mut self.audio {
            audio.stop();
        }
        self.encode(move |encoder| encoder.finish(stop_ns));
    }

    fn capture_next(&mut self) {
        if !self.stopping {
            if let Some(session) = &mut self.session {
                session.capture();
            }
        }
    }

    fn crop_for(&self, frame: Size) -> Rect {
        crop_for(frame, !self.options.window.is_empty(), self.options.region, self.output_geometry)
    }

    fn signal(&mut self, signal: Signal) {
        match signal {
            Signal::ConstraintsChanged => {
                // New buffers replace the old ones, which the encoder may still
                // have imported; queued behind the frames it has yet to encode
                // from them.
                self.encode(|encoder| encoder.forget_buffers());
                self.capture_next();
            }
            Signal::FrameReady(frame) => self.on_frame(frame),
            Signal::FrameFailed => to_main(&self.main, |app| app.recorder.capture_next()),
            // A window that closes ends its recording with what there is.
            Signal::Stopped => self.stop(),
        }
    }

    fn on_frame(&mut self, frame: Frame) {
        let Some(session) = &mut self.session else { return };
        if self.stopping {
            session.release_buffer(frame.buffer);
            return;
        }

        let token = self.generation * SESSION_STRIDE + frame.buffer;
        if frame.dmabuf.is_valid() {
            // The GPU path takes the pixels as they are; a rotated output goes
            // through shared memory, where the copy can be turned upright.
            if frame.transform != 0 {
                session.release_buffer(frame.buffer);
                self.start_session(Memory::Shm, None);
                return;
            }
            let dmabuf = frame.dmabuf;
            let node = session.render_node().to_owned();
            let crop = self.crop_for(dmabuf.size);
            let presented_ns = frame.presented_ns;
            self.encode(move |encoder| encoder.encode_dmabuf(&dmabuf, &node, crop, presented_ns, token));
            self.capture_next();
            return;
        }

        // A rotated output gets an upright copy, but its buffer stays held
        // until the encoder is done, so the pool still bounds the frames in
        // flight.
        let image = upright(&frame.image, frame.transform);
        let crop = self.crop_for(image.size());
        let presented_ns = frame.presented_ns;
        self.encode(move |encoder| encoder.encode_video(&image, crop, presented_ns, token));
        // The other buffers are free while this one is encoded.
        self.capture_next();
    }

    fn on_encoder_finished(&mut self, ok: bool, error: &str) {
        if self.done {
            return;
        }
        self.done = true;
        self.stopping = true;
        if let Some(audio) = &mut self.audio {
            audio.stop();
        }

        let mut ok = ok;
        let mut message = error.to_owned();
        if ok {
            remove(&self.options.path);
            if std::fs::rename(self.partial_path(), &self.options.path).is_err() {
                ok = false;
                message = format!("cannot name the recording {}", self.options.path.to_string_lossy());
            }
        }
        if !ok {
            remove(self.partial_path().as_os_str());
        }
        if let Some(on_finished) = self.on_finished.as_mut() {
            on_finished(ok, &message);
        }
    }

    fn session_by_id(&mut self, id: u64) -> Option<&mut CaptureSession> {
        if self.session.as_ref().is_some_and(|session| session.id() == id) {
            return self.session.as_mut();
        }
        self.replaced.iter_mut().find(|session| session.id() == id)
    }

    // What a session reports reaches the recorder from the session in use;
    // a replaced one is only kept until the encoder is done with it.
    fn session_signal(&mut self, id: u64, signal: Option<Signal>) {
        if let Some(signal) = signal {
            if self.session.as_ref().is_some_and(|session| session.id() == id) {
                self.signal(signal);
            }
        }
    }
}

impl App {
    fn start(&mut self, this: Weak<RefCell<App>>) -> Result<(), String> {
        let (connection, display) = connect().ok_or("cannot connect to the compositor")?;
        let mut queue = connection.new_event_queue();
        let qh = queue.handle();
        let recorder = &mut self.recorder;
        recorder.display = display;
        recorder.connection = Some(connection.clone());
        recorder.qh = Some(qh.clone());

        // The globals first, then what the bound objects announce about themselves.
        recorder.client.registry = Some(connection.display().get_registry(&qh, ()));
        recorder.roundtrip(&mut queue);
        recorder.roundtrip(&mut queue);
        self.queue = Some(queue);
        if !recorder.client.can_capture_outputs() {
            return Err("the compositor does not let this program capture the screen".into());
        }

        if recorder.options.window.is_empty() {
            if let Some(output) = recorder.client.output_named(&recorder.options.output) {
                recorder.output_geometry = output.logical_geometry;
            }
        }

        let event_loop = recorder.event_loop.clone();
        let app = this.clone();
        recorder.display_watch = watch(&event_loop, connection.as_fd().as_raw_fd(), move |_| {
            if let Some(app) = app.upgrade() {
                app.borrow_mut().dispatch();
            }
        });
        // Events a round trip already read sit in the queue without the socket
        // becoming readable again.
        let app = this;
        recorder.prepare_hook = Some(event_loop.add_prepare_hook(move || {
            if let Some(app) = app.upgrade() {
                let app = &mut *app.borrow_mut();
                if let Some(queue) = &mut app.queue {
                    let _ = queue.dispatch_pending(&mut app.recorder);
                    let _ = queue.flush();
                }
            }
        }));

        let mut encoder = Encoder::new();
        let main = recorder.main.clone();
        encoder.callbacks.frame_done = Some(Box::new(move |token| {
            to_main(&main, move |app| {
                let recorder = &mut app.recorder;
                // A buffer of a session replaced since is already gone.
                if token >= 0 && token / SESSION_STRIDE == recorder.generation {
                    if let Some(session) = &mut recorder.session {
                        session.release_buffer(token % SESSION_STRIDE);
                    }
                }
                recorder.capture_next();
            })
        }));
        let main = recorder.main.clone();
        encoder.callbacks.needs_shared_memory = Some(Box::new(move || {
            to_main(&main, |app| {
                if app.recorder.memory == Memory::DmaBuf {
                    app.recorder.start_session(Memory::Shm, app.queue.as_mut());
                }
            })
        }));
        let main = recorder.main.clone();
        encoder.callbacks.started = Some(Box::new(move || {
            to_main(&main, |app| {
                if let Some(on_started) = app.recorder.on_started.as_mut() {
                    on_started();
                }
            })
        }));
        let main = recorder.main.clone();
        encoder.callbacks.finished = Some(Box::new(move |ok, error| {
            let error = error.to_owned();
            to_main(&main, move |app| app.recorder.on_encoder_finished(ok, &error))
        }));
        let thread = TaskThread::start(encoder);
        let path = recorder.partial_path();
        let audio = recorder.options.microphone;
        thread.post(move |encoder| encoder.open(&path, audio));
        recorder.encoder_thread = Some(thread);

        // Frames on the GPU first; the encoder asks for shared memory without it.
        if !recorder.start_session(Memory::DmaBuf, self.queue.as_mut()) {
            return Err("there is nothing to record".into());
        }

        if recorder.options.microphone {
            let encoder = recorder.encoder_thread.as_ref().unwrap().sender();
            let mut audio = AudioCapture::new(Box::new(move |samples, captured_ns| {
                encoder.post(move |encoder| encoder.encode_audio(samples, captured_ns));
            }));
            if let Err(error) = audio.start(&recorder.options.microphone_target) {
                let _ = writeln!(io::stderr(), "danphe-screenrecorder: {error}");
            }
            recorder.audio = Some(audio);
        }
        Ok(())
    }

    // As wl_display_dispatch: read what the socket has, then dispatch.
    fn dispatch(&mut self) {
        let Some(queue) = &mut self.queue else { return };
        let recorder = &mut self.recorder;
        let mut failed = queue.dispatch_pending(recorder).is_err();
        if !failed {
            if let Some(guard) = queue.prepare_read() {
                failed = match guard.read() {
                    Ok(_) => false,
                    Err(WaylandError::Io(error)) => error.kind() != io::ErrorKind::WouldBlock,
                    Err(_) => true,
                };
            }
        }
        if !failed {
            failed = queue.dispatch_pending(recorder).is_err();
        }
        if failed {
            if let Some(watch) = self.recorder.display_watch.take() {
                self.recorder.event_loop.unwatch(watch);
            }
            self.recorder.stop();
            return;
        }
        let _ = queue.flush();
    }
}

impl Drop for App {
    fn drop(&mut self) {
        let recorder = &mut self.recorder;
        if let Some(audio) = &mut recorder.audio {
            audio.stop();
        }
        // The encoder goes with its thread.
        if let Some(mut thread) = recorder.encoder_thread.take() {
            thread.stop();
        }
        // Replaced sessions may still be on their way back from the encoder.
        recorder.replaced.clear();
        recorder.session = None;
        if let Some(hook) = recorder.prepare_hook.take() {
            recorder.event_loop.remove_prepare_hook(hook);
        }
        if let Some(watch) = recorder.display_watch.take() {
            recorder.event_loop.unwatch(watch);
        }
        recorder.client.release();
        if let Some(connection) = &recorder.connection {
            let _ = connection.flush();
        }
        // The last handles of the connection go, and the client-side objects
        // with them; then the connection closes, as libwayland's own.
        self.queue = None;
        recorder.qh = None;
        recorder.connection = None;
        if !recorder.display.is_null() {
            // SAFETY: the display connect() opened, no longer used by anything.
            unsafe { wl_display_disconnect(std::mem::replace(&mut recorder.display, ptr::null_mut())) };
        }
    }
}

/// A descriptor watched on the loop; a failure is reported as the C
/// library's perror(3) would.
pub fn watch(event_loop: &EventLoop, fd: i32, callback: impl FnMut(u32) + 'static) -> Option<WatchId> {
    match event_loop.watch(fd, READABLE, callback) {
        Ok(watch) => Some(watch),
        Err(error) => {
            let _ = writeln!(io::stderr(), "epoll_ctl: {}", danphe_base::file::error_text(&error));
            None
        }
    }
}

/// The recorder, as the program holds it.
pub struct RecorderHandle {
    app: Rc<RefCell<App>>,
}

/// The recorder, as a callback of the loop holds it.
#[derive(Clone)]
pub struct WeakRecorder {
    app: Weak<RefCell<App>>,
}

impl WeakRecorder {
    pub fn stop(&self) {
        if let Some(app) = self.app.upgrade() {
            app.borrow_mut().recorder.stop();
        }
    }
}

impl RecorderHandle {
    pub fn new(options: Options, event_loop: &EventLoop) -> RecorderHandle {
        let app = Rc::new(RefCell::new(App { queue: None, recorder: Recorder::new(options, event_loop) }));
        CURRENT.with(|current| *current.borrow_mut() = Rc::downgrade(&app));
        RecorderHandle { app }
    }

    /// Called once the first frame is in the file.
    pub fn on_started(&self, callback: impl FnMut() + 'static) {
        self.app.borrow_mut().recorder.on_started = Some(Box::new(callback));
    }

    /// Called once, with the error when the recording failed.
    pub fn on_finished(&self, callback: impl FnMut(bool, &str) + 'static) {
        self.app.borrow_mut().recorder.on_finished = Some(Box::new(callback));
    }

    pub fn start(&self) -> Result<(), String> {
        let this = Rc::downgrade(&self.app);
        self.app.borrow_mut().start(this)
    }

    pub fn stop(&self) {
        self.app.borrow_mut().recorder.stop();
    }

    pub fn downgrade(&self) -> WeakRecorder {
        WeakRecorder { app: Rc::downgrade(&self.app) }
    }
}

// The Wayland events, to the parts of the recorder they are about.

impl Dispatch<WlRegistry, ()> for Recorder {
    fn event(
        state: &mut Self,
        registry: &WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        match event {
            wl_registry::Event::Global { name, interface, version } => {
                state.client.global(registry, name, &interface, version, qh)
            }
            wl_registry::Event::GlobalRemove { name } => state.client.global_remove(name),
            _ => {}
        }
    }
}

impl Dispatch<WlOutput, u64> for Recorder {
    fn event(state: &mut Self, _: &WlOutput, event: wl_output::Event, id: &u64, _: &Connection, _: &QueueHandle<Self>) {
        state.client.output_event(*id, event);
    }
}

impl Dispatch<ZxdgOutputV1, u64> for Recorder {
    fn event(
        state: &mut Self,
        _: &ZxdgOutputV1,
        event: zxdg_output_v1::Event,
        id: &u64,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        state.client.xdg_output_event(*id, event);
    }
}

impl Dispatch<ExtForeignToplevelListV1, ()> for Recorder {
    fn event(
        state: &mut Self,
        list: &ExtForeignToplevelListV1,
        event: ext_foreign_toplevel_list_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            ext_foreign_toplevel_list_v1::Event::Toplevel { toplevel } => state.client.toplevel(toplevel),
            ext_foreign_toplevel_list_v1::Event::Finished => state.client.list_finished(list),
            #[allow(unreachable_patterns)]
            _ => {}
        }
    }

    event_created_child!(Recorder, ExtForeignToplevelListV1, [
        ext_foreign_toplevel_list_v1::EVT_TOPLEVEL_OPCODE => (ExtForeignToplevelHandleV1, ()),
    ]);
}

impl Dispatch<ExtForeignToplevelHandleV1, ()> for Recorder {
    fn event(
        state: &mut Self,
        handle: &ExtForeignToplevelHandleV1,
        event: ext_foreign_toplevel_handle_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        state.client.toplevel_event(handle, event);
    }
}

impl Dispatch<ExtImageCopyCaptureSessionV1, u64> for Recorder {
    fn event(
        state: &mut Self,
        _: &ExtImageCopyCaptureSessionV1,
        event: ext_image_copy_capture_session_v1::Event,
        id: &u64,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let signal = state.session_by_id(*id).and_then(|session| session.session_event(event));
        state.session_signal(*id, signal);
    }
}

impl Dispatch<ExtImageCopyCaptureFrameV1, u64> for Recorder {
    fn event(
        state: &mut Self,
        _: &ExtImageCopyCaptureFrameV1,
        event: ext_image_copy_capture_frame_v1::Event,
        id: &u64,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let signal = state.session_by_id(*id).and_then(|session| session.frame_event(event));
        state.session_signal(*id, signal);
    }
}

// Objects whose events the recorder has no use for.
macro_rules! ignore_events {
    ($($interface:ty => $module:ident),* $(,)?) => {
        $(impl Dispatch<$interface, ()> for Recorder {
            fn event(_: &mut Self, _: &$interface, _: $module::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
        })*
    };
}

ignore_events!(
    WlShm => wl_shm,
    WlShmPool => wl_shm_pool,
    WlBuffer => wl_buffer,
    ZxdgOutputManagerV1 => zxdg_output_manager_v1,
    ZwpLinuxDmabufV1 => zwp_linux_dmabuf_v1,
    ZwpLinuxBufferParamsV1 => zwp_linux_buffer_params_v1,
    ExtOutputImageCaptureSourceManagerV1 => ext_output_image_capture_source_manager_v1,
    ExtForeignToplevelImageCaptureSourceManagerV1 => ext_foreign_toplevel_image_capture_source_manager_v1,
    ExtImageCaptureSourceV1 => ext_image_capture_source_v1,
    ExtImageCopyCaptureManagerV1 => ext_image_copy_capture_manager_v1,
);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_partial_file_is_hidden_beside_the_recording() {
        let partial = |path: &str| partial_path(OsStr::new(path)).into_os_string().into_string().unwrap();
        assert_eq!(partial("/home/u/Videos/Screen Recording 1.mp4"), "/home/u/Videos/.Screen Recording 1.mp4.part");
        assert_eq!(partial("rec.mp4"), "./.rec.mp4.part");
        assert_eq!(partial("/rec.mp4"), "/.rec.mp4.part");
        assert_eq!(partial("a//rec.mp4"), "a/.rec.mp4.part");
        assert_eq!(partial("a/b/"), "a/b/..part");
    }

    #[test]
    fn a_region_is_cropped_in_the_frames_pixels() {
        let output = Rect::new(1366, 0, 1280, 800);
        // The whole frame without a region, for a window, or for an unknown output.
        assert_eq!(crop_for(Size::new(2560, 1600), false, Rect::default(), output), Rect::new(0, 0, 2560, 1600));
        assert_eq!(crop_for(Size::new(800, 600), true, Rect::new(0, 0, 10, 10), output), Rect::new(0, 0, 800, 600));
        assert_eq!(
            crop_for(Size::new(2560, 1600), false, Rect::new(10, 10, 5, 5), Rect::default()),
            Rect::new(0, 0, 2560, 1600)
        );
        // A scale of 2, partly outside the output.
        assert_eq!(
            crop_for(Size::new(2560, 1600), false, Rect::new(1366 + 100, 50, 200, 100), output),
            Rect::new(200, 100, 400, 200)
        );
        assert_eq!(
            crop_for(Size::new(2560, 1600), false, Rect::new(1366 + 1200, 700, 200, 200), output),
            Rect::new(2400, 1400, 160, 200)
        );
        // Fractional scales cover every pixel the region touches.
        assert_eq!(crop_for(Size::new(1920, 1200), false, Rect::new(1366 + 1, 1, 3, 3), output), Rect::new(1, 1, 5, 5));
    }
}
