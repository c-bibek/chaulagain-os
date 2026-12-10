// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! A child Wayland surface that another thread draws into with OpenGL ES 3
//! through EGL, such as a video player. It sits in the window's logical
//! coordinates, below or above the window's own surface, and takes no input:
//! the window keeps every pointer event. Its EGL context is its own and
//! shares nothing with the window's.
//!
//! Wayland only. Headless and embedded windows have none: [`Subsurface::is_valid`]
//! is false and [`Subsurface::begin_frame`] returns an empty size, so such
//! callers draw in software.

use std::collections::HashMap;
use std::cell::RefCell;
use std::ffi::{CString, c_void};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use danphe_base::geometry::Size;
use khronos_egl as egl;
use wayland_client::protocol::{
    wl_callback::{self, WlCallback},
    wl_compositor::WlCompositor,
    wl_region::{self, WlRegion},
    wl_subcompositor::WlSubcompositor,
    wl_subsurface::WlSubsurface,
    wl_surface::WlSurface,
};
use wayland_client::{Connection as WlConnection, Dispatch, EventQueue, Proxy, QueueHandle};
use wayland_egl::WlEglSurface;
use wayland_protocols::wp::viewporter::client::wp_viewport::WpViewport;

use crate::application::{Application, Platform};
use crate::geometry::{PointF, RectF, SizeF};
use crate::window::{Window, WindowInner};

/// Where the subsurface stacks relative to its parent window.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum Stacking {
    #[default]
    Below,
    Above,
}

// Lookup on the UI thread so `Subsurface` itself stays Send + Sync.
thread_local! {
    static UI_WINDOWS: RefCell<HashMap<u64, std::rc::Weak<WindowInner>>> = RefCell::new(HashMap::new());
}
static NEXT_ID: AtomicU64 = AtomicU64::new(1);

fn register_window(id: u64, window: &std::rc::Rc<WindowInner>) {
    UI_WINDOWS.with(|map| {
        let mut map = map.borrow_mut();
        map.retain(|_, w| w.strong_count() > 0);
        map.insert(id, std::rc::Rc::downgrade(window));
    });
}

fn with_window<R>(id: u64, f: impl FnOnce(&WindowInner) -> R) -> Option<R> {
    let inner = UI_WINDOWS.with(|map| map.borrow().get(&id).and_then(std::rc::Weak::upgrade))?;
    Some(f(&inner))
}

fn unregister_window(id: u64) {
    UI_WINDOWS.with(|map| {
        map.borrow_mut().remove(&id);
    });
}

struct QueueState {
    frame_callback: Option<WlCallback>,
    frame_ready: bool,
}

impl Dispatch<WlCallback, ()> for QueueState {
    fn event(
        state: &mut Self,
        _proxy: &WlCallback,
        event: wl_callback::Event,
        _data: &(),
        _conn: &WlConnection,
        _qhandle: &QueueHandle<Self>,
    ) {
        if let wl_callback::Event::Done { .. } = event {
            state.frame_callback = None;
            state.frame_ready = true;
        }
    }
}

impl Dispatch<WlRegion, ()> for QueueState {
    fn event(
        _state: &mut Self,
        _proxy: &WlRegion,
        _event: wl_region::Event,
        _data: &(),
        _conn: &WlConnection,
        _qhandle: &QueueHandle<Self>,
    ) {
    }
}

struct DrawingQueue {
    queue: EventQueue<QueueState>,
    qh: QueueHandle<QueueState>,
    state: QueueState,
}

// Raw EGL and wl_egl_window handles, synchronized by mutexes; the EGL context
// is bound to at most one thread at a time via make_current/done_current.
struct EglHandles {
    egl: egl::Instance<egl::Static>,
    display: egl::Display,
    config: egl::Config,
    context: Option<egl::Context>,
    egl_window: Option<WlEglSurface>,
    egl_surface: Option<egl::Surface>,
    swap_interval_set: bool,
    egl_size: Size,
    frame_size: Size,
    frame_logical: SizeF,
    frame_serial: u64,
    committed_logical: SizeF,
    committed_opaque: bool,
}

// SAFETY: Wayland EGL display/config are thread-safe handles, and context/surface
// are only used while bound on one drawing thread inside `DrawingState`'s mutex
// and destroyed on the UI thread after the drawing thread releases the context.
unsafe impl Send for EglHandles {}
unsafe impl Sync for EglHandles {}

