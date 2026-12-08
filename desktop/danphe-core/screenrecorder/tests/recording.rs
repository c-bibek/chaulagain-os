// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The recorder as the shell runs it, against a compositor of the test's
//! own: it offers the capture protocols the way the real one does, answers
//! captures into shared memory, and follows a script (a resize, a window
//! that closes, a dropped connection). What is checked is what the shell
//! sees: the exit status, "started" on standard output, the last line of
//! standard error, and the file.
//!
//! DANPHE_SCREENRECORDER names another build of the recorder to run instead.

use std::ffi::CString;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use danphe_screenrecorder::ffi::ffmpeg::*;
use wayland_server::backend::{ClientData, ClientId, DisconnectReason};
use wayland_server::protocol::wl_buffer::{self, WlBuffer};
use wayland_server::protocol::wl_output::{self, WlOutput};
use wayland_server::protocol::wl_shm::{self, WlShm};
use wayland_server::protocol::wl_shm_pool::{self, WlShmPool};
use wayland_server::{Client, DataInit, Dispatch, Display, DisplayHandle, GlobalDispatch, New, Resource, WEnum};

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
use protocols::ext_image_copy_capture_v1::ext_image_copy_capture_frame_v1::{
    self, ExtImageCopyCaptureFrameV1, FailureReason,
};
use protocols::ext_image_copy_capture_v1::ext_image_copy_capture_manager_v1::{
    self, ExtImageCopyCaptureManagerV1, Options,
};
use protocols::ext_image_copy_capture_v1::ext_image_copy_capture_session_v1::{self, ExtImageCopyCaptureSessionV1};
use protocols::linux_dmabuf_v1::zwp_linux_buffer_params_v1::{self, ZwpLinuxBufferParamsV1};
use protocols::linux_dmabuf_v1::zwp_linux_dmabuf_v1::{self, ZwpLinuxDmabufV1};
use protocols::xdg_output_unstable_v1::zxdg_output_manager_v1::{self, ZxdgOutputManagerV1};
use protocols::xdg_output_unstable_v1::zxdg_output_v1::{self, ZxdgOutputV1};

const OUTPUT: &str = "TEST-1";
const WINDOW: &str = "danphe-7";

/// What the compositor offers and does.
#[derive(Clone)]
struct Script {
    /// The buffers' size, and the output's place in logical space.
    buffer_size: (i32, i32),
    logical: (i32, i32, i32, i32),
    /// The wl_output transform frames come in.
    transform: wl_output::Transform,
    capture_globals: bool,
    /// linux-dmabuf, offering linear XRGB8888 buffers on the device with
    /// this number: a real render node, or one this computer does not have.
    dmabuf_device: Option<u64>,
    /// Frames of one colour (ARGB) instead of a changing pattern.
    solid: Option<u32>,
    answer_frames: bool,
    resize_after: Option<(usize, (i32, i32))>,
    close_window_after: Option<usize>,
    /// The connection closes, as when the compositor crashes.
    close_after: Option<usize>,
    /// A protocol error ends the connection.
    error_after: Option<usize>,
}

impl Default for Script {
    fn default() -> Self {
        Script {
            buffer_size: (640, 400),
            logical: (0, 0, 640, 400),
            transform: wl_output::Transform::Normal,
            capture_globals: true,
            dmabuf_device: None,
            solid: None,
            answer_frames: true,
            resize_after: None,
            close_window_after: None,
            close_after: None,
            error_after: None,
        }
    }
}

/// What the compositor saw.
#[derive(Default, Debug, Clone)]
struct Report {
    sessions: usize,
    paint_cursors: Vec<bool>,
    frames: usize,
    failed_frames: usize,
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

/// A client's DMA-BUF, linear, which the compositor paints through a
/// mapping of its own.
struct DmaBufData {
    fd: OwnedFd,
    offset: u32,
    stride: u32,
    width: i32,
    height: i32,
}

/// What zwp_linux_buffer_params_v1.add gave: the plane's descriptor,
/// offset and stride.
type Plane = Mutex<Option<(OwnedFd, u32, u32)>>;

// DMA_BUF_IOCTL_SYNC from <linux/dma-buf.h>, around the CPU's writes.
const DMA_BUF_IOCTL_SYNC: libc::Ioctl = libc::_IOW::<u64>(b'b' as u32, 0);
const DMA_BUF_SYNC_WRITE: u64 = 2;
const DMA_BUF_SYNC_END: u64 = 4;

/// Paints `pixel(x, y)` (ARGB) into rows of `stride` bytes at `base`.
///
/// # Safety
///
/// `base` must be writable for `height` rows of `stride` bytes.
unsafe fn paint(base: *mut u8, width: i32, height: i32, stride: usize, pixel: impl Fn(usize, usize) -> u32) {
    for y in 0..height as usize {
        for x in 0..width as usize {
            let bytes = pixel(x, y).to_le_bytes();
            // SAFETY: within the rows the caller vouches for.
            unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), base.add(y * stride + x * 4), 4) };
        }
    }
}

fn paint_dmabuf(data: &DmaBufData, pixel: impl Fn(usize, usize) -> u32) -> bool {
    let length = data.offset as usize + data.stride as usize * data.height as usize;
    // SAFETY: maps the client's buffer for as long as it is painted; the
    // sync ioctl takes a u64 of flags.
    unsafe {
        let map = libc::mmap(
            std::ptr::null_mut(),
            length,
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_SHARED,
            data.fd.as_raw_fd(),
            0,
        );
        if map == libc::MAP_FAILED {
            return false;
        }
        let mut flags = DMA_BUF_SYNC_WRITE;
        libc::ioctl(data.fd.as_raw_fd(), DMA_BUF_IOCTL_SYNC, &mut flags);
        let base = map.cast::<u8>().add(data.offset as usize);
        paint(base, data.width, data.height, data.stride as usize, pixel);
        flags = DMA_BUF_SYNC_WRITE | DMA_BUF_SYNC_END;
        libc::ioctl(data.fd.as_raw_fd(), DMA_BUF_IOCTL_SYNC, &mut flags);
        libc::munmap(map, length);
    }
    true
}

#[derive(Default)]
struct FrameData {
    buffer: Option<WlBuffer>,
}

