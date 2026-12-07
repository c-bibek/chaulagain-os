// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The compositor's capture globals on the recorder's connection, and one
//! ext_image_copy_capture_v1 session into a pool of shared memory or
//! DMA-BUF buffers. A buffer handed out stays the consumer's until
//! release_buffer().
//!
//! The Wayland events reach these through the recorder (see recorder.rs),
//! whose state they are part of; a session's event handlers return what
//! the recorder is to be told.

use std::collections::BTreeMap;
use std::ffi::CString;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, FromRawFd, OwnedFd, RawFd};
use std::ptr;

use wayland_client::protocol::wl_buffer::WlBuffer;
use wayland_client::protocol::wl_output::{self, WlOutput};
use wayland_client::protocol::wl_registry::WlRegistry;
use wayland_client::protocol::wl_shm::{self, WlShm};
use wayland_client::{Connection, Proxy, QueueHandle, WEnum};

use crate::ffi::gbm::*;
use crate::geometry::{Rect, Size};
use crate::image::{DmaBuf, Image};
use crate::protocols::ext_foreign_toplevel_list_v1::ext_foreign_toplevel_handle_v1::{
    self, ExtForeignToplevelHandleV1,
};
use crate::protocols::ext_foreign_toplevel_list_v1::ext_foreign_toplevel_list_v1::ExtForeignToplevelListV1;
use crate::protocols::ext_image_capture_source_v1::ext_foreign_toplevel_image_capture_source_manager_v1::ExtForeignToplevelImageCaptureSourceManagerV1;
use crate::protocols::ext_image_capture_source_v1::ext_image_capture_source_v1::ExtImageCaptureSourceV1;
use crate::protocols::ext_image_capture_source_v1::ext_output_image_capture_source_manager_v1::ExtOutputImageCaptureSourceManagerV1;
use crate::protocols::ext_image_copy_capture_v1::ext_image_copy_capture_frame_v1::{
    self, ExtImageCopyCaptureFrameV1, FailureReason,
};
use crate::protocols::ext_image_copy_capture_v1::ext_image_copy_capture_manager_v1::{
    ExtImageCopyCaptureManagerV1, Options,
};
use crate::protocols::ext_image_copy_capture_v1::ext_image_copy_capture_session_v1::{
    self, ExtImageCopyCaptureSessionV1,
};
use crate::protocols::linux_dmabuf_v1::zwp_linux_buffer_params_v1::Flags;
use crate::protocols::linux_dmabuf_v1::zwp_linux_dmabuf_v1::ZwpLinuxDmabufV1;
use crate::protocols::xdg_output_unstable_v1::zxdg_output_manager_v1::ZxdgOutputManagerV1;
use crate::protocols::xdg_output_unstable_v1::zxdg_output_v1::{self, ZxdgOutputV1};
use crate::recorder::Recorder as State;

type Qh = QueueHandle<State>;

/// An output, known by its wl_output global.
pub struct Output {
    pub output: WlOutput,
    xdg_output: Option<ZxdgOutputV1>,
    global_name: u32,
    /// The wl_output name, e.g. eDP-1.
    pub name: String,
    /// Where the output is in the compositor's global logical space.
    pub logical_geometry: Rect,
}

struct Toplevel {
    /// None once closed.
    handle: Option<ExtForeignToplevelHandleV1>,
    identifier: String,
}

// Only a release tells the compositor; a plain destroy leaves the server
// object until the connection closes.
fn release_output(output: &Output) {
    if let Some(xdg_output) = &output.xdg_output {
        xdg_output.destroy();
    }
    if output.output.version() >= 3 {
        output.output.release();
    }
}

#[derive(Default)]
pub struct CaptureClient {
    pub(crate) registry: Option<WlRegistry>,
    pub(crate) shm: Option<WlShm>,
    xdg_output_manager: Option<ZxdgOutputManagerV1>,
    output_sources: Option<ExtOutputImageCaptureSourceManagerV1>,
    toplevel_sources: Option<ExtForeignToplevelImageCaptureSourceManagerV1>,
    pub(crate) copy_manager: Option<ExtImageCopyCaptureManagerV1>,
    /// None when frames can only go into shared memory.
    pub(crate) dmabuf: Option<ZwpLinuxDmabufV1>,
    toplevel_list: Option<ExtForeignToplevelListV1>,
    outputs: Vec<Output>,
    toplevels: Vec<Toplevel>,
    next_id: u64,
}