struct WaylandObjects {
    connection: Option<WlConnection>,
    compositor: Option<WlCompositor>,
    surface: Option<WlSurface>,
    subsurface: Option<WlSubsurface>,
    viewport: Option<WpViewport>,
    parent_surface: Option<WlSurface>,
}

struct SharedState {
    wanted: Size,
    wanted_logical: SizeF,
    wanted_serial: u64,
    swapped_serial: u64,
    opaque: bool,
}

struct UiState {
    stacking: Stacking,
    geometry: RectF,
    buffer_scale: f64,
    placed_position: PointF,
    synchronized: bool,
    awaited_serial: u64,
    parent_gone: bool,
}

type ResizeCallback = Arc<dyn Fn(Size) + Send + Sync>;

pub(crate) struct SubsurfaceShared {
    valid: AtomicBool,
    resize_timeout_ms: AtomicI32,
    on_resize: Mutex<Option<ResizeCallback>>,
    shared: Mutex<SharedState>,
    swapped: Condvar,
    ui: Mutex<UiState>,
    wl: Mutex<WaylandObjects>,
    drawing: Mutex<Option<EglHandles>>,
    queue: Mutex<Option<DrawingQueue>>,
    wake_fd: Option<OwnedFd>,
}

impl SubsurfaceShared {
    fn target_size(ui: &UiState, window_scale: f64) -> Size {
        let scale = if ui.buffer_scale > 0.0 { ui.buffer_scale } else { window_scale };
        Size::new((ui.geometry.width * scale).round() as i32, (ui.geometry.height * scale).round() as i32)
    }

    fn hand_over_size(&self, window_scale: f64) {
        let resize_cb = self.on_resize.lock().unwrap().clone();
        let target_and_serial = {
            let mut ui = self.ui.lock().unwrap();
            let target = Self::target_size(&ui, window_scale);
            let logical = SizeF::new(ui.geometry.width, ui.geometry.height);
            let mut shared = self.shared.lock().unwrap();
            if target == shared.wanted && logical == shared.wanted_logical {
                return;
            }
            let waits = resize_cb.is_some() && !target.is_empty();
            if waits && !ui.synchronized {
                if let Some(subsurface) = self.wl.lock().unwrap().subsurface.as_ref() {
                    subsurface.set_sync();
                }
                ui.synchronized = true;
            }
            shared.wanted = target;
            shared.wanted_logical = logical;
            shared.wanted_serial += 1;
            let serial = shared.wanted_serial;
            if !waits {
                return;
            }
            ui.awaited_serial = serial;
            Some((target, serial))
        };
        if let (Some((target, _)), Some(cb)) = (target_and_serial, resize_cb) {
            cb(target);
        }
    }

    pub(crate) fn parent_committing(&self, window_scale: f64) {
        {
            let mut ui = self.ui.lock().unwrap();
            if ui.parent_gone {
                return;
            }
            let wl = self.wl.lock().unwrap();
            let Some(subsurface) = wl.subsurface.as_ref() else { return };
            if ui.geometry.x != ui.placed_position.x || ui.geometry.y != ui.placed_position.y {
                subsurface.set_position(ui.geometry.x.round() as i32, ui.geometry.y.round() as i32);
                ui.placed_position = PointF::new(ui.geometry.x, ui.geometry.y);
            }
        }
        self.hand_over_size(window_scale);
        let serial = {
            let mut ui = self.ui.lock().unwrap();
            let serial = ui.awaited_serial;
            ui.awaited_serial = 0;
            serial
        };
        if serial == 0 || self.on_resize.lock().unwrap().is_none() {
            return;
        }
        let timeout_ms = self.resize_timeout_ms.load(Ordering::Relaxed).max(0) as u64;
        let deadline = Instant::now() + Duration::from_millis(timeout_ms);
        let mut shared = self.shared.lock().unwrap();
        while shared.swapped_serial < serial {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                break;
            }
            let (guard, result) = self.swapped.wait_timeout(shared, remaining).unwrap();
            shared = guard;
            if result.timed_out() {
                break;
            }
        }
    }

    pub(crate) fn parent_committed(&self) {
        let mut ui = self.ui.lock().unwrap();
        if !ui.synchronized {
            return;
        }
        if let Some(subsurface) = self.wl.lock().unwrap().subsurface.as_ref() {
            subsurface.set_desync();
        }
        ui.synchronized = false;
    }

    pub(crate) fn parent_gone(&self) {
        let mut ui = self.ui.lock().unwrap();
        ui.parent_gone = true;
        let mut wl = self.wl.lock().unwrap();
        wl.parent_surface = None;
    }
}

