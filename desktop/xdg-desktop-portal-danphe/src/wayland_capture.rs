// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! One connection to the compositor for the whole portal, worked from the
//! portal's loop. It carries the outputs, the windows the compositor lists,
//! and the capture globals, which the compositor only announces to the
//! programs it allows to capture.
//!
//! Capture sessions hear their events after each read of the socket, in
//! the order they came; an event for a frame or session destroyed by an
//! earlier one is dropped, as libwayland drops events for destroyed objects.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap};
use std::io;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd};
use std::ptr;
use std::rc::{Rc, Weak};

use danphe_base::event_loop::{READABLE, WatchId};
use danphe_base::{EventLoop, Signal, Subscription};
use wayland_backend::client::{Backend, WaylandError};
use wayland_client::protocol::wl_buffer::{self, WlBuffer};
use wayland_client::protocol::wl_output::{self, WlOutput};
use wayland_client::protocol::wl_registry::{self, WlRegistry};
use wayland_client::protocol::wl_shm::{self, WlShm};
use wayland_client::protocol::wl_shm_pool::{self, WlShmPool};
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle, WEnum, event_created_child};

use crate::ffi::wayland::{wl_display, wl_display_connect, wl_display_disconnect};
use crate::geometry::Rect;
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
    self, ExtImageCopyCaptureManagerV1, Options,
};
use crate::protocols::ext_image_copy_capture_v1::ext_image_copy_capture_session_v1::{
    self, ExtImageCopyCaptureSessionV1,
};
use crate::protocols::linux_dmabuf_v1::zwp_linux_buffer_params_v1::{self, Flags, ZwpLinuxBufferParamsV1};
use crate::protocols::linux_dmabuf_v1::zwp_linux_dmabuf_v1::{self, ZwpLinuxDmabufV1};
use crate::protocols::xdg_output_unstable_v1::zxdg_output_manager_v1::{self, ZxdgOutputManagerV1};
use crate::protocols::xdg_output_unstable_v1::zxdg_output_v1::{self, ZxdgOutputV1};

/// An output as the portal offers it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CaptureOutput {
    pub name: String,
    pub description: String,
    pub logical_position: (i32, i32),
    pub logical_size: (i32, i32),
    pub refresh_milli_hz: i32,
}

/// An application window the compositor lists for capture. The identifier
/// is stable for the window's lifetime and is what a selection names.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CaptureToplevel {
    pub identifier: String,
    pub title: String,
    pub app_id: String,
}

/// One plane of a DMA-BUF the portal allocated; the descriptor stays the
/// caller's.
pub struct DmaBufPlane<'a> {
    pub fd: BorrowedFd<'a>,
    pub offset: u32,
    pub stride: u32,
}

struct Output {
    proxy: WlOutput,
    xdg_output: Option<ZxdgOutputV1>,
    global: u32,
    id: u64,
    pending: CaptureOutput,
    current: CaptureOutput,
    done: bool,
}

struct Toplevel {
    handle: ExtForeignToplevelHandleV1,
    pending: CaptureToplevel,
    current: CaptureToplevel,
    done: bool,
    closed: bool,
}

enum Deferred {
    Session(u64, ext_image_copy_capture_session_v1::Event),
    Frame(u64, u64, ext_image_copy_capture_frame_v1::Event),
    Import(u64, Option<WlBuffer>),
}

/// What the connection's events are dispatched into.
#[derive(Default)]
pub struct Globals {
    registry: Option<WlRegistry>,
    shm: Option<WlShm>,
    xdg_outputs: Option<ZxdgOutputManagerV1>,
    sources: Option<ExtOutputImageCaptureSourceManagerV1>,
    toplevel_sources: Option<ExtForeignToplevelImageCaptureSourceManagerV1>,
    toplevel_list: Option<ExtForeignToplevelListV1>,
    copies: Option<ExtImageCopyCaptureManagerV1>,
    dmabuf: Option<ZwpLinuxDmabufV1>,
    outputs: Vec<Output>,
    toplevels: Vec<Toplevel>,
    next_output: u64,
    deferred: Vec<Deferred>,
}

type Qh = QueueHandle<Globals>;

// wl_output_destroy sends nothing, which leaves the binding in the compositor.
fn release_output(output: &Output) {
    if let Some(xdg_output) = &output.xdg_output {
        xdg_output.destroy();
    }
    if output.proxy.version() >= 3 {
        output.proxy.release();
    }
}

impl Globals {
    fn bind_xdg_outputs(&mut self, qh: &Qh) {
        let Some(manager) = &self.xdg_outputs else { return };
        for output in &mut self.outputs {
            if output.xdg_output.is_none() {
                output.xdg_output = Some(manager.get_xdg_output(&output.proxy, qh, output.id));
            }
        }
    }

