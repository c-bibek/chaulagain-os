// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! One capture target exported as a PipeWire video source. Buffers are the
//! consumer's choice: DMA-BUFs the compositor renders into on the GPU when
//! it offers that and the consumer takes them, memfd-backed wl_shm buffers
//! otherwise. A frame is only requested while a buffer is free.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::ffi::{CStr, CString};
use std::os::fd::{AsFd, AsRawFd, FromRawFd, OwnedFd};
use std::ptr;
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};

use danphe_base::event_loop::TimerId;
use danphe_base::{EventLoop, Subscription};
use libc::{c_char, c_int, c_void};
use wayland_client::protocol::wl_buffer::WlBuffer;

use crate::ffi::gbm::*;
use crate::ffi::pipewire::*;
use crate::ffi::spa::*;
use crate::geometry::Rect;
use crate::pipewire_core::PipeWireCore;
use crate::wayland_capture::{CaptureSession, DmaBufPlane, WaylandCapture};

/// What a stream captures: one monitor by output name, or one window by
/// the identifier the compositor's window list gave it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TargetKind {
    Monitor,
    Window,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CaptureTarget {
    pub kind: TargetKind,
    pub name: String,
}

const BYTES_PER_PIXEL: i32 = 4;
const DAMAGE_REGIONS: i32 = 16;
const DMABUF_FAILURE_LIMIT: i32 = 3;
// ext_image_copy_capture_frame_v1.failure_reason
const FAILURE_BUFFER_CONSTRAINTS: u32 = 1;
const FAILURE_STOPPED: u32 = 2;

// ARGB8888 little-endian memory order is what SPA calls BGRA.
fn spa_format(drm_format: u32) -> u32 {
    match drm_format {
        DRM_FORMAT_ARGB8888 => SPA_VIDEO_FORMAT_BGRA,
        DRM_FORMAT_XRGB8888 => SPA_VIDEO_FORMAT_BGRX,
        _ => SPA_VIDEO_FORMAT_UNKNOWN,
    }
}

fn drm_format(spa_format: u32) -> u32 {
    match spa_format {
        SPA_VIDEO_FORMAT_BGRA => DRM_FORMAT_ARGB8888,
        SPA_VIDEO_FORMAT_BGRX => DRM_FORMAT_XRGB8888,
        _ => DRM_FORMAT_INVALID,
    }
}

// The DRM node with this st_rdev, which is what the compositor names.
fn drm_node_for(device: libc::dev_t) -> String {
    let Ok(entries) = std::fs::read_dir("/dev/dri") else { return String::new() };
    for entry in entries.flatten() {
        let path = format!("/dev/dri/{}", entry.file_name().to_string_lossy());
        let Ok(c_path) = CString::new(path.as_bytes()) else { continue };
        // SAFETY: stat into a zeroed structure of ours.
        let mut info: libc::stat = unsafe { std::mem::zeroed() };
        if unsafe { libc::stat(c_path.as_ptr(), &mut info) } == 0
            && info.st_mode & libc::S_IFMT == libc::S_IFCHR
            && info.st_rdev == device
        {
            return path;
        }
    }
    String::new()
}

// A buffer with exactly this modifier. Some GBM backends refuse
// gbm_bo_create_with_modifiers2 even for LINEAR, while the flag form
// allocates a linear buffer fine; both forms are tried so the buffer path
// accepts whatever the modifier probe accepted.
fn allocate_dmabuf(gbm: *mut gbm_device, width: i32, height: i32, format: u32, modifier: u64) -> *mut gbm_bo {
    let (width, height) = (width as u32, height as u32);
    // SAFETY: an open GBM device; the modifier lives through the call.
    unsafe {
        if modifier != DRM_FORMAT_MOD_INVALID {
            let bo = gbm_bo_create_with_modifiers2(gbm, width, height, format, &modifier, 1, GBM_BO_USE_RENDERING);
            if !bo.is_null() {
                return bo;
            }
            if modifier != DRM_FORMAT_MOD_LINEAR {
                return ptr::null_mut();
            }
        }
        let mut flags = GBM_BO_USE_RENDERING;
        if modifier == DRM_FORMAT_MOD_LINEAR {
            flags |= GBM_BO_USE_LINEAR;
        }
        let bo = gbm_bo_create(gbm, width, height, format, flags);
        if !bo.is_null() && modifier != DRM_FORMAT_MOD_INVALID && gbm_bo_get_modifier(bo) != modifier {
            gbm_bo_destroy(bo);
            return ptr::null_mut();
        }
        bo
    }
}

/// What a stream offers PipeWire as its formats.
pub struct FormatOffer<'a> {
    pub width: u32,
    pub height: u32,
    pub max_framerate: i32,
    /// The compositor's DMA-BUF formats, when they are offered at all.
    pub dmabuf_formats: Option<&'a BTreeMap<u32, Vec<u64>>>,
    /// A modifier settled on for a consumer that left the choice to us.
    pub fixate: Option<(u32, u64)>,
}