impl CaptureClient {
    fn next_id(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id
    }

    /// A global the registry announced.
    pub fn global(&mut self, registry: &WlRegistry, name: u32, interface: &str, version: u32, qh: &Qh) {
        if interface == WlOutput::interface().name {
            let id = self.next_id();
            let output = registry.bind::<WlOutput, _, _>(name, version.min(4), qh, id);
            let mut output = Output {
                output,
                xdg_output: None,
                global_name: name,
                name: String::new(),
                logical_geometry: Rect::default(),
            };
            if let Some(manager) = &self.xdg_output_manager {
                watch_output(manager, &mut output, qh, id);
            }
            self.outputs.push(output);
        } else if interface == WlShm::interface().name {
            // Version 2 has release, so the compositor can drop it with us.
            self.shm = Some(registry.bind(name, version.min(2), qh, ()));
        } else if interface == ZxdgOutputManagerV1::interface().name {
            let manager: ZxdgOutputManagerV1 = registry.bind(name, version.min(3), qh, ());
            for output in &mut self.outputs {
                let id = *output.output.data::<u64>().unwrap();
                watch_output(&manager, output, qh, id);
            }
            self.xdg_output_manager = Some(manager);
        } else if interface == ExtOutputImageCaptureSourceManagerV1::interface().name {
            self.output_sources = Some(registry.bind(name, 1, qh, ()));
        } else if interface == ExtForeignToplevelImageCaptureSourceManagerV1::interface().name {
            self.toplevel_sources = Some(registry.bind(name, 1, qh, ()));
        } else if interface == ExtImageCopyCaptureManagerV1::interface().name {
            self.copy_manager = Some(registry.bind(name, 1, qh, ()));
        } else if interface == ZwpLinuxDmabufV1::interface().name {
            // Version 3: create_immed, without the feedback objects of 4.
            self.dmabuf = Some(registry.bind(name, version.min(3), qh, ()));
        } else if interface == ExtForeignToplevelListV1::interface().name {
            self.toplevel_list = Some(registry.bind(name, 1, qh, ()));
        }
    }

    pub fn global_remove(&mut self, name: u32) {
        if let Some(index) = self.outputs.iter().position(|output| output.global_name == name) {
            release_output(&self.outputs[index]);
            self.outputs.remove(index);
        }
    }

    pub fn output_event(&mut self, id: u64, event: wl_output::Event) {
        if let wl_output::Event::Name { name } = event {
            if let Some(output) = self.output_by_id(id) {
                output.name = name;
            }
        }
    }

    pub fn xdg_output_event(&mut self, id: u64, event: zxdg_output_v1::Event) {
        let Some(output) = self.output_by_id(id) else { return };
        match event {
            zxdg_output_v1::Event::LogicalPosition { x, y } => output.logical_geometry.move_to(x, y),
            zxdg_output_v1::Event::LogicalSize { width, height } => output.logical_geometry.set_size(width, height),
            _ => {}
        }
    }

    fn output_by_id(&mut self, id: u64) -> Option<&mut Output> {
        self.outputs.iter_mut().find(|output| output.output.data::<u64>() == Some(&id))
    }

    /// A window the list announced.
    pub fn toplevel(&mut self, handle: ExtForeignToplevelHandleV1) {
        self.drop_closed_toplevels();
        self.toplevels.push(Toplevel { handle: Some(handle), identifier: String::new() });
    }

    pub fn list_finished(&mut self, list: &ExtForeignToplevelListV1) {
        list.destroy();
        self.toplevel_list = None;
    }

    pub fn toplevel_event(
        &mut self,
        handle: &ExtForeignToplevelHandleV1,
        event: ext_foreign_toplevel_handle_v1::Event,
    ) {
        let Some(toplevel) = self.toplevels.iter_mut().find(|toplevel| toplevel.handle.as_ref() == Some(handle)) else {
            return;
        };
        match event {
            ext_foreign_toplevel_handle_v1::Event::Closed => {
                if let Some(handle) = toplevel.handle.take() {
                    handle.destroy();
                }
            }
            ext_foreign_toplevel_handle_v1::Event::Identifier { identifier } => toplevel.identifier = identifier,
            _ => {}
        }
    }

    pub fn can_capture_outputs(&self) -> bool {
        self.shm.is_some() && self.output_sources.is_some() && self.copy_manager.is_some()
    }

