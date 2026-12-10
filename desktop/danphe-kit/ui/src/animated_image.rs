// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! An animated picture: GIF and animated WebP frame by frame, everything
//! else the kit reads as one still frame (APNG included). Decoded off the
//! UI thread, paced on the window's frame clock, so it stops while nothing
//! is drawn. Draw the current frame wherever it goes with
//! [`AnimatedImage::draw`].

use std::cell::{Cell, RefCell};
use std::ffi::c_int;
use std::rc::{Rc, Weak};

use skia_safe::{Data, Image, ImageInfo, Paint, Rect as SkRect, SamplingOptions, images};

use crate::animation::{FrameClient, Ticker};
use danphe_base::thread_pool::{Job, run_in_thread};
use crate::codecs::webp;
use crate::color_profile::SourceProfile;
use danphe_base::geometry::Size;
use crate::geometry::RectF;
use crate::gif_decoder::GifDecoder;
use crate::image_decoder::{ImageRequest, decode_image};
use crate::painter::Painter;
use crate::window::Window;

/// Frames kept in memory at most; a longer animation plays what fits.
const FRAME_BUDGET: usize = 512 * 1024 * 1024;

#[derive(Default)]
struct Frames {
    width: i32,
    height: i32,
    /// -1 forever, 0 played once.
    loop_count: i32,
    images: Vec<Image>,
    /// Milliseconds each frame shows.
    delays: Vec<i32>,
}

/// Premultiplied 0xAARRGGBB words into an image, turned into sRGB from the
/// profile when there is one.
fn image_from(pixels: &[u8], width: i32, height: i32, profile: Option<&SourceProfile>) -> Option<Image> {
    let info = ImageInfo::new_n32_premul((width, height), None);
    let row_bytes = width as usize * 4;
    let mut copy = pixels[..row_bytes * height as usize].to_vec();
    if let Some(profile) = profile {
        profile.to_srgb(&mut copy, width, height, row_bytes, true, true);
    }
    images::raster_from_data(&info, Data::new_copy(&copy), row_bytes)
}

fn decode_gif_frames(data: &[u8]) -> Frames {
    let mut frames = Frames::default();
    let Some(mut decoder) = GifDecoder::open(data) else { return frames };
    frames.width = decoder.width();
    frames.height = decoder.height();
    // NETSCAPE 0 loops forever (-1), none plays once (0).
    frames.loop_count = match decoder.loop_count() {
        0 => -1,
        count if count < 0 => 0,
        count => count,
    };
    let frame_bytes = frames.width as usize * frames.height as usize * 4;
    let (width, height) = (frames.width, frames.height);
    while let Some((pixels, delay)) = decoder.next_frame() {
        if !frames.images.is_empty() && (frames.images.len() + 1) * frame_bytes > FRAME_BUDGET {
            break;
        }
        // SAFETY: plain words viewed as their bytes.
        let bytes = unsafe { std::slice::from_raw_parts(pixels.as_ptr().cast::<u8>(), pixels.len() * 4) };
        let Some(image) = image_from(bytes, width, height, None) else { break };
        frames.images.push(image);
        frames.delays.push(delay);
    }
    frames
}