struct Compositor {
    script: Script,
    size: (i32, i32),
    report: Report,
    pending: Vec<ExtImageCopyCaptureFrameV1>,
    sessions: Vec<ExtImageCopyCaptureSessionV1>,
    toplevels: Vec<ExtForeignToplevelHandleV1>,
    close: bool,
}

struct ClientState(Arc<AtomicBool>);

impl ClientData for ClientState {
    fn initialized(&self, _: ClientId) {}
    fn disconnected(&self, _: ClientId, _: DisconnectReason) {
        self.0.store(true, Ordering::SeqCst);
    }
}

fn monotonic() -> (u64, u32) {
    let mut now = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    // SAFETY: writes the time into `now`.
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut now) };
    (now.tv_sec as u64, now.tv_nsec as u32)
}

impl Compositor {
    fn send_constraints(&self, session: &ExtImageCopyCaptureSessionV1) {
        session.buffer_size(self.size.0 as u32, self.size.1 as u32);
        session.shm_format(wl_shm::Format::Argb8888);
        if let Some(device) = self.script.dmabuf_device {
            session.dmabuf_device(device.to_ne_bytes().to_vec());
            session.dmabuf_format(u32::from_le_bytes(*b"XR24"), 0u64.to_ne_bytes().to_vec());
        }
        session.done();
    }

    // Each capture waiting gets the screen of the moment: a colour that
    // changes from frame to frame, or the script's one colour.
    fn answer(&mut self) {
        for frame in std::mem::take(&mut self.pending) {
            let buffer = frame.data::<Mutex<FrameData>>().unwrap().lock().unwrap().buffer.clone();
            let shade = (self.report.frames * 7 % 200 + 40) as u32;
            let solid = self.script.solid;
            let pixel = move |x: usize, y: usize| {
                solid.unwrap_or(0xff00_0000 | ((y % 256) as u32) << 16 | ((x % 256) as u32) << 8 | shade)
            };
            let size = self.size;
            let painted = match buffer.as_ref() {
                Some(buffer) => match (buffer.data::<BufferData>(), buffer.data::<DmaBufData>()) {
                    (Some(data), _) if (data.width, data.height) == size => {
                        let fits = data.offset as usize + data.stride as usize * data.height as usize <= data.pool.size;
                        // SAFETY: within the client's pool, which it does not
                        // touch while the frame is being captured.
                        fits && unsafe {
                            paint(
                                data.pool.pixels.add(data.offset as usize),
                                data.width,
                                data.height,
                                data.stride as usize,
                                pixel,
                            );
                            true
                        }
                    }
                    (_, Some(data)) if (data.width, data.height) == size => paint_dmabuf(data, pixel),
                    _ => false,
                },
                None => false,
            };
            if !painted {
                frame.failed(FailureReason::BufferConstraints);
                self.report.failed_frames += 1;
                continue;
            }
            frame.transform(self.script.transform);
            frame.damage(0, 0, self.size.0, self.size.1);
            let (seconds, nanoseconds) = monotonic();
            frame.presentation_time((seconds >> 32) as u32, seconds as u32, nanoseconds);
            frame.ready();
            self.report.frames += 1;
            self.follow_script();
        }
    }

    fn follow_script(&mut self) {
        let frames = self.report.frames;
        if let Some((after, size)) = self.script.resize_after {
            if frames == after {
                self.size = size;
                for session in &self.sessions {
                    self.send_constraints(session);
                }
            }
        }
        if self.script.close_window_after == Some(frames) {
            for toplevel in &self.toplevels {
                toplevel.closed();
            }
            for session in &self.sessions {
                session.stopped();
            }
        }
        if self.script.close_after == Some(frames) {
            self.close = true;
        }
        if self.script.error_after == Some(frames) {
            if let Some(session) = self.sessions.first() {
                session.post_error(0u32, "the compositor went away");
            }
        }
    }
}

/// Runs the compositor on `stream` until its client is gone.
fn serve(stream: UnixStream, script: Script) -> JoinHandle<Report> {
    std::thread::spawn(move || {
        let mut display = Display::<Compositor>::new().unwrap();
        let handle = display.handle();
        handle.create_global::<Compositor, WlShm, ()>(2, ());
        handle.create_global::<Compositor, WlOutput, ()>(4, ());
        handle.create_global::<Compositor, ZxdgOutputManagerV1, ()>(3, ());
        if script.capture_globals {
            handle.create_global::<Compositor, ExtOutputImageCaptureSourceManagerV1, ()>(1, ());
            handle.create_global::<Compositor, ExtForeignToplevelImageCaptureSourceManagerV1, ()>(1, ());
            handle.create_global::<Compositor, ExtImageCopyCaptureManagerV1, ()>(1, ());
            handle.create_global::<Compositor, ExtForeignToplevelListV1, ()>(1, ());
        }
        if script.dmabuf_device.is_some() {
            handle.create_global::<Compositor, ZwpLinuxDmabufV1, ()>(3, ());
        }
        let gone = Arc::new(AtomicBool::new(false));
        let mut handle = display.handle();
        let client = handle.insert_client(stream, Arc::new(ClientState(gone.clone()))).unwrap();
        let mut state = Compositor {
            size: script.buffer_size,
            script,
            report: Report::default(),
            pending: Vec::new(),
            sessions: Vec::new(),
            toplevels: Vec::new(),
            close: false,
        };
        let deadline = Instant::now() + Duration::from_secs(60);
        let mut last_frame = Instant::now();
        while !gone.load(Ordering::SeqCst) && Instant::now() < deadline {
            let mut poll =
                libc::pollfd { fd: display.backend().poll_fd().as_raw_fd(), events: libc::POLLIN, revents: 0 };
            // SAFETY: one descriptor of the display's.
            unsafe { libc::poll(&mut poll, 1, 4) };
            let _ = display.dispatch_clients(&mut state);
            // About sixty frames a second.
            if state.script.answer_frames
                && last_frame.elapsed() >= Duration::from_millis(16)
                && !state.pending.is_empty()
            {
                last_frame = Instant::now();
                state.answer();
            }
            if state.close {
                state.close = false;
                handle.backend_handle().kill_client(client.id(), DisconnectReason::ConnectionClosed);
            }
            let _ = display.flush_clients();
            handle = display.handle();
        }
        // What a client killed meanwhile was sent goes out before it is dropped.
        let _ = display.dispatch_clients(&mut state);
        let _ = display.flush_clients();
        state.report
    })
}