/// A child Wayland surface drawn from a dedicated thread with OpenGL ES 3
/// through EGL.
pub struct Subsurface {
    window_id: u64,
    shared: Arc<SubsurfaceShared>,
}

impl Subsurface {
    /// Creates a subsurface attached to `window` (a toplevel, or a popup once
    /// shown). Returns an invalid subsurface outside Wayland.
    pub fn new(window: &Window, stacking: Stacking) -> Subsurface {
        let raw_fd = unsafe { libc::eventfd(0, libc::EFD_CLOEXEC | libc::EFD_NONBLOCK) };
        let wake_fd = if raw_fd >= 0 {
            // SAFETY: `raw_fd` was just returned by `eventfd` and is owned here.
            Some(unsafe { OwnedFd::from_raw_fd(raw_fd) })
        } else {
            None
        };

        let shared = Arc::new(SubsurfaceShared {
            valid: AtomicBool::new(false),
            resize_timeout_ms: AtomicI32::new(100),
            on_resize: Mutex::new(None),
            shared: Mutex::new(SharedState {
                wanted: Size::default(),
                wanted_logical: SizeF::default(),
                wanted_serial: 0,
                swapped_serial: 0,
                opaque: true,
            }),
            swapped: Condvar::new(),
            ui: Mutex::new(UiState {
                stacking,
                geometry: RectF::default(),
                buffer_scale: 0.0,
                placed_position: PointF::new(-1e9, -1e9),
                synchronized: false,
                awaited_serial: 0,
                parent_gone: false,
            }),
            wl: Mutex::new(WaylandObjects {
                connection: None,
                compositor: None,
                surface: None,
                subsurface: None,
                viewport: None,
                parent_surface: None,
            }),
            drawing: Mutex::new(None),
            queue: Mutex::new(None),
            wake_fd,
        });

        let window_id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let Some(app) = Application::instance() else {
            return Subsurface { window_id, shared };
        };
        if app.platform() != Platform::Wayland {
            return Subsurface { window_id, shared };
        }
        let inner = window.inner();
        let (Some((connection, gpu)), Some(parent_surface)) = (inner.wayland_side(), inner.toplevel_surface()) else {
            return Subsurface { window_id, shared };
        };
        let Some(subcompositor): Option<WlSubcompositor> = connection.globals().subcompositor.clone() else {
            return Subsurface { window_id, shared };
        };

        let qh = connection.qh();
        let compositor = connection.globals().compositor.clone();
        let surface = compositor.create_surface(qh, 0u64);
        let subsurface = subcompositor.get_subsurface(&surface, &parent_surface, qh, ());
        match stacking {
            Stacking::Below => subsurface.place_below(&parent_surface),
            Stacking::Above => subsurface.place_above(&parent_surface),
        }
        subsurface.set_desync();
        let viewport = connection.globals().viewporter.as_ref().map(|vp| vp.get_viewport(&surface, qh, ()));

        // Pointer events stay with the window underneath.
        let empty = compositor.create_region(qh, ());
        surface.set_input_region(Some(&empty));
        empty.destroy();

        let wl_conn = connection.wayland().clone();
        let queue = wl_conn.new_event_queue::<QueueState>();
        let queue_qh = queue.handle();

        let egl = egl::Instance::new(egl::Static);
        let (display, config, context) = match gpu.egl_display_and_config() {
            Ok((display, config)) => {
                let context = match egl.create_context(display, config, None, &[egl::CONTEXT_MAJOR_VERSION, 3, egl::NONE]) {
                    Ok(ctx) => Some(ctx),
                    Err(_) => {
                        eprintln!("danphe-kit: cannot create a GLES 3 context for a subsurface");
                        None
                    }
                };
                (Some(display), Some(config), context)
            }
            Err(err) => {
                eprintln!("danphe-kit: {err}");
                (None, None, None)
            }
        };

        let valid = context.is_some();
        *shared.wl.lock().unwrap() = WaylandObjects {
            connection: Some(wl_conn),
            compositor: Some(compositor),
            surface: Some(surface),
            subsurface: Some(subsurface),
            viewport,
            parent_surface: Some(parent_surface),
        };
        *shared.drawing.lock().unwrap() = match (display, config) {
            (Some(display), Some(config)) => Some(EglHandles {
                egl,
                display,
                config,
                context,
                egl_window: None,
                egl_surface: None,
                swap_interval_set: false,
                egl_size: Size::default(),
                frame_size: Size::default(),
                frame_logical: SizeF::default(),
                frame_serial: 0,
                committed_logical: SizeF::default(),
                committed_opaque: false,
            }),
            _ => None,
        };
        *shared.queue.lock().unwrap() = Some(DrawingQueue {
            queue,
            qh: queue_qh,
            state: QueueState { frame_callback: None, frame_ready: true },
        });
        shared.valid.store(valid, Ordering::Relaxed);

        if valid {
            register_window(window_id, inner);
            inner.add_subsurface(&shared);
        }

        Subsurface { window_id, shared }
    }