fn decode_webp_frames(data: &[u8]) -> Frames {
    let mut frames = Frames::default();
    let Some(demux) = webp::WebPDemux::get() else { return frames };
    let webp_data = webp::WebPData { bytes: data.as_ptr(), size: data.len() };
    let mut options = webp::WebPAnimDecoderOptions::default();
    // SAFETY: the decoder reads `data`, alive throughout, and is deleted
    // before this returns; the frames it hands out are copied before the
    // next call.
    unsafe {
        if (demux.WebPAnimDecoderOptionsInitInternal)(&mut options, webp::WEBP_DEMUX_ABI_VERSION) == 0 {
            return frames;
        }
        // Premultiplied BGRA: the native 0xAARRGGBB words.
        options.color_mode = webp::MODE_BGRA_PREMULTIPLIED;
        options.use_threads = 0;
        let decoder = (demux.WebPAnimDecoderNewInternal)(&webp_data, &options, webp::WEBP_DEMUX_ABI_VERSION);
        if decoder.is_null() {
            return frames;
        }
        // The decoder composes each frame onto the last, so its canvas stays
        // as decoded.
        let profile = SourceProfile::from_webp(data);
        let mut info = webp::WebPAnimInfo::default();
        if (demux.WebPAnimDecoderGetInfo)(decoder, &mut info) != 0 {
            frames.width = info.canvas_width as i32;
            frames.height = info.canvas_height as i32;
            // WebP's 0 is forever, -1 here.
            frames.loop_count = if info.loop_count == 0 { -1 } else { info.loop_count as i32 - 1 };
            let frame_bytes = frames.width as usize * frames.height as usize * 4;
            let mut previous = 0;
            while (demux.WebPAnimDecoderHasMoreFrames)(decoder) != 0 {
                let mut pixels: *mut u8 = std::ptr::null_mut();
                let mut timestamp: c_int = 0;
                if (demux.WebPAnimDecoderGetNext)(decoder, &mut pixels, &mut timestamp) == 0 || pixels.is_null() {
                    break;
                }
                if !frames.images.is_empty() && (frames.images.len() + 1) * frame_bytes > FRAME_BUDGET {
                    break;
                }
                let canvas = std::slice::from_raw_parts(pixels, frame_bytes);
                let Some(image) = image_from(canvas, frames.width, frames.height, profile.as_ref()) else { break };
                frames.images.push(image);
                // A frame's duration, 10 ms or less stretched to 100.
                let duration = timestamp - previous;
                frames.delays.push(if duration <= 10 { 100 } else { duration });
                previous = timestamp;
            }
        }
        (demux.WebPAnimDecoderDelete)(decoder);
    }
    frames
}

fn decode_frames(path: &str) -> Frames {
    let Ok(data) = std::fs::read(path) else { return Frames::default() };
    if data.is_empty() {
        return Frames::default();
    }
    if data.starts_with(b"GIF8") {
        return decode_gif_frames(&data);
    }
    if data.len() > 12 && data.starts_with(b"RIFF") && &data[8..12] == b"WEBP" {
        let frames = decode_webp_frames(&data);
        if !frames.images.is_empty() {
            return frames;
        }
    }
    // A still picture, as one frame.
    let request = ImageRequest { path: path.to_owned(), auto_transform: true, ..ImageRequest::default() };
    let mut frames = Frames::default();
    if let Some(image) = decode_image(&request).image {
        frames.width = image.width();
        frames.height = image.height();
        frames.images.push(image);
        frames.delays.push(0);
    }
    frames
}

struct State {
    ticker: RefCell<Option<Ticker>>,
    frames: RefCell<Frames>,
    loaded: Cell<bool>,
    playing: Cell<bool>,
    current: Cell<i32>,
    loops_done: Cell<i32>,
    elapsed_ms: Cell<f64>,
    last_ns: Cell<u64>,
    job: RefCell<Job>,
    on_loaded: RefCell<Option<Rc<dyn Fn(bool)>>>,
    on_frame_changed: RefCell<Option<Rc<dyn Fn()>>>,
}

impl State {
    fn frame_changed(&self) {
        let callback = self.on_frame_changed.borrow().clone();
        if let Some(callback) = callback {
            callback();
        }
    }

    fn start(&self) {
        self.last_ns.set(0);
        if self.playing.get() && self.frames.borrow().images.len() > 1 {
            if let Some(ticker) = self.ticker.borrow().as_ref() {
                ticker.start();
            }
        }
    }

    fn stop_ticking(&self) {
        if let Some(ticker) = self.ticker.borrow().as_ref() {
            ticker.stop();
        }
    }
}

impl FrameClient for State {
    fn tick(&self, frame_time_ns: u64) {
        if !self.playing.get() || self.frames.borrow().images.len() < 2 {
            self.stop_ticking();
            return;
        }
        if self.last_ns.get() == 0 {
            self.last_ns.set(frame_time_ns);
            return;
        }
        self.elapsed_ms.set(self.elapsed_ms.get() + frame_time_ns.wrapping_sub(self.last_ns.get()) as f64 / 1e6);
        self.last_ns.set(frame_time_ns);
        let mut changed = false;
        {
            let frames = self.frames.borrow();
            loop {
                let delay = f64::from(frames.delays[self.current.get() as usize]);
                if self.elapsed_ms.get() < delay {
                    break;
                }
                self.elapsed_ms.set(self.elapsed_ms.get() - delay);
                if (self.current.get() + 1) < frames.images.len() as i32 {
                    self.current.set(self.current.get() + 1);
                } else if frames.loop_count < 0 || self.loops_done.get() < frames.loop_count {
                    self.loops_done.set(self.loops_done.get() + 1);
                    self.current.set(0);
                } else {
                    self.playing.set(false);
                    self.stop_ticking();
                    break;
                }
                changed = true;
            }
        }
        if changed {
            self.frame_changed();
        }
    }
}