// The compositor's globals and objects.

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
        state: &mut Self,
        _: &DisplayHandle,
        _: &Client,
        resource: New<WlOutput>,
        _: &(),
        init: &mut DataInit<'_, Self>,
    ) {
        let output = init.init(resource, ());
        let (width, height) = state.size;
        output.geometry(0, 0, 300, 200, wl_output::Subpixel::Unknown, "".into(), "".into(), state.script.transform);
        output.mode(wl_output::Mode::Current, width, height, 60000);
        output.scale(1);
        output.name(OUTPUT.into());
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
        state: &mut Self,
        _: &Client,
        _: &ZxdgOutputManagerV1,
        request: zxdg_output_manager_v1::Request,
        _: &(),
        _: &DisplayHandle,
        init: &mut DataInit<'_, Self>,
    ) {
        if let zxdg_output_manager_v1::Request::GetXdgOutput { id, .. } = request {
            let output = init.init(id, ());
            let (x, y, width, height) = state.script.logical;
            output.logical_position(x, y);
            output.logical_size(width, height);
            output.done();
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
        state: &mut Self,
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
        toplevel.identifier(WINDOW.into());
        toplevel.done();
        state.toplevels.push(toplevel);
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
            state.report.sessions += 1;
            state.report.paint_cursors.push(options == WEnum::Value(Options::PaintCursors));
            state.send_constraints(&session);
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
            ext_image_copy_capture_session_v1::Request::Destroy => state.sessions.retain(|known| known != session),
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
            ext_image_copy_capture_frame_v1::Request::Capture => state.pending.push(frame.clone()),
            ext_image_copy_capture_frame_v1::Request::Destroy => state.pending.retain(|known| known != frame),
            _ => {}
        }
    }
}

impl Dispatch<ZwpLinuxDmabufV1, ()> for Compositor {
    fn request(
        _: &mut Self,
        _: &Client,
        _: &ZwpLinuxDmabufV1,
        request: zwp_linux_dmabuf_v1::Request,
        _: &(),
        _: &DisplayHandle,
        init: &mut DataInit<'_, Self>,
    ) {
        if let zwp_linux_dmabuf_v1::Request::CreateParams { params_id } = request {
            init.init(params_id, Plane::default());
        }
    }
}

impl Dispatch<ZwpLinuxBufferParamsV1, Plane> for Compositor {
    fn request(
        _: &mut Self,
        _: &Client,
        _: &ZwpLinuxBufferParamsV1,
        request: zwp_linux_buffer_params_v1::Request,
        plane: &Plane,
        _: &DisplayHandle,
        init: &mut DataInit<'_, Self>,
    ) {
        match request {
            zwp_linux_buffer_params_v1::Request::Add { fd, offset, stride, .. } => {
                *plane.lock().unwrap() = Some((fd, offset, stride));
            }
            zwp_linux_buffer_params_v1::Request::CreateImmed { buffer_id, width, height, .. } => {
                let (fd, offset, stride) = plane.lock().unwrap().take().expect("a plane before create_immed");
                init.init(buffer_id, DmaBufData { fd, offset, stride, width, height });
            }
            _ => {}
        }
    }
}

impl Dispatch<WlBuffer, DmaBufData> for Compositor {
    fn request(
        _: &mut Self,
        _: &Client,
        _: &WlBuffer,
        _: wl_buffer::Request,
        _: &DmaBufData,
        _: &DisplayHandle,
        _: &mut DataInit<'_, Self>,
    ) {
    }
}

// The recorder, run as the shell runs it.

fn recorder_program() -> PathBuf {
    std::env::var_os("DANPHE_SCREENRECORDER")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_BIN_EXE_danphe-screenrecorder")))
}

/// The line the encoder logs for frames in shared memory: libx264 here, or
/// what DANPHE_TEST_ENCODER names (h264_vaapi where VA-API encodes).
fn encoding(size: &str) -> String {
    let encoder = std::env::var("DANPHE_TEST_ENCODER").unwrap_or_else(|_| "libx264".into());
    format!("danphe.recorder: encoding with {encoder} at {size}\n")
}

/// The render node DANPHE_TEST_RENDER_NODE names, and its device number,
/// for the tests of frames on the GPU.
fn render_node() -> Option<(String, u64)> {
    use std::os::unix::fs::MetadataExt;
    let node = std::env::var("DANPHE_TEST_RENDER_NODE").ok()?;
    let device = std::fs::metadata(&node).ok()?.rdev();
    Some((node, device))
}

struct Run {
    child: Child,
    lines: mpsc::Receiver<String>,
    seen: Vec<String>,
    server: Option<JoinHandle<Report>>,
}

struct Finished {
    code: Option<i32>,
    stdout: Vec<String>,
    stderr: String,
    report: Report,
}

impl Finished {
    /// Standard error without FFmpeg's and libva's own messages
    /// ("[libx264 @ 0x...]", "libva info: ..."), which come from the
    /// libraries whatever program uses them.
    fn own_errors(&self) -> String {
        self.stderr
            .lines()
            .filter(|line| !line.starts_with('[') && !line.starts_with("libva "))
            .map(|line| format!("{line}\n"))
            .collect()
    }

    /// What the shell shows of a failure: the last line of standard error.
    fn last_error_line(&self) -> &str {
        self.stderr.trim().rsplit('\n').next().unwrap_or("")
    }
}

/// The recorder with `arguments`, on a connection to a compositor that
/// follows `script`; None as the script means no compositor at all.
fn start(arguments: &[&str], script: Option<Script>) -> Run {
    start_with(arguments, script, &[])
}