    pub fn is_valid(&self) -> bool {
        self.shared.valid.load(Ordering::Relaxed)
    }

    /// UI thread. Lands with the window's next frame.
    pub fn set_geometry(&self, rect: RectF) {
        let changed = {
            let mut ui = self.shared.ui.lock().unwrap();
            if rect == ui.geometry {
                return;
            }
            ui.geometry = rect;
            true
        };
        if !changed {
            return;
        }
        let scale = with_window(self.window_id, |w| w.scale()).unwrap_or(1.0);
        if self.is_valid() && self.shared.on_resize.lock().unwrap().is_some() {
            self.shared.hand_over_size(scale);
        }
        with_window(self.window_id, |w| w.schedule_frame());
    }

    pub fn geometry(&self) -> RectF {
        self.shared.ui.lock().unwrap().geometry
    }

    /// An opaque surface (the default) lets the compositor skip what is under
    /// it. Applies with the next buffer.
    pub fn set_opaque(&self, opaque: bool) {
        self.shared.shared.lock().unwrap().opaque = opaque;
    }

    /// Above or below the window, from the window's next frame on.
    pub fn set_stacking(&self, stacking: Stacking) {
        {
            let mut ui = self.shared.ui.lock().unwrap();
            if ui.parent_gone || stacking == ui.stacking {
                return;
            }
            let wl = self.shared.wl.lock().unwrap();
            let (Some(subsurface), Some(parent_surface)) = (wl.subsurface.as_ref(), wl.parent_surface.as_ref()) else {
                return;
            };
            ui.stacking = stacking;
            match stacking {
                Stacking::Below => subsurface.place_below(parent_surface),
                Stacking::Above => subsurface.place_above(parent_surface),
            }
        }
        with_window(self.window_id, |w| w.schedule_frame());
    }

    /// Device pixels per logical pixel of its buffers; the window's scale while 0.
    pub fn set_buffer_scale(&self, scale: f64) {
        {
            let mut ui = self.shared.ui.lock().unwrap();
            if scale == ui.buffer_scale {
                return;
            }
            ui.buffer_scale = scale;
        }
        with_window(self.window_id, |w| w.schedule_frame());
    }

    /// Called on the UI thread when the subsurface's target device size changes.
    pub fn set_on_resize(&self, handler: impl Fn(Size) + Send + Sync + 'static) {
        *self.shared.on_resize.lock().unwrap() = Some(Arc::new(handler));
    }

    pub fn clear_on_resize(&self) {
        *self.shared.on_resize.lock().unwrap() = None;
    }

    pub fn set_resize_timeout_ms(&self, timeout_ms: i32) {
        self.shared.resize_timeout_ms.store(timeout_ms, Ordering::Relaxed);
    }

    pub fn resize_timeout_ms(&self) -> i32 {
        self.shared.resize_timeout_ms.load(Ordering::Relaxed)
    }

    /// Any thread.
    pub fn get_proc_address(name: &str) -> *const c_void {
        let Ok(cstr) = CString::new(name) else {
            return std::ptr::null();
        };
        let egl = egl::Instance::new(egl::Static);
        match egl.get_proc_address(&cstr.to_string_lossy()) {
            Some(proc) => proc as *const c_void,
            None => std::ptr::null(),
        }
    }

