// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! H.264 (VA-API, else x264) and AAC into an MP4. Every call runs on the
//! caller's thread, and so do the callbacks. Frames keep the compositor's
//! times; later sizes are letterboxed into the first one. DMA-BUF frames
//! stay on the GPU, where VA-API crops and converts them for the encoder,
//! once a test frame shows it converts them as the video declares; else
//! they have to come in shared memory.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::ffi::{CStr, CString};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::ptr;

use libc::{c_int, c_void};

use crate::ffi::ffmpeg::*;
use crate::ffi::gbm::{DRM_FORMAT_ARGB8888, DRM_FORMAT_MOD_INVALID, DRM_FORMAT_MOD_LINEAR};
use crate::ffi::va::*;
use crate::geometry::{Rect, Size};
use crate::gpu_pattern::{COLOURS, TestPattern};
use crate::image::{DmaBuf, Image};

pub const SAMPLE_RATE: i32 = 48000;
pub const CHANNELS: i32 = 2;

const VIDEO_TIME_BASE: AVRational = AVRational { num: 1, den: 90000 };
const NANOSECONDS: AVRational = AVRational { num: 1, den: 1_000_000_000 };
// H.264 levels and the GPU encoders stop around here.
const MAXIMUM_DIMENSION: i32 = 4096;
// No more than this is held back waiting for the first frame.
const EARLY_AUDIO_LIMIT_NS: i64 = 5_000_000_000;
// Sound this many samples away from where its capture time puts it is moved
// back there: well above the jitter of the capture times.
const AUDIO_DRIFT_LIMIT: i64 = SAMPLE_RATE as i64 / 5;
const SILENCE_CHUNK: i32 = 4800;
// Constant quality: screen text stays sharp, and a still screen costs nothing.
const VAAPI_QP: c_int = 18;
const X264_CRF: &CStr = c"18";
// Enough surfaces for what the encoder holds on to, the frame waiting for its
// duration and the one being converted.
const SURFACE_POOL: c_int = 16;
// The luma the video declares for the test pattern's white, red and black
// (BT.709, video range), and how far the GPU's conversion may stray from it.
const DECLARED_LUMA: [i32; 3] = [235, 63, 16];
const LUMA_TOLERANCE: i32 = 8;

static SILENCE: [f32; SILENCE_CHUNK as usize] = [0.0; SILENCE_CHUNK as usize];

fn av_error(code: c_int) -> String {
    let mut buffer = [0 as libc::c_char; AV_ERROR_MAX_STRING_SIZE];
    // SAFETY: the buffer and its size; av_strerror always terminates it.
    unsafe {
        av_strerror(code, buffer.as_mut_ptr(), buffer.len());
        CStr::from_ptr(buffer.as_ptr()).to_string_lossy().into_owned()
    }
}

fn even_floor(value: i32) -> i32 {
    2.max(value & !1)
}

fn to_video_pts(ns: i64) -> i64 {
    // SAFETY: arithmetic only.
    unsafe { av_rescale_q(ns, NANOSECONDS, VIDEO_TIME_BASE) }
}

/// The largest size of `size`'s aspect ratio within `bounds`.
fn scaled_to_fit(size: Size, bounds: Size) -> Size {
    if size.is_empty() {
        return bounds;
    }
    let width = bounds.height as i64 * size.width as i64 / size.height as i64;
    if width <= bounds.width as i64 {
        return Size::new(width as i32, bounds.height);
    }
    Size::new(bounds.width, (bounds.width as i64 * size.height as i64 / size.width as i64) as i32)
}

/// The size a video of this crop gets: even, and within what encoders take.
fn video_size(crop: &Rect) -> Size {
    let mut size = Size::new(even_floor(crop.width()), even_floor(crop.height()));
    if size.width > MAXIMUM_DIMENSION || size.height > MAXIMUM_DIMENSION {
        size = scaled_to_fit(size, Size::new(MAXIMUM_DIMENSION, MAXIMUM_DIMENSION));
        size = Size::new(even_floor(size.width), even_floor(size.height));
    }
    size
}

/// How DMA-BUFs are imported as VA-API surfaces: DRM PRIME 2 describes
/// the buffer's layout with its modifier, the older DRM PRIME does not.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Import {
    Prime2,
    Prime,
}

fn attribute(kind: c_int, value: i32) -> VASurfaceAttrib {
    VASurfaceAttrib {
        kind,
        flags: VA_SURFACE_ATTRIB_SETTABLE,
        value: VAGenericValue { kind: VAGenericValueTypeInteger, value: VAGenericValueUnion { i: value } },
    }
}

fn pointer_attribute(kind: c_int, pointer: *mut c_void) -> VASurfaceAttrib {
    VASurfaceAttrib {
        kind,
        flags: VA_SURFACE_ATTRIB_SETTABLE,
        value: VAGenericValue { kind: VAGenericValueTypePointer, value: VAGenericValueUnion { p: pointer } },
    }
}

/// What the encoder reports; each is called on the encoder's thread.
#[derive(Default)]
pub struct Callbacks {
    /// The capture buffer may be reused: its pixels are read.
    pub frame_done: Option<Box<dyn FnMut(i32) + Send>>,
    /// Frames have to come in shared memory from now on.
    pub needs_shared_memory: Option<Box<dyn FnMut() + Send>>,
    /// The first frame is in the file.
    pub started: Option<Box<dyn FnMut() + Send>>,
    /// Done, completely or not, with the error when not.
    pub finished: Option<Box<dyn FnMut(bool, &str) + Send>>,
}

pub struct Encoder {
    pub callbacks: Callbacks,

    path: PathBuf,
    failed: bool,

    format: *mut AVFormatContext,
    video: *mut AVCodecContext,
    audio: *mut AVCodecContext,
    video_stream: *mut AVStream,
    audio_stream: *mut AVStream,
    hw_device: *mut AVBufferRef,
    frame: *mut AVFrame,
    hw_frame: *mut AVFrame,
    audio_frame: *mut AVFrame,
    /// A converted GPU frame waiting for its duration.
    pending_hw: *mut AVFrame,
    display: VADisplay,
    vpp_config: VAConfigID,
    vpp_context: VAContextID,
    /// How DMA-BUFs go into surfaces here.
    import: Import,
    /// The GPU path was tried, and did not open.
    gpu_refused: bool,
    /// Capture buffer id -> the VA surface it was imported as.
    imported: BTreeMap<i32, VASurfaceID>,
    fit_changed: bool,
    fifo: *mut AVAudioFifo,
    sws: *mut SwsContext,
    sw_format: c_int,
    size: Size,
    fit: Rect,
    scaled_from: Size,

