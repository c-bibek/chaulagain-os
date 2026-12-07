// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The encoder, fed made-up frames and sound, and DMA-BUFs where a render
//! node can allocate them; the files it writes are read back with FFmpeg.

use std::ffi::CString;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::ptr;
use std::sync::{Arc, Mutex};

use super::*;
use crate::ffi::gbm::*;

const ORIGIN_NS: i64 = 1_000_000_000_000;
const FRAME_NS: i64 = 33_333_333;
const RENDER_NODE: &str = "/dev/dri/renderD128";

fn fill(image: &mut Image, argb: u32) {
    for pixel in image.bytes_mut().unwrap().chunks_exact_mut(4) {
        pixel.copy_from_slice(&argb.to_ne_bytes());
    }
}

fn frame(size: Size, index: i32) -> Image {
    let mut image = Image::allocate(size.width, size.height);
    // A different opaque colour for every frame.
    let channel = |shift: i32| ((index * 37 + shift) % 200 + 40) as u32;
    fill(&mut image, 0xff00_0000 | channel(0) << 16 | channel(70) << 8 | channel(140));
    image
}

fn tone(frames: i32, offset: i32) -> Vec<f32> {
    let mut samples = vec![0.0f32; frames as usize * CHANNELS as usize];
    for i in 0..frames {
        let value =
            0.3f32 * (2.0f32 * std::f32::consts::PI * 440.0f32 * (offset + i) as f32 / SAMPLE_RATE as f32).sin();
        samples[i as usize * 2] = value;
        samples[i as usize * 2 + 1] = value;
    }
    samples
}

#[derive(Default, Debug)]
struct Probe {
    video_streams: i32,
    audio_streams: i32,
    size: Size,
    sample_rate: i32,
    duration: f64,
    audio_duration: f64,
    video_codec: i32,
    audio_codec: i32,
}

fn c_path(path: &Path) -> CString {
    CString::new(path.as_os_str().as_bytes()).unwrap()
}

fn probe(path: &Path) -> Probe {
    let mut result = Probe { video_codec: -1, audio_codec: -1, ..Default::default() };
    let path = c_path(path);
    // SAFETY: FFmpeg's demuxer on a file of ours, closed before returning.
    unsafe {
        let mut format: *mut AVFormatContext = ptr::null_mut();
        if avformat_open_input(&mut format, path.as_ptr(), ptr::null(), ptr::null_mut()) < 0 {
            return result;
        }
        avformat_find_stream_info(format, ptr::null_mut());
        for i in 0..(*format).nb_streams as usize {
            let stream = *(*format).streams.add(i);
            let codec = &*(*stream).codecpar;
            if codec.codec_type == AVMEDIA_TYPE_VIDEO {
                result.video_streams += 1;
                result.size = Size::new(codec.width, codec.height);
                result.video_codec = codec.codec_id;
            } else if codec.codec_type == AVMEDIA_TYPE_AUDIO {
                result.audio_streams += 1;
                result.sample_rate = codec.sample_rate;
                result.audio_codec = codec.codec_id;
                let base = (*stream).time_base;
                result.audio_duration = (*stream).duration as f64 * base.num as f64 / base.den as f64;
            }
        }
        result.duration = (*format).duration as f64 / AV_TIME_BASE as f64;
        avformat_close_input(&mut format);
    }
    result
}

#[derive(Default)]
struct Luma {
    width: i32,
    height: i32,
    pixels: Vec<u8>,
}

impl Luma {
    fn at(&self, x: i32, y: i32) -> u8 {
        self.pixels[y as usize * self.width as usize + x as usize]
    }
}