/// The EnumFormat parameters: the settled modifier first when there is
/// one, so PipeWire's next format is that one; then DMA-BUF formats, each
/// with the compositor's modifiers to choose from; then plain memory.
pub fn enum_formats(offer: &FormatOffer) -> (PodBuilder, Vec<usize>) {
    let mut b = PodBuilder::new();
    let mut pods = Vec::new();
    let max = offer.max_framerate as u32;
    let timing = |b: &mut PodBuilder| {
        b.add_rectangle(SPA_FORMAT_VIDEO_SIZE, offer.width, offer.height);
        b.add_fraction(SPA_FORMAT_VIDEO_FRAMERATE, 0, 1);
        b.add_choice_fractions(SPA_FORMAT_VIDEO_MAX_FRAMERATE, SPA_CHOICE_RANGE, &[(max, 1), (1, 1), (max, 1)]);
        b.pop()
    };
    let begin = |b: &mut PodBuilder, format: u32| {
        b.push_object(SPA_TYPE_OBJECT_FORMAT, SPA_PARAM_ENUM_FORMAT);
        b.add_id(SPA_FORMAT_MEDIA_TYPE, SPA_MEDIA_TYPE_VIDEO);
        b.add_id(SPA_FORMAT_MEDIA_SUBTYPE, SPA_MEDIA_SUBTYPE_RAW);
        b.add_id(SPA_FORMAT_VIDEO_FORMAT, format);
    };
    if let Some((format, modifier)) = offer.fixate {
        begin(&mut b, spa_format(format));
        b.prop(SPA_FORMAT_VIDEO_MODIFIER, SPA_POD_PROP_FLAG_MANDATORY);
        b.long(modifier as i64);
        pods.push(timing(&mut b));
    }
    if let Some(formats) = offer.dmabuf_formats {
        for (&format, modifiers) in formats {
            if spa_format(format) == SPA_VIDEO_FORMAT_UNKNOWN || modifiers.is_empty() {
                continue;
            }
            begin(&mut b, spa_format(format));
            b.prop(SPA_FORMAT_VIDEO_MODIFIER, SPA_POD_PROP_FLAG_MANDATORY | SPA_POD_PROP_FLAG_DONT_FIXATE);
            b.push_choice(SPA_CHOICE_ENUM, 0);
            // The first value is the default and repeats as the first choice.
            b.long(modifiers[0] as i64);
            for &modifier in modifiers {
                b.long(modifier as i64);
            }
            b.pop();
            pods.push(timing(&mut b));
        }
    }
    b.push_object(SPA_TYPE_OBJECT_FORMAT, SPA_PARAM_ENUM_FORMAT);
    b.add_id(SPA_FORMAT_MEDIA_TYPE, SPA_MEDIA_TYPE_VIDEO);
    b.add_id(SPA_FORMAT_MEDIA_SUBTYPE, SPA_MEDIA_SUBTYPE_RAW);
    b.add_choice_ids(
        SPA_FORMAT_VIDEO_FORMAT,
        SPA_CHOICE_ENUM,
        &[SPA_VIDEO_FORMAT_BGRA, SPA_VIDEO_FORMAT_BGRA, SPA_VIDEO_FORMAT_BGRX],
    );
    pods.push(timing(&mut b));
    (b, pods)
}

/// The Buffers parameter for the format settled on, and the metadata each
/// buffer carries: a header, the transform and damage.
pub fn buffer_params(dmabuf: bool, blocks: i32, width: i32, height: i32) -> (PodBuilder, Vec<usize>) {
    let stride = width.wrapping_mul(BYTES_PER_PIXEL);
    let size = stride.wrapping_mul(height);
    let data_type = if dmabuf { 1 << SPA_DATA_DMABUF } else { 1 << SPA_DATA_MEMFD };
    let mut b = PodBuilder::new();
    let mut pods = Vec::new();
    b.push_object(SPA_TYPE_OBJECT_PARAM_BUFFERS, SPA_PARAM_BUFFERS);
    b.add_choice_ints(SPA_PARAM_BUFFERS_BUFFERS, SPA_CHOICE_RANGE, &[4, 2, 8]);
    b.add_int(SPA_PARAM_BUFFERS_BLOCKS, blocks);
    if !dmabuf {
        b.add_int(SPA_PARAM_BUFFERS_SIZE, size);
        b.add_int(SPA_PARAM_BUFFERS_STRIDE, stride);
    }
    b.add_int(SPA_PARAM_BUFFERS_ALIGN, 16);
    b.add_choice_ints(SPA_PARAM_BUFFERS_DATA_TYPE, SPA_CHOICE_FLAGS, &[data_type]);
    pods.push(b.pop());
    for (kind, size) in [
        (SPA_META_HEADER, size_of::<spa_meta_header>() as i32),
        (SPA_META_VIDEO_TRANSFORM, size_of::<spa_meta_videotransform>() as i32),
    ] {
        b.push_object(SPA_TYPE_OBJECT_PARAM_META, SPA_PARAM_META);
        b.add_id(SPA_PARAM_META_TYPE, kind);
        b.add_int(SPA_PARAM_META_SIZE, size);
        pods.push(b.pop());
    }
    let region = size_of::<spa_meta_region>() as i32;
    b.push_object(SPA_TYPE_OBJECT_PARAM_META, SPA_PARAM_META);
    b.add_id(SPA_PARAM_META_TYPE, SPA_META_VIDEO_DAMAGE);
    b.add_choice_ints(
        SPA_PARAM_META_SIZE,
        SPA_CHOICE_RANGE,
        &[region * DAMAGE_REGIONS, region, region * DAMAGE_REGIONS],
    );
    pods.push(b.pop());
    (b, pods)
}

// Pointers to the PODs, for PipeWire, while the builder lives.
fn pod_pointers(builder: &PodBuilder, pods: &[usize]) -> Vec<*const spa_pod> {
    pods.iter().map(|&at| builder.pod(at).as_ptr().cast::<spa_pod>()).collect()
}

struct Buffer {
    // memfd-backed wl_shm buffers own one descriptor; DMA-BUFs own the bo
    // and one exported descriptor per plane.
    fd: Option<OwnedFd>,
    bo: *mut gbm_bo,
    plane_fds: Vec<OwnedFd>,
    wl_buffer: Option<WlBuffer>,
    // The bounding box of what changed since this buffer was last filled,
    // for damage_buffer; the compositor paints whole frames, so a box is as
    // good as the exact region here.
    missed: Rect,
    filled: bool,
    // DMA-BUF import is asynchronous; a capture waits for it, a refusal
    // withdraws DMA-BUFs from the stream.
    import_pending: bool,
    alive: Rc<Cell<bool>>,
}