    /// The first frame's presentation time; everything is relative to it.
    origin_ns: i64,
    /// The frame converted into `frame`, sent once the next one says how
    /// long it was on screen.
    pending_pts: i64,
    durations: HashMap<i64, i64>,
    audio_samples: i64,
    audio_aligned: bool,
    /// Audio that arrived before the first frame fixed the origin.
    early_audio: VecDeque<(Vec<f32>, i64)>,
}

// SAFETY: the encoder owns everything its pointers lead to, and is used by
// one thread at a time: made on one, then moved to the encoder's thread.
unsafe impl Send for Encoder {}

impl Default for Encoder {
    fn default() -> Self {
        Encoder::new()
    }
}

impl Encoder {
    pub fn new() -> Encoder {
        Encoder {
            callbacks: Callbacks::default(),
            path: PathBuf::new(),
            failed: false,
            format: ptr::null_mut(),
            video: ptr::null_mut(),
            audio: ptr::null_mut(),
            video_stream: ptr::null_mut(),
            audio_stream: ptr::null_mut(),
            hw_device: ptr::null_mut(),
            frame: ptr::null_mut(),
            hw_frame: ptr::null_mut(),
            audio_frame: ptr::null_mut(),
            pending_hw: ptr::null_mut(),
            display: ptr::null_mut(),
            vpp_config: 0,
            vpp_context: 0,
            import: Import::Prime2,
            gpu_refused: false,
            imported: BTreeMap::new(),
            fit_changed: false,
            fifo: ptr::null_mut(),
            sws: ptr::null_mut(),
            sw_format: -1,
            size: Size::default(),
            fit: Rect::default(),
            scaled_from: Size::default(),
            origin_ns: -1,
            pending_pts: -1,
            durations: HashMap::new(),
            audio_samples: 0,
            audio_aligned: false,
            early_audio: VecDeque::new(),
        }
    }

    fn path_c(&self) -> CString {
        CString::new(self.path.as_os_str().as_bytes()).unwrap_or_default()
    }

    fn path_text(&self) -> String {
        self.path.to_string_lossy().into_owned()
    }

    /// Writes to `path`. The video's size is fixed by the first frame.
    pub fn open(&mut self, path: &Path, audio: bool) {
        self.path = path.to_owned();
        let path = self.path_c();
        // SAFETY: the context pointer is ours to fill; the strings live
        // through the call.
        let result =
            unsafe { avformat_alloc_output_context2(&mut self.format, ptr::null(), c"mp4".as_ptr(), path.as_ptr()) };
        if result < 0 || self.format.is_null() {
            self.fail("cannot create an MP4 file");
            return;
        }

        if audio {
            if let Err(error) = self.open_audio() {
                // A recording without sound beats no recording.
                warning!("recording without audio: {error}");
            }
        }
    }

    /// `crop` of `image`, presented at `presented_ns` on CLOCK_MONOTONIC.
    /// `buffer` goes back through frame_done once the pixels are read.
    pub fn encode_video(&mut self, image: &Image, crop: Rect, presented_ns: i64, buffer: i32) {
        if self.failed || self.format.is_null() {
            self.frame_done(buffer);
            return;
        }

        if self.origin_ns < 0 {
            let opened = self.open_video(video_size(&crop), "").and_then(|()| self.start_video());
            if let Err(error) = opened {
                self.frame_done(buffer);
                self.fail(&error);
                return;
            }
            self.origin_ns = presented_ns;
        }

        if !self.send_pending(presented_ns) {
            self.frame_done(buffer);
            return;
        }
        let converted = self.convert(image, crop);
        self.frame_done(buffer);
        if !converted {
            self.fail("cannot convert a frame");
            return;
        }
        self.accepted(presented_ns);
    }

    /// The same from a DMA-BUF on the render node `node`;
    /// needs_shared_memory when the GPU cannot take it.
    pub fn encode_dmabuf(&mut self, dmabuf: &DmaBuf, node: &str, crop: Rect, presented_ns: i64, buffer: i32) {
        if self.failed || self.format.is_null() {
            self.frame_done(buffer);
            return;
        }

        if self.origin_ns < 0 {
            // The GPU path is only tried once, on the first frame, and only
            // taken when the GPU converts a test frame as the video declares;
            // without it the frames have to come in shared memory, and those
            // still on their way on the GPU are turned back as they come.
            let opened = !self.gpu_refused
                && self.open_video(video_size(&crop), node).is_ok()
                && self.open_vpp()
                && self.choose_import(dmabuf)
                && self.gpu_converts_as_declared(dmabuf, node)
                && self.convert_dmabuf(dmabuf, buffer, crop);
            if !opened {
                self.gpu_refused = true;
                self.close_video();
                self.frame_done(buffer);
                if let Some(callback) = self.callbacks.needs_shared_memory.as_mut() {
                    callback();
                }
                return;
            }
            self.frame_done(buffer);
            if let Err(error) = self.start_video() {
                self.fail(&error);
                return;
            }
            self.origin_ns = presented_ns;
            self.accepted(presented_ns);
            return;
        }

        if self.vpp_context == 0 || !self.send_pending(presented_ns) {
            self.frame_done(buffer);
            if self.vpp_context == 0 {
                if let Some(callback) = self.callbacks.needs_shared_memory.as_mut() {
                    callback();
                }
            }
            return;
        }
        let converted = self.convert_dmabuf(dmabuf, buffer, crop);
        self.frame_done(buffer);
        if !converted {
            self.fail("cannot convert a frame on the GPU");
            return;
        }
        self.accepted(presented_ns);
    }

    /// The capture buffers handed over so far are replaced, after a size
    /// change or by a new session; their GPU imports go with them.
    pub fn forget_buffers(&mut self) {
        // An import keeps its buffer's GPU memory alive after the session
        // freed it. convert_dmabuf waits for the GPU, so no import is in use
        // between frames.
        for (_, mut surface) in std::mem::take(&mut self.imported) {
            // SAFETY: a surface this encoder made on its display.
            unsafe { vaDestroySurfaces(self.display, &mut surface, 1) };
        }
    }

    fn send_pending(&mut self, presented_ns: i64) -> bool {
        // A frame lasts until the next one, so the previous frame goes out now.
        if self.pending_pts < 0 {
            return true;
        }
        let pts = to_video_pts(presented_ns - self.origin_ns).max(self.pending_pts + 1);
        self.send_video(self.pending_pts, pts - self.pending_pts)
    }