    fn output(&mut self, id: u64) -> Option<&mut Output> {
        self.outputs.iter_mut().find(|output| output.id == id)
    }

    fn toplevel(&mut self, handle: &ExtForeignToplevelHandleV1) -> Option<&mut Toplevel> {
        self.toplevels.iter_mut().find(|toplevel| toplevel.handle == *handle)
    }
}

struct PendingImport {
    params: ZwpLinuxBufferParamsV1,
    done: Box<dyn FnOnce(Option<WlBuffer>)>,
}

struct Inner {
    this: Weak<Inner>,
    event_loop: EventLoop,
    display: Cell<*mut wl_display>,
    connection: RefCell<Option<Connection>>,
    queue: RefCell<Option<EventQueue<Globals>>>,
    qh: RefCell<Option<Qh>>,
    globals: RefCell<Globals>,
    watch: Cell<Option<WatchId>>,
    dispatching: Cell<bool>,
    disconnect_pending: Cell<bool>,
    sessions: RefCell<HashMap<u64, Weak<SessionInner>>>,
    imports: RefCell<BTreeMap<u64, PendingImport>>,
    next_id: Cell<u64>,
    disconnected: Signal<()>,
}

/// The compositor connection. Cheap to clone.
#[derive(Clone)]
pub struct WaylandCapture {
    inner: Rc<Inner>,
}

impl WaylandCapture {
    pub fn new(event_loop: &EventLoop) -> WaylandCapture {
        WaylandCapture {
            inner: Rc::new_cyclic(|this| Inner {
                this: this.clone(),
                event_loop: event_loop.clone(),
                display: Cell::new(ptr::null_mut()),
                connection: RefCell::new(None),
                queue: RefCell::new(None),
                qh: RefCell::new(None),
                globals: RefCell::new(Globals::default()),
                watch: Cell::new(None),
                dispatching: Cell::new(false),
                disconnect_pending: Cell::new(false),
                sessions: RefCell::new(HashMap::new()),
                imports: RefCell::new(BTreeMap::new()),
                next_id: Cell::new(1),
                disconnected: Signal::new(),
            }),
        }
    }

    /// Emitted before the connection goes: sessions release their objects
    /// and streams their buffers while it still exists.
    pub fn disconnected(&self) -> &Signal<()> {
        &self.inner.disconnected
    }

    fn next_id(&self) -> u64 {
        let id = self.inner.next_id.get();
        self.inner.next_id.set(id + 1);
        id
    }

    fn qh(&self) -> Option<Qh> {
        self.inner.qh.borrow().clone()
    }

    /// Connects on first use; a broken connection is dropped and made anew
    /// here.
    pub fn connect_to_display(&self) -> bool {
        let inner = &self.inner;
        if !inner.display.get().is_null() {
            return true;
        }
        // SAFETY: libwayland's own connection, by the environment.
        let display = unsafe { wl_display_connect(ptr::null()) };
        if display.is_null() {
            warning!("Cannot connect to the Wayland display for screen capture");
            return false;
        }
        inner.display.set(display);
        // SAFETY: the display stays open until every handle of it is gone,
        // which disconnect() sees to before closing it.
        let backend = unsafe { Backend::from_foreign_display(display.cast()) };
        let connection = Connection::from_backend(backend);
        let mut queue = connection.new_event_queue();
        let qh = queue.handle();
        {
            let mut globals = inner.globals.borrow_mut();
            globals.registry = Some(connection.display().get_registry(&qh, ()));
        }
        *inner.connection.borrow_mut() = Some(connection.clone());
        *inner.qh.borrow_mut() = Some(qh);
        // Globals, then the output events the bindings trigger.
        let mut failed = false;
        for _ in 0..2 {
            let result = queue.roundtrip(&mut *inner.globals.borrow_mut());
            if result.is_err() {
                failed = true;
                break;
            }
        }
        *inner.queue.borrow_mut() = Some(queue);
        if failed {
            self.disconnect();
            return false;
        }
        let weak = Rc::downgrade(inner);
        let watch = inner.event_loop.watch(connection.as_fd().as_raw_fd(), READABLE, move |_| {
            if let Some(inner) = weak.upgrade() {
                WaylandCapture { inner }.dispatch();
            }
        });
        inner.watch.set(watch.ok());
        true
    }

    pub fn capture_available(&self) -> bool {
        let globals = self.inner.globals.borrow();
        !self.inner.display.get().is_null()
            && globals.shm.is_some()
            && globals.sources.is_some()
            && globals.copies.is_some()
    }

    pub fn dmabuf_available(&self) -> bool {
        self.inner.globals.borrow().dmabuf.is_some()
    }

    pub fn outputs(&self) -> Vec<CaptureOutput> {
        let globals = self.inner.globals.borrow();
        globals
            .outputs
            .iter()
            .filter(|output| output.done && !output.current.name.is_empty())
            .map(|output| output.current.clone())
            .collect()
    }