/// The same, with these variables set (or removed, for None).
fn start_with(arguments: &[&str], script: Option<Script>, environment: &[(&str, Option<&str>)]) -> Run {
    let mut command = Command::new(recorder_program());
    command.args(arguments).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    command.env_remove("WAYLAND_DISPLAY").env_remove("WAYLAND_SOCKET");
    for (name, value) in environment {
        match value {
            Some(value) => command.env(name, value),
            None => command.env_remove(name),
        };
    }
    let mut server = None;
    let mut kept: Option<OwnedFd> = None;
    if let Some(script) = script {
        let (ours, theirs) = UnixStream::pair().unwrap();
        let fd = theirs.as_raw_fd();
        command.env("WAYLAND_SOCKET", "3");
        // SAFETY: only async-signal-safe calls between fork and exec.
        unsafe {
            command.pre_exec(move || {
                let result = if fd == 3 { libc::fcntl(3, libc::F_SETFD, 0) } else { libc::dup2(fd, 3) };
                if result < 0 { Err(std::io::Error::last_os_error()) } else { Ok(()) }
            });
        }
        kept = Some(OwnedFd::from(theirs));
        server = Some(serve(ours, script));
    } else {
        command.env_remove("XDG_RUNTIME_DIR");
    }
    let mut child = command.spawn().expect("the recorder runs");
    drop(kept);
    let stdout = child.stdout.take().unwrap();
    let (sent, lines) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            let _ = sent.send(line);
        }
    });
    Run { child, lines, seen: Vec::new(), server }
}

impl Run {
    fn wait_for_started(&mut self) {
        let line = self.lines.recv_timeout(Duration::from_secs(20)).expect("started in time");
        assert_eq!(line, "started");
        self.seen.push(line);
    }

    fn say_stop(&mut self) {
        // The recorder may be gone already, and its input with it.
        let stdin = self.child.stdin.as_mut().unwrap();
        let _ = stdin.write_all(b"stop\n");
        // As the shell does: the input ends after it.
        drop(self.child.stdin.take());
    }

    fn finish(mut self) -> Finished {
        let deadline = Instant::now() + Duration::from_secs(30);
        let status = loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                break status;
            }
            assert!(Instant::now() < deadline, "the recorder did not exit");
            std::thread::sleep(Duration::from_millis(20));
        };
        let mut stderr = String::new();
        self.child.stderr.take().unwrap().read_to_string(&mut stderr).unwrap();
        // What it wrote last, once its output has ended.
        let mut stdout = std::mem::take(&mut self.seen);
        while let Ok(line) = self.lines.recv_timeout(Duration::from_secs(5)) {
            stdout.push(line);
        }
        let report = self.server.take().map(|server| server.join().unwrap()).unwrap_or_default();
        Finished { code: status.code(), stdout, stderr, report }
    }
}

struct Video {
    video_streams: i32,
    audio_streams: i32,
    codec: i32,
    audio_codec: i32,
    sample_rate: i32,
    size: (i32, i32),
    duration: f64,
    audio_duration: f64,
    /// Video packets, one per frame.
    frames: usize,
    /// The demuxer that read it.
    container: String,
    /// Which encoder made the video: libx264 signs its first frame, VA-API
    /// does not.
    encoder: &'static str,
}

/// Where `needle` is in `haystack`.
fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|window| window == needle)
}

/// What the file holds. Where DANPHE_TEST_REPORT names a file, the numbers
/// are added to it too, to compare two builds of the recorder.
fn probe(path: &Path) -> Video {
    let mut video = Video {
        video_streams: 0,
        audio_streams: 0,
        codec: -1,
        audio_codec: -1,
        sample_rate: 0,
        size: (0, 0),
        duration: 0.0,
        audio_duration: 0.0,
        frames: 0,
        container: String::new(),
        encoder: "none",
    };
    let c_path = CString::new(path.as_os_str().as_bytes()).unwrap();
    // SAFETY: FFmpeg's demuxer on a file of ours, closed before returning.
    unsafe {
        let mut format: *mut AVFormatContext = std::ptr::null_mut();
        assert!(avformat_open_input(&mut format, c_path.as_ptr(), std::ptr::null(), std::ptr::null_mut()) >= 0);
        avformat_find_stream_info(format, std::ptr::null_mut());
        video.container = std::ffi::CStr::from_ptr((*(*format).iformat).name).to_string_lossy().into_owned();
        let mut video_index = -1;
        for i in 0..(*format).nb_streams as usize {
            let stream = &**(*format).streams.add(i);
            let codec = &*stream.codecpar;
            if codec.codec_type == AVMEDIA_TYPE_VIDEO {
                video.video_streams += 1;
                video.codec = codec.codec_id;
                video.size = (codec.width, codec.height);
                video_index = stream.index;
            } else if codec.codec_type == AVMEDIA_TYPE_AUDIO {
                video.audio_streams += 1;
                video.audio_codec = codec.codec_id;
                video.sample_rate = codec.sample_rate;
                video.audio_duration =
                    stream.duration as f64 * stream.time_base.num as f64 / stream.time_base.den as f64;
            }
        }
        video.duration = (*format).duration as f64 / AV_TIME_BASE as f64;
        let mut packet = av_packet_alloc();
        while av_read_frame(format, packet) >= 0 {
            if (*packet).stream_index == video_index {
                if video.frames == 0 && !(*packet).data.is_null() {
                    let data = std::slice::from_raw_parts((*packet).data, (*packet).size.max(0) as usize);
                    video.encoder = if contains(data, b"x264 - core") { "libx264" } else { "not libx264 (VA-API)" };
                }
                video.frames += 1;
            }
            av_packet_unref(packet);
        }
        av_packet_free(&mut packet);
        avformat_close_input(&mut format);
    }
    if let Some(report) = std::env::var_os("DANPHE_TEST_REPORT") {
        let name = path.file_name().unwrap().to_string_lossy();
        // Black, in video range, is 16: a mean near it says the frames are empty.
        let luma = last_luma(path).map_or("none".to_owned(), |(_, mean)| format!("{mean:.0}"));
        let line = format!(
            "{name}\t{}\tvideo {} {}x{} codec {} frames {} duration {:.2}\taudio {} codec {} rate {} duration {:.2}\tencoder {}\tluma {luma}\n",
            video.container,
            video.video_streams,
            video.size.0,
            video.size.1,
            video.codec,
            video.frames,
            video.duration,
            video.audio_streams,
            video.audio_codec,
            video.sample_rate,
            video.audio_duration,
            video.encoder
        );
        let mut file = std::fs::OpenOptions::new().create(true).append(true).open(report).unwrap();
        file.write_all(line.as_bytes()).unwrap();
    }
    video
}