/// The luma plane of the last frame in the file.
fn last_luma(path: &Path) -> Luma {
    let mut result = Luma::default();
    let path = c_path(path);
    // SAFETY: FFmpeg's demuxer and decoder on a file of ours, all freed
    // before returning.
    unsafe {
        let mut format: *mut AVFormatContext = ptr::null_mut();
        if avformat_open_input(&mut format, path.as_ptr(), ptr::null(), ptr::null_mut()) < 0 {
            return result;
        }
        avformat_find_stream_info(format, ptr::null_mut());
        let stream = av_find_best_stream(format, AVMEDIA_TYPE_VIDEO, -1, -1, ptr::null_mut(), 0);
        let parameters = (**(*format).streams.add(stream as usize)).codecpar;
        let decoder = avcodec_find_decoder((*parameters).codec_id);
        let mut context = avcodec_alloc_context3(decoder);
        avcodec_parameters_to_context(context, parameters);
        avcodec_open2(context, decoder, ptr::null_mut());
        let mut packet = av_packet_alloc();
        let mut decoded = av_frame_alloc();
        let take = |result: &mut Luma| {
            while avcodec_receive_frame(context, decoded) >= 0 {
                let frame = &*decoded;
                result.width = frame.width;
                result.height = frame.height;
                result.pixels.clear();
                for y in 0..frame.height as isize {
                    let row = std::slice::from_raw_parts(
                        frame.data[0].offset(y * frame.linesize[0] as isize),
                        frame.width as usize,
                    );
                    result.pixels.extend_from_slice(row);
                }
            }
        };
        while av_read_frame(format, packet) >= 0 {
            if (*packet).stream_index == stream && avcodec_send_packet(context, packet) >= 0 {
                take(&mut result);
            }
            av_packet_unref(packet);
        }
        avcodec_send_packet(context, ptr::null());
        take(&mut result);
        av_frame_free(&mut decoded);
        av_packet_free(&mut packet);
        avcodec_free_context(&mut context);
        avformat_close_input(&mut format);
    }
    result
}

/// DMA-BUFs on a render node, allocated the way the capture session does.
struct RenderNode {
    fd: c_int,
    gbm: *mut gbm_device,
    buffers: Vec<(*mut gbm_bo, c_int)>,
}

impl RenderNode {
    fn new() -> RenderNode {
        let node = CString::new(RENDER_NODE).unwrap();
        // SAFETY: plain system calls; the device is destroyed on drop.
        unsafe {
            let fd = libc::open(node.as_ptr(), libc::O_RDWR | libc::O_CLOEXEC);
            let gbm = if fd >= 0 { gbm_create_device(fd) } else { ptr::null_mut() };
            RenderNode { fd, gbm, buffers: Vec::new() }
        }
    }

    fn is_valid(&self) -> bool {
        !self.gbm.is_null()
    }

    fn allocate(&mut self, size: Size) -> DmaBuf {
        let (width, height) = (size.width as u32, size.height as u32);
        let linear = DRM_FORMAT_MOD_LINEAR;
        let mut dmabuf = DmaBuf::default();
        // SAFETY: the device is valid; the buffer is freed in free_buffers.
        unsafe {
            let mut bo = gbm_bo_create_with_modifiers2(
                self.gbm,
                width,
                height,
                DRM_FORMAT_XRGB8888,
                &linear,
                1,
                GBM_BO_USE_RENDERING,
            );
            if bo.is_null() {
                bo = gbm_bo_create(
                    self.gbm,
                    width,
                    height,
                    DRM_FORMAT_XRGB8888,
                    GBM_BO_USE_RENDERING | GBM_BO_USE_LINEAR,
                );
            }
            if bo.is_null() {
                return dmabuf;
            }
            dmabuf.fd = gbm_bo_get_fd(bo);
            dmabuf.format = DRM_FORMAT_XRGB8888;
            dmabuf.modifier = gbm_bo_get_modifier(bo);
            dmabuf.offset = gbm_bo_get_offset(bo, 0);
            dmabuf.stride = gbm_bo_get_stride_for_plane(bo, 0);
            dmabuf.size = size;
            self.buffers.push((bo, dmabuf.fd));
        }
        dmabuf
    }

    /// What the session does with its buffers when the size changes.
    fn free_buffers(&mut self) {
        for (bo, fd) in self.buffers.drain(..) {
            // SAFETY: buffers and descriptors allocated by this node.
            unsafe {
                if fd >= 0 {
                    libc::close(fd);
                }
                gbm_bo_destroy(bo);
            }
        }
    }
}

impl Drop for RenderNode {
    fn drop(&mut self) {
        self.free_buffers();
        // SAFETY: the device and descriptor opened in new().
        unsafe {
            if !self.gbm.is_null() {
                gbm_device_destroy(self.gbm);
            }
            if self.fd >= 0 {
                libc::close(self.fd);
            }
        }
    }
}