impl Buffer {
    fn new() -> Buffer {
        Buffer {
            fd: None,
            bo: ptr::null_mut(),
            plane_fds: Vec::new(),
            wl_buffer: None,
            missed: Rect::default(),
            filled: false,
            import_pending: false,
            alive: Rc::new(Cell::new(true)),
        }
    }
}

impl Drop for Buffer {
    fn drop(&mut self) {
        self.alive.set(false);
        if let Some(buffer) = self.wl_buffer.take() {
            buffer.destroy();
        }
        self.plane_fds.clear();
        if !self.bo.is_null() {
            // SAFETY: the bo this buffer allocated, freed once.
            unsafe { gbm_bo_destroy(self.bo) };
        }
    }
}

type Callback = RefCell<Option<Rc<dyn Fn()>>>;

struct Inner {
    this: Weak<Inner>,
    event_loop: EventLoop,
    wayland: WaylandCapture,
    pipewire: PipeWireCore,
    target: CaptureTarget,
    cursor: bool,
    max_framerate: i32,
    session: RefCell<Option<CaptureSession>>,
    stream: Cell<*mut pw_stream>,
    listener: RefCell<Option<Box<spa_hook>>>,
    size: Cell<(i32, i32)>,
    // The negotiated format's size; buffers follow it, never a newer size.
    format_size: Cell<(i32, i32)>,
    node_id: Cell<u32>,
    announced: Cell<bool>,
    streaming: Cell<bool>,
    finished: Cell<bool>,
    framerate: Cell<i32>,
    sequence: Cell<u64>,
    current: Cell<*mut pw_buffer>,
    buffers: RefCell<Vec<*mut Buffer>>,
    last_capture: Cell<Option<Instant>>,
    throttle: Cell<Option<TimerId>>,
    // DMA-BUF negotiation: the device the compositor named, and what the
    // consumer settled on. A failed allocation withdraws the offer.
    gbm_fd: Cell<c_int>,
    gbm: Cell<*mut gbm_device>,
    avoid_dmabuf: Cell<bool>,
    dmabuf: Cell<bool>,
    // Captures the compositor failed in a row; enough of them on DMA-BUFs
    // withdraws the offer, since the probe only proved a small render.
    failures: Cell<i32>,
    drm_format: Cell<u32>,
    modifier: Cell<u64>,
    // What choose_modifier() settled a DONT_FIXATE choice on.
    fixate_format: Cell<u32>,
    fixate_modifier: Cell<u64>,
    pipewire_disconnected: RefCell<Subscription>,
    wayland_disconnected: RefCell<Subscription>,
    on_ready: Callback,
    on_failed: Callback,
    on_stopped: Callback,
}

/// The stream, as its owner holds it; dropping it ends the stream.
pub struct ScreenCastStream {
    inner: Rc<Inner>,
}

fn call(callback: &Callback) {
    let callback = callback.borrow().clone();
    if let Some(callback) = callback {
        callback();
    }
}

// The stream's events from PipeWire. The data is the stream's Inner, which
// outlives the pw_stream.
unsafe fn inner_of<'a>(data: *mut c_void) -> &'a Inner {
    unsafe { &*(data as *const Inner) }
}

unsafe extern "C" fn on_state_changed(data: *mut c_void, previous: c_int, state: c_int, error: *const c_char) {
    let error = if error.is_null() {
        "(null)".to_owned()
    } else {
        // SAFETY: PipeWire's message, valid through the call.
        unsafe { CStr::from_ptr(error) }.to_string_lossy().into_owned()
    };
    unsafe { inner_of(data) }.state_changed(previous, state, &error);
}

unsafe extern "C" fn on_param_changed(data: *mut c_void, id: u32, param: *const spa_pod) {
    if id == SPA_PARAM_FORMAT && !param.is_null() {
        // SAFETY: the parameter PipeWire hands over, valid through the call.
        let pod = unsafe { pod_bytes(param) };
        unsafe { inner_of(data) }.format_changed(pod);
    }
}

unsafe extern "C" fn on_add_buffer(data: *mut c_void, buffer: *mut pw_buffer) {
    unsafe { inner_of(data).add_buffer(buffer) };
}

unsafe extern "C" fn on_remove_buffer(data: *mut c_void, buffer: *mut pw_buffer) {
    unsafe { inner_of(data).remove_buffer(buffer) };
}

unsafe extern "C" fn on_process(data: *mut c_void) {
    unsafe { inner_of(data) }.capture_next();
}

static STREAM_EVENTS: pw_stream_events = pw_stream_events {
    version: PW_VERSION_STREAM_EVENTS,
    destroy: None,
    state_changed: Some(on_state_changed),
    control_info: None,
    io_changed: None,
    param_changed: Some(on_param_changed),
    add_buffer: Some(on_add_buffer),
    remove_buffer: Some(on_remove_buffer),
    process: Some(on_process),
    drained: None,
    command: None,
    trigger_done: None,
};