// The numbers of the recording DANPHE_PROBE_FILE names, for a recording
// made elsewhere: run with --ignored.
#[test]
#[ignore]
fn print_the_numbers_of_a_recording() {
    let path = PathBuf::from(std::env::var_os("DANPHE_PROBE_FILE").expect("DANPHE_PROBE_FILE"));
    let video = probe(&path);
    // Black, in video range, is 16: a mean near it says the frames are empty.
    let luma = last_luma(&path).map_or("none".to_owned(), |(_, mean)| format!("{mean:.0}"));
    println!("last frame mean luma {luma}");
    println!(
        "container {}; video streams {}, codec {} ({}), {}x{}, {} frames, {:.3} s, encoder {}; audio streams {}, codec {} ({}), {} Hz, {:.3} s",
        video.container,
        video.video_streams,
        video.codec,
        if video.codec == AV_CODEC_ID_H264 { "H.264" } else { "other" },
        video.size.0,
        video.size.1,
        video.frames,
        video.duration,
        video.encoder,
        video.audio_streams,
        video.audio_codec,
        if video.audio_codec == AV_CODEC_ID_AAC { "AAC" } else { "none or other" },
        video.sample_rate,
        video.audio_duration
    );
}

fn folder() -> tempfile::TempDir {
    tempfile::Builder::new().prefix("recording-test-").tempdir().unwrap()
}

/// The folder holds the recording and nothing else: no partial file.
fn assert_only(folder: &Path, name: &str) {
    let names: Vec<_> =
        std::fs::read_dir(folder).unwrap().map(|entry| entry.unwrap().file_name().into_string().unwrap()).collect();
    assert_eq!(names, [name]);
}

fn assert_empty(folder: &Path) {
    assert_eq!(std::fs::read_dir(folder).unwrap().count(), 0);
}

fn record(arguments: &[&str], script: Script, seconds: f64) -> Finished {
    let mut run = start(arguments, Some(script));
    run.wait_for_started();
    std::thread::sleep(Duration::from_secs_f64(seconds));
    run.say_stop();
    run.finish()
}

#[test]
fn records_an_output_until_stop() {
    let folder = folder();
    let file = folder.path().join("Screen Recording.mp4");
    let finished = record(&["--output", OUTPUT, "--cursor", file.to_str().unwrap()], Script::default(), 0.6);

    assert_eq!(finished.code, Some(0), "{}", finished.stderr);
    assert_eq!(finished.stdout, ["started"]);
    assert_eq!(finished.report.sessions, 1);
    assert_eq!(finished.report.paint_cursors, [true]);
    assert!(finished.report.frames >= 5, "{:?}", finished.report);
    assert_only(folder.path(), "Screen Recording.mp4");
    let video = probe(&file);
    assert_eq!((video.video_streams, video.audio_streams), (1, 0));
    assert_eq!(video.codec, AV_CODEC_ID_H264);
    assert_eq!(video.size, (640, 400));
    assert!(video.duration > 0.3 && video.duration < 2.0, "{}", video.duration);
    let software = std::env::var("DANPHE_TEST_ENCODER").map_or(true, |encoder| encoder == "libx264");
    assert_eq!(video.encoder, if software { "libx264" } else { "not libx264 (VA-API)" });
}

#[test]
fn the_pointer_is_left_out_unless_asked_for() {
    let folder = folder();
    let file = folder.path().join("a.mp4");
    let finished = record(&["--output", OUTPUT, file.to_str().unwrap()], Script::default(), 0.2);
    assert_eq!(finished.code, Some(0), "{}", finished.stderr);
    assert_eq!(finished.report.paint_cursors, [false]);
}

#[test]
fn a_region_is_cropped_from_the_scaled_output() {
    let folder = folder();
    let file = folder.path().join("region.mp4");
    // The output is at 100,0 in logical space, at a scale of 2.
    let script = Script { buffer_size: (1280, 800), logical: (100, 0, 640, 400), ..Script::default() };
    let finished = record(&["--output", OUTPUT, "--region", "200,50,201,101", file.to_str().unwrap()], script, 0.3);
    assert_eq!(finished.code, Some(0), "{}", finished.stderr);
    // 100,50 202x... scaled: 200,100 402x202, already even.
    assert_eq!(probe(&file).size, (402, 202));
}

#[test]
fn a_turned_output_is_recorded_upright() {
    let folder = folder();
    let file = folder.path().join("turned.mp4");
    let script = Script { transform: wl_output::Transform::_90, ..Script::default() };
    let finished = record(&["--output", OUTPUT, file.to_str().unwrap()], script, 0.3);
    assert_eq!(finished.code, Some(0), "{}", finished.stderr);
    assert_eq!(probe(&file).size, (400, 640));
}

#[test]
fn later_sizes_keep_the_first_one() {
    let folder = folder();
    let file = folder.path().join("resized.mp4");
    let script = Script { resize_after: Some((5, (320, 400))), ..Script::default() };
    let finished = record(&["--output", OUTPUT, file.to_str().unwrap()], script, 0.6);
    assert_eq!(finished.code, Some(0), "{}", finished.stderr);
    assert!(finished.report.frames > 6, "{:?}", finished.report);
    assert_eq!(probe(&file).size, (640, 400));
}

#[test]
fn without_a_device_dmabufs_give_way_to_shared_memory() {
    let folder = folder();
    let file = folder.path().join("shm.mp4");
    let script = Script { dmabuf_device: Some(0x0e_0000_1234), ..Script::default() };
    let finished = record(&["--output", OUTPUT, file.to_str().unwrap()], script, 0.3);
    assert_eq!(finished.code, Some(0), "{}", finished.stderr);
    assert_eq!(finished.report.sessions, 1);
    assert_eq!(probe(&file).size, (640, 400));
}

#[test]
fn a_window_that_closes_ends_its_recording() {
    let folder = folder();
    let file = folder.path().join("window.mp4");
    let script = Script { close_window_after: Some(12), ..Script::default() };
    let mut run = start(&["--window", WINDOW, file.to_str().unwrap()], Some(script));
    run.wait_for_started();
    let finished = run.finish();
    assert_eq!(finished.code, Some(0), "{}", finished.stderr);
    assert_only(folder.path(), "window.mp4");
    assert_eq!(probe(&file).size, (640, 400));
}

#[test]
fn a_lost_compositor_keeps_what_was_recorded() {
    let folder = folder();
    let file = folder.path().join("lost.mp4");
    let script = Script { close_after: Some(10), ..Script::default() };
    let mut run = start(&["--output", OUTPUT, file.to_str().unwrap()], Some(script));
    run.wait_for_started();
    let finished = run.finish();
    assert_eq!(finished.code, Some(0), "{}", finished.stderr);
    // Nothing about the connection: libwayland says nothing of its end.
    assert_eq!(finished.own_errors(), encoding("640x400"));
    assert_only(folder.path(), "lost.mp4");
}