    /// Empty unless the compositor lists windows to this client.
    pub fn toplevels(&self) -> Vec<CaptureToplevel> {
        let globals = self.inner.globals.borrow();
        globals
            .toplevels
            .iter()
            .filter(|toplevel| toplevel.done && !toplevel.closed && !toplevel.current.identifier.is_empty())
            .map(|toplevel| toplevel.current.clone())
            .collect()
    }

    pub fn create_session(&self, name: &str, cursor: bool) -> Option<CaptureSession> {
        if !self.capture_available() {
            return None;
        }
        let qh = self.qh()?;
        let source = {
            let globals = self.inner.globals.borrow();
            let output = globals.outputs.iter().find(|output| output.done && output.current.name == name)?;
            globals.sources.as_ref()?.create_source(&output.proxy, &qh, ())
        };
        self.make_session(source, cursor)
    }

    pub fn create_toplevel_session(&self, identifier: &str, cursor: bool) -> Option<CaptureSession> {
        if !self.capture_available() {
            return None;
        }
        let qh = self.qh()?;
        let source = {
            let globals = self.inner.globals.borrow();
            let manager = globals.toplevel_sources.as_ref()?;
            let toplevel = globals
                .toplevels
                .iter()
                .find(|toplevel| toplevel.done && !toplevel.closed && toplevel.current.identifier == identifier)?;
            manager.create_source(&toplevel.handle, &qh, ())
        };
        self.make_session(source, cursor)
    }

    fn make_session(&self, source: ExtImageCaptureSourceV1, cursor: bool) -> Option<CaptureSession> {
        let qh = self.qh()?;
        let id = self.next_id();
        let options = if cursor { Options::PaintCursors } else { Options::empty() };
        let session = {
            let globals = self.inner.globals.borrow();
            globals.copies.as_ref()?.create_session(&source, options, &qh, id)
        };
        // The session keeps its own reference to the source.
        source.destroy();
        let inner = Rc::new(SessionInner {
            id,
            wayland: Rc::downgrade(&self.inner),
            session: RefCell::new(Some(session)),
            frame: RefCell::new(None),
            frame_serial: Cell::new(0),
            pending_size: Cell::new((0, 0)),
            size: Cell::new((0, 0)),
            pending_argb: Cell::new(false),
            argb: Cell::new(false),
            pending_formats: RefCell::new(BTreeMap::new()),
            formats: RefCell::new(BTreeMap::new()),
            pending_device: Cell::new(0),
            device: Cell::new(0),
            stopped: Cell::new(false),
            transform: Cell::new(0),
            presentation_ns: Cell::new(0),
            damage: RefCell::new(Vec::new()),
            on_constraints_changed: RefCell::new(None),
            on_stopped: RefCell::new(None),
            on_frame_ready: RefCell::new(None),
            on_frame_failed: RefCell::new(None),
            disconnected: RefCell::new(Subscription::default()),
        });
        let weak = Rc::downgrade(&inner);
        *inner.disconnected.borrow_mut() = self.inner.disconnected.connect(move |_| {
            if let Some(session) = weak.upgrade() {
                session.connection_lost();
            }
        });
        self.inner.sessions.borrow_mut().insert(id, Rc::downgrade(&inner));
        self.flush();
        Some(CaptureSession { inner })
    }

    /// A wl_shm buffer over `fd`, in ARGB8888.
    pub fn create_shm_buffer(&self, fd: BorrowedFd, width: i32, height: i32, stride: i32) -> Option<WlBuffer> {
        let qh = self.qh()?;
        let globals = self.inner.globals.borrow();
        let shm = globals.shm.as_ref()?;
        let pool = shm.create_pool(fd, stride.wrapping_mul(height), &qh, ());
        let buffer = pool.create_buffer(0, width, height, stride, wl_shm::Format::Argb8888, &qh, ());
        pool.destroy();
        Some(buffer)
    }

    /// A buffer over planes the caller allocated, handed to `done` once the
    /// compositor has imported it, or as None when it refused. False
    /// without linux-dmabuf. A refusal is an event, not a protocol error,
    /// which is why this is asynchronous.
    pub fn create_dmabuf_buffer(
        &self,
        width: i32,
        height: i32,
        format: u32,
        modifier: u64,
        planes: &[DmaBufPlane],
        done: Box<dyn FnOnce(Option<WlBuffer>)>,
    ) -> bool {
        let Some(qh) = self.qh() else { return false };
        let id = self.next_id();
        let params = {
            let globals = self.inner.globals.borrow();
            let Some(dmabuf) = globals.dmabuf.as_ref() else { return false };
            if planes.is_empty() {
                return false;
            }
            let params = dmabuf.create_params(&qh, id);
            for (index, plane) in planes.iter().enumerate() {
                params.add(
                    plane.fd,
                    index as u32,
                    plane.offset,
                    plane.stride,
                    (modifier >> 32) as u32,
                    (modifier & 0xffff_ffff) as u32,
                );
            }
            params
        };
        params.create(width, height, format, Flags::empty());
        self.inner.imports.borrow_mut().insert(id, PendingImport { params, done });
        self.flush();
        true
    }