    pub fn can_capture_windows(&self) -> bool {
        self.shm.is_some()
            && self.toplevel_sources.is_some()
            && self.copy_manager.is_some()
            && self.toplevel_list.is_some()
    }

    pub fn output_named(&self, name: &[u8]) -> Option<&Output> {
        self.outputs.iter().find(|output| output.name.as_bytes() == name)
    }

    /// A new source, owned by the caller; None when there is nothing to capture.
    pub fn create_output_source(&self, output_name: &[u8], qh: &Qh) -> Option<ExtImageCaptureSourceV1> {
        let output = self.output_named(output_name)?;
        let manager = self.output_sources.as_ref()?;
        Some(manager.create_source(&output.output, qh, ()))
    }

    /// The window's source, if it is announced already.
    pub fn find_window_source(&self, identifier: &[u8], qh: &Qh) -> Option<ExtImageCaptureSourceV1> {
        let manager = self.toplevel_sources.as_ref()?;
        self.toplevels.iter().find_map(|toplevel| match &toplevel.handle {
            Some(handle) if toplevel.identifier.as_bytes() == identifier => Some(manager.create_source(handle, qh, ())),
            _ => None,
        })
    }

    pub fn has_window_sources(&self) -> bool {
        self.toplevel_sources.is_some()
    }

    pub fn drop_closed_toplevels(&mut self) {
        self.toplevels.retain(|toplevel| toplevel.handle.is_some());
    }

    /// What the destructor did: every object the client made goes, with a
    /// release where the protocol has one.
    pub fn release(&mut self) {
        for toplevel in self.toplevels.drain(..) {
            if let Some(handle) = toplevel.handle {
                handle.destroy();
            }
        }
        if let Some(list) = self.toplevel_list.take() {
            list.destroy();
        }
        for output in self.outputs.drain(..) {
            release_output(&output);
        }
        if let Some(manager) = self.copy_manager.take() {
            manager.destroy();
        }
        if let Some(dmabuf) = self.dmabuf.take() {
            dmabuf.destroy();
        }
        if let Some(manager) = self.toplevel_sources.take() {
            manager.destroy();
        }
        if let Some(manager) = self.output_sources.take() {
            manager.destroy();
        }
        if let Some(manager) = self.xdg_output_manager.take() {
            manager.destroy();
        }
        if let Some(shm) = self.shm.take() {
            if shm.version() >= 2 {
                shm.release();
            }
        }
        // wl_registry has no destructor request: it goes with the connection.
        self.registry = None;
    }
}

fn watch_output(manager: &ZxdgOutputManagerV1, output: &mut Output, qh: &Qh, id: u64) {
    if output.xdg_output.is_some() {
        return;
    }
    output.xdg_output = Some(manager.get_xdg_output(&output.output, qh, id));
}

/// Where frames land: shared memory the CPU reads, or GPU memory.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Memory {
    Shm,
    DmaBuf,
}

pub struct Frame {
    pub buffer: i32,
    /// The shared buffer itself, valid until release_buffer(). Null for a
    /// DMA-BUF frame.
    pub image: Image,
    pub dmabuf: DmaBuf,
    /// The wl_output.transform the pixels are in.
    pub transform: u32,
    /// When the compositor presented this frame, on CLOCK_MONOTONIC.
    pub presented_ns: i64,
}

/// What a session tells its owner.
pub enum Signal {
    /// The compositor said what to capture into, for the first time or anew
    /// after the source changed size.
    ConstraintsChanged,
    FrameReady(Frame),
    /// This frame is lost; the next capture() can try again.
    FrameFailed,
    /// The source is gone, or capture is not possible at all.
    Stopped,
}

struct Buffer {
    buffer: Option<WlBuffer>,
    pixels: *mut u8,
    length: usize,
    bo: *mut gbm_bo,
    dmabuf: DmaBuf,
    size: Size,
    held: bool,
    /// From before a size change; freed once nobody uses it.
    retired: bool,
}

impl Buffer {
    fn new(size: Size) -> Buffer {
        Buffer {
            buffer: None,
            pixels: ptr::null_mut(),
            length: 0,
            bo: ptr::null_mut(),
            dmabuf: DmaBuf::default(),
            size,
            held: false,
            retired: false,
        }
    }
}