#[test]
fn a_protocol_error_is_told_as_libwayland_tells_it() {
    let folder = folder();
    let file = folder.path().join("error.mp4");
    let script = Script { error_after: Some(10), ..Script::default() };
    let mut run = start(&["--output", OUTPUT, file.to_str().unwrap()], Some(script));
    run.wait_for_started();
    let finished = run.finish();
    assert_eq!(finished.code, Some(0), "{}", finished.stderr);
    let own = finished.own_errors();
    let lines: Vec<&str> = own.lines().collect();
    assert_eq!(lines.len(), 2, "{own}");
    assert_eq!(format!("{}\n", lines[0]), encoding("640x400"));
    assert!(lines[1].starts_with("ext_image_copy_capture_session_v1#"), "{}", lines[1]);
    assert!(lines[1].ends_with(": error 0: the compositor went away"), "{}", lines[1]);
    assert_only(folder.path(), "error.mp4");
}

#[test]
fn the_end_of_input_stops_it() {
    let folder = folder();
    let file = folder.path().join("eof.mp4");
    let mut run = start(&["--output", OUTPUT, file.to_str().unwrap()], Some(Script::default()));
    run.wait_for_started();
    std::thread::sleep(Duration::from_millis(200));
    drop(run.child.stdin.take());
    let finished = run.finish();
    assert_eq!(finished.code, Some(0), "{}", finished.stderr);
    assert_only(folder.path(), "eof.mp4");
}

#[test]
fn a_signal_stops_it() {
    let folder = folder();
    let file = folder.path().join("signal.mp4");
    let mut run = start(&["--output", OUTPUT, file.to_str().unwrap()], Some(Script::default()));
    run.wait_for_started();
    std::thread::sleep(Duration::from_millis(200));
    // SAFETY: a signal to our own child.
    unsafe { libc::kill(run.child.id() as i32, libc::SIGTERM) };
    let finished = run.finish();
    assert_eq!(finished.code, Some(0), "{}", finished.stderr);
    assert_only(folder.path(), "signal.mp4");
}

#[test]
fn a_stop_before_the_first_frame_leaves_nothing() {
    let folder = folder();
    let file = folder.path().join("none.mp4");
    let script = Script { answer_frames: false, ..Script::default() };
    let mut run = start(&["--output", OUTPUT, file.to_str().unwrap()], Some(script));
    std::thread::sleep(Duration::from_millis(300));
    run.say_stop();
    let finished = run.finish();
    assert_eq!(finished.code, Some(1));
    assert!(finished.stdout.is_empty());
    assert_eq!(finished.last_error_line(), "nothing was recorded");
    assert_eq!(finished.stderr, "danphe.recorder: warning: nothing was recorded\nnothing was recorded\n");
    assert_empty(folder.path());
}

#[test]
fn an_existing_file_is_replaced() {
    let folder = folder();
    let file = folder.path().join("again.mp4");
    std::fs::write(&file, b"an older recording").unwrap();
    let finished = record(&["--output", OUTPUT, file.to_str().unwrap()], Script::default(), 0.2);
    assert_eq!(finished.code, Some(0), "{}", finished.stderr);
    assert_eq!(probe(&file).video_streams, 1);
}

#[test]
fn a_folder_that_cannot_be_written_fails() {
    let folder = folder();
    let file = folder.path().join("missing/a.mp4");
    let mut run = start(&["--output", OUTPUT, file.to_str().unwrap()], Some(Script::default()));
    let finished = {
        std::thread::sleep(Duration::from_millis(300));
        run.say_stop();
        run.finish()
    };
    assert_eq!(finished.code, Some(1));
    assert!(finished.stdout.is_empty());
    let partial = folder.path().join("missing/.a.mp4.part");
    assert_eq!(finished.last_error_line(), format!("cannot write {}: No such file or directory", partial.display()));
    assert_empty(folder.path());
}

#[test]
fn a_compositor_without_capture_refuses() {
    let folder = folder();
    let file = folder.path().join("a.mp4");
    let script = Script { capture_globals: false, ..Script::default() };
    let finished = start(&["--output", OUTPUT, file.to_str().unwrap()], Some(script)).finish();
    assert_eq!(finished.code, Some(1));
    assert_eq!(finished.stderr, "the compositor does not let this program capture the screen\n");
    assert_empty(folder.path());
}

#[test]
fn an_unknown_output_has_nothing_to_record() {
    let folder = folder();
    let file = folder.path().join("a.mp4");
    let finished = start(&["--output", "NOPE-9", file.to_str().unwrap()], Some(Script::default())).finish();
    assert_eq!(finished.code, Some(1));
    assert_eq!(finished.stderr, "there is nothing to record\n");
    let finished = start(&["--window", "danphe-0", file.to_str().unwrap()], Some(Script::default())).finish();
    assert_eq!(finished.code, Some(1));
    assert_eq!(finished.stderr, "there is nothing to record\n");
    assert_empty(folder.path());
}

#[test]
fn without_a_compositor_it_cannot_connect() {
    let finished = start(&["--output", OUTPUT, "/tmp/never.mp4"], None).finish();
    assert_eq!(finished.code, Some(1));
    assert_eq!(
        finished.stderr,
        "error: XDG_RUNTIME_DIR is invalid or not set in the environment.\ncannot connect to the compositor\n"
    );
}

#[test]
fn command_lines_it_does_not_take() {
    let finished = start(&[], None).finish();
    assert_eq!(finished.code, Some(2));
    assert_eq!(finished.stderr, "Give one file and either --output or --window.\n");
    let finished = start(&["--output", "a", "--window", "b", "f"], None).finish();
    assert_eq!(finished.code, Some(2));
    let finished = start(&["--fps", "30", "f"], None).finish();
    assert_eq!(finished.code, Some(1));
    assert_eq!(finished.stderr, "Unknown option 'fps'.\nTry 'danphe-screenrecorder --help' for more information.\n");
    let finished = start(&["--help"], None).finish();
    assert_eq!(finished.code, Some(0));
    assert_eq!(finished.stdout[0], "Usage: danphe-screenrecorder [options] file");
}