    fn accepted(&mut self, presented_ns: i64) {
        let first = self.pending_pts < 0;
        self.pending_pts =
            if first { 0 } else { to_video_pts(presented_ns - self.origin_ns).max(self.pending_pts + 1) };

        if first {
            if let Some(callback) = self.callbacks.started.as_mut() {
                callback();
            }
            // Whatever the microphone caught before this frame lines up with it now.
            while !self.failed {
                let Some((samples, captured_ns)) = self.early_audio.pop_front() else { break };
                self.queue_audio(&samples, captured_ns);
            }
        }
    }

    /// Interleaved samples whose first one was captured at `captured_ns`.
    pub fn encode_audio(&mut self, samples: Vec<f32>, captured_ns: i64) {
        if self.failed || self.audio.is_null() {
            return;
        }
        if self.origin_ns < 0 {
            self.early_audio.push_back((samples, captured_ns));
            while self.early_audio.front().is_some_and(|front| captured_ns - front.1 > EARLY_AUDIO_LIMIT_NS) {
                self.early_audio.pop_front();
            }
            return;
        }
        self.queue_audio(&samples, captured_ns);
    }

    /// Ends the video at `stop_ns` and completes the file.
    pub fn finish(&mut self, stop_ns: i64) {
        if self.failed {
            return;
        }
        if self.pending_pts < 0 {
            self.fail("nothing was recorded");
            return;
        }

        // A still screen at the end is one long frame, until the stop.
        let end_pts = to_video_pts(stop_ns - self.origin_ns).max(self.pending_pts + VIDEO_TIME_BASE.den as i64 / 60);
        if !self.send_video(self.pending_pts, end_pts - self.pending_pts) {
            return;
        }

        // SAFETY: the open video context; null asks it to drain.
        let mut result = unsafe { avcodec_send_frame(self.video, ptr::null()) };
        if result < 0 || !self.write_packets(self.video, self.video_stream) {
            self.fail(&format!("cannot finish the video: {}", av_error(result)));
            return;
        }
        if !self.audio.is_null() && self.audio_aligned {
            if !self.drain_audio(true) {
                return;
            }
            // SAFETY: as above, for the audio.
            result = unsafe { avcodec_send_frame(self.audio, ptr::null()) };
            if result < 0 || !self.write_packets(self.audio, self.audio_stream) {
                self.fail(&format!("cannot finish the audio: {}", av_error(result)));
                return;
            }
        }

        // SAFETY: the open output, whose header is written.
        result = unsafe { av_write_trailer(self.format) };
        self.close();
        if result < 0 {
            self.fail(&format!("cannot complete the file: {}", av_error(result)));
            return;
        }
        if let Some(callback) = self.callbacks.finished.as_mut() {
            callback(true, "");
        }
    }

    fn open_video(&mut self, size: Size, node: &str) -> Result<(), String> {
        self.size = size;
        // Frames on the GPU need the GPU's encoder, on the device they are on.
        if !self.open_vaapi(size, node) && (!node.is_empty() || !self.open_x264(size)) {
            return Err("no H.264 encoder is available".into());
        }
        Ok(())
    }

    fn start_video(&mut self) -> Result<(), String> {
        // SAFETY: the output context and the open video context.
        unsafe {
            self.video_stream = avformat_new_stream(self.format, ptr::null());
            if self.video_stream.is_null() {
                return Err("cannot add the video stream".into());
            }
            (*self.video_stream).time_base = (*self.video).time_base;
            avcodec_parameters_from_context((*self.video_stream).codecpar, self.video);
        }
        self.write_header()
    }

    fn close_video(&mut self) {
        self.forget_buffers();
        // SAFETY: what is set here was made by this encoder; FFmpeg's free
        // functions take null and set what they free to null.
        unsafe {
            if self.vpp_context != 0 {
                vaDestroyContext(self.display, self.vpp_context);
            }
            if self.vpp_config != 0 {
                vaDestroyConfig(self.display, self.vpp_config);
            }
            self.vpp_context = 0;
            self.vpp_config = 0;
            self.display = ptr::null_mut();
            av_frame_free(&mut self.pending_hw);
            av_frame_free(&mut self.frame);
            av_frame_free(&mut self.hw_frame);
            avcodec_free_context(&mut self.video);
            av_buffer_unref(&mut self.hw_device);
        }
        self.scaled_from = Size::default();
    }

    /// A context for `codec` at `size` with the settings both encoders share.
    ///
    /// # Safety
    ///
    /// `codec` must be an encoder, and the output context open.
    unsafe fn video_context(&self, codec: *const AVCodec, size: Size) -> *mut AVCodecContext {
        // SAFETY: as the caller vouches; the context is checked before use.
        unsafe {
            let context = avcodec_alloc_context3(codec);
            if context.is_null() {
                return context;
            }
            (*context).width = size.width;
            (*context).height = size.height;
            (*context).time_base = VIDEO_TIME_BASE;
            (*context).framerate = AVRational { num: 60, den: 1 };
            (*context).gop_size = 120;
            (*context).color_range = AVCOL_RANGE_MPEG;
            (*context).colorspace = AVCOL_SPC_BT709;
            (*context).color_primaries = AVCOL_PRI_BT709;
            (*context).color_trc = AVCOL_TRC_BT709;
            if (*(*self.format).oformat).flags & AVFMT_GLOBALHEADER != 0 {
                (*context).flags |= AV_CODEC_FLAG_GLOBAL_HEADER;
            }
            context
        }
    }