impl ScreenCastStream {
    pub fn new(
        wayland: &WaylandCapture,
        pipewire: &PipeWireCore,
        target: CaptureTarget,
        cursor: bool,
        max_framerate: i32,
        event_loop: &EventLoop,
    ) -> ScreenCastStream {
        let inner = Rc::new_cyclic(|this| Inner {
            this: this.clone(),
            event_loop: event_loop.clone(),
            wayland: wayland.clone(),
            pipewire: pipewire.clone(),
            target,
            cursor,
            max_framerate: max_framerate.clamp(1, 240),
            session: RefCell::new(None),
            stream: Cell::new(ptr::null_mut()),
            listener: RefCell::new(None),
            size: Cell::new((0, 0)),
            format_size: Cell::new((0, 0)),
            node_id: Cell::new(0),
            announced: Cell::new(false),
            streaming: Cell::new(false),
            finished: Cell::new(false),
            framerate: Cell::new(0),
            sequence: Cell::new(0),
            current: Cell::new(ptr::null_mut()),
            buffers: RefCell::new(Vec::new()),
            last_capture: Cell::new(None),
            throttle: Cell::new(None),
            gbm_fd: Cell::new(-1),
            gbm: Cell::new(ptr::null_mut()),
            avoid_dmabuf: Cell::new(false),
            dmabuf: Cell::new(false),
            failures: Cell::new(0),
            drm_format: Cell::new(0),
            modifier: Cell::new(0),
            fixate_format: Cell::new(0),
            fixate_modifier: Cell::new(0),
            pipewire_disconnected: RefCell::new(Subscription::default()),
            wayland_disconnected: RefCell::new(Subscription::default()),
            on_ready: RefCell::new(None),
            on_failed: RefCell::new(None),
            on_stopped: RefCell::new(None),
        });
        // Emitted outside PipeWire callbacks, so the stream can go right
        // away, and it must: the core is destroyed as soon as the signal
        // returns. Likewise the wl_buffers must go while the display exists.
        let weak = Rc::downgrade(&inner);
        *inner.pipewire_disconnected.borrow_mut() = pipewire.disconnected().connect(move |_| {
            if let Some(inner) = weak.upgrade() {
                inner.destroy_stream();
                inner.finish();
            }
        });
        let weak = Rc::downgrade(&inner);
        *inner.wayland_disconnected.borrow_mut() = wayland.disconnected().connect(move |_| {
            if let Some(inner) = weak.upgrade() {
                inner.destroy_stream();
                inner.finish();
            }
        });
        ScreenCastStream { inner }
    }

    pub fn start(&self) -> bool {
        self.inner.start()
    }

    pub fn node_id(&self) -> u32 {
        self.inner.node_id.get()
    }

    pub fn size(&self) -> (i32, i32) {
        self.inner.size.get()
    }

    pub fn target(&self) -> &CaptureTarget {
        &self.inner.target
    }

    /// Exactly one of on_ready and on_failed runs before the node id is
    /// known. on_ready runs inside a PipeWire callback and must leave the
    /// stream be; the others run from the loop and may drop it.
    pub fn set_on_ready(&self, callback: Option<Rc<dyn Fn()>>) {
        *self.inner.on_ready.borrow_mut() = callback;
    }

    pub fn set_on_failed(&self, callback: Option<Rc<dyn Fn()>>) {
        *self.inner.on_failed.borrow_mut() = callback;
    }

    /// After on_ready: the compositor or PipeWire ended the stream.
    pub fn set_on_stopped(&self, callback: Option<Rc<dyn Fn()>>) {
        *self.inner.on_stopped.borrow_mut() = callback;
    }
}

impl Drop for ScreenCastStream {
    fn drop(&mut self) {
        let inner = &self.inner;
        inner.finished.set(true);
        inner.stop_throttle();
        if let Some(session) = inner.session.borrow().as_ref() {
            session.cancel();
        }
        inner.destroy_stream();
        if !inner.gbm.get().is_null() {
            // SAFETY: the device open_gbm() made, after its buffers.
            unsafe { gbm_device_destroy(inner.gbm.replace(ptr::null_mut())) };
        }
        if inner.gbm_fd.get() >= 0 {
            // SAFETY: the descriptor open_gbm() opened.
            unsafe { libc::close(inner.gbm_fd.replace(-1)) };
        }
        let session = inner.session.borrow_mut().take();
        drop(session);
        inner.pipewire_disconnected.borrow_mut().reset();
        inner.wayland_disconnected.borrow_mut().reset();
        for callback in [&inner.on_ready, &inner.on_failed, &inner.on_stopped] {
            *callback.borrow_mut() = None;
        }
    }
}

impl Inner {
    fn start_throttle(&self, milliseconds: i32) {
        self.stop_throttle();
        let weak = self.this.clone();
        let timer = self.event_loop.start_timer(Duration::from_millis(milliseconds.max(0) as u64), false, move || {
            if let Some(inner) = weak.upgrade() {
                inner.throttle.set(None);
                inner.begin_capture();
            }
        });
        self.throttle.set(Some(timer));
    }

    fn stop_throttle(&self) {
        if let Some(timer) = self.throttle.take() {
            self.event_loop.stop_timer(timer);
        }
    }

    fn throttle_active(&self) -> bool {
        self.throttle.get().is_some_and(|timer| self.event_loop.is_timer_active(timer))
    }

    fn destroy_stream(&self) {
        let stream = self.stream.get();
        if !stream.is_null() {
            // SAFETY: the stream connect_stream() made; its callbacks may
            // run during these calls, and find it still set.
            unsafe {
                pw_stream_disconnect(stream);
                pw_stream_destroy(stream);
            }
            self.stream.set(ptr::null_mut());
        }
        drop(self.listener.borrow_mut().take());
    }

    fn start(&self) -> bool {
        if !self.wayland.connect_to_display() || !self.pipewire.connect_to_daemon() {
            return false;
        }
        let session = match self.target.kind {
            TargetKind::Window => self.wayland.create_toplevel_session(&self.target.name, self.cursor),
            TargetKind::Monitor => self.wayland.create_session(&self.target.name, self.cursor),
        };
        let Some(session) = session else { return false };
        let weak = self.this.clone();
        session.on_stopped(move || {
            if let Some(inner) = weak.upgrade() {
                inner.finish();
            }
        });
        let weak = self.this.clone();
        session.on_frame_ready(move |presentation_ns, transform, damage| {
            if let Some(inner) = weak.upgrade() {
                inner.frame_ready(presentation_ns, transform, damage);
            }
        });
        let weak = self.this.clone();
        session.on_frame_failed(move |reason| {
            if let Some(inner) = weak.upgrade() {
                inner.frame_failed(reason);
            }
        });
        let weak = self.this.clone();
        session.on_constraints_changed(move || {
            if let Some(inner) = weak.upgrade() {
                inner.constraints_changed();
            }
        });
        *self.session.borrow_mut() = Some(session);
        true
    }