/// What the encoder reported through its callbacks.
#[derive(Default)]
struct Reports {
    started: i32,
    done: Vec<i32>,
    needs_shared_memory: i32,
    finished: Vec<(bool, String)>,
}

fn watch(encoder: &mut Encoder) -> Arc<Mutex<Reports>> {
    let reports = Arc::new(Mutex::new(Reports::default()));
    let r = reports.clone();
    encoder.callbacks.started = Some(Box::new(move || r.lock().unwrap().started += 1));
    let r = reports.clone();
    encoder.callbacks.frame_done = Some(Box::new(move |buffer| r.lock().unwrap().done.push(buffer)));
    let r = reports.clone();
    encoder.callbacks.needs_shared_memory = Some(Box::new(move || r.lock().unwrap().needs_shared_memory += 1));
    let r = reports.clone();
    encoder.callbacks.finished =
        Some(Box::new(move |ok, error: &str| r.lock().unwrap().finished.push((ok, error.into()))));
    reports
}

fn directory() -> (tempfile::TempDir, PathBuf) {
    let directory = tempfile::Builder::new().prefix("recorder-test-").tempdir().unwrap();
    let path = directory.path().to_owned();
    (directory, path)
}

fn assert_finished_well(reports: &Arc<Mutex<Reports>>) {
    let reports = reports.lock().unwrap();
    assert_eq!(reports.finished.len(), 1);
    assert!(reports.finished[0].0, "{}", reports.finished[0].1);
}

#[test]
fn writes_video_and_sound_until_the_stop() {
    let (_directory, folder) = directory();
    let path = folder.join("recording.mp4");
    let mut encoder = Encoder::new();
    let reports = watch(&mut encoder);

    encoder.open(&path, true);
    // Sound from before the first frame is cut at it.
    for chunk in -5..100 {
        encoder.encode_audio(tone(480, chunk * 480), ORIGIN_NS + chunk as i64 * 10_000_000);
    }
    for i in 0..30 {
        let image = frame(Size::new(320, 240), i);
        encoder.encode_video(&image, image.rect(), ORIGIN_NS + i as i64 * FRAME_NS, i);
    }
    // The screen stood still for half a second before the stop.
    encoder.finish(ORIGIN_NS + 1_500_000_000);

    {
        let reports = reports.lock().unwrap();
        assert_eq!(reports.started, 1);
        assert_eq!(reports.done.len(), 30);
        assert_eq!(*reports.done.last().unwrap(), 29);
    }
    assert_finished_well(&reports);

    let file = probe(&path);
    assert_eq!(file.video_streams, 1);
    assert_eq!(file.audio_streams, 1);
    assert_eq!(file.video_codec, AV_CODEC_ID_H264);
    assert_eq!(file.audio_codec, AV_CODEC_ID_AAC);
    assert_eq!(file.size, Size::new(320, 240));
    assert_eq!(file.sample_rate, SAMPLE_RATE);
    assert!((file.duration - 1.5).abs() < 0.1, "{}", file.duration);
}

#[test]
fn sound_after_a_gap_keeps_its_place() {
    let (_directory, folder) = directory();
    let path = folder.join("gap.mp4");
    let mut encoder = Encoder::new();
    let reports = watch(&mut encoder);

    encoder.open(&path, true);
    for i in 0..45 {
        let image = frame(Size::new(320, 240), i);
        encoder.encode_video(&image, image.rect(), ORIGIN_NS + i as i64 * FRAME_NS, i);
    }
    // The microphone stalled for half a second in the middle.
    for chunk in 0..150 {
        if !(50..100).contains(&chunk) {
            encoder.encode_audio(tone(480, chunk * 480), ORIGIN_NS + chunk as i64 * 10_000_000);
        }
    }
    encoder.finish(ORIGIN_NS + 1_500_000_000);

    assert_finished_well(&reports);
    let file = probe(&path);
    assert_eq!(file.audio_streams, 1);
    assert!((file.audio_duration - 1.5).abs() < 0.05, "{}", file.audio_duration);
}