    fn open_vaapi(&mut self, size: Size, node: &str) -> bool {
        let node = CString::new(node).unwrap_or_default();
        // SAFETY: FFmpeg's allocations, each checked; the strings live
        // through the calls.
        unsafe {
            let codec = avcodec_find_encoder_by_name(c"h264_vaapi".as_ptr());
            if codec.is_null()
                || av_hwdevice_ctx_create(
                    &mut self.hw_device,
                    AV_HWDEVICE_TYPE_VAAPI,
                    if node.is_empty() { ptr::null() } else { node.as_ptr() },
                    ptr::null_mut(),
                    0,
                ) < 0
            {
                return false;
            }

            let mut frames = av_hwframe_ctx_alloc(self.hw_device);
            if frames.is_null() {
                av_buffer_unref(&mut self.hw_device);
                return false;
            }
            let frames_context = (*frames).data as *mut AVHWFramesContext;
            (*frames_context).format = AV_PIX_FMT_VAAPI;
            (*frames_context).sw_format = AV_PIX_FMT_NV12;
            (*frames_context).width = size.width;
            (*frames_context).height = size.height;
            (*frames_context).initial_pool_size = SURFACE_POOL;
            if av_hwframe_ctx_init(frames) < 0 {
                av_buffer_unref(&mut frames);
                av_buffer_unref(&mut self.hw_device);
                return false;
            }

            self.video = self.video_context(codec, size);
            if self.video.is_null() {
                av_buffer_unref(&mut frames);
                av_buffer_unref(&mut self.hw_device);
                return false;
            }
            (*self.video).pix_fmt = AV_PIX_FMT_VAAPI;
            (*self.video).hw_frames_ctx = frames;
            (*self.video).max_b_frames = 0;
            (*self.video).global_quality = VAAPI_QP;
            av_opt_set((*self.video).priv_data, c"rc_mode".as_ptr(), c"CQP".as_ptr(), 0);
            if avcodec_open2(self.video, codec, ptr::null_mut()) < 0 {
                avcodec_free_context(&mut self.video);
                av_buffer_unref(&mut self.hw_device);
                return false;
            }
            self.sw_format = AV_PIX_FMT_NV12;
            let hardware = (*self.hw_device).data as *mut AVHWDeviceContext;
            self.display = (*((*hardware).hwctx as *mut AVVAAPIDeviceContext)).display;
        }
        info!("encoding with h264_vaapi at {}x{}", size.width, size.height);
        true
    }

    fn open_vpp(&mut self) -> bool {
        if self.display.is_null() {
            return false;
        }
        // SAFETY: the encoder's display; the ids are ours to fill.
        unsafe {
            if vaCreateConfig(
                self.display,
                VAProfileNone,
                VAEntrypointVideoProc,
                ptr::null_mut(),
                0,
                &mut self.vpp_config,
            ) != VA_STATUS_SUCCESS
            {
                self.vpp_config = 0;
                return false;
            }
            if vaCreateContext(
                self.display,
                self.vpp_config,
                self.size.width,
                self.size.height,
                VA_PROGRESSIVE,
                ptr::null_mut(),
                0,
                &mut self.vpp_context,
            ) != VA_STATUS_SUCCESS
            {
                self.vpp_context = 0;
                return false;
            }
        }
        true
    }

    /// The memory types the video processing config takes surfaces in, as
    /// the driver reports them; None when it reports none.
    fn memory_types(&self) -> Option<i32> {
        let mut count: libc::c_uint = 0;
        // SAFETY: the encoder's display and config; the first call only
        // counts, the second fills `count` attributes.
        unsafe {
            if vaQuerySurfaceAttributes(self.display, self.vpp_config, ptr::null_mut(), &mut count) != VA_STATUS_SUCCESS
            {
                return None;
            }
            let mut attributes = vec![VASurfaceAttrib::zeroed(); count as usize];
            if vaQuerySurfaceAttributes(self.display, self.vpp_config, attributes.as_mut_ptr(), &mut count)
                != VA_STATUS_SUCCESS
            {
                return None;
            }
            attributes.truncate(count as usize);
            attributes
                .iter()
                .find(|attribute| attribute.kind == VASurfaceAttribMemoryType)
                .map(|attribute| attribute.value.value.i)
        }
    }

    /// How DMA-BUFs go into surfaces, by what the driver says it takes:
    /// DRM PRIME 2, with the buffer's modifier, else the older DRM PRIME
    /// for a buffer without one. A driver may accept a kind it does not
    /// take, and make an empty surface of it.
    fn choose_import(&mut self, dmabuf: &DmaBuf) -> bool {
        let Some(kinds) = self.memory_types() else {
            self.import = Import::Prime2;
            return true;
        };
        let untiled = dmabuf.modifier == DRM_FORMAT_MOD_LINEAR || dmabuf.modifier == DRM_FORMAT_MOD_INVALID;
        if kinds & VA_SURFACE_ATTRIB_MEM_TYPE_DRM_PRIME_2 != 0 {
            self.import = Import::Prime2;
        } else if kinds & VA_SURFACE_ATTRIB_MEM_TYPE_DRM_PRIME != 0 && untiled {
            self.import = Import::Prime;
        } else {
            warning!("VA-API takes no DMA-BUFs of this kind here, capturing into shared memory");
            return false;
        }
        true
    }

    /// Converts buffers of known colours, allocated and imported as frames
    /// will be, and reads the results back: a driver may make an empty
    /// surface of a buffer, or convert to other levels than the video
    /// declares (BT.709, video range), and its frames would be wrong.
    fn gpu_converts_as_declared(&mut self, dmabuf: &DmaBuf, node: &str) -> bool {
        let Some(pattern) = TestPattern::new(node, self.size, dmabuf.format, dmabuf.modifier) else {
            warning!("cannot check the GPU's conversion of frames, capturing into shared memory");
            return false;
        };
        let mut source = self.import(&pattern.dmabuf);
        if source == VA_INVALID_SURFACE {
            warning!("VA-API cannot import a DMA-BUF here, capturing into shared memory");
            return false;
        }
        // Painted after the import, as the compositor paints its buffers.
        let mut luma = [0; 3];
        let mut read = true;
        for (found, colour) in luma.iter_mut().zip(COLOURS) {
            match pattern.fill(colour).then(|| self.convert_and_read(source)).flatten() {
                Some(value) => *found = value,
                None => read = false,
            }
        }
        // SAFETY: the surface imported above, no longer used.
        unsafe { vaDestroySurfaces(self.display, &mut source, 1) };
        drop(pattern);

        if !read {
            warning!("cannot read the GPU's conversion of frames back, capturing into shared memory");
            return false;
        }
        if luma.iter().zip(DECLARED_LUMA).any(|(&found, declared)| (found - declared).abs() > LUMA_TOLERANCE) {
            let [white, red, black] = luma;
            let [declared_white, declared_red, declared_black] = DECLARED_LUMA;
            warning!(
                "the GPU converts white, red and black to luma {white}, {red} and {black}, not {declared_white}, \
                 {declared_red} and {declared_black}: capturing into shared memory"
            );
            return false;
        }
        info!("converting frames on the GPU");
        true
    }