    pub fn flush(&self) {
        if self.inner.display.get().is_null() {
            return;
        }
        let connection = self.inner.connection.borrow().clone();
        if let Some(connection) = connection {
            match connection.flush() {
                Ok(()) => {}
                Err(WaylandError::Io(error)) if error.kind() == io::ErrorKind::WouldBlock => {}
                Err(_) => self.schedule_disconnect(),
            }
        }
    }

    // From inside a dispatch or a PipeWire callback the display cannot go
    // yet; the disconnect runs from the loop instead.
    fn schedule_disconnect(&self) {
        if self.inner.disconnect_pending.get() || self.inner.display.get().is_null() {
            return;
        }
        self.inner.disconnect_pending.set(true);
        let weak = self.inner.this.clone();
        danphe_base::event_loop::post(move || {
            if let Some(inner) = weak.upgrade() {
                WaylandCapture { inner }.disconnect();
            }
        });
    }

    // As wl_display_dispatch: what is queued, then what the socket has.
    fn dispatch(&self) {
        let inner = &self.inner;
        if inner.display.get().is_null() || inner.dispatching.get() {
            return;
        }
        inner.dispatching.set(true);
        let mut failed = false;
        {
            let mut queue = inner.queue.borrow_mut();
            let mut globals = inner.globals.borrow_mut();
            if let Some(queue) = queue.as_mut() {
                let guard = loop {
                    match queue.prepare_read() {
                        Some(guard) => break Some(guard),
                        None => {
                            if queue.dispatch_pending(&mut globals).is_err() {
                                failed = true;
                                break None;
                            }
                        }
                    }
                };
                if let Some(guard) = guard {
                    if let Some(connection) = inner.connection.borrow().as_ref() {
                        let _ = connection.flush();
                    }
                    failed = match guard.read() {
                        Ok(_) => false,
                        Err(WaylandError::Io(error)) => error.kind() != io::ErrorKind::WouldBlock,
                        Err(_) => true,
                    };
                    if !failed {
                        failed = queue.dispatch_pending(&mut globals).is_err();
                    }
                }
            }
        }
        self.run_deferred();
        inner.dispatching.set(false);
        if failed {
            self.disconnect();
        } else {
            self.flush();
        }
    }

    // The events sessions and imports wait for, in the order they came.
    fn run_deferred(&self) {
        loop {
            let deferred = std::mem::take(&mut self.inner.globals.borrow_mut().deferred);
            if deferred.is_empty() {
                return;
            }
            for event in deferred {
                match event {
                    Deferred::Session(id, event) => {
                        if let Some(session) = self.session(id) {
                            session.session_event(event);
                        }
                    }
                    Deferred::Frame(id, serial, event) => {
                        if let Some(session) = self.session(id) {
                            session.frame_event(serial, event);
                        }
                    }
                    Deferred::Import(id, buffer) => self.finish_import(id, buffer),
                }
            }
        }
    }

    fn session(&self, id: u64) -> Option<Rc<SessionInner>> {
        let session = self.inner.sessions.borrow().get(&id).and_then(Weak::upgrade);
        session.filter(|session| session.session.borrow().is_some())
    }

    fn finish_import(&self, id: u64, buffer: Option<WlBuffer>) {
        let import = self.inner.imports.borrow_mut().remove(&id);
        match import {
            Some(import) => (import.done)(buffer),
            // Failed already, at a disconnect.
            None => {
                if let Some(buffer) = buffer {
                    buffer.destroy();
                }
            }
        }
    }