/// An animated picture on a window's frames.
pub struct AnimatedImage {
    state: Rc<State>,
}

impl AnimatedImage {
    pub fn new(window: Option<&Window>) -> AnimatedImage {
        let state = Rc::new(State {
            ticker: RefCell::new(None),
            frames: RefCell::new(Frames::default()),
            loaded: Cell::new(false),
            playing: Cell::new(true),
            current: Cell::new(0),
            loops_done: Cell::new(0),
            elapsed_ms: Cell::new(0.0),
            last_ns: Cell::new(0),
            job: RefCell::new(Job::default()),
            on_loaded: RefCell::new(None),
            on_frame_changed: RefCell::new(None),
        });
        let client: Weak<dyn FrameClient> = Rc::downgrade(&state) as Weak<dyn FrameClient>;
        *state.ticker.borrow_mut() = Some(Ticker::new(window, client));
        AnimatedImage { state }
    }

    /// Starts decoding; the loaded callback follows on the UI thread.
    pub fn load(&self, path: &str) {
        let state = &self.state;
        state.loaded.set(false);
        *state.frames.borrow_mut() = Frames::default();
        state.current.set(0);
        state.loops_done.set(0);
        state.elapsed_ms.set(0.0);
        let path = path.to_owned();
        let weak = Rc::downgrade(state);
        let job = run_in_thread(
            move || decode_frames(&path),
            move |frames| {
                let Some(state) = weak.upgrade() else { return };
                *state.frames.borrow_mut() = frames;
                let loaded = !state.frames.borrow().images.is_empty();
                state.loaded.set(loaded);
                state.start();
                let on_loaded = state.on_loaded.borrow().clone();
                if let Some(on_loaded) = on_loaded {
                    on_loaded(loaded);
                }
                if loaded {
                    state.frame_changed();
                }
            },
        );
        *state.job.borrow_mut() = job;
    }

    pub fn is_loaded(&self) -> bool {
        self.state.loaded.get()
    }

    /// The first frame's size in pixels, for fitting; empty until loaded.
    pub fn size(&self) -> Size {
        let frames = self.state.frames.borrow();
        Size::new(frames.width, frames.height)
    }

    pub fn frame_count(&self) -> i32 {
        self.state.frames.borrow().images.len() as i32
    }

    pub fn current_frame(&self) -> i32 {
        self.state.current.get()
    }

    /// The file's loop count: -1 forever, 0 played once.
    pub fn loop_count(&self) -> i32 {
        self.state.frames.borrow().loop_count
    }

    /// Plays from the current frame (the default once loaded) or holds it.
    pub fn set_playing(&self, playing: bool) {
        self.state.playing.set(playing);
        if playing {
            self.state.start();
        }
    }

    pub fn is_playing(&self) -> bool {
        self.state.playing.get()
    }

    pub fn jump_to_frame(&self, frame: i32) {
        if frame < 0 || frame >= self.frame_count() {
            return;
        }
        self.state.current.set(frame);
        self.state.elapsed_ms.set(0.0);
        self.state.frame_changed();
    }

    /// The current frame filling the rect, filtered when `smooth`.
    pub fn draw(&self, painter: &mut Painter, rect: RectF, smooth: bool) {
        if !self.state.loaded.get() {
            return;
        }
        let frames = self.state.frames.borrow();
        let image = &frames.images[self.state.current.get() as usize];
        if smooth {
            painter.draw_image(image, rect);
            return;
        }
        let scale = painter.scale();
        let offset = painter.offset();
        let target = SkRect::from_xywh(
            ((offset.x + rect.x) * scale) as f32,
            ((offset.y + rect.y) * scale) as f32,
            (rect.width * scale) as f32,
            (rect.height * scale) as f32,
        );
        let mut paint = Paint::default();
        paint.set_alpha_f(painter.opacity() as f32);
        painter.canvas().draw_image_rect_with_sampling_options(image, None, target, SamplingOptions::default(), &paint);
    }