    fn constraints_changed(&self) {
        if self.finished.get() {
            return;
        }
        let (size, argb) = match self.session.borrow().as_ref() {
            Some(session) => (session.buffer_size(), session.argb_supported()),
            None => return,
        };
        if size.0 <= 0 || size.1 <= 0 || !argb {
            warning!("Unsupported capture constraints for {}", self.target.name);
            self.finish();
            return;
        }
        if self.stream.get().is_null() {
            self.size.set(size);
            if !self.connect_stream() {
                self.finish();
            }
        } else if size != self.size.get() {
            self.size.set(size);
            self.update_params(false);
        }
    }

    fn open_gbm(&self) -> bool {
        if !self.gbm.get().is_null() {
            return true;
        }
        let device = {
            let session = self.session.borrow();
            let Some(session) = session.as_ref() else { return false };
            if !self.wayland.dmabuf_available() || session.dmabuf_device() == 0 || session.dmabuf_formats().is_empty() {
                return false;
            }
            session.dmabuf_device()
        };
        let node = drm_node_for(device);
        if node.is_empty() {
            return false;
        }
        let Ok(node) = CString::new(node) else { return false };
        // SAFETY: plain system calls; the descriptor and device are closed
        // with the stream.
        unsafe {
            let fd = libc::open(node.as_ptr(), libc::O_RDWR | libc::O_CLOEXEC);
            if fd < 0 {
                return false;
            }
            let gbm = gbm_create_device(fd);
            if gbm.is_null() {
                libc::close(fd);
                return false;
            }
            self.gbm_fd.set(fd);
            self.gbm.set(gbm);
        }
        true
    }

    fn formats(&self, fixate: bool) -> (PodBuilder, Vec<usize>) {
        let (width, height) = self.size.get();
        let formats = self.session.borrow().as_ref().map(CaptureSession::dmabuf_formats).unwrap_or_default();
        let offer = FormatOffer {
            width: width as u32,
            height: height as u32,
            max_framerate: self.max_framerate,
            dmabuf_formats: (!self.avoid_dmabuf.get() && !self.gbm.get().is_null()).then_some(&formats),
            fixate: fixate.then(|| (self.fixate_format.get(), self.fixate_modifier.get())),
        };
        enum_formats(&offer)
    }

    fn connect_stream(&self) -> bool {
        self.open_gbm();
        // Up to the first NUL, as a C string holds it.
        let description = self.target.name.split('\0').next().unwrap_or("");
        let description = CString::new(description).unwrap_or_default();
        // SAFETY: the property list is handed to the stream, which owns it.
        let stream = unsafe {
            let properties = pw_properties_new(
                PW_KEY_MEDIA_CLASS.as_ptr(),
                c"Video/Source".as_ptr(),
                PW_KEY_MEDIA_ROLE.as_ptr(),
                c"Screen".as_ptr(),
                PW_KEY_NODE_NAME.as_ptr(),
                c"danphe-screencast".as_ptr(),
                PW_KEY_NODE_DESCRIPTION.as_ptr(),
                description.as_ptr(),
                ptr::null::<c_char>(),
            );
            pw_stream_new(self.pipewire.core(), c"danphe-screencast".as_ptr(), properties)
        };
        if stream.is_null() {
            return false;
        }
        self.stream.set(stream);
        let mut listener = spa_hook::new();
        // SAFETY: the listener stays boxed in place until the stream is
        // destroyed; the data is this Inner, which outlives the stream.
        unsafe { pw_stream_add_listener(stream, &mut *listener, &STREAM_EVENTS, self as *const Inner as *mut c_void) };
        *self.listener.borrow_mut() = Some(listener);

        let (builder, pods) = self.formats(false);
        let mut params = pod_pointers(&builder, &pods);
        // SAFETY: the parameters live in the builder through the call.
        let result = unsafe {
            pw_stream_connect(
                stream,
                PW_DIRECTION_OUTPUT,
                PW_ID_ANY,
                PW_STREAM_FLAG_DRIVER | PW_STREAM_FLAG_ALLOC_BUFFERS,
                params.as_mut_ptr(),
                params.len() as u32,
            )
        };
        if result < 0 {
            // SAFETY: strerror's text, copied at once.
            let text = unsafe { CStr::from_ptr(libc::strerror(-result)) }.to_string_lossy().into_owned();
            warning!("Cannot connect the PipeWire stream for {} {text}", self.target.name);
            return false;
        }
        true
    }

    fn update_params(&self, fixate: bool) {
        let stream = self.stream.get();
        if stream.is_null() {
            return;
        }
        let (builder, pods) = self.formats(fixate);
        let mut params = pod_pointers(&builder, &pods);
        // SAFETY: the parameters live in the builder through the call.
        unsafe { pw_stream_update_params(stream, params.as_mut_ptr(), params.len() as u32) };
    }

    fn state_changed(&self, previous: c_int, state: c_int, error: &str) {
        match state {
            PW_STREAM_STATE_ERROR => {
                warning!("PipeWire stream error for {} {error}", self.target.name);
                self.finish();
            }
            PW_STREAM_STATE_UNCONNECTED => {
                if previous != PW_STREAM_STATE_CONNECTING {
                    self.finish();
                }
            }
            PW_STREAM_STATE_PAUSED => {
                self.streaming.set(false);
                self.stop_throttle();
                if !self.current.get().is_null() {
                    self.return_current();
                }
                // SAFETY: the stream whose event this is.
                let node = unsafe { pw_stream_get_node_id(self.stream.get()) };
                if !self.announced.get() && node != SPA_ID_INVALID {
                    self.node_id.set(node);
                    self.announced.set(true);
                    call(&self.on_ready);
                }
            }
            PW_STREAM_STATE_STREAMING => {
                self.streaming.set(true);
                self.capture_next();
            }
            _ => {}
        }
    }