    /// `source` converted into a frame of the video's pool, and the mean
    /// luma of the frame's middle row.
    fn convert_and_read(&self, source: VASurfaceID) -> Option<i32> {
        let whole = Rect::from_size(self.size);
        // SAFETY: the open VA-API video context and its frames; the image
        // is mapped while it is read, within its luma plane.
        unsafe {
            let mut frame = av_frame_alloc();
            if frame.is_null() {
                return None;
            }
            let mut luma = None;
            if av_hwframe_get_buffer((*self.video).hw_frames_ctx, frame, 0) >= 0 {
                let target = (*frame).data[3] as usize as VASurfaceID;
                let mut image = VAImage { image_id: VA_INVALID_ID, ..VAImage::default() };
                if self.process(source, whole, whole, target) && self.image_of(target, &mut image) {
                    let mut bits: *mut c_void = ptr::null_mut();
                    if vaMapBuffer(self.display, image.buf, &mut bits) == VA_STATUS_SUCCESS && !bits.is_null() {
                        let start =
                            image.offsets[0] as usize + (self.size.height / 2) as usize * image.pitches[0] as usize;
                        let row = std::slice::from_raw_parts(bits.cast::<u8>().add(start), self.size.width as usize);
                        luma = Some(row.iter().map(|&value| value as i32).sum::<i32>() / self.size.width);
                        vaUnmapBuffer(self.display, image.buf);
                    }
                }
                if image.image_id != VA_INVALID_ID {
                    vaDestroyImage(self.display, image.image_id);
                }
            }
            av_frame_free(&mut frame);
            luma
        }
    }

    /// An image of `surface`'s pixels: the surface's own memory where the
    /// driver lends it, else a copy.
    fn image_of(&self, surface: VASurfaceID, image: &mut VAImage) -> bool {
        // SAFETY: the encoder's display and a surface of its pool; the image
        // is the caller's to destroy.
        unsafe {
            if vaDeriveImage(self.display, surface, image) == VA_STATUS_SUCCESS {
                return true;
            }
            image.image_id = VA_INVALID_ID;
            let mut format = VAImageFormat {
                fourcc: VA_FOURCC_NV12,
                byte_order: VA_LSB_FIRST,
                bits_per_pixel: 12,
                ..VAImageFormat::default()
            };
            if vaCreateImage(self.display, &mut format, self.size.width, self.size.height, image) != VA_STATUS_SUCCESS {
                image.image_id = VA_INVALID_ID;
                return false;
            }
            vaGetImage(self.display, surface, 0, 0, self.size.width as u32, self.size.height as u32, image.image_id)
                == VA_STATUS_SUCCESS
        }
    }

    fn import_surface(&mut self, dmabuf: &DmaBuf, buffer: i32) -> VASurfaceID {
        if let Some(&surface) = self.imported.get(&buffer) {
            return surface;
        }
        let surface = self.import(dmabuf);
        if surface != VA_INVALID_SURFACE {
            self.imported.insert(buffer, surface);
        }
        surface
    }

    /// A surface of `dmabuf`'s pixels, imported the chosen way.
    fn import(&self, dmabuf: &DmaBuf) -> VASurfaceID {
        let fourcc = if dmabuf.format == DRM_FORMAT_ARGB8888 { VA_FOURCC_BGRA } else { VA_FOURCC_BGRX };
        // SAFETY: the buffer's descriptor, open while it is imported.
        let size = unsafe { libc::lseek(dmabuf.fd, 0, libc::SEEK_END) } as u32;
        let mut surface = VA_INVALID_SURFACE;
        if self.import == Import::Prime {
            let mut handle = dmabuf.fd as usize;
            let mut external = VASurfaceAttribExternalBuffers {
                pixel_format: fourcc,
                width: dmabuf.size.width as u32,
                height: dmabuf.size.height as u32,
                data_size: size,
                num_planes: 1,
                pitches: [dmabuf.stride, 0, 0, 0],
                offsets: [dmabuf.offset, 0, 0, 0],
                buffers: &mut handle,
                num_buffers: 1,
                flags: 0,
                private_data: ptr::null_mut(),
            };
            let mut attributes = [
                attribute(VASurfaceAttribMemoryType, VA_SURFACE_ATTRIB_MEM_TYPE_DRM_PRIME),
                pointer_attribute(
                    VASurfaceAttribExternalBufferDescriptor,
                    (&mut external as *mut VASurfaceAttribExternalBuffers).cast(),
                ),
                attribute(VASurfaceAttribPixelFormat, fourcc as i32),
            ];
            // SAFETY: the attributes, the descriptor and the handle they
            // point to live through the call; the surface id is ours to fill.
            let status = unsafe {
                vaCreateSurfaces(
                    self.display,
                    VA_RT_FORMAT_RGB32,
                    external.width,
                    external.height,
                    &mut surface,
                    1,
                    attributes.as_mut_ptr(),
                    attributes.len() as u32,
                )
            };
            return if status == VA_STATUS_SUCCESS { surface } else { VA_INVALID_SURFACE };
        }

        let mut descriptor = VADRMPRIMESurfaceDescriptor {
            fourcc,
            width: dmabuf.size.width as u32,
            height: dmabuf.size.height as u32,
            num_objects: 1,
            num_layers: 1,
            ..Default::default()
        };
        descriptor.objects[0].fd = dmabuf.fd;
        descriptor.objects[0].size = size;
        descriptor.objects[0].drm_format_modifier = dmabuf.modifier;
        descriptor.layers[0].drm_format = dmabuf.format;
        descriptor.layers[0].num_planes = 1;
        descriptor.layers[0].object_index[0] = 0;
        descriptor.layers[0].offset[0] = dmabuf.offset;
        descriptor.layers[0].pitch[0] = dmabuf.stride;

        let mut attributes = [
            attribute(VASurfaceAttribMemoryType, VA_SURFACE_ATTRIB_MEM_TYPE_DRM_PRIME_2),
            pointer_attribute(
                VASurfaceAttribExternalBufferDescriptor,
                (&mut descriptor as *mut VADRMPRIMESurfaceDescriptor).cast(),
            ),
        ];
        // SAFETY: the attributes and the descriptor they point to live
        // through the call; the surface id is ours to fill.
        let status = unsafe {
            vaCreateSurfaces(
                self.display,
                VA_RT_FORMAT_RGB32,
                descriptor.width,
                descriptor.height,
                &mut surface,
                1,
                attributes.as_mut_ptr(),
                2,
            )
        };
        if status != VA_STATUS_SUCCESS {
            return VA_INVALID_SURFACE;
        }
        surface
    }