    /// Called once loading ends, with whether a frame came of it.
    pub fn set_on_loaded(&self, callback: impl Fn(bool) + 'static) {
        *self.state.on_loaded.borrow_mut() = Some(Rc::new(callback));
    }

    /// A new frame is current: repaint.
    pub fn set_on_frame_changed(&self, callback: impl Fn() + 'static) {
        *self.state.on_frame_changed.borrow_mut() = Some(Rc::new(callback));
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::time::{Duration, Instant};

    use danphe_base::event_loop::EventLoop;

    use super::*;
    use crate::animation::{run_frame, set_manual_frames};
    use crate::color_profile::tests::{COLOR_IN_SRGB, is_color};
    use crate::geometry::SizeF;
    use crate::image_formats::tests::{frame, gif};
    use crate::image_view::tests::{Folder, Grab};
    use crate::view::{ViewCore, new_view};

    fn wait_loaded(event_loop: &EventLoop, loaded: &Cell<Option<bool>>) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while loaded.get().is_none() && Instant::now() < deadline {
            event_loop.turn(Some(Duration::from_millis(5)));
        }
    }

    #[test]
    fn plays_gif_frames_on_the_frame_clock() {
        let event_loop = EventLoop::new().unwrap();
        set_manual_frames(true);
        let folder = Folder::new("animated-gif");
        let data = gif(2, 2, &[frame(0, 0, 2, 2, &[0, 0, 0, 0], 5, 0), frame(0, 0, 2, 2, &[1, 1, 1, 1], 5, 0)], 0);
        let path = folder.path("animated.gif");
        std::fs::write(&path, data).unwrap();
        let window = Window::new();
        window.resize(SizeF::new(20.0, 20.0));
        window.set_content_view(crate::view::Container::new());
        window.show();
        let image = AnimatedImage::new(Some(&window));
        let loaded = Rc::new(Cell::new(None));
        let changes = Rc::new(Cell::new(0));
        let (into, count) = (loaded.clone(), changes.clone());
        image.set_on_loaded(move |ok| into.set(Some(ok)));
        image.set_on_frame_changed(move || count.set(count.get() + 1));
        image.load(&path);
        wait_loaded(&event_loop, &loaded);
        assert_eq!(loaded.get(), Some(true));
        assert_eq!(image.frame_count(), 2);
        assert_eq!(image.size(), Size::new(2, 2));
        assert_eq!(image.loop_count(), -1);
        assert_eq!(image.current_frame(), 0);
        // 50 ms frames (delay 5): a frame clock of 16.7 ms moves on every
        // third.
        let mut time: u64 = 1_000_000_000;
        for _ in 0..4 {
            run_frame(&window, time);
            time += 16_666_667;
        }
        assert_eq!(image.current_frame(), 1);
        image.set_playing(false);
        for _ in 0..10 {
            run_frame(&window, time);
            time += 16_666_667;
        }
        assert_eq!(image.current_frame(), 1);
        assert!(changes.get() >= 2);
        set_manual_frames(false);
    }

    struct AnimationView {
        core: ViewCore,
        image: AnimatedImage,
    }

    impl crate::view::View for AnimationView {
        fn core(&self) -> &ViewCore {
            &self.core
        }

        fn paint(&self, painter: &mut Painter) {
            self.image.draw(painter, self.core.local_rect(), false);
        }
    }

    #[test]
    fn converts_webp_animation_frames() {
        let event_loop = EventLoop::new().unwrap();
        if webp::WebPDemux::get().is_none() {
            eprintln!("skipped: no libwebpdemux");
            return;
        }
        let path = format!("{}/tests/data/images/p3.webp", env!("CARGO_MANIFEST_DIR"));
        let window = Window::new();
        window.resize(SizeF::new(16.0, 16.0));
        let view = new_view(|core| AnimationView { core, image: AnimatedImage::new(Some(&window)) });
        window.set_content_view(view.clone());
        window.show();
        let loaded = Rc::new(Cell::new(None));
        let into = loaded.clone();
        view.image.set_on_loaded(move |ok| into.set(Some(ok)));
        view.image.load(&path);
        wait_loaded(&event_loop, &loaded);
        assert_eq!(loaded.get(), Some(true));
        let color = Grab::of(&window).pixel(8, 8);
        assert!(is_color(color.argb(), COLOR_IN_SRGB, 1), "{:08x}", color.argb());
    }
}
