// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Plays a tone through PipeWire, looped until stopped. The stream exists
//! only while something plays, so an idle player costs nothing.

use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicPtr, Ordering};
use std::sync::{Arc, Mutex, Once};
use std::time::Duration;

use danphe_base::timer::Timer;

use crate::pipewire::*;
use crate::tones;

const CHANNELS: usize = 2;
const STRIDE: u32 = (std::mem::size_of::<f32>() * CHANNELS) as u32;
const VOLUME: f32 = 0.55;
/// Seconds of the fade when stopped.
const FADE_OUT: f64 = 0.06;

#[derive(Copy, Clone, Debug, Default, PartialEq)]
pub struct PlayOptions {
    /// Seconds over which the loudness rises from a fifth to full.
    pub rise: f64,
    /// Times the tone's period plays; 0 for until stopped.
    pub periods: i32,
}

/// What plays the tones: the PipeWire player, or a stand-in in tests.
pub trait Player {
    fn play(&self, sound: &str, options: PlayOptions);
    /// Fades out over a few milliseconds, so it ends without a click.
    fn stop(&self);
    fn is_playing(&self) -> bool;
}

/// Where the tone stands, shared with PipeWire's thread; swapped under the
/// lock only while the stream is closed.
#[derive(Default)]
pub struct Render {
    pub samples: Vec<f32>,
    pub options: PlayOptions,
    pub frame: i64,
    pub fade: f32,
}

pub struct Shared {
    pub render: Mutex<Render>,
    pub stopping: AtomicBool,
    pub finished: AtomicBool,
    stream: AtomicPtr<pw_stream>,
}

impl Shared {
    pub fn new() -> Shared {
        Shared {
            render: Mutex::new(Render { fade: 1.0, ..Render::default() }),
            stopping: AtomicBool::new(false),
            finished: AtomicBool::new(true),
            stream: AtomicPtr::new(std::ptr::null_mut()),
        }
    }
}

impl Default for Shared {
    fn default() -> Self {
        Shared::new()
    }
}

/// Fills `out` (interleaved stereo) with the next frames of the tone: its
/// rise, its fade once stopped, silence once over. Without the render
/// state (`None`, as when the lock is busy) the frames are silent.
pub fn render_frames(render: Option<&mut Render>, shared: &Shared, out: &mut [f32]) {
    let frames = out.len() / CHANNELS;
    let fade_step = (1.0 / (FADE_OUT * tones::SAMPLE_RATE as f64)) as f32;
    let mut render = render;
    for i in 0..frames {
        let mut value = 0.0f32;
        let (period, periods, frame) = match render.as_deref() {
            Some(state) => (state.samples.len() as i64, state.options.periods, state.frame),
            None => (0, 0, 0),
        };
        let over = periods > 0 && frame >= period * periods as i64;
        match render.as_deref_mut() {
            Some(state) if period > 0 && !over && !shared.finished.load(Ordering::SeqCst) => {
                if shared.stopping.load(Ordering::SeqCst) {
                    state.fade = (state.fade - fade_step).max(0.0);
                }
                let mut gain = 1.0f64;
                if state.options.rise > 0.0 {
                    let t = (state.frame as f64 / (state.options.rise * tones::SAMPLE_RATE as f64)).min(1.0);
                    gain = 0.2 + 0.8 * t * t * (3.0 - 2.0 * t);
                }
                value = state.samples[(state.frame % period) as usize] * gain as f32 * VOLUME * state.fade;
                state.frame += 1;
                if state.fade <= 0.0 {
                    shared.finished.store(true, Ordering::SeqCst);
                }
            }
            _ => {
                if over {
                    shared.finished.store(true, Ordering::SeqCst);
                }
            }
        }
        out[i * CHANNELS] = value;
        out[i * CHANNELS + 1] = value;
    }
}

unsafe extern "C" fn process(data: *mut c_void) {
    // SAFETY: `data` is the player's Shared, alive until the thread loop
    // that calls this has stopped.
    let shared = unsafe { &*(data as *const Shared) };
    let stream = shared.stream.load(Ordering::SeqCst);
    if stream.is_null() {
        return;
    }
    // SAFETY: a stream of ours, on its own thread loop.
    let buffer = unsafe { pw_stream_dequeue_buffer(stream) };
    if buffer.is_null() {
        return;
    }
    // SAFETY: PipeWire hands over a mapped buffer with one data block.
    unsafe {
        let spa = (*buffer).buffer;
        let block = &mut *(*spa).datas;
        if block.data.is_null() {
            pw_stream_queue_buffer(stream, buffer);
            return;
        }
        let mut frames = block.maxsize / STRIDE;
        if (*buffer).requested != 0 {
            frames = frames.min((*buffer).requested as u32);
        }
        let out = std::slice::from_raw_parts_mut(block.data as *mut f32, frames as usize * CHANNELS);
        match shared.render.try_lock() {
            Ok(mut render) => render_frames(Some(&mut render), shared, out),
            Err(_) => render_frames(None, shared, out),
        }
        let chunk = &mut *block.chunk;
        chunk.offset = 0;
        chunk.stride = STRIDE as i32;
        chunk.size = frames * STRIDE;
        pw_stream_queue_buffer(stream, buffer);
    }
}