// The DRM node with this st_rdev, which is how the compositor names its device.
fn node_for(device: libc::dev_t) -> String {
    let Ok(entries) = std::fs::read_dir("/dev/dri") else { return String::new() };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        let path = format!("/dev/dri/{name}");
        let Ok(c_path) = CString::new(path.as_bytes()) else { continue };
        // SAFETY: stat into a zeroed structure of ours.
        let mut info: libc::stat = unsafe { std::mem::zeroed() };
        if !name.starts_with('.')
            && unsafe { libc::stat(c_path.as_ptr(), &mut info) } == 0
            && info.st_mode & libc::S_IFMT == libc::S_IFCHR
            && info.st_rdev == device
        {
            return path;
        }
    }
    String::new()
}

// An implicit modifier (INVALID) is what a driver without modifiers reports
// for a buffer allocated linear by flag, as some kernel drivers do; only the
// flag form makes one. Some backends also refuse the modifier form for LINEAR
// itself.
pub(crate) fn allocate_bo(gbm: *mut gbm_device, size: Size, format: u32, modifier: u64) -> *mut gbm_bo {
    let (width, height) = (size.width as u32, size.height as u32);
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
        gbm_bo_create(gbm, width, height, format, GBM_BO_USE_RENDERING | GBM_BO_USE_LINEAR)
    }
}

pub struct CaptureSession {
    id: u64,
    connection: Connection,
    qh: Qh,
    shm: Option<WlShm>,
    dmabuf_global: Option<ZwpLinuxDmabufV1>,
    session: Option<ExtImageCopyCaptureSessionV1>,
    frame: Option<ExtImageCopyCaptureFrameV1>,
    buffer_count: i32,
    buffers: BTreeMap<i32, Buffer>,
    next_buffer: i32,
    frame_buffer: i32,
    size: Size,
    pending_size: Size,
    pending_argb: bool,
    memory: Memory,
    pending_device: libc::dev_t,
    pending_formats: Vec<(u32, Vec<u64>)>,
    drm_format: u32,
    modifier: u64,
    device_fd: RawFd,
    gbm: *mut gbm_device,
    render_node: String,
    stopped: bool,
    frame_transform: u32,
    frame_presented_ns: i64,
}