    fn disconnect(&self) {
        let inner = &self.inner;
        inner.disconnect_pending.set(false);
        let display = inner.display.get();
        if display.is_null() {
            return;
        }
        warning!("Lost the Wayland display used for screen capture");
        // An import the compositor will never answer fails now, while its
        // session is still whole.
        let imports = std::mem::take(&mut *inner.imports.borrow_mut());
        for (_, import) in imports {
            import.params.destroy();
            (import.done)(None);
        }
        // Sessions release their objects while the display still exists.
        inner.disconnected.fire();
        if let Some(watch) = inner.watch.take() {
            inner.event_loop.unwatch(watch);
        }
        {
            let mut globals = inner.globals.borrow_mut();
            for output in globals.outputs.drain(..) {
                release_output(&output);
            }
            for toplevel in globals.toplevels.drain(..) {
                toplevel.handle.destroy();
            }
            if let Some(list) = globals.toplevel_list.take() {
                list.destroy();
            }
            if let Some(manager) = globals.toplevel_sources.take() {
                manager.destroy();
            }
            if let Some(dmabuf) = globals.dmabuf.take() {
                dmabuf.destroy();
            }
            if let Some(manager) = globals.copies.take() {
                manager.destroy();
            }
            if let Some(manager) = globals.sources.take() {
                manager.destroy();
            }
            if let Some(manager) = globals.xdg_outputs.take() {
                manager.destroy();
            }
            // Version 1 of wl_shm, and wl_registry, have no destructor request.
            globals.shm = None;
            globals.registry = None;
            globals.deferred.clear();
        }
        if let Some(connection) = inner.connection.borrow().as_ref() {
            let _ = connection.flush();
        }
        *inner.queue.borrow_mut() = None;
        *inner.qh.borrow_mut() = None;
        *inner.connection.borrow_mut() = None;
        // SAFETY: the display connect_to_display() opened, no longer used.
        unsafe { wl_display_disconnect(display) };
        inner.display.set(ptr::null_mut());
    }

    /// Disconnects, as the portal does when it ends.
    pub fn shut_down(&self) {
        self.disconnect();
    }
}

type Callback = RefCell<Option<Rc<dyn Fn()>>>;

struct SessionInner {
    id: u64,
    wayland: Weak<Inner>,
    session: RefCell<Option<ExtImageCopyCaptureSessionV1>>,
    frame: RefCell<Option<ExtImageCopyCaptureFrameV1>>,
    frame_serial: Cell<u64>,
    pending_size: Cell<(i32, i32)>,
    size: Cell<(i32, i32)>,
    pending_argb: Cell<bool>,
    argb: Cell<bool>,
    pending_formats: RefCell<BTreeMap<u32, Vec<u64>>>,
    formats: RefCell<BTreeMap<u32, Vec<u64>>>,
    pending_device: Cell<libc::dev_t>,
    device: Cell<libc::dev_t>,
    stopped: Cell<bool>,
    transform: Cell<u32>,
    presentation_ns: Cell<u64>,
    damage: RefCell<Vec<Rect>>,
    on_constraints_changed: Callback,
    on_stopped: Callback,
    on_frame_ready: RefCell<Option<Rc<dyn Fn(u64, u32, &[Rect])>>>,
    on_frame_failed: RefCell<Option<Rc<dyn Fn(u32)>>>,
    disconnected: RefCell<Subscription>,
}

/// One ext-image-copy-capture session on one source. The compositor allows
/// a single frame at a time, so a capture is refused while one is in flight.
pub struct CaptureSession {
    inner: Rc<SessionInner>,
}

fn call(callback: &Callback) {
    let callback = callback.borrow().clone();
    if let Some(callback) = callback {
        callback();
    }
}

impl SessionInner {
    fn wayland(&self) -> Option<WaylandCapture> {
        self.wayland.upgrade().map(|inner| WaylandCapture { inner })
    }

    fn flush(&self) {
        if let Some(wayland) = self.wayland() {
            wayland.flush();
        }
    }

    fn session_event(&self, event: ext_image_copy_capture_session_v1::Event) {
        use ext_image_copy_capture_session_v1::Event;
        match event {
            Event::BufferSize { width, height } => {
                let valid = width > 0 && height > 0 && width <= 16384 && height <= 16384;
                self.pending_size.set(if valid { (width as i32, height as i32) } else { (0, 0) });
                self.pending_argb.set(false);
            }
            Event::ShmFormat { format } => {
                if format == WEnum::Value(wl_shm::Format::Argb8888) {
                    self.pending_argb.set(true);
                }
            }
            Event::DmabufDevice { device } => {
                let mut value: libc::dev_t = 0;
                if device.len() == std::mem::size_of::<libc::dev_t>() {
                    value = libc::dev_t::from_ne_bytes(device.as_slice().try_into().unwrap());
                }
                self.pending_device.set(value);
                self.pending_formats.borrow_mut().clear();
            }
            Event::DmabufFormat { format, modifiers } => {
                let modifiers =
                    modifiers.chunks_exact(8).map(|bytes| u64::from_ne_bytes(bytes.try_into().unwrap())).collect();
                self.pending_formats.borrow_mut().insert(format, modifiers);
            }
            Event::Done => {
                self.size.set(self.pending_size.get());
                self.argb.set(self.pending_argb.get());
                self.device.set(self.pending_device.get());
                *self.formats.borrow_mut() = self.pending_formats.borrow().clone();
                call(&self.on_constraints_changed);
            }
            Event::Stopped => {
                if self.stopped.replace(true) {
                    return;
                }
                call(&self.on_stopped);
            }
            #[allow(unreachable_patterns)]
            _ => {}
        }
    }