#[test]
fn sound_ahead_of_its_times_is_trimmed() {
    let (_directory, folder) = directory();
    let path = folder.join("ahead.mp4");
    let mut encoder = Encoder::new();
    let reports = watch(&mut encoder);

    encoder.open(&path, true);
    for i in 0..45 {
        let image = frame(Size::new(320, 240), i);
        encoder.encode_video(&image, image.rect(), ORIGIN_NS + i as i64 * FRAME_NS, i);
    }
    // Two seconds of samples captured within a second and a half.
    for chunk in 0..200 {
        encoder.encode_audio(tone(480, chunk * 480), ORIGIN_NS + chunk as i64 * 7_500_000);
    }
    encoder.finish(ORIGIN_NS + 1_500_000_000);

    assert_finished_well(&reports);
    let file = probe(&path);
    assert_eq!(file.audio_streams, 1);
    assert!(file.audio_duration < 1.5 + 0.25, "{}", file.audio_duration);
}

#[test]
fn later_sizes_are_scaled_into_the_first() {
    let (_directory, folder) = directory();
    let path = folder.join("window.mp4");
    let mut encoder = Encoder::new();
    let reports = watch(&mut encoder);

    encoder.open(&path, false);
    let first = frame(Size::new(320, 240), 0);
    encoder.encode_video(&first, first.rect(), ORIGIN_NS, -1);
    // The window became twice as wide: it is shown whole, with bars above and below.
    let mut wide = Image::allocate(640, 240);
    fill(&mut wide, 0xffff_ffff);
    encoder.encode_video(&wide, wide.rect(), ORIGIN_NS + FRAME_NS, -1);
    encoder.finish(ORIGIN_NS + 2 * FRAME_NS);

    assert_finished_well(&reports);
    assert_eq!(probe(&path).size, Size::new(320, 240));

    let luma = last_luma(&path);
    assert_eq!(luma.width, 320);
    assert_eq!(luma.height, 240);
    assert!(luma.at(160, 10) < 40);
    assert!(luma.at(160, 230) < 40);
    assert!(luma.at(160, 120) > 200);
}

#[test]
fn odd_sizes_are_trimmed_to_even() {
    let (_directory, folder) = directory();
    let path = folder.join("portion.mp4");
    let mut encoder = Encoder::new();
    let reports = watch(&mut encoder);

    encoder.open(&path, false);
    let screen = frame(Size::new(400, 300), 3);
    encoder.encode_video(&screen, Rect::new(11, 21, 201, 151), ORIGIN_NS, -1);
    encoder.finish(ORIGIN_NS + FRAME_NS);

    assert_finished_well(&reports);
    assert_eq!(probe(&path).size, Size::new(200, 150));
}

#[test]
fn a_recording_without_frames_fails() {
    let (_directory, folder) = directory();
    let path = folder.join("empty.mp4");
    let mut encoder = Encoder::new();
    let reports = watch(&mut encoder);

    encoder.open(&path, true);
    encoder.encode_audio(tone(480, 0), ORIGIN_NS);
    encoder.finish(ORIGIN_NS + FRAME_NS);

    let reports = reports.lock().unwrap();
    assert_eq!(reports.finished.len(), 1);
    assert!(!reports.finished[0].0);
    assert_eq!(reports.finished[0].1, "nothing was recorded");
    assert!(!path.exists());
}