    fn convert_dmabuf(&mut self, dmabuf: &DmaBuf, buffer: i32, crop: Rect) -> bool {
        let source = self.import_surface(dmabuf, buffer);
        if source == VA_INVALID_SURFACE {
            return false;
        }
        let region = self.fit(crop.intersected(&Rect::from_size(dmabuf.size)));
        if region.is_empty() {
            return false;
        }

        // SAFETY: the open VA-API video context and its frames.
        unsafe {
            self.pending_hw = av_frame_alloc();
            if self.pending_hw.is_null() || av_hwframe_get_buffer((*self.video).hw_frames_ctx, self.pending_hw, 0) < 0 {
                return false;
            }
            let target = (*self.pending_hw).data[3] as usize as VASurfaceID;
            // The capture buffer goes back to the compositor once the GPU has read it.
            self.process(source, region, self.fit, target)
        }
    }

    /// `input` of `source`, scaled into `output` of `target` and converted
    /// to BT.709 video range; waits for the GPU.
    fn process(&self, source: VASurfaceID, input: Rect, output: Rect, target: VASurfaceID) -> bool {
        let input = VARectangle {
            x: input.x() as i16,
            y: input.y() as i16,
            width: input.width() as u16,
            height: input.height() as u16,
        };
        let output = VARectangle {
            x: output.x() as i16,
            y: output.y() as i16,
            width: output.width() as u16,
            height: output.height() as u16,
        };
        // SAFETY: the open video processing context and display; the
        // parameters and rectangles live through the calls.
        unsafe {
            let mut parameters = VAProcPipelineParameterBuffer::zeroed();
            parameters.surface = source;
            parameters.surface_region = &input;
            parameters.output_region = &output;
            parameters.output_background_color = 0xff00_0000;
            parameters.surface_color_standard = VAProcColorStandardBT709;
            parameters.output_color_standard = VAProcColorStandardBT709;
            parameters.input_color_properties.color_range = VA_SOURCE_RANGE_FULL;
            parameters.output_color_properties.color_range = VA_SOURCE_RANGE_REDUCED;
            parameters.filter_flags = VA_FILTER_SCALING_HQ;

            let mut parameter_buffer = VA_INVALID_ID;
            if vaCreateBuffer(
                self.display,
                self.vpp_context,
                VAProcPipelineParameterBufferType,
                std::mem::size_of::<VAProcPipelineParameterBuffer>() as u32,
                1,
                (&mut parameters as *mut VAProcPipelineParameterBuffer).cast(),
                &mut parameter_buffer,
            ) != VA_STATUS_SUCCESS
            {
                return false;
            }
            let mut status = vaBeginPicture(self.display, self.vpp_context, target);
            if status == VA_STATUS_SUCCESS {
                status = vaRenderPicture(self.display, self.vpp_context, &mut parameter_buffer, 1);
            }
            let ended = vaEndPicture(self.display, self.vpp_context);
            vaDestroyBuffer(self.display, parameter_buffer);
            // The capture buffer goes back to the compositor once the GPU has read it.
            status == VA_STATUS_SUCCESS
                && ended == VA_STATUS_SUCCESS
                && vaSyncSurface(self.display, target) == VA_STATUS_SUCCESS
        }
    }

    /// `source` trimmed to the video, and where in the frame it goes (`fit`).
    fn fit(&mut self, mut source: Rect) -> Rect {
        if source.is_empty() {
            return Rect::default();
        }
        // Odd sizes were rounded down to what YUV 4:2:0 can hold; trim rather than scale.
        let extra_width = source.width() - self.size.width;
        let extra_height = source.height() - self.size.height;
        if (0..=1).contains(&extra_width) && (0..=1).contains(&extra_height) {
            source.set_size(self.size.width, self.size.height);
        }
        if source.size() != self.scaled_from {
            let fitted = scaled_to_fit(source.size(), self.size);
            let fitted = Size::new(even_floor(fitted.width), even_floor(fitted.height));
            self.fit = Rect::new(
                ((self.size.width - fitted.width) / 2) & !1,
                ((self.size.height - fitted.height) / 2) & !1,
                fitted.width,
                fitted.height,
            );
            self.scaled_from = source.size();
            self.fit_changed = true;
        }
        source
    }

    fn open_x264(&mut self, size: Size) -> bool {
        // SAFETY: FFmpeg's allocations, each checked.
        unsafe {
            let codec = avcodec_find_encoder_by_name(c"libx264".as_ptr());
            if codec.is_null() {
                return false;
            }

            self.video = self.video_context(codec, size);
            if self.video.is_null() {
                return false;
            }
            (*self.video).pix_fmt = AV_PIX_FMT_YUV420P;
            (*self.video).thread_count = 0;
            av_opt_set((*self.video).priv_data, c"preset".as_ptr(), c"veryfast".as_ptr(), 0);
            av_opt_set((*self.video).priv_data, c"crf".as_ptr(), X264_CRF.as_ptr(), 0);
            if avcodec_open2(self.video, codec, ptr::null_mut()) < 0 {
                avcodec_free_context(&mut self.video);
                return false;
            }
        }
        self.sw_format = AV_PIX_FMT_YUV420P;
        info!("encoding with libx264 at {}x{}", size.width, size.height);
        true
    }

    fn open_audio(&mut self) -> Result<(), String> {
        // SAFETY: FFmpeg's allocations, each checked, on the open output.
        unsafe {
            let codec = avcodec_find_encoder(AV_CODEC_ID_AAC);
            if codec.is_null() {
                return Err("no AAC encoder".into());
            }
            self.audio = avcodec_alloc_context3(codec);
            if self.audio.is_null() {
                return Err(av_error(-libc::ENOMEM));
            }
            (*self.audio).sample_fmt = AV_SAMPLE_FMT_FLTP;
            (*self.audio).sample_rate = SAMPLE_RATE;
            (*self.audio).time_base = AVRational { num: 1, den: SAMPLE_RATE };
            (*self.audio).bit_rate = 160_000;
            av_channel_layout_default(&mut (*self.audio).ch_layout, CHANNELS);
            if (*(*self.format).oformat).flags & AVFMT_GLOBALHEADER != 0 {
                (*self.audio).flags |= AV_CODEC_FLAG_GLOBAL_HEADER;
            }
            let result = avcodec_open2(self.audio, codec, ptr::null_mut());
            if result < 0 {
                let error = av_error(result);
                avcodec_free_context(&mut self.audio);
                return Err(error);
            }

            self.audio_stream = avformat_new_stream(self.format, ptr::null());
            if self.audio_stream.is_null() {
                avcodec_free_context(&mut self.audio);
                return Err("cannot add the audio stream".into());
            }
            (*self.audio_stream).time_base = (*self.audio).time_base;
            avcodec_parameters_from_context((*self.audio_stream).codecpar, self.audio);
            self.fifo = av_audio_fifo_alloc(AV_SAMPLE_FMT_FLTP, CHANNELS, SAMPLE_RATE);
            self.audio_frame = av_frame_alloc();
        }
        Ok(())
    }