    fn frame_event(&self, serial: u64, event: ext_image_copy_capture_frame_v1::Event) {
        use ext_image_copy_capture_frame_v1::Event;
        if self.frame.borrow().is_none() || self.frame_serial.get() != serial {
            return;
        }
        match event {
            Event::Transform { transform } => self.transform.set(match transform {
                WEnum::Value(transform) => transform as u32,
                WEnum::Unknown(raw) => raw,
            }),
            Event::Damage { x, y, width, height } => self.damage.borrow_mut().push(Rect::new(x, y, width, height)),
            Event::PresentationTime { tv_sec_hi, tv_sec_lo, tv_nsec } => self.presentation_ns.set(
                ((tv_sec_hi as u64) << 32 | tv_sec_lo as u64).wrapping_mul(1_000_000_000).wrapping_add(tv_nsec as u64),
            ),
            Event::Ready => {
                if let Some(frame) = self.frame.borrow_mut().take() {
                    frame.destroy();
                }
                let damage = std::mem::take(&mut *self.damage.borrow_mut());
                let callback = self.on_frame_ready.borrow().clone();
                if let Some(callback) = callback {
                    callback(self.presentation_ns.get(), self.transform.get(), &damage);
                }
            }
            Event::Failed { reason } => {
                if let Some(frame) = self.frame.borrow_mut().take() {
                    frame.destroy();
                }
                self.damage.borrow_mut().clear();
                let reason = match reason {
                    WEnum::Value(reason) => reason as u32,
                    WEnum::Unknown(raw) => raw,
                };
                let callback = self.on_frame_failed.borrow().clone();
                if let Some(callback) = callback {
                    callback(reason);
                }
            }
            #[allow(unreachable_patterns)]
            _ => {}
        }
    }

    fn connection_lost(&self) {
        if let Some(frame) = self.frame.borrow_mut().take() {
            frame.destroy();
        }
        if let Some(session) = self.session.borrow_mut().take() {
            session.destroy();
        }
        if !self.stopped.replace(true) {
            call(&self.on_stopped);
        }
    }

    fn cancel(&self) {
        let frame = self.frame.borrow_mut().take();
        if let Some(frame) = frame {
            frame.destroy();
            self.flush();
        }
    }
}

impl CaptureSession {
    pub fn buffer_size(&self) -> (i32, i32) {
        self.inner.size.get()
    }

    pub fn argb_supported(&self) -> bool {
        self.inner.argb.get()
    }

    /// DRM fourcc to modifiers the compositor renders into, with the device
    /// (st_rdev of a DRM node) to allocate on; empty when shared memory is
    /// all there is.
    pub fn dmabuf_formats(&self) -> BTreeMap<u32, Vec<u64>> {
        self.inner.formats.borrow().clone()
    }

    pub fn dmabuf_device(&self) -> libc::dev_t {
        self.inner.device.get()
    }

    pub fn capturing(&self) -> bool {
        self.inner.frame.borrow().is_some()
    }

    pub fn on_constraints_changed(&self, callback: impl Fn() + 'static) {
        *self.inner.on_constraints_changed.borrow_mut() = Some(Rc::new(callback));
    }

    pub fn on_stopped(&self, callback: impl Fn() + 'static) {
        *self.inner.on_stopped.borrow_mut() = Some(Rc::new(callback));
    }

    /// `damage` is in buffer coordinates, relative to this session's
    /// previous frame.
    pub fn on_frame_ready(&self, callback: impl Fn(u64, u32, &[Rect]) + 'static) {
        *self.inner.on_frame_ready.borrow_mut() = Some(Rc::new(callback));
    }

    pub fn on_frame_failed(&self, callback: impl Fn(u32) + 'static) {
        *self.inner.on_frame_failed.borrow_mut() = Some(Rc::new(callback));
    }

    /// `damage` is what changed in the buffer since it was last filled;
    /// empty means all of it.
    pub fn capture(&self, buffer: &WlBuffer, damage: &[Rect]) -> bool {
        let inner = &self.inner;
        let proxy = inner.session.borrow();
        let Some(session) = proxy.as_ref() else { return false };
        if inner.stopped.get() || inner.frame.borrow().is_some() {
            return false;
        }
        let Some(wayland) = inner.wayland() else { return false };
        let Some(qh) = wayland.qh() else { return false };
        let serial = inner.frame_serial.get() + 1;
        inner.frame_serial.set(serial);
        let frame = session.create_frame(&qh, (inner.id, serial));
        frame.attach_buffer(buffer);
        let (width, height) = inner.size.get();
        if damage.is_empty() {
            frame.damage_buffer(0, 0, width, height);
        } else {
            let whole = Rect::new(0, 0, width, height);
            for rect in damage {
                let clipped = rect.intersected(&whole);
                if !clipped.is_empty() {
                    frame.damage_buffer(clipped.x(), clipped.y(), clipped.width(), clipped.height());
                }
            }
        }
        frame.capture();
        *inner.frame.borrow_mut() = Some(frame);
        drop(proxy);
        wayland.flush();
        true
    }