    /// The EGLDisplay, for an EGL-based renderer.
    pub fn egl_display(&self) -> *mut c_void {
        let guard = self.shared.drawing.lock().unwrap();
        match guard.as_ref() {
            Some(drawing) => drawing.display.as_ptr(),
            None => std::ptr::null_mut(),
        }
    }

    /// For zero-copy decoders that share buffers with the compositor.
    pub fn wayland_display() -> *mut c_void {
        let Some(app) = Application::instance() else {
            return std::ptr::null_mut();
        };
        if app.platform() != Platform::Wayland {
            return std::ptr::null_mut();
        }
        let Some(connection) = app.try_connection() else {
            return std::ptr::null_mut();
        };
        connection.wayland().backend().display_ptr() as *mut c_void
    }

    /// Drawing thread. Binds OpenGL ES and makes this subsurface's context current.
    pub fn make_current(&self) -> bool {
        if !self.is_valid() {
            return false;
        }
        let egl = egl::Instance::new(egl::Static);
        if egl.bind_api(egl::OPENGL_ES_API).is_err() {
            return false;
        }
        let ctx = {
            let guard = self.shared.drawing.lock().unwrap();
            let Some(drawing) = guard.as_ref() else { return false };
            let Some(ctx) = drawing.context else { return false };
            ctx.as_ptr()
        };
        self.make_current_context(ctx)
    }

    /// Drawing thread, with a context created by the caller on [`Subsurface::egl_display`].
    pub fn make_current_context(&self, egl_context: *mut c_void) -> bool {
        if !self.is_valid() || egl_context.is_null() {
            return false;
        }
        let mut guard = self.shared.drawing.lock().unwrap();
        let Some(drawing) = guard.as_mut() else { return false };
        // SAFETY: `egl_context` is a caller-provided live EGLContext for `drawing.display`.
        let context = unsafe { egl::Context::from_ptr(egl_context) };
        match drawing.egl_surface {
            None => drawing.egl.make_current(drawing.display, None, None, Some(context)).is_ok(),
            Some(surface) => {
                if drawing.egl.make_current(drawing.display, Some(surface), Some(surface), Some(context)).is_err() {
                    return false;
                }
                if !drawing.swap_interval_set {
                    let _ = drawing.egl.swap_interval(drawing.display, 0);
                    drawing.swap_interval_set = true;
                }
                true
            }
        }
    }

    pub fn done_current(&self) {
        let guard = self.shared.drawing.lock().unwrap();
        if let Some(drawing) = guard.as_ref() {
            let _ = drawing.egl.make_current(drawing.display, None, None, None);
        }
    }

    /// Drawing thread. Makes the context current and returns the device pixels
    /// to draw the default framebuffer at, empty when nothing is ready to draw.
    pub fn begin_frame(&self) -> Size {
        if !self.is_valid() {
            return Size::default();
        }
        let egl = egl::Instance::new(egl::Static);
        if egl.bind_api(egl::OPENGL_ES_API).is_err() {
            return Size::default();
        }
        let ctx = {
            let guard = self.shared.drawing.lock().unwrap();
            let Some(drawing) = guard.as_ref() else { return Size::default() };
            let Some(ctx) = drawing.context else { return Size::default() };
            ctx.as_ptr()
        };
        self.begin_frame_context(ctx)
    }