impl CaptureSession {
    /// Takes `source` over; it is destroyed once the session exists. Asked
    /// for DMA-BUFs, it falls back to shared memory where the compositor or
    /// the device offers none. The session's and its frames' events come
    /// with `id`.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        id: u64,
        connection: &Connection,
        client: &CaptureClient,
        source: Option<ExtImageCaptureSourceV1>,
        paint_cursors: bool,
        buffer_count: i32,
        memory: Memory,
        qh: &Qh,
    ) -> CaptureSession {
        let mut session = CaptureSession {
            id,
            connection: connection.clone(),
            qh: qh.clone(),
            shm: client.shm.clone(),
            dmabuf_global: client.dmabuf.clone(),
            session: None,
            frame: None,
            buffer_count: buffer_count.max(1),
            buffers: BTreeMap::new(),
            next_buffer: 0,
            frame_buffer: -1,
            size: Size::default(),
            pending_size: Size::default(),
            pending_argb: false,
            memory,
            pending_device: 0,
            pending_formats: Vec::new(),
            drm_format: 0,
            modifier: 0,
            device_fd: -1,
            gbm: ptr::null_mut(),
            render_node: String::new(),
            stopped: false,
            frame_transform: 0,
            frame_presented_ns: 0,
        };
        let (Some(source), Some(manager)) = (source.as_ref(), client.copy_manager.as_ref()) else {
            session.stopped = true;
            if let Some(source) = source {
                source.destroy();
            }
            return session;
        };
        let options = if paint_cursors { Options::PaintCursors } else { Options::empty() };
        session.session = Some(manager.create_session(source, options, qh, id));
        // A session outlives its source.
        source.destroy();
        let _ = session.connection.flush();
        session
    }

    pub fn id(&self) -> u64 {
        self.id
    }

    pub fn has_constraints(&self) -> bool {
        !self.size.is_empty()
    }

    pub fn uses_dmabuf(&self) -> bool {
        !self.gbm.is_null() && self.memory == Memory::DmaBuf
    }

    /// The render node the DMA-BUFs belong to.
    pub fn render_node(&self) -> &str {
        &self.render_node
    }

    pub fn buffer_size(&self) -> Size {
        self.size
    }

    pub fn is_capturing(&self) -> bool {
        self.frame.is_some()
    }

    /// Asks for the next frame. False while one is pending, before the
    /// compositor has said what buffers it takes, or while every buffer is held.
    pub fn capture(&mut self) -> bool {
        if self.stopped || self.frame.is_some() || self.size.is_empty() {
            return false;
        }
        let Some((&id, buffer)) = self.buffers.iter().find(|(_, buffer)| !buffer.held && !buffer.retired) else {
            return false;
        };
        let Some(session) = &self.session else { return false };

        self.frame_buffer = id;
        self.frame_transform = 0;
        self.frame_presented_ns = 0;
        let frame = session.create_frame(&self.qh, self.id);
        if let Some(wl_buffer) = &buffer.buffer {
            frame.attach_buffer(wl_buffer);
        }
        frame.damage_buffer(0, 0, buffer.size.width, buffer.size.height);
        frame.capture();
        self.frame = Some(frame);
        let _ = self.connection.flush();
        true
    }

    pub fn release_buffer(&mut self, id: i32) {
        let Some(buffer) = self.buffers.get_mut(&id) else { return };
        buffer.held = false;
        if buffer.retired && id != self.frame_buffer {
            self.free_buffer(id);
        }
    }

    pub fn session_event(&mut self, event: ext_image_copy_capture_session_v1::Event) -> Option<Signal> {
        use ext_image_copy_capture_session_v1::Event;
        match event {
            Event::BufferSize { width, height } => {
                self.pending_size = if width > 0 && height > 0 && width <= 16384 && height <= 16384 {
                    Size::new(width as i32, height as i32)
                } else {
                    Size::default()
                };
                self.pending_argb = false;
                self.pending_device = 0;
                self.pending_formats.clear();
                None
            }
            Event::ShmFormat { format } => {
                if format == WEnum::Value(wl_shm::Format::Argb8888) {
                    self.pending_argb = true;
                }
                None
            }
            Event::DmabufDevice { device } => {
                if device.len() == std::mem::size_of::<libc::dev_t>() {
                    self.pending_device = libc::dev_t::from_ne_bytes(device.as_slice().try_into().unwrap());
                }
                None
            }
            Event::DmabufFormat { format, modifiers } => {
                let modifiers =
                    modifiers.chunks_exact(8).map(|bytes| u64::from_ne_bytes(bytes.try_into().unwrap())).collect();
                self.pending_formats.push((format, modifiers));
                None
            }
            Event::Done => self.apply_constraints(),
            Event::Stopped => {
                if self.stopped {
                    return None;
                }
                Some(self.stop())
            }
            // Events a later version of the protocol adds.
            #[allow(unreachable_patterns)]
            _ => None,
        }
    }

    pub fn frame_event(&mut self, event: ext_image_copy_capture_frame_v1::Event) -> Option<Signal> {
        use ext_image_copy_capture_frame_v1::Event;
        match event {
            Event::Transform { transform } => {
                self.frame_transform = match transform {
                    WEnum::Value(transform) => transform as u32,
                    WEnum::Unknown(raw) => raw,
                };
                None
            }
            Event::PresentationTime { tv_sec_hi, tv_sec_lo, tv_nsec } => {
                let seconds = ((tv_sec_hi as u64) << 32 | tv_sec_lo as u64) as i64;
                self.frame_presented_ns = seconds.wrapping_mul(1_000_000_000).wrapping_add(tv_nsec as i64);
                None
            }
            Event::Ready => {
                let id = self.frame_buffer;
                let transform = self.frame_transform;
                let presented_ns = self.frame_presented_ns;
                self.finish_frame();

                match self.buffers.get(&id) {
                    Some(buffer) if !buffer.retired => {}
                    found => {
                        if found.is_some() {
                            self.free_buffer(id);
                        }
                        return Some(Signal::FrameFailed);
                    }
                }
                let buffer = self.buffers.get_mut(&id).unwrap();
                buffer.held = true;
                let image = if buffer.pixels.is_null() {
                    Image::default()
                } else {
                    // SAFETY: the buffer's mapping stays until it is freed,
                    // which waits for release_buffer(); the compositor
                    // writes into it only for a frame captured after that.
                    unsafe { Image::view(buffer.pixels, buffer.size.width, buffer.size.height, buffer.size.width * 4) }
                };
                Some(Signal::FrameReady(Frame { buffer: id, image, dmabuf: buffer.dmabuf, transform, presented_ns }))
            }
            Event::Failed { reason } => {
                let id = self.frame_buffer;
                self.finish_frame();
                if self.buffers.get(&id).is_some_and(|buffer| buffer.retired && !buffer.held) {
                    self.free_buffer(id);
                }
                if reason == WEnum::Value(FailureReason::Stopped) {
                    if self.stopped {
                        return None;
                    }
                    return Some(self.stop());
                }
                // Unknown failures are retryable, and a buffer that no longer
                // fits is replaced once the new constraints arrive.
                Some(Signal::FrameFailed)
            }
            _ => None,
        }
    }

    fn apply_constraints(&mut self) -> Option<Signal> {
        // The kind of memory is chosen once; a DMA-BUF session keeps its device.
        if self.memory == Memory::DmaBuf && self.gbm.is_null() && self.size.is_empty() && !self.open_device() {
            self.memory = Memory::Shm;
        }
        if self.pending_size.is_empty() || (self.memory == Memory::Shm && !self.pending_argb) {
            capture_warning!("no shared memory format this client can read");
            return Some(self.stop());
        }
        if self.pending_size == self.size {
            return None;
        }

        self.size = self.pending_size;
        let ids: Vec<i32> = self.buffers.keys().copied().collect();
        for id in ids {
            let buffer = self.buffers.get_mut(&id).unwrap();
            if buffer.held || id == self.frame_buffer {
                buffer.retired = true;
            } else {
                self.free_buffer(id);
            }
        }
        if !self.allocate(self.buffer_count) && !self.fall_back_to_shm() {
            return Some(self.stop());
        }
        Some(Signal::ConstraintsChanged)
    }

    fn open_device(&mut self) -> bool {
        if self.dmabuf_global.is_none() || self.pending_device == 0 {
            return false;
        }
        // Opaque first: an encoder has no use for alpha. Linear is what the
        // compositor offers and what a video engine can read.
        for format in [DRM_FORMAT_XRGB8888, DRM_FORMAT_ARGB8888] {
            let Some((_, modifiers)) = self.pending_formats.iter().find(|(offered, _)| *offered == format) else {
                continue;
            };
            if modifiers.is_empty() {
                continue;
            }
            let linear = modifiers.contains(&DRM_FORMAT_MOD_LINEAR);
            self.drm_format = format;
            self.modifier = if linear { DRM_FORMAT_MOD_LINEAR } else { modifiers[0] };
            break;
        }
        if self.drm_format == 0 {
            return false;
        }

        self.render_node = node_for(self.pending_device);
        if self.render_node.is_empty() {
            return false;
        }
        let Ok(node) = CString::new(self.render_node.as_bytes()) else { return false };
        // SAFETY: plain system calls; the descriptor and device are closed
        // with the session.
        unsafe {
            self.device_fd = libc::open(node.as_ptr(), libc::O_RDWR | libc::O_CLOEXEC);
            if self.device_fd < 0 {
                return false;
            }
            self.gbm = gbm_create_device(self.device_fd);
            if self.gbm.is_null() {
                libc::close(self.device_fd);
                self.device_fd = -1;
                return false;
            }
        }
        true
    }

    /// A device that cannot allocate what it was offered.
    fn fall_back_to_shm(&mut self) -> bool {
        if self.memory != Memory::DmaBuf || !self.pending_argb {
            return false;
        }
        capture_warning!("cannot allocate DMA-BUFs on {}, capturing into shared memory", self.render_node);
        // Only this size's buffers go; retired ones may still be held, and keep the device.
        self.memory = Memory::Shm;
        let ids: Vec<i32> = self.buffers.iter().filter(|(_, buffer)| !buffer.retired).map(|(&id, _)| id).collect();
        for id in ids {
            self.free_buffer(id);
        }
        self.allocate(self.buffer_count)
    }

    fn allocate(&mut self, count: i32) -> bool {
        for _ in 0..count {
            let mut buffer = Buffer::new(self.size);
            let allocated = match self.memory {
                Memory::DmaBuf => self.allocate_dmabuf(&mut buffer),
                Memory::Shm => self.allocate_shm(&mut buffer),
            };
            let id = self.next_buffer;
            self.next_buffer += 1;
            self.buffers.insert(id, buffer);
            if !allocated {
                self.free_buffer(id);
                return false;
            }
        }
        true
    }

    fn allocate_shm(&mut self, buffer: &mut Buffer) -> bool {
        let Some(shm) = &self.shm else { return false };
        let qh = &self.qh;
        buffer.length = self.size.width as usize * self.size.height as usize * 4;
        // SAFETY: plain system calls on a descriptor of our own, which the
        // pool duplicates; the mapping is unmapped with the buffer.
        unsafe {
            let fd = libc::memfd_create(c"danphe-capture".as_ptr(), libc::MFD_CLOEXEC);
            if fd < 0 {
                return false;
            }
            let fd = OwnedFd::from_raw_fd(fd);
            if libc::ftruncate(fd.as_raw_fd(), buffer.length as libc::off_t) != 0 {
                return false;
            }
            let pixels = libc::mmap(
                ptr::null_mut(),
                buffer.length,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_SHARED,
                fd.as_raw_fd(),
                0,
            );
            if pixels == libc::MAP_FAILED {
                return false;
            }
            buffer.pixels = pixels.cast();
            let pool = shm.create_pool(fd.as_fd(), buffer.length as i32, qh, ());
            drop(fd);
            buffer.buffer = Some(pool.create_buffer(
                0,
                self.size.width,
                self.size.height,
                self.size.width * 4,
                wl_shm::Format::Argb8888,
                qh,
                (),
            ));
            pool.destroy();
        }
        true
    }

    fn allocate_dmabuf(&mut self, buffer: &mut Buffer) -> bool {
        let Some(dmabuf_global) = &self.dmabuf_global else { return false };
        let qh = &self.qh;
        buffer.bo = allocate_bo(self.gbm, self.size, self.drm_format, self.modifier);
        // SAFETY: the buffer object just allocated; its descriptor is closed
        // with the buffer.
        unsafe {
            if buffer.bo.is_null() || gbm_bo_get_plane_count(buffer.bo) != 1 {
                return false;
            }
            let dmabuf = &mut buffer.dmabuf;
            dmabuf.fd = gbm_bo_get_fd(buffer.bo);
            if dmabuf.fd < 0 {
                return false;
            }
            dmabuf.format = self.drm_format;
            dmabuf.modifier = gbm_bo_get_modifier(buffer.bo);
            dmabuf.offset = gbm_bo_get_offset(buffer.bo, 0);
            dmabuf.stride = gbm_bo_get_stride_for_plane(buffer.bo, 0);
            dmabuf.size = self.size;
        }

        let dmabuf = buffer.dmabuf;
        let params = dmabuf_global.create_params(qh, ());
        // SAFETY: the descriptor stays open with the buffer.
        let fd = unsafe { BorrowedFd::borrow_raw(dmabuf.fd) };
        params.add(
            fd,
            0,
            dmabuf.offset,
            dmabuf.stride,
            (dmabuf.modifier >> 32) as u32,
            (dmabuf.modifier & 0xffff_ffff) as u32,
        );
        buffer.buffer =
            Some(params.create_immed(self.size.width, self.size.height, self.drm_format, Flags::empty(), qh, ()));
        params.destroy();
        buffer.buffer.is_some()
    }

    fn free_buffer(&mut self, id: i32) {
        let Some(buffer) = self.buffers.remove(&id) else { return };
        if let Some(wl_buffer) = buffer.buffer {
            wl_buffer.destroy();
        }
        // SAFETY: what the buffer allocated, freed once.
        unsafe {
            if !buffer.pixels.is_null() {
                libc::munmap(buffer.pixels.cast(), buffer.length);
            }
            if buffer.dmabuf.fd >= 0 {
                libc::close(buffer.dmabuf.fd);
            }
            if !buffer.bo.is_null() {
                gbm_bo_destroy(buffer.bo);
            }
        }
    }

    fn finish_frame(&mut self) {
        if let Some(frame) = self.frame.take() {
            frame.destroy();
        }
        self.frame_buffer = -1;
    }

    fn stop(&mut self) -> Signal {
        self.stopped = true;
        Signal::Stopped
    }
}

impl Drop for CaptureSession {
    fn drop(&mut self) {
        if let Some(frame) = self.frame.take() {
            frame.destroy();
        }
        if let Some(session) = self.session.take() {
            session.destroy();
        }
        while let Some(&id) = self.buffers.keys().next() {
            self.free_buffer(id);
        }
        // SAFETY: the device and descriptor opened in open_device().
        unsafe {
            if !self.gbm.is_null() {
                gbm_device_destroy(self.gbm);
            }
            if self.device_fd >= 0 {
                libc::close(self.device_fd);
            }
        }
        let _ = self.connection.flush();
    }
}