    pub fn cancel(&self) {
        self.inner.cancel();
    }
}

impl Drop for CaptureSession {
    fn drop(&mut self) {
        let inner = &self.inner;
        inner.cancel();
        if let Some(session) = inner.session.borrow_mut().take() {
            session.destroy();
        }
        if let Some(wayland) = inner.wayland() {
            wayland.inner.sessions.borrow_mut().remove(&inner.id);
            wayland.flush();
        }
        inner.disconnected.borrow_mut().reset();
    }
}

// The events, into the connection's state; those for sessions and imports
// wait until the read is done.

impl Dispatch<WlRegistry, ()> for Globals {
    fn event(state: &mut Self, registry: &WlRegistry, event: wl_registry::Event, _: &(), _: &Connection, qh: &Qh) {
        match event {
            wl_registry::Event::Global { name, interface, version } => {
                if interface == WlOutput::interface().name {
                    state.next_output += 1;
                    let id = state.next_output;
                    let proxy = registry.bind::<WlOutput, _, _>(name, version.min(4), qh, id);
                    state.outputs.push(Output {
                        proxy,
                        xdg_output: None,
                        global: name,
                        id,
                        pending: CaptureOutput::default(),
                        current: CaptureOutput::default(),
                        done: false,
                    });
                    state.bind_xdg_outputs(qh);
                } else if interface == WlShm::interface().name {
                    state.shm = Some(registry.bind(name, 1, qh, ()));
                } else if interface == ZxdgOutputManagerV1::interface().name {
                    state.xdg_outputs = Some(registry.bind(name, version.min(3), qh, ()));
                    state.bind_xdg_outputs(qh);
                } else if interface == ExtOutputImageCaptureSourceManagerV1::interface().name {
                    state.sources = Some(registry.bind(name, 1, qh, ()));
                } else if interface == ExtImageCopyCaptureManagerV1::interface().name {
                    state.copies = Some(registry.bind(name, 1, qh, ()));
                } else if interface == ExtForeignToplevelImageCaptureSourceManagerV1::interface().name {
                    state.toplevel_sources = Some(registry.bind(name, 1, qh, ()));
                } else if interface == ExtForeignToplevelListV1::interface().name {
                    state.toplevel_list = Some(registry.bind(name, 1, qh, ()));
                } else if interface == ZwpLinuxDmabufV1::interface().name {
                    // Only create_params is used; the compositor's own capture
                    // constraints say which formats to allocate.
                    state.dmabuf = Some(registry.bind(name, version.min(4), qh, ()));
                }
            }
            wl_registry::Event::GlobalRemove { name } => {
                if let Some(index) = state.outputs.iter().position(|output| output.global == name) {
                    release_output(&state.outputs.remove(index));
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<WlOutput, u64> for Globals {
    fn event(state: &mut Self, _: &WlOutput, event: wl_output::Event, id: &u64, _: &Connection, _: &Qh) {
        let Some(output) = state.output(*id) else { return };
        match event {
            wl_output::Event::Geometry { x, y, .. } => {
                if output.xdg_output.is_none() {
                    output.pending.logical_position = (x, y);
                }
            }
            wl_output::Event::Mode { flags, width, height, refresh } => {
                let current = match flags {
                    WEnum::Value(flags) => flags.contains(wl_output::Mode::Current),
                    WEnum::Unknown(raw) => raw & 1 != 0,
                };
                if !current {
                    return;
                }
                output.pending.refresh_milli_hz = refresh;
                if output.xdg_output.is_none() {
                    output.pending.logical_size = (width, height);
                }
            }
            wl_output::Event::Done => {
                output.current = output.pending.clone();
                output.done = true;
            }
            wl_output::Event::Name { name } => output.pending.name = name,
            wl_output::Event::Description { description } => output.pending.description = description,
            _ => {}
        }
    }
}

impl Dispatch<ZxdgOutputV1, u64> for Globals {
    fn event(state: &mut Self, _: &ZxdgOutputV1, event: zxdg_output_v1::Event, id: &u64, _: &Connection, _: &Qh) {
        let Some(output) = state.output(*id) else { return };
        match event {
            zxdg_output_v1::Event::LogicalPosition { x, y } => output.pending.logical_position = (x, y),
            zxdg_output_v1::Event::LogicalSize { width, height } => output.pending.logical_size = (width, height),
            // Version 3 folds done into wl_output.done.
            _ => {}
        }
    }
}

impl Dispatch<ExtForeignToplevelListV1, ()> for Globals {
    fn event(
        state: &mut Self,
        _: &ExtForeignToplevelListV1,
        event: ext_foreign_toplevel_list_v1::Event,
        _: &(),
        _: &Connection,
        _: &Qh,
    ) {
        if let ext_foreign_toplevel_list_v1::Event::Toplevel { toplevel } = event {
            // A closed window's handle is dropped once a new one arrives.
            state.toplevels.retain(|other| {
                if other.closed {
                    other.handle.destroy();
                }
                !other.closed
            });
            state.toplevels.push(Toplevel {
                handle: toplevel,
                pending: CaptureToplevel::default(),
                current: CaptureToplevel::default(),
                done: false,
                closed: false,
            });
        }
    }

    event_created_child!(Globals, ExtForeignToplevelListV1, [
        ext_foreign_toplevel_list_v1::EVT_TOPLEVEL_OPCODE => (ExtForeignToplevelHandleV1, ()),
    ]);
}

impl Dispatch<ExtForeignToplevelHandleV1, ()> for Globals {
    fn event(
        state: &mut Self,
        handle: &ExtForeignToplevelHandleV1,
        event: ext_foreign_toplevel_handle_v1::Event,
        _: &(),
        _: &Connection,
        _: &Qh,
    ) {
        let Some(toplevel) = state.toplevel(handle) else { return };
        match event {
            ext_foreign_toplevel_handle_v1::Event::Closed => toplevel.closed = true,
            ext_foreign_toplevel_handle_v1::Event::Done => {
                toplevel.current = toplevel.pending.clone();
                toplevel.done = true;
            }
            ext_foreign_toplevel_handle_v1::Event::Title { title } => toplevel.pending.title = title,
            ext_foreign_toplevel_handle_v1::Event::AppId { app_id } => toplevel.pending.app_id = app_id,
            ext_foreign_toplevel_handle_v1::Event::Identifier { identifier } => {
                toplevel.pending.identifier = identifier
            }
            #[allow(unreachable_patterns)]
            _ => {}
        }
    }
}

impl Dispatch<ExtImageCopyCaptureSessionV1, u64> for Globals {
    fn event(
        state: &mut Self,
        _: &ExtImageCopyCaptureSessionV1,
        event: ext_image_copy_capture_session_v1::Event,
        id: &u64,
        _: &Connection,
        _: &Qh,
    ) {
        state.deferred.push(Deferred::Session(*id, event));
    }
}

impl Dispatch<ExtImageCopyCaptureFrameV1, (u64, u64)> for Globals {
    fn event(
        state: &mut Self,
        _: &ExtImageCopyCaptureFrameV1,
        event: ext_image_copy_capture_frame_v1::Event,
        data: &(u64, u64),
        _: &Connection,
        _: &Qh,
    ) {
        state.deferred.push(Deferred::Frame(data.0, data.1, event));
    }
}

impl Dispatch<ZwpLinuxBufferParamsV1, u64> for Globals {
    fn event(
        state: &mut Self,
        params: &ZwpLinuxBufferParamsV1,
        event: zwp_linux_buffer_params_v1::Event,
        id: &u64,
        _: &Connection,
        _: &Qh,
    ) {
        let buffer = match event {
            zwp_linux_buffer_params_v1::Event::Created { buffer } => Some(buffer),
            _ => None,
        };
        params.destroy();
        state.deferred.push(Deferred::Import(*id, buffer));
    }

    event_created_child!(Globals, ZwpLinuxBufferParamsV1, [
        zwp_linux_buffer_params_v1::EVT_CREATED_OPCODE => (WlBuffer, ()),
    ]);
}

// Objects whose events the portal has no use for.
macro_rules! ignore_events {
    ($($interface:ty => $module:ident),* $(,)?) => {
        $(impl Dispatch<$interface, ()> for Globals {
            fn event(_: &mut Self, _: &$interface, _: $module::Event, _: &(), _: &Connection, _: &Qh) {}
        })*
    };
}

ignore_events!(
    WlShm => wl_shm,
    WlShmPool => wl_shm_pool,
    WlBuffer => wl_buffer,
    ZxdgOutputManagerV1 => zxdg_output_manager_v1,
    ZwpLinuxDmabufV1 => zwp_linux_dmabuf_v1,
    ExtOutputImageCaptureSourceManagerV1 => ext_output_image_capture_source_manager_v1,
    ExtForeignToplevelImageCaptureSourceManagerV1 => ext_foreign_toplevel_image_capture_source_manager_v1,
    ExtImageCaptureSourceV1 => ext_image_capture_source_v1,
    ExtImageCopyCaptureManagerV1 => ext_image_copy_capture_manager_v1,
);