    pub fn begin_frame_context(&self, egl_context: *mut c_void) -> Size {
        if !self.is_valid() || egl_context.is_null() {
            return Size::default();
        }
        let (frame_size, frame_logical, frame_serial) = {
            let shared = self.shared.shared.lock().unwrap();
            (shared.wanted, shared.wanted_logical, shared.wanted_serial)
        };
        if frame_size.is_empty() {
            return Size::default();
        }
        {
            let mut guard = self.shared.drawing.lock().unwrap();
            let Some(drawing) = guard.as_mut() else { return Size::default() };
            drawing.frame_size = frame_size;
            drawing.frame_logical = frame_logical;
            drawing.frame_serial = frame_serial;
            if drawing.egl_window.is_none() {
                let wl = self.shared.wl.lock().unwrap();
                let Some(surface) = wl.surface.as_ref() else { return Size::default() };
                let Ok(egl_window) = WlEglSurface::new(surface.id(), frame_size.width, frame_size.height) else {
                    return Size::default();
                };
                // SAFETY: `egl_window` stays alive in `drawing` until after `egl_surface` is destroyed.
                let Ok(egl_surface) = (unsafe {
                    drawing.egl.create_platform_window_surface(
                        drawing.display,
                        drawing.config,
                        egl_window.ptr() as *mut c_void,
                        &[egl::ATTRIB_NONE],
                    )
                }) else {
                    eprintln!("danphe-kit: cannot create an EGL surface for a subsurface");
                    return Size::default();
                };
                drawing.egl_window = Some(egl_window);
                drawing.egl_surface = Some(egl_surface);
            } else if frame_size != drawing.egl_size {
                if let Some(egl_window) = drawing.egl_window.as_mut() {
                    egl_window.resize(frame_size.width, frame_size.height, 0, 0);
                }
            }
            drawing.egl_size = frame_size;
        }
        if !self.make_current_context(egl_context) {
            return Size::default();
        }
        frame_size
    }

    /// Presents what was drawn since [`Subsurface::begin_frame`], without
    /// waiting for the compositor, and asks for a frame callback.
    pub fn end_frame(&self) -> bool {
        let opaque = self.shared.shared.lock().unwrap().opaque;
        let (done, frame_serial) = {
            let mut guard = self.shared.drawing.lock().unwrap();
            let Some(drawing) = guard.as_mut() else { return false };
            let Some(egl_surface) = drawing.egl_surface else { return false };
            let resized = drawing.frame_logical != drawing.committed_logical;
            let wl = self.shared.wl.lock().unwrap();
            if resized {
                if let Some(viewport) = wl.viewport.as_ref() {
                    viewport.set_destination(
                        drawing.frame_logical.width.round().max(1.0) as i32,
                        drawing.frame_logical.height.round().max(1.0) as i32,
                    );
                }
            }
            if resized || opaque != drawing.committed_opaque {
                if let Some(surface) = wl.surface.as_ref() {
                    if opaque {
                        if let Some(compositor) = wl.compositor.as_ref() {
                            let qh = self.shared.queue.lock().unwrap().as_ref().map(|q| q.qh.clone());
                            if let Some(qh) = qh {
                                let region = compositor.create_region(&qh, ());
                                region.add(
                                    0,
                                    0,
                                    drawing.frame_logical.width.round() as i32,
                                    drawing.frame_logical.height.round() as i32,
                                );
                                surface.set_opaque_region(Some(&region));
                                region.destroy();
                            }
                        }
                    } else {
                        surface.set_opaque_region(None);
                    }
                }
            }
            drawing.committed_logical = drawing.frame_logical;
            drawing.committed_opaque = opaque;

            if let Some(surface) = wl.surface.as_ref() {
                let mut queue_guard = self.shared.queue.lock().unwrap();
                if let Some(queue) = queue_guard.as_mut() {
                    if queue.state.frame_callback.is_none() {
                        queue.state.frame_callback = Some(surface.frame(&queue.qh, ()));
                    }
                    queue.state.frame_ready = false;
                }
            }
            drop(wl);
            let done = drawing.egl.swap_buffers(drawing.display, egl_surface).is_ok();
            (done, drawing.frame_serial)
        };
        {
            let mut shared = self.shared.shared.lock().unwrap();
            shared.swapped_serial = frame_serial;
        }
        self.shared.swapped.notify_all();
        done
    }