static EVENTS: pw_stream_events = pw_stream_events {
    version: PW_VERSION_STREAM_EVENTS,
    destroy: None,
    state_changed: None,
    control_info: None,
    io_changed: None,
    param_changed: None,
    add_buffer: None,
    remove_buffer: None,
    process: Some(process),
    drained: None,
    command: None,
    trigger_done: None,
};

struct Stream {
    thread_loop: *mut pw_thread_loop,
    stream: *mut pw_stream,
}

/// The PipeWire player.
pub struct TonePlayer {
    sound: RefCell<String>,
    shared: Arc<Shared>,
    stream: Cell<Option<Stream>>,
    // Closes the stream once the tone is over.
    reaper: Timer,
}

impl TonePlayer {
    pub fn new() -> Rc<TonePlayer> {
        let player = Rc::new(TonePlayer {
            sound: RefCell::new(String::new()),
            shared: Arc::new(Shared::new()),
            stream: Cell::new(None),
            reaper: Timer::new(),
        });
        let weak = Rc::downgrade(&player);
        player.reaper.set_interval(Duration::from_millis(200));
        player.reaper.set_on_timeout(move || {
            if let Some(player) = weak.upgrade() {
                if player.shared.finished.load(Ordering::SeqCst) {
                    player.reaper.stop();
                    player.close();
                }
            }
        });
        player
    }

    /// The sound last played, for tests.
    pub fn sound(&self) -> String {
        self.sound.borrow().clone()
    }

    fn open(&self) -> bool {
        if let Some(stream) = self.stream.take() {
            self.stream.set(Some(stream));
            return true;
        }
        static INITIALIZED: Once = Once::new();
        // SAFETY: PipeWire's own initialisation, once a process.
        INITIALIZED.call_once(|| unsafe { pw_init(std::ptr::null_mut(), std::ptr::null_mut()) });

        // SAFETY: the calls follow PipeWire's documented order; every
        // pointer is checked before use and released in close().
        unsafe {
            let thread_loop = pw_thread_loop_new(c"danphe-clock-tone".as_ptr(), std::ptr::null());
            if thread_loop.is_null() {
                return false;
            }
            let properties = pw_properties_new(
                PW_KEY_MEDIA_TYPE.as_ptr(),
                c"Audio".as_ptr(),
                PW_KEY_MEDIA_CATEGORY.as_ptr(),
                c"Playback".as_ptr(),
                PW_KEY_MEDIA_ROLE.as_ptr(),
                c"Alarm".as_ptr(),
                PW_KEY_APP_NAME.as_ptr(),
                c"Clock".as_ptr(),
                PW_KEY_APP_ID.as_ptr(),
                c"danphe-clock".as_ptr(),
                PW_KEY_APP_ICON_NAME.as_ptr(),
                c"danphe-clock".as_ptr(),
                PW_KEY_NODE_NAME.as_ptr(),
                c"danphe-clock-tone".as_ptr(),
                PW_KEY_NODE_LATENCY.as_ptr(),
                c"1024/48000".as_ptr(),
                std::ptr::null::<libc::c_char>(),
            );
            pw_thread_loop_lock(thread_loop);
            let stream = pw_stream_new_simple(
                pw_thread_loop_get_loop(thread_loop),
                c"Alarm".as_ptr(),
                properties,
                &EVENTS,
                Arc::as_ptr(&self.shared) as *mut c_void,
            );
            if stream.is_null() {
                pw_thread_loop_unlock(thread_loop);
                self.stream.set(Some(Stream { thread_loop, stream }));
                self.close();
                return false;
            }
            self.shared.stream.store(stream, Ordering::SeqCst);
            let pod: Vec<u64> = {
                let words = audio_raw_format(
                    SPA_PARAM_ENUM_FORMAT,
                    SPA_AUDIO_FORMAT_F32,
                    tones::SAMPLE_RATE as u32,
                    &[SPA_AUDIO_CHANNEL_FL, SPA_AUDIO_CHANNEL_FR],
                );
                words.chunks(2).map(|pair| pair[0] as u64 | (*pair.get(1).unwrap_or(&0) as u64) << 32).collect()
            };
            let mut params = [pod.as_ptr() as *const spa_pod];
            let connected = pw_stream_connect(
                stream,
                PW_DIRECTION_OUTPUT,
                PW_ID_ANY,
                PW_STREAM_FLAG_AUTOCONNECT | PW_STREAM_FLAG_MAP_BUFFERS | PW_STREAM_FLAG_RT_PROCESS,
                params.as_mut_ptr(),
                1,
            );
            pw_thread_loop_unlock(thread_loop);
            self.stream.set(Some(Stream { thread_loop, stream }));
            if connected < 0 || pw_thread_loop_start(thread_loop) < 0 {
                self.close();
                return false;
            }
        }
        true
    }