    fn write_header(&mut self) -> Result<(), String> {
        let path = self.path_c();
        // SAFETY: the output context; the dictionary is freed below.
        unsafe {
            let result = avio_open(&mut (*self.format).pb, path.as_ptr(), AVIO_FLAG_WRITE);
            if result < 0 {
                return Err(format!("cannot write {}: {}", self.path_text(), av_error(result)));
            }
            let mut options: *mut AVDictionary = ptr::null_mut();
            // The index goes first, so the file plays while it is still being read.
            av_dict_set(&mut options, c"movflags".as_ptr(), c"+faststart".as_ptr(), 0);
            let result = avformat_write_header(self.format, &mut options);
            av_dict_free(&mut options);
            if result < 0 {
                return Err(format!("cannot start the file: {}", av_error(result)));
            }
        }
        Ok(())
    }

    fn convert(&mut self, image: &Image, crop: Rect) -> bool {
        let source = self.fit(crop.intersected(&image.rect()));
        if source.is_empty() {
            return false;
        }

        // SAFETY: the frame is allocated here at the video's size and
        // format; the image's rows are as long as its stride says, and the
        // source rectangle lies within it.
        unsafe {
            if self.frame.is_null() {
                self.frame = av_frame_alloc();
                if self.frame.is_null() {
                    return false;
                }
                (*self.frame).format = self.sw_format;
                (*self.frame).width = self.size.width;
                (*self.frame).height = self.size.height;
                if av_frame_get_buffer(self.frame, 0) < 0 {
                    return false;
                }
                self.hw_frame = av_frame_alloc();
                self.fit_changed = true;
            }

            let refill = std::mem::replace(&mut self.fit_changed, false);
            if refill {
                let fitted = self.fit.size();
                self.sws = sws_getCachedContext(
                    self.sws,
                    source.width(),
                    source.height(),
                    AV_PIX_FMT_BGRA,
                    fitted.width,
                    fitted.height,
                    self.sw_format,
                    if fitted == source.size() { SWS_POINT } else { SWS_BICUBIC },
                    ptr::null_mut(),
                    ptr::null_mut(),
                    ptr::null(),
                );
                if self.sws.is_null() {
                    return false;
                }
                sws_setColorspaceDetails(
                    self.sws,
                    sws_getCoefficients(SWS_CS_DEFAULT),
                    1,
                    sws_getCoefficients(SWS_CS_ITU709),
                    0,
                    0,
                    1 << 16,
                    1 << 16,
                );
            }

            // The encoder may still hold the previous frame.
            if av_frame_make_writable(self.frame) < 0 {
                return false;
            }
            let frame = &mut *self.frame;
            let nv12 = self.sw_format == AV_PIX_FMT_NV12;
            if refill && self.fit.size() != self.size {
                let chroma_height = self.size.height / 2;
                for y in 0..self.size.height {
                    let row = frame.data[0].offset(y as isize * frame.linesize[0] as isize);
                    ptr::write_bytes(row, 16, self.size.width as usize);
                }
                for plane in 1..(if nv12 { 2 } else { 3 }) {
                    let width = if nv12 { self.size.width } else { self.size.width / 2 };
                    for y in 0..chroma_height {
                        let row = frame.data[plane].offset(y as isize * frame.linesize[plane] as isize);
                        ptr::write_bytes(row, 128, width as usize);
                    }
                }
            }

            let source_planes: [*const u8; 4] = [
                image.bits().offset(source.y() as isize * image.stride as isize + source.x() as isize * 4),
                ptr::null(),
                ptr::null(),
                ptr::null(),
            ];
            let source_strides: [c_int; 4] = [image.stride, 0, 0, 0];
            let mut planes: [*mut u8; 4] = [ptr::null_mut(); 4];
            let mut strides: [c_int; 4] = [0; 4];
            let x = self.fit.x() as isize;
            let y = self.fit.y() as isize;
            planes[0] = frame.data[0].offset(y * frame.linesize[0] as isize + x);
            strides[0] = frame.linesize[0];
            if nv12 {
                planes[1] = frame.data[1].offset((y / 2) * frame.linesize[1] as isize + x);
                strides[1] = frame.linesize[1];
            } else {
                for plane in 1..3 {
                    planes[plane] = frame.data[plane].offset((y / 2) * frame.linesize[plane] as isize + x / 2);
                    strides[plane] = frame.linesize[plane];
                }
            }
            sws_scale(
                self.sws,
                source_planes.as_ptr(),
                source_strides.as_ptr(),
                0,
                source.height(),
                planes.as_ptr(),
                strides.as_ptr(),
            ) > 0
        }
    }

    fn send_video(&mut self, pts: i64, duration: i64) -> bool {
        // SAFETY: the open video context and the frames it is fed.
        let result = unsafe {
            let mut frame = if self.pending_hw.is_null() { self.frame } else { self.pending_hw };
            if self.pending_hw.is_null() && !(*self.video).hw_frames_ctx.is_null() {
                av_frame_unref(self.hw_frame);
                if av_hwframe_get_buffer((*self.video).hw_frames_ctx, self.hw_frame, 0) < 0
                    || av_hwframe_transfer_data(self.hw_frame, self.frame, 0) < 0
                {
                    self.fail("cannot upload a frame to the GPU");
                    return false;
                }
                frame = self.hw_frame;
            }
            (*frame).pts = pts;
            // Encoders do not all carry a frame's duration over to its packet.
            self.durations.insert(pts, duration);
            let result = avcodec_send_frame(self.video, frame);
            // The encoder keeps its own reference to a GPU frame.
            av_frame_free(&mut self.pending_hw);
            result
        };
        if result < 0 {
            self.fail(&format!("cannot encode a frame: {}", av_error(result)));
            return false;
        }
        self.write_packets(self.video, self.video_stream)
    }