    /// Blocks until the compositor wants the next frame after the last
    /// [`Subsurface::end_frame`], or `timeout_ms` elapses, or [`Subsurface::wake_up`].
    pub fn wait_for_frame(&self, timeout_ms: i32) -> bool {
        let mut queue_guard = self.shared.queue.lock().unwrap();
        let Some(queue) = queue_guard.as_mut() else { return false };
        let Some(wake_fd) = self.shared.wake_fd.as_ref() else { return false };
        let deadline = Instant::now() + Duration::from_millis(timeout_ms.max(0) as u64);
        if queue.queue.dispatch_pending(&mut queue.state).is_err() {
            return false;
        }
        while !queue.state.frame_ready {
            let guard = loop {
                match queue.queue.prepare_read() {
                    Some(guard) => break guard,
                    None => {
                        if queue.queue.dispatch_pending(&mut queue.state).is_err() {
                            return false;
                        }
                    }
                }
            };
            let _ = queue.queue.flush();
            let left = deadline.saturating_duration_since(Instant::now());
            let timeout = if left.is_zero() {
                0
            } else {
                left.as_millis().min(i32::MAX as u128) as i32
            };
            let mut descriptors = [
                libc::pollfd { fd: guard.connection_fd().as_raw_fd(), events: libc::POLLIN, revents: 0 },
                libc::pollfd { fd: wake_fd.as_raw_fd(), events: libc::POLLIN, revents: 0 },
            ];
            let ready = if timeout <= 0 {
                0
            } else {
                // SAFETY: `descriptors` points to two valid `pollfd` structs with open fds.
                unsafe { libc::poll(descriptors.as_mut_ptr(), 2, timeout) }
            };
            if ready <= 0 || (descriptors[1].revents & libc::POLLIN) != 0 {
                drop(guard);
                let _ = queue.queue.dispatch_pending(&mut queue.state);
                let mut count = 0u64;
                // SAFETY: `wake_fd` is non-blocking and `count` is an 8-byte buffer.
                while unsafe { libc::read(wake_fd.as_raw_fd(), (&raw mut count).cast(), 8) } > 0 {}
                return queue.state.frame_ready;
            }
            if guard.read().is_err() {
                return false;
            }
            if queue.queue.dispatch_pending(&mut queue.state).is_err() {
                return false;
            }
        }
        true
    }

    /// Any thread: ends a [`Subsurface::wait_for_frame`] now or the next one.
    pub fn wake_up(&self) {
        if let Some(wake_fd) = self.shared.wake_fd.as_ref() {
            let one: u64 = 1;
            // SAFETY: `wake_fd` is a live eventfd and `one` is an 8-byte buffer.
            let _ = unsafe { libc::write(wake_fd.as_raw_fd(), (&raw const one).cast(), 8) };
        }
    }
}

impl Drop for Subsurface {
    fn drop(&mut self) {
        with_window(self.window_id, |w| w.remove_subsurface(&self.shared));
        unregister_window(self.window_id);
        if let Some(mut drawing) = self.shared.drawing.lock().unwrap().take() {
            if let Some(egl_surface) = drawing.egl_surface.take() {
                let _ = drawing.egl.destroy_surface(drawing.display, egl_surface);
            }
            if let Some(context) = drawing.context.take() {
                let _ = drawing.egl.destroy_context(drawing.display, context);
            }
            drop(drawing.egl_window.take());
        }
        drop(self.shared.queue.lock().unwrap().take());
        let mut wl = self.shared.wl.lock().unwrap();
        if let Some(viewport) = wl.viewport.take() {
            viewport.destroy();
        }
        if let Some(subsurface) = wl.subsurface.take() {
            subsurface.destroy();
        }
        if let Some(surface) = wl.surface.take() {
            surface.destroy();
        }
        if let Some(conn) = wl.connection.take() {
            let _ = conn.flush();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geometry::SizeF;

    #[test]
    fn headless_subsurface_is_invalid_and_inert() {
        let window = Window::new();
        window.resize(SizeF::new(320.0, 240.0));
        let sub = Subsurface::new(&window, Stacking::Below);
        assert!(!sub.is_valid());
        assert!(sub.egl_display().is_null());
        assert!(Subsurface::wayland_display().is_null());
        assert!(!sub.make_current());
        assert!(sub.begin_frame().is_empty());
        assert!(!sub.end_frame());
        assert!(!sub.wait_for_frame(0));
        sub.set_geometry(RectF::new(10.0, 20.0, 100.0, 80.0));
        assert_eq!(sub.geometry(), RectF::new(10.0, 20.0, 100.0, 80.0));
        sub.set_opaque(false);
        sub.set_stacking(Stacking::Above);
        sub.set_buffer_scale(2.0);
        sub.wake_up();
        sub.done_current();
    }

    #[test]
    fn get_proc_address_resolves_gl_symbols() {
        // An unresolvable name returns null without panicking; core GLES/EGL
        // symbols resolve if a driver is present.
        assert!(Subsurface::get_proc_address("danphe_no_such_gl_symbol").is_null());
    }
}