#[test]
fn input_that_cannot_be_watched_stops_at_once() {
    let folder = folder();
    let file = folder.path().join("a.mp4");
    let mut command = Command::new(recorder_program());
    let (ours, theirs) = UnixStream::pair().unwrap();
    let fd = theirs.as_raw_fd();
    command
        .args(["--output", OUTPUT, file.to_str().unwrap()])
        .env_remove("WAYLAND_DISPLAY")
        .env("WAYLAND_SOCKET", "3")
        .stdin(Stdio::null());
    // SAFETY: as in start().
    unsafe {
        command.pre_exec(move || {
            let result = if fd == 3 { libc::fcntl(3, libc::F_SETFD, 0) } else { libc::dup2(fd, 3) };
            if result < 0 { Err(std::io::Error::last_os_error()) } else { Ok(()) }
        });
    }
    let server = serve(ours, Script::default());
    let output = command.output().unwrap();
    drop(theirs);
    let _ = server.join();
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
    assert_eq!(
        String::from_utf8_lossy(&output.stderr),
        "epoll_ctl: Operation not permitted\ndanphe.recorder: warning: nothing was recorded\nnothing was recorded\n"
    );
    assert_empty(folder.path());
}

#[test]
fn a_closed_input_stops_at_once() {
    let folder = folder();
    let file = folder.path().join("a.mp4");
    let mut command = Command::new(recorder_program());
    let (ours, theirs) = UnixStream::pair().unwrap();
    let fd = theirs.as_raw_fd();
    command
        .args(["--output", OUTPUT, file.to_str().unwrap()])
        .env_remove("WAYLAND_DISPLAY")
        .env("WAYLAND_SOCKET", "3")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    // SAFETY: as in start(); the input is closed last.
    unsafe {
        command.pre_exec(move || {
            let result = if fd == 3 { libc::fcntl(3, libc::F_SETFD, 0) } else { libc::dup2(fd, 3) };
            if result < 0 {
                return Err(std::io::Error::last_os_error());
            }
            libc::close(0);
            Ok(())
        });
    }
    let server = serve(ours, Script::default());
    let output = command.output().unwrap();
    drop(theirs);
    let _ = server.join();
    // The loop's own descriptor takes the free number 0, and cannot watch
    // itself; the input counts as ended.
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(
        String::from_utf8_lossy(&output.stderr),
        "epoll_ctl: Invalid argument\ndanphe.recorder: warning: nothing was recorded\nnothing was recorded\n"
    );
    assert_empty(folder.path());
}

#[test]
fn without_a_sound_server_the_recording_has_no_sound() {
    let folder = folder();
    let file = folder.path().join("sound.mp4");
    // A runtime folder where no PipeWire server listens.
    let runtime = tempfile::tempdir().unwrap();
    let mut run = start_with(
        &["--output", OUTPUT, "--microphone", "default", file.to_str().unwrap()],
        Some(Script::default()),
        &[
            ("XDG_RUNTIME_DIR", Some(runtime.path().to_str().unwrap())),
            ("PIPEWIRE_REMOTE", None),
            ("PIPEWIRE_RUNTIME_DIR", None),
        ],
    );
    run.wait_for_started();
    std::thread::sleep(Duration::from_millis(300));
    run.say_stop();
    let finished = run.finish();
    assert_eq!(finished.code, Some(0), "{}", finished.stderr);
    // PipeWire fails at the stream or at connecting it, depending on what
    // else runs; the same calls fail the same way whatever program makes them.
    let own = finished.own_errors();
    let failure = own.lines().next().unwrap_or("");
    assert!(
        failure == "danphe-screenrecorder: cannot create a PipeWire stream"
            || failure == "danphe-screenrecorder: cannot connect to the microphone",
        "{own}"
    );
    assert_eq!(own[failure.len() + 1..], encoding("640x400"));
    // The sound track has no samples, and MP4 leaves it out.
    let video = probe(&file);
    assert_eq!((video.video_streams, video.audio_streams), (1, 0));
}

// Where a PipeWire server and session manager run with an audio source of
// the name DANPHE_TEST_PIPEWIRE_SOURCE gives (a virtual one will do): the
// microphone, recorded.
#[test]
fn records_the_microphone_with_the_screen() {
    let Some(source) = std::env::var_os("DANPHE_TEST_PIPEWIRE_SOURCE") else {
        eprintln!("skipped: DANPHE_TEST_PIPEWIRE_SOURCE names no PipeWire source");
        return;
    };
    let folder = folder();
    let file = folder.path().join("sound.mp4");
    let source = source.into_string().unwrap();
    let finished =
        record(&["--output", OUTPUT, "--microphone", &source, file.to_str().unwrap()], Script::default(), 1.0);
    assert_eq!(finished.code, Some(0), "{}", finished.stderr);
    assert_eq!(finished.own_errors(), encoding("640x400"));
    let video = probe(&file);
    assert_eq!((video.video_streams, video.audio_streams), (1, 1));
    assert_eq!(video.audio_codec, AV_CODEC_ID_AAC);
    assert_eq!(video.sample_rate, 48000);
    assert!(video.audio_duration > 0.6 && video.audio_duration < 1.5, "{}", video.audio_duration);
    assert_only(folder.path(), "sound.mp4");
}

/// The luma of the middle pixel of the file's last frame.
fn last_middle_luma(path: &Path) -> Option<u8> {
    last_luma(path).map(|(middle, _)| middle)
}