    // Settles a DONT_FIXATE modifier choice the way other portal backends
    // do: whichever of the consumer's modifiers GBM will allocate wins.
    // False means none does, and DMA-BUFs are withdrawn from the offer.
    fn choose_modifier(&self, format: u32, modifiers: &[u64]) -> bool {
        let gbm = self.gbm.get();
        if gbm.is_null() || modifiers.is_empty() {
            return false;
        }
        let (width, height) = self.size.get();
        // SAFETY: an open GBM device; the modifiers live through the call.
        let mut bo = unsafe {
            gbm_bo_create_with_modifiers2(
                gbm,
                width as u32,
                height as u32,
                format,
                modifiers.as_ptr(),
                modifiers.len() as u32,
                GBM_BO_USE_RENDERING,
            )
        };
        for &modifier in modifiers {
            if !bo.is_null() {
                break;
            }
            bo = allocate_dmabuf(gbm, width, height, format, modifier);
        }
        if bo.is_null() {
            return false;
        }
        // SAFETY: the probe just allocated, freed at once.
        unsafe {
            self.fixate_modifier.set(gbm_bo_get_modifier(bo));
            gbm_bo_destroy(bo);
        }
        self.fixate_format.set(format);
        true
    }

    fn format_changed(&self, param: &[u8]) {
        let mut info = VideoInfoRaw::default();
        if format_video_raw_parse(param, &mut info) < 0 {
            return;
        }
        self.format_size.set((info.size.0 as i32, info.size.1 as i32));
        let (num, denom) = info.max_framerate;
        let mut framerate = if denom > 0 { (num / denom) as i32 } else { 0 };
        if framerate <= 0 {
            framerate = self.max_framerate;
        }
        self.framerate.set(framerate);

        let mut blocks = 1;
        self.dmabuf.set(false);
        if let Some(modifier) = find_prop(param, None, SPA_FORMAT_VIDEO_MODIFIER) {
            let format = drm_format(info.format);
            if modifier.flags & SPA_POD_PROP_FLAG_DONT_FIXATE != 0 {
                // The first value is the default; the alternatives follow it.
                let modifiers: Vec<u64> = choice_longs(modifier.value)
                    .map(|(_, values)| values.into_iter().skip(1).map(|value| value as u64).collect())
                    .unwrap_or_default();
                if self.choose_modifier(format, &modifiers) {
                    self.update_params(true);
                } else {
                    warning!("No DMA-BUF modifier can be allocated; falling back to memory");
                    self.avoid_dmabuf.set(true);
                    self.update_params(false);
                }
                return;
            }
            self.dmabuf.set(true);
            self.drm_format.set(format);
            self.modifier.set(info.modifier);

            let gbm = self.gbm.get();
            if info.modifier != DRM_FORMAT_MOD_INVALID && !gbm.is_null() {
                // SAFETY: an open GBM device.
                blocks = unsafe { gbm_device_get_format_modifier_plane_count(gbm, format, info.modifier) }.max(1);
            }
        }
        let (builder, pods) = buffer_params(self.dmabuf.get(), blocks, info.size.0 as i32, info.size.1 as i32);
        let mut params = pod_pointers(&builder, &pods);
        // SAFETY: the parameters live in the builder through the call.
        unsafe { pw_stream_update_params(self.stream.get(), params.as_mut_ptr(), params.len() as u32) };
    }