    fn close(&self) {
        let Some(stream) = self.stream.take() else { return };
        // SAFETY: handles made in open(); the loop stops before the stream
        // goes, so no callback runs past this.
        unsafe {
            if !stream.thread_loop.is_null() {
                pw_thread_loop_stop(stream.thread_loop);
            }
            self.shared.stream.store(std::ptr::null_mut(), Ordering::SeqCst);
            if !stream.stream.is_null() {
                pw_stream_destroy(stream.stream);
            }
            if !stream.thread_loop.is_null() {
                pw_thread_loop_destroy(stream.thread_loop);
            }
        }
    }
}

impl Player for TonePlayer {
    fn play(&self, sound: &str, options: PlayOptions) {
        let resolved = tones::resolved(sound);
        *self.sound.borrow_mut() = resolved.to_owned();
        let samples = tones::synthesize(resolved);
        // A fresh stream each time: the old one may still be fading out.
        self.close();
        {
            let mut render = self.shared.render.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            render.samples = samples;
            render.options = options;
            render.frame = 0;
            render.fade = 1.0;
            self.shared.stopping.store(false, Ordering::SeqCst);
            self.shared.finished.store(false, Ordering::SeqCst);
        }
        if !self.open() {
            self.shared.finished.store(true, Ordering::SeqCst);
            return;
        }
        self.reaper.start();
    }

    fn stop(&self) {
        if !self.shared.finished.load(Ordering::SeqCst) {
            self.shared.stopping.store(true, Ordering::SeqCst);
        }
    }

    fn is_playing(&self) -> bool {
        !self.shared.finished.load(Ordering::SeqCst) && !self.shared.stopping.load(Ordering::SeqCst)
    }
}

impl Drop for TonePlayer {
    fn drop(&mut self) {
        self.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state(samples: Vec<f32>, options: PlayOptions) -> (Render, Shared) {
        let shared = Shared::new();
        shared.finished.store(false, Ordering::SeqCst);
        (Render { samples, options, frame: 0, fade: 1.0 }, shared)
    }

    #[test]
    fn a_tone_loops_at_its_volume() {
        let (mut render, shared) = state(vec![1.0, -1.0, 0.5], PlayOptions::default());
        let mut out = vec![9.0f32; 10];
        render_frames(Some(&mut render), &shared, &mut out);
        assert_eq!(out, vec![0.55, 0.55, -0.55, -0.55, 0.275, 0.275, 0.55, 0.55, -0.55, -0.55]);
        assert_eq!(render.frame, 5);
    }

    #[test]
    fn a_rise_starts_at_a_fifth() {
        let (mut render, shared) = state(vec![1.0; 4], PlayOptions { rise: 1.0, periods: 0 });
        let mut out = vec![0.0f32; 2];
        render_frames(Some(&mut render), &shared, &mut out);
        assert_eq!(out[0], 0.2f32 * VOLUME);
        render.frame = tones::SAMPLE_RATE as i64;
        render_frames(Some(&mut render), &shared, &mut out);
        assert_eq!(out[0], VOLUME);
    }

    #[test]
    fn periods_end_the_tone() {
        let (mut render, shared) = state(vec![1.0, 1.0], PlayOptions { rise: 0.0, periods: 1 });
        let mut out = vec![0.0f32; 8];
        render_frames(Some(&mut render), &shared, &mut out);
        assert_eq!(out, vec![0.55, 0.55, 0.55, 0.55, 0.0, 0.0, 0.0, 0.0]);
        assert!(shared.finished.load(Ordering::SeqCst));
    }

    #[test]
    fn a_stop_fades_out_and_finishes() {
        let (mut render, shared) = state(vec![1.0; 100], PlayOptions::default());
        shared.stopping.store(true, Ordering::SeqCst);
        let fade = (FADE_OUT * tones::SAMPLE_RATE as f64) as usize;
        let mut out = vec![0.0f32; 2 * (fade + 10)];
        render_frames(Some(&mut render), &shared, &mut out);
        assert!(out[0] < VOLUME && out[0] > 0.5);
        assert!(shared.finished.load(Ordering::SeqCst));
        assert_eq!(*out.last().unwrap(), 0.0);
    }

    #[test]
    fn a_busy_lock_is_silence() {
        let (_, shared) = state(vec![1.0; 4], PlayOptions::default());
        let mut out = vec![9.0f32; 4];
        render_frames(None, &shared, &mut out);
        assert_eq!(out, vec![0.0; 4]);
    }
}