/// The luma of the file's last frame: its middle pixel, and its mean.
fn last_luma(path: &Path) -> Option<(u8, f64)> {
    let path = CString::new(path.as_os_str().as_bytes()).unwrap();
    let mut luma = None;
    // SAFETY: FFmpeg's demuxer and decoder on a file of ours, all freed
    // before returning.
    unsafe {
        let mut format: *mut AVFormatContext = std::ptr::null_mut();
        if avformat_open_input(&mut format, path.as_ptr(), std::ptr::null(), std::ptr::null_mut()) < 0 {
            return None;
        }
        avformat_find_stream_info(format, std::ptr::null_mut());
        let stream = av_find_best_stream(format, AVMEDIA_TYPE_VIDEO, -1, -1, std::ptr::null_mut(), 0);
        let parameters = (**(*format).streams.add(stream as usize)).codecpar;
        let decoder = avcodec_find_decoder((*parameters).codec_id);
        let mut context = avcodec_alloc_context3(decoder);
        avcodec_parameters_to_context(context, parameters);
        avcodec_open2(context, decoder, std::ptr::null_mut());
        let mut packet = av_packet_alloc();
        let mut decoded = av_frame_alloc();
        let take = |luma: &mut Option<(u8, f64)>| {
            while avcodec_receive_frame(context, decoded) >= 0 {
                let frame = &*decoded;
                let (x, y) = (frame.width as isize / 2, frame.height as isize / 2);
                let middle = *frame.data[0].offset(y * frame.linesize[0] as isize + x);
                let mut sum = 0u64;
                for row in 0..frame.height as isize {
                    let line = std::slice::from_raw_parts(
                        frame.data[0].offset(row * frame.linesize[0] as isize),
                        frame.width as usize,
                    );
                    sum += line.iter().map(|&value| value as u64).sum::<u64>();
                }
                let mean = sum as f64 / (frame.width as f64 * frame.height as f64).max(1.0);
                *luma = Some((middle, mean));
            }
        };
        while av_read_frame(format, packet) >= 0 {
            if (*packet).stream_index == stream && avcodec_send_packet(context, packet) >= 0 {
                take(&mut luma);
            }
            av_packet_unref(packet);
        }
        avcodec_send_packet(context, std::ptr::null());
        take(&mut luma);
        av_frame_free(&mut decoded);
        av_packet_free(&mut packet);
        avcodec_free_context(&mut context);
        avformat_close_input(&mut format);
    }
    luma
}

// Frames on the GPU, where DANPHE_TEST_RENDER_NODE names a render node
// whose driver encodes with VA-API: the compositor's DMA-BUFs go to the
// encoder without a copy when the GPU converts them as the video declares,
// and come in shared memory, still into VA-API, when it does not. Either
// way the recording shows what was on the screen, never an empty frame.
#[test]
fn dmabufs_are_recorded_as_they_look() {
    let Some((_, device)) = render_node() else {
        eprintln!("skipped: DANPHE_TEST_RENDER_NODE names no render node");
        return;
    };
    let folder = folder();
    let file = folder.path().join("gpu.mp4");
    let script = Script { dmabuf_device: Some(device), solid: Some(0xffff_ffff), ..Script::default() };
    let finished = record(&["--output", OUTPUT, file.to_str().unwrap()], script, 1.0);
    assert_eq!(finished.code, Some(0), "{}", finished.stderr);
    let errors = finished.own_errors();
    let lines: Vec<&str> = errors.lines().collect();
    assert_eq!(lines[0], "danphe.recorder: encoding with h264_vaapi at 640x400", "{errors}");
    if finished.report.sessions == 1 {
        assert_eq!(lines[1..], ["danphe.recorder: converting frames on the GPU"], "{errors}");
    } else {
        // The GPU's test frame came out wrong: frames in shared memory.
        assert_eq!(finished.report.sessions, 2, "{errors}");
        assert_eq!(lines.len(), 3, "{errors}");
        assert!(lines[1].starts_with("danphe.recorder: warning: "), "{errors}");
        assert!(lines[1].ends_with("capturing into shared memory"), "{errors}");
        assert_eq!(format!("{}\n", lines[2]), encoding("640x400"));
    }
    assert!(finished.report.frames >= 5, "{:?}", finished.report);
    let video = probe(&file);
    assert_eq!((video.codec, video.size), (AV_CODEC_ID_H264, (640, 400)));
    assert_eq!(video.encoder, "not libx264 (VA-API)");
    // White, in video range: 235, all over.
    let (middle, mean) = last_luma(&file).unwrap();
    assert!((middle as i32 - 235).abs() <= 8, "{middle}");
    assert!((mean - 235.0).abs() <= 8.0, "{mean}");
    assert_only(folder.path(), "gpu.mp4");
}

#[test]
fn a_region_of_dmabufs_is_cropped_on_the_gpu() {
    let Some((_, device)) = render_node() else {
        eprintln!("skipped: DANPHE_TEST_RENDER_NODE names no render node");
        return;
    };
    let folder = folder();
    let file = folder.path().join("region.mp4");
    let script = Script { dmabuf_device: Some(device), solid: Some(0xff80_8080), ..Script::default() };
    let finished = record(&["--output", OUTPUT, "--region", "11,21,201,151", file.to_str().unwrap()], script, 0.5);
    assert_eq!(finished.code, Some(0), "{}", finished.stderr);
    assert_eq!(probe(&file).size, (200, 150));
    // Mid-grey, in video range: 126; an empty frame is 16 or less.
    let luma = last_middle_luma(&file).unwrap();
    assert!((luma as i32 - 126).abs() <= 8, "{luma}");
}

#[test]
fn a_turned_output_leaves_the_gpu_for_shared_memory() {
    let Some((_, device)) = render_node() else {
        eprintln!("skipped: DANPHE_TEST_RENDER_NODE names no render node");
        return;
    };
    let folder = folder();
    let file = folder.path().join("turned.mp4");
    let script = Script { dmabuf_device: Some(device), transform: wl_output::Transform::_90, ..Script::default() };
    let finished = record(&["--output", OUTPUT, file.to_str().unwrap()], script, 0.6);
    assert_eq!(finished.code, Some(0), "{}", finished.stderr);
    // The first frame came on the GPU, turned; a session in shared memory
    // replaced it.
    assert_eq!(finished.report.sessions, 2);
    assert_eq!(probe(&file).size, (400, 640));
}

#[test]
fn resized_dmabufs_keep_the_first_size() {
    let Some((_, device)) = render_node() else {
        eprintln!("skipped: DANPHE_TEST_RENDER_NODE names no render node");
        return;
    };
    let folder = folder();
    let file = folder.path().join("resized.mp4");
    let script = Script { dmabuf_device: Some(device), resize_after: Some((5, (320, 400))), ..Script::default() };
    let finished = record(&["--output", OUTPUT, file.to_str().unwrap()], script, 0.8);
    assert_eq!(finished.code, Some(0), "{}", finished.stderr);
    assert!(finished.report.frames > 6, "{:?}", finished.report);
    let errors = finished.own_errors();
    assert!(
        errors.contains("converting frames on the GPU") || errors.contains("capturing into shared memory"),
        "{errors}"
    );
    assert_eq!(probe(&file).size, (640, 400));
}