    /// # Safety
    /// `buffer` is the buffer PipeWire is adding to this stream.
    unsafe fn add_buffer(&self, buffer: *mut pw_buffer) {
        unsafe {
            let spa = (*buffer).buffer;
            let datas = (*spa).datas;
            let (width, height) = self.format_size.get();
            let stride = width.wrapping_mul(BYTES_PER_PIXEL);
            let size = stride.wrapping_mul(height);
            if (*spa).n_datas < 1 || width <= 0 || height <= 0 {
                self.finish();
                return;
            }
            let mut entry = Box::new(Buffer::new());
            if self.dmabuf.get() && (*datas).kind & (1 << SPA_DATA_DMABUF) != 0 {
                entry.bo = allocate_dmabuf(self.gbm.get(), width, height, self.drm_format.get(), self.modifier.get());
                if entry.bo.is_null() {
                    // Withdraw DMA-BUFs and let the renegotiation replace this buffer.
                    warning!("Cannot allocate a DMA-BUF for the stream; falling back to memory");
                    self.avoid_dmabuf.set(true);
                    let raw = Box::into_raw(entry);
                    self.buffers.borrow_mut().push(raw);
                    (*buffer).user_data = raw.cast();
                    self.update_params(false);
                    return;
                }
                let planes = gbm_bo_get_plane_count(entry.bo);
                if planes < 1 || planes as u32 > (*spa).n_datas {
                    self.finish();
                    return;
                }
                let mut layout = Vec::new();
                for plane in 0..planes {
                    let fd = gbm_bo_get_fd_for_plane(entry.bo, plane);
                    if fd < 0 {
                        self.finish();
                        return;
                    }
                    entry.plane_fds.push(OwnedFd::from_raw_fd(fd));
                    let offset = gbm_bo_get_offset(entry.bo, plane);
                    let plane_stride = gbm_bo_get_stride_for_plane(entry.bo, plane);
                    layout.push((offset, plane_stride));
                    let data = datas.add(plane as usize);
                    (*data).kind = SPA_DATA_DMABUF;
                    (*data).fd = fd as i64;
                    (*data).mapoffset = 0;
                    (*data).flags = SPA_DATA_FLAG_READWRITE;
                    (*data).data = ptr::null_mut();
                    (*(*data).chunk).offset = offset;
                    (*(*data).chunk).stride = plane_stride as i32;
                    (*(*data).chunk).size = plane_stride.wrapping_mul(height as u32);
                    (*data).maxsize = (*(*data).chunk).offset.wrapping_add((*(*data).chunk).size);
                }
                let raw: *mut Buffer = &mut *entry;
                let alive = entry.alive.clone();
                let weak = self.this.clone();
                let description: Vec<DmaBufPlane> = entry
                    .plane_fds
                    .iter()
                    .zip(&layout)
                    .map(|(fd, &(offset, stride))| DmaBufPlane { fd: fd.as_fd(), offset, stride })
                    .collect();
                let modifier = gbm_bo_get_modifier(entry.bo);
                let done = Box::new(move |imported: Option<WlBuffer>| {
                    if !alive.get() {
                        // Removed before the reply; the compositor pins the
                        // planes until this goes.
                        if let Some(imported) = imported {
                            imported.destroy();
                        }
                        return;
                    }
                    let Some(inner) = weak.upgrade() else { return };
                    // SAFETY: the buffer is alive, as its flag says.
                    let entry = &mut *raw;
                    entry.import_pending = false;
                    let refused = imported.is_none();
                    entry.wl_buffer = imported;
                    if refused {
                        warning!("The compositor refused a DMA-BUF; falling back to memory");
                        inner.avoid_dmabuf.set(true);
                        if !inner.stream.get().is_null() {
                            inner.update_params(false);
                        }
                    } else {
                        let current = inner.current.get();
                        if !current.is_null() && (*current).user_data == raw.cast() {
                            inner.begin_capture();
                        }
                    }
                });
                let pending = self.wayland.create_dmabuf_buffer(
                    width,
                    height,
                    self.drm_format.get(),
                    modifier,
                    &description,
                    done,
                );
                drop(description);
                entry.import_pending = pending;
                if !entry.import_pending {
                    self.finish();
                    return;
                }
            } else if !self.dmabuf.get() && (*datas).kind & (1 << SPA_DATA_MEMFD) != 0 {
                let fd = libc::memfd_create(c"danphe-screencast".as_ptr(), libc::MFD_CLOEXEC | libc::MFD_ALLOW_SEALING);
                if fd < 0 {
                    self.finish();
                    return;
                }
                let fd = OwnedFd::from_raw_fd(fd);
                if libc::ftruncate(fd.as_raw_fd(), size as libc::off_t) != 0 {
                    self.finish();
                    return;
                }
                // The compositor maps this through wl_shm; a shrinking file would fault it.
                libc::fcntl(fd.as_raw_fd(), libc::F_ADD_SEALS, libc::F_SEAL_SHRINK | libc::F_SEAL_SEAL);
                entry.wl_buffer = self.wayland.create_shm_buffer(fd.as_fd(), width, height, stride);
                let data = datas;
                (*data).kind = SPA_DATA_MEMFD;
                (*data).fd = fd.as_raw_fd() as i64;
                (*data).maxsize = size as u32;
                (*data).mapoffset = 0;
                (*data).flags = SPA_DATA_FLAG_READABLE | SPA_DATA_FLAG_MAPPABLE;
                (*data).data = ptr::null_mut();
                (*(*data).chunk).offset = 0;
                (*(*data).chunk).stride = stride;
                (*(*data).chunk).size = size as u32;
                entry.fd = Some(fd);
            } else {
                self.finish();
                return;
            }
            if entry.wl_buffer.is_none() && !entry.import_pending {
                (*buffer).user_data = Box::into_raw(entry).cast();
                self.remove_buffer(buffer);
                self.finish();
                return;
            }
            let raw = Box::into_raw(entry);
            self.buffers.borrow_mut().push(raw);
            (*buffer).user_data = raw.cast();
        }
    }

    /// # Safety
    /// `buffer` is a buffer of this stream that PipeWire is removing.
    unsafe fn remove_buffer(&self, buffer: *mut pw_buffer) {
        unsafe {
            let entry = (*buffer).user_data as *mut Buffer;
            if buffer == self.current.get() {
                if let Some(session) = self.session.borrow().as_ref() {
                    session.cancel();
                }
                self.current.set(ptr::null_mut());
            }
            if !entry.is_null() {
                self.buffers.borrow_mut().retain(|other| *other != entry);
                drop(Box::from_raw(entry));
            }
            (*buffer).user_data = ptr::null_mut();
            let spa = (*buffer).buffer;
            for plane in 0..(*spa).n_datas as usize {
                (*(*spa).datas.add(plane)).fd = -1;
            }
        }
    }

    fn capture_next(&self) {
        let capturing = self.session.borrow().as_ref().map(CaptureSession::capturing);
        if self.finished.get()
            || !self.streaming.get()
            || !self.current.get().is_null()
            || self.throttle_active()
            || capturing.is_none_or(|capturing| capturing)
        {
            return;
        }
        // SAFETY: the stream, streaming.
        let current = unsafe { pw_stream_dequeue_buffer(self.stream.get()) };
        self.current.set(current);
        let interval = 1000 / self.framerate.get().max(1);
        if current.is_null() {
            // Every buffer is with the consumer; look again after one frame period.
            self.start_throttle(interval);
            return;
        }
        let wait = match self.last_capture.get() {
            Some(last) => interval - last.elapsed().as_millis().min(i32::MAX as u128) as i32,
            None => 0,
        };
        if wait > 0 {
            self.start_throttle(wait);
        } else {
            self.begin_capture();
        }
    }