    fn queue_audio(&mut self, samples: &[f32], captured_ns: i64) {
        let mut frames = (samples.len() / CHANNELS as usize) as i32;
        let mut skip = 0;
        // SAFETY: arithmetic only.
        let offset = unsafe { av_rescale(captured_ns - self.origin_ns, SAMPLE_RATE as i64, 1_000_000_000) };
        if !self.audio_aligned {
            if offset < 0 {
                skip = (-offset).min(frames as i64) as i32;
                if skip == frames {
                    return;
                }
            } else {
                self.audio_samples = offset;
            }
            self.audio_aligned = true;
        } else {
            // A stalled microphone or a lost buffer leaves a hole, which stays
            // silent; a sample count running ahead of the clock loses the overlap.
            // SAFETY: the fifo exists with the audio context.
            let queued = unsafe { av_audio_fifo_size(self.fifo) } as i64;
            let drift = offset - (self.audio_samples + queued);
            if drift > AUDIO_DRIFT_LIMIT {
                if !self.queue_silence(drift) {
                    return;
                }
            } else if drift < -AUDIO_DRIFT_LIMIT {
                skip = (-drift).min(frames as i64) as i32;
                if skip == frames {
                    return;
                }
            }
        }
        frames -= skip;

        // The encoder takes one plane per channel.
        let interleaved = &samples[skip as usize * CHANNELS as usize..];
        let mut left: Vec<f32> = Vec::with_capacity(frames as usize);
        let mut right: Vec<f32> = Vec::with_capacity(frames as usize);
        for pair in interleaved.chunks_exact(CHANNELS as usize).take(frames as usize) {
            left.push(pair[0]);
            right.push(pair[1]);
        }
        let planes: [*mut c_void; 2] = [left.as_mut_ptr().cast(), right.as_mut_ptr().cast()];
        // SAFETY: two planes of `frames` samples each.
        if unsafe { av_audio_fifo_write(self.fifo, planes.as_ptr(), frames) } < frames {
            self.fail("cannot buffer audio");
            return;
        }
        self.drain_audio(false);
    }

    fn queue_silence(&mut self, mut frames: i64) -> bool {
        let silence = SILENCE.as_ptr() as *mut c_void;
        let planes: [*mut c_void; 2] = [silence, silence];
        while frames > 0 {
            let count = frames.min(SILENCE_CHUNK as i64) as i32;
            // SAFETY: the fifo only reads from the planes, each of at least
            // `count` samples.
            if unsafe { av_audio_fifo_write(self.fifo, planes.as_ptr(), count) } < count {
                self.fail("cannot buffer audio");
                return false;
            }
            frames -= count as i64;
            if !self.drain_audio(false) {
                return false;
            }
        }
        true
    }

    fn drain_audio(&mut self, flush: bool) -> bool {
        // SAFETY: the open audio context, its fifo and frame.
        unsafe {
            let frame_size = if (*self.audio).frame_size > 0 { (*self.audio).frame_size } else { 1024 };
            loop {
                let queued = av_audio_fifo_size(self.fifo);
                if !(queued >= frame_size || (flush && queued > 0)) {
                    break;
                }
                let count = frame_size.min(queued);
                av_frame_unref(self.audio_frame);
                (*self.audio_frame).nb_samples = count;
                (*self.audio_frame).format = (*self.audio).sample_fmt;
                (*self.audio_frame).sample_rate = SAMPLE_RATE;
                av_channel_layout_copy(&mut (*self.audio_frame).ch_layout, &(*self.audio).ch_layout);
                if av_frame_get_buffer(self.audio_frame, 0) < 0
                    || av_audio_fifo_read(self.fifo, (*self.audio_frame).data.as_ptr().cast(), count) < count
                {
                    self.fail("cannot read buffered audio");
                    return false;
                }
                (*self.audio_frame).pts = self.audio_samples;
                self.audio_samples += count as i64;
                let result = avcodec_send_frame(self.audio, self.audio_frame);
                if result < 0 {
                    self.fail(&format!("cannot encode audio: {}", av_error(result)));
                    return false;
                }
                if !self.write_packets(self.audio, self.audio_stream) {
                    return false;
                }
            }
        }
        true
    }

    fn write_packets(&mut self, codec: *mut AVCodecContext, stream: *mut AVStream) -> bool {
        // SAFETY: an open codec context and its stream in the open output.
        unsafe {
            let mut packet = av_packet_alloc();
            let mut result;
            loop {
                result = avcodec_receive_packet(codec, packet);
                if result < 0 {
                    break;
                }
                if codec == self.video {
                    (*packet).duration = self.durations.remove(&(*packet).pts).unwrap_or(0);
                }
                av_packet_rescale_ts(packet, (*codec).time_base, (*stream).time_base);
                (*packet).stream_index = (*stream).index;
                let written = av_interleaved_write_frame(self.format, packet);
                if written < 0 {
                    av_packet_free(&mut packet);
                    self.fail(&format!("cannot write to {}: {}", self.path_text(), av_error(written)));
                    return false;
                }
            }
            av_packet_free(&mut packet);
            if result != AVERROR_EAGAIN && result != AVERROR_EOF {
                self.fail(&format!("the encoder failed: {}", av_error(result)));
                return false;
            }
        }
        true
    }

    fn frame_done(&mut self, buffer: i32) {
        if let Some(callback) = self.callbacks.frame_done.as_mut() {
            callback(buffer);
        }
    }

    fn fail(&mut self, error: &str) {
        if self.failed {
            return;
        }
        self.failed = true;
        warning!("{error}");
        self.close();
        if let Some(callback) = self.callbacks.finished.as_mut() {
            callback(false, error);
        }
    }

    fn close(&mut self) {
        // SAFETY: what is set here was made by this encoder; FFmpeg's free
        // functions take null and set what they free to null.
        unsafe {
            if !self.format.is_null() && !(*self.format).pb.is_null() {
                avio_closep(&mut (*self.format).pb);
            }
            if !self.format.is_null() {
                avformat_free_context(std::mem::replace(&mut self.format, ptr::null_mut()));
            }
        }
        self.close_video();
        // SAFETY: as above.
        unsafe {
            avcodec_free_context(&mut self.audio);
            av_frame_free(&mut self.audio_frame);
            if !self.fifo.is_null() {
                av_audio_fifo_free(std::mem::replace(&mut self.fifo, ptr::null_mut()));
            }
            if !self.sws.is_null() {
                sws_freeContext(std::mem::replace(&mut self.sws, ptr::null_mut()));
            }
        }
        self.video_stream = ptr::null_mut();
        self.audio_stream = ptr::null_mut();
    }
}

impl Drop for Encoder {
    fn drop(&mut self) {
        self.close();
    }
}

#[cfg(test)]
mod tests;