#[test]
fn replaced_buffers_lose_their_imports() {
    let mut gpu = RenderNode::new();
    if !gpu.is_valid() {
        eprintln!("skipped: no render node to allocate DMA-BUFs on");
        return;
    }

    let (_directory, folder) = directory();
    let path = folder.join("resized.mp4");
    let mut encoder = Encoder::new();
    let reports = watch(&mut encoder);
    encoder.open(&path, false);

    // Three buffers taking turns, the way a session hands them out.
    let mut presented_ns = ORIGIN_NS;
    let mut record = |encoder: &mut Encoder, gpu: &mut RenderNode, size: Size, first_buffer: i32| {
        let buffers = [gpu.allocate(size), gpu.allocate(size), gpu.allocate(size)];
        for i in 0..6 {
            encoder.encode_dmabuf(
                &buffers[i % 3],
                RENDER_NODE,
                Rect::from_size(size),
                presented_ns,
                first_buffer + i as i32 % 3,
            );
            presented_ns += FRAME_NS;
        }
        buffers.iter().all(DmaBuf::is_valid)
    };

    assert!(record(&mut encoder, &mut gpu, Size::new(320, 240), 0));
    if reports.lock().unwrap().needs_shared_memory != 0 {
        eprintln!("skipped: this device cannot convert DMA-BUF frames with VA-API");
        return;
    }
    assert_eq!(encoder.imported.len(), 3);
    let surfaces: Vec<VASurfaceID> = encoder.imported.values().copied().collect();

    // The window was resized: the session frees its buffers for three new ones.
    gpu.free_buffers();
    encoder.forget_buffers();
    assert!(encoder.imported.is_empty());
    for surface in surfaces {
        let mut status = VASurfaceReady;
        // SAFETY: a query on the encoder's display.
        assert_ne!(unsafe { vaQuerySurfaceStatus(encoder.display, surface, &mut status) }, VA_STATUS_SUCCESS);
    }

    assert!(record(&mut encoder, &mut gpu, Size::new(640, 240), 3));
    assert_eq!(reports.lock().unwrap().needs_shared_memory, 0);
    assert_eq!(encoder.imported.len(), 3);
    encoder.finish(presented_ns);

    assert_eq!(reports.lock().unwrap().done.len(), 12);
    assert_finished_well(&reports);
    assert_eq!(probe(&path).size, Size::new(320, 240));
}

// DMA-BUF frames come out as they look: converted on the GPU where its test
// frame comes out as the video declares, else, once the encoder asks for
// shared memory, from the same frames there. Never an empty frame.
#[test]
fn dmabuf_frames_keep_their_colours() {
    let mut gpu = RenderNode::new();
    if !gpu.is_valid() {
        eprintln!("skipped: no render node to allocate DMA-BUFs on");
        return;
    }

    let (_directory, folder) = directory();
    let path = folder.join("white.mp4");
    let mut encoder = Encoder::new();
    let reports = watch(&mut encoder);
    encoder.open(&path, false);

    let size = Size::new(320, 240);
    let buffers = [gpu.allocate(size), gpu.allocate(size), gpu.allocate(size)];
    assert!(buffers.iter().all(|buffer| buffer.is_valid() && crate::gpu_pattern::fill(buffer, 0xffff_ffff)));
    let mut white = Image::allocate(size.width, size.height);
    fill(&mut white, 0xffff_ffff);
    for i in 0..6 {
        let presented_ns = ORIGIN_NS + i as i64 * FRAME_NS;
        if reports.lock().unwrap().needs_shared_memory == 0 {
            encoder.encode_dmabuf(&buffers[i % 3], RENDER_NODE, Rect::from_size(size), presented_ns, i as i32 % 3);
        } else {
            encoder.encode_video(&white, white.rect(), presented_ns, -1);
        }
    }
    encoder.finish(ORIGIN_NS + 6 * FRAME_NS);

    assert_finished_well(&reports);
    let on_gpu = reports.lock().unwrap().needs_shared_memory == 0;
    eprintln!("frames {}", if on_gpu { "converted on the GPU" } else { "in shared memory" });
    let luma = last_luma(&path);
    assert_eq!((luma.width, luma.height), (320, 240));
    // White, in video range: 235.
    for (x, y) in [(10, 10), (160, 120), (310, 230)] {
        assert!((luma.at(x, y) as i32 - 235).abs() <= 8, "{} at {x},{y}", luma.at(x, y));
    }
}

#[test]
fn video_sizes_are_even_and_within_bounds() {
    assert_eq!(video_size(&Rect::new(0, 0, 201, 151)), Size::new(200, 150));
    assert_eq!(video_size(&Rect::new(0, 0, 1, 1)), Size::new(2, 2));
    assert_eq!(video_size(&Rect::new(0, 0, 8192, 2048)), Size::new(4096, 1024));
    assert_eq!(video_size(&Rect::new(0, 0, 1000, 5001)), Size::new(818, 4096));
    assert_eq!(scaled_to_fit(Size::new(640, 240), Size::new(320, 240)), Size::new(320, 120));
    assert_eq!(scaled_to_fit(Size::default(), Size::new(320, 240)), Size::new(320, 240));
}