    fn begin_capture(&self) {
        if self.finished.get() || !self.streaming.get() {
            return;
        }
        let current = self.current.get();
        if current.is_null() {
            self.capture_next();
            return;
        }
        // SAFETY: the buffer dequeued and not yet handed back.
        let entry = unsafe { (*current).user_data as *mut Buffer };
        // SAFETY: a buffer of this stream, alive while PipeWire has it.
        let entry = unsafe { entry.as_ref() };
        if entry.is_some_and(|entry| entry.import_pending) {
            return; // The import's completion resumes this capture.
        }
        self.last_capture.set(Some(Instant::now()));
        // A buffer filled before only needs what it missed since; a fresh
        // one, all of it.
        let mut damage = Vec::new();
        if let Some(entry) = entry.filter(|entry| entry.filled) {
            damage.push(if !entry.missed.is_empty() { entry.missed } else { Rect::new(0, 0, 0, 0) });
        }
        let captured = match entry.and_then(|entry| entry.wl_buffer.clone()) {
            Some(wl_buffer) => {
                self.session.borrow().as_ref().is_some_and(|session| session.capture(&wl_buffer, &damage))
            }
            None => false,
        };
        if !captured {
            self.return_current();
        }
    }

    fn frame_ready(&self, presentation_ns: u64, transform: u32, damage: &[Rect]) {
        let current = self.current.get();
        if current.is_null() {
            return;
        }
        self.failures.set(0);
        // SAFETY: the dequeued buffer and its metadata, which PipeWire
        // sized by the Meta parameters.
        unsafe {
            let buffer = (*current).buffer;
            let header = find_meta_data(buffer, SPA_META_HEADER, size_of::<spa_meta_header>()) as *mut spa_meta_header;
            if !header.is_null() {
                (*header).pts = presentation_ns as i64;
                (*header).flags = 0;
                (*header).seq = self.sequence.get();
                self.sequence.set(self.sequence.get().wrapping_add(1));
                (*header).dts_offset = 0;
            }
            // wl_output transforms and SPA_META_TRANSFORMATION_* share their numbering.
            let video_transform = find_meta_data(buffer, SPA_META_VIDEO_TRANSFORM, size_of::<spa_meta_videotransform>())
                as *mut spa_meta_videotransform;
            if !video_transform.is_null() {
                (*video_transform).transform = transform;
            }
            let mut changed = Rect::default();
            for rect in damage {
                changed = changed.united(rect);
            }
            // Damage since the previous frame, as the compositor tracked it.
            // More rectangles than fit collapse into their bounding box; a
            // zero-sized region ends the list.
            let meta = find_meta(buffer, SPA_META_VIDEO_DAMAGE);
            if !meta.is_null() {
                let region = (*meta).data as *mut spa_meta_region;
                let capacity = (*meta).size as usize / size_of::<spa_meta_region>();
                let bounding = [changed];
                let rects: &[Rect] = if damage.len() > capacity { &bounding } else { damage };
                let mut index = 0;
                for rect in rects.iter().take(capacity) {
                    (*region.add(index)).region = spa_region {
                        position: spa_point { x: rect.x(), y: rect.y() },
                        size: spa_rectangle { width: rect.width() as u32, height: rect.height() as u32 },
                    };
                    index += 1;
                }
                if index < capacity {
                    (*region.add(index)).region =
                        spa_region { position: spa_point { x: 0, y: 0 }, size: spa_rectangle { width: 0, height: 0 } };
                }
            }
            // Every other buffer has now missed this change too; this one is current.
            let filled = (*current).user_data as *mut Buffer;
            for &other in self.buffers.borrow().iter() {
                if other != filled {
                    (*other).missed = (*other).missed.united(&changed);
                }
            }
            if !filled.is_null() {
                (*filled).missed = Rect::default();
                (*filled).filled = true;
            }
            (*(*(*buffer).datas).chunk).flags = SPA_CHUNK_FLAG_NONE;
            pw_stream_queue_buffer(self.stream.get(), current);
            self.current.set(ptr::null_mut());
            pw_stream_trigger_process(self.stream.get());
        }
    }

    fn frame_failed(&self, reason: u32) {
        if reason == FAILURE_STOPPED {
            self.finish();
            return;
        }
        self.return_current();
        // A discarded frame or a stale buffer size is transient;
        // renegotiation, if any, arrives through the session constraints.
        // Nothing but the buffers is different on the DMA-BUF path, so
        // failing every capture there means the compositor cannot render
        // into them after all.
        if self.dmabuf.get() && reason != FAILURE_BUFFER_CONSTRAINTS {
            self.failures.set(self.failures.get() + 1);
            if self.failures.get() >= DMABUF_FAILURE_LIMIT {
                warning!(
                    "The compositor keeps failing DMA-BUF captures for {} (reason {reason} ); falling back to memory",
                    self.target.name
                );
                self.avoid_dmabuf.set(true);
                self.update_params(false);
                return;
            }
        }
        self.start_throttle(1000 / self.framerate.get().max(1));
    }

    // Hands an unfilled buffer back for the next dequeue. Queuing it
    // instead would submit it as output: with the stream driving the graph
    // nothing consumes it until the next trigger, and after enough failures
    // every buffer sits in that queue and none can be dequeued.
    fn return_current(&self) {
        let current = self.current.get();
        if current.is_null() {
            return;
        }
        if let Some(session) = self.session.borrow().as_ref() {
            session.cancel();
        }
        // SAFETY: the buffer dequeued from this stream.
        unsafe { pw_stream_return_buffer(self.stream.get(), current) };
        self.current.set(ptr::null_mut());
    }

    fn finish(&self) {
        if self.finished.replace(true) {
            return;
        }
        self.stop_throttle();
        if let Some(session) = self.session.borrow().as_ref() {
            session.cancel();
        }
        // Callers may be PipeWire callbacks, where the stream cannot be
        // destroyed.
        let weak = self.this.clone();
        danphe_base::event_loop::post(move || {
            let Some(inner) = weak.upgrade() else { return };
            inner.destroy_stream();
            let session = inner.session.borrow_mut().take();
            drop(session);
            let callback = if inner.announced.get() { &inner.on_stopped } else { &inner.on_failed };
            call(callback);
        });
    }
}
