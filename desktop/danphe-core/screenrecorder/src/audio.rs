// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The microphone as interleaved float stereo at the encoder's rate, through
//! PipeWire; the samples are handed over on PipeWire's thread.

use std::ffi::{CString, c_void};
use std::ptr;

use crate::encoder::{CHANNELS, SAMPLE_RATE};
use crate::ffi::pipewire::*;

/// CLOCK_MONOTONIC, the clock the compositor stamps its frames with.
pub fn monotonic_ns() -> i64 {
    let mut now = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    // SAFETY: writes the time into `now`.
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut now) };
    #[allow(clippy::unnecessary_cast)]
    let (seconds, nanoseconds) = (now.tv_sec as i64, now.tv_nsec as i64);
    seconds * 1_000_000_000 + nanoseconds
}

pub type Samples = Box<dyn FnMut(Vec<f32>, i64) + Send>;

// What the stream's callback reaches, at an address that stays put. The
// capture holds it as a raw pointer from the start, so the pointer PipeWire
// has and the capture's own uses are the same one.
struct Shared {
    stream: *mut pw_stream,
    on_samples: Option<Samples>,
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

pub struct AudioCapture {
    thread_loop: *mut pw_thread_loop,
    shared: *mut Shared,
}

impl AudioCapture {
    /// `on_samples` gets the samples and when the first of them was taken,
    /// on CLOCK_MONOTONIC.
    pub fn new(on_samples: Samples) -> AudioCapture {
        // SAFETY: PipeWire's set-up, undone on drop.
        unsafe { pw_init(ptr::null_mut(), ptr::null_mut()) };
        AudioCapture {
            thread_loop: ptr::null_mut(),
            shared: Box::into_raw(Box::new(Shared { stream: ptr::null_mut(), on_samples: Some(on_samples) })),
        }
    }

    /// `target` is a node name; empty records the default input.
    pub fn start(&mut self, target: &[u8]) -> Result<(), String> {
        // SAFETY: PipeWire's objects, made and used under the thread loop's
        // lock until it runs; the events and the shared state outlive the
        // stream, which stop() destroys first.
        unsafe {
            self.thread_loop = pw_thread_loop_new(c"danphe-recorder-audio".as_ptr(), ptr::null());
            if self.thread_loop.is_null() {
                return Err("cannot start a PipeWire loop".into());
            }

            let properties = pw_properties_new(
                PW_KEY_MEDIA_TYPE.as_ptr(),
                c"Audio".as_ptr(),
                PW_KEY_MEDIA_CATEGORY.as_ptr(),
                c"Capture".as_ptr(),
                PW_KEY_MEDIA_ROLE.as_ptr(),
                c"Production".as_ptr(),
                PW_KEY_APP_NAME.as_ptr(),
                c"Screen Recording".as_ptr(),
                PW_KEY_NODE_NAME.as_ptr(),
                c"danphe-screenrecorder".as_ptr(),
                ptr::null::<libc::c_char>(),
            );
            if !target.is_empty() {
                let target = CString::new(target).unwrap_or_default();
                pw_properties_set(properties, PW_KEY_TARGET_OBJECT.as_ptr(), target.as_ptr());
            }

            pw_thread_loop_lock(self.thread_loop);
            let shared = self.shared;
            (*shared).stream = pw_stream_new_simple(
                pw_thread_loop_get_loop(self.thread_loop),
                c"Screen Recording".as_ptr(),
                properties,
                &EVENTS,
                shared.cast(),
            );
            if (*shared).stream.is_null() {
                pw_thread_loop_unlock(self.thread_loop);
                return Err("cannot create a PipeWire stream".into());
            }

            // The POD in 64-bit words, as aligned as a builder's buffer.
            let words = audio_raw_format(
                SPA_PARAM_ENUM_FORMAT,
                SPA_AUDIO_FORMAT_F32,
                SAMPLE_RATE as u32,
                &[SPA_AUDIO_CHANNEL_FL, SPA_AUDIO_CHANNEL_FR],
            );
            let mut pod = vec![0u64; words.len().div_ceil(2)];
            ptr::copy_nonoverlapping(words.as_ptr(), pod.as_mut_ptr().cast::<u32>(), words.len());
            let mut params: [*const spa_pod; 1] = [pod.as_ptr().cast()];
            let result = pw_stream_connect(
                (*shared).stream,
                PW_DIRECTION_INPUT,
                PW_ID_ANY,
                PW_STREAM_FLAG_AUTOCONNECT | PW_STREAM_FLAG_MAP_BUFFERS,
                params.as_mut_ptr(),
                1,
            );
            if result < 0 || pw_thread_loop_start(self.thread_loop) < 0 {
                pw_thread_loop_unlock(self.thread_loop);
                return Err("cannot connect to the microphone".into());
            }
            pw_thread_loop_unlock(self.thread_loop);
        }
        Ok(())
    }

    pub fn stop(&mut self) {
        if self.thread_loop.is_null() {
            return;
        }
        // SAFETY: the loop and stream made in start().
        unsafe {
            pw_thread_loop_lock(self.thread_loop);
            let shared = self.shared;
            if !(*shared).stream.is_null() {
                pw_stream_destroy((*shared).stream);
                (*shared).stream = ptr::null_mut();
            }
            pw_thread_loop_unlock(self.thread_loop);
            pw_thread_loop_stop(self.thread_loop);
            pw_thread_loop_destroy(self.thread_loop);
        }
        self.thread_loop = ptr::null_mut();
    }
}

impl Drop for AudioCapture {
    fn drop(&mut self) {
        self.stop();
        // SAFETY: the stream that used the shared state is gone; pw_deinit
        // pairs with pw_init in new().
        unsafe {
            drop(Box::from_raw(self.shared));
            pw_deinit();
        }
    }
}

unsafe extern "C" fn process(data: *mut c_void) {
    // SAFETY: `data` is the capture's shared state, alive while its stream
    // is; PipeWire calls this on its thread only, under the loop's lock.
    unsafe {
        let shared = &mut *(data as *mut Shared);
        let buffer = pw_stream_dequeue_buffer(shared.stream);
        if buffer.is_null() {
            return;
        }
        let data = &*(*(*buffer).buffer).datas;
        if !data.data.is_null() && !data.chunk.is_null() && (*data.chunk).size > 0 {
            if let Some(on_samples) = shared.on_samples.as_mut() {
                let chunk = &*data.chunk;
                let frames = chunk.size as i64 / (std::mem::size_of::<f32>() as i64 * CHANNELS as i64);
                // The buffer is complete now; its first sample is that much older.
                let captured_ns = monotonic_ns() - frames * 1_000_000_000 / SAMPLE_RATE as i64;
                let count = (frames * CHANNELS as i64) as usize;
                let mut samples = vec![0f32; count];
                let source = (data.data as *const u8).add(chunk.offset as usize);
                ptr::copy_nonoverlapping(source, samples.as_mut_ptr().cast::<u8>(), count * 4);
                on_samples(samples, captured_ns);
            }
        }
        pw_stream_queue_buffer(shared.stream, buffer);
    }
}
