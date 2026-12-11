// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The peak level of a sink or source, read through a capture stream of its
//! own while a target is set.

use std::cell::{Cell, RefCell};
use std::ffi::CString;
use std::ptr;
use std::rc::{Rc, Weak};

use danphe_base::{Signal, Subscription};
use libc::{c_char, c_int, c_void};

use super::audio_object::{AudioObject, Kind};
use super::backend::Backend;
use super::pipewire::*;
use super::spa::audio_raw_format;

pub struct VolumeMonitor {
    backend: Rc<Backend>,
    target: RefCell<Weak<AudioObject>>,
    stream: Cell<*mut pw_stream>,
    listener: RefCell<spa_hook>,
    volume: Cell<f64>,
    available: Cell<bool>,
    _subscriptions: RefCell<Vec<Subscription>>,

    pub target_changed: Signal<()>,
    pub volume_changed: Signal<()>,
    pub available_changed: Signal<()>,
}

unsafe extern "C" fn on_stream_state_changed(
    data: *mut c_void,
    _old: c_int,
    state: c_int,
    _error: *const c_char,
) {
    let monitor = unsafe { &*data.cast::<VolumeMonitor>() };
    let available = state == PW_STREAM_STATE_STREAMING;
    monitor.update_available(available);
    if !available {
        monitor.update_volume(0.0);
    }
}

unsafe extern "C" fn on_stream_process(data: *mut c_void) {
    let monitor = unsafe { &*data.cast::<VolumeMonitor>() };
    monitor.process();
}

static STREAM_EVENTS: pw_stream_events = pw_stream_events {
    version: PW_VERSION_STREAM_EVENTS,
    destroy: None,
    state_changed: Some(on_stream_state_changed),
    control_info: None,
    io_changed: None,
    param_changed: None,
    add_buffer: None,
    remove_buffer: None,
    process: Some(on_stream_process),
    drained: None,
    command: None,
    trigger_done: None,
};

impl VolumeMonitor {
    pub fn new(backend: Rc<Backend>) -> Rc<VolumeMonitor> {
        let monitor = Rc::new(VolumeMonitor {
            backend: backend.clone(),
            target: RefCell::new(Weak::new()),
            stream: Cell::new(ptr::null_mut()),
            listener: RefCell::new(spa_hook::default()),
            volume: Cell::new(0.0),
            available: Cell::new(false),
            _subscriptions: RefCell::new(Vec::new()),
            target_changed: Signal::new(),
            volume_changed: Signal::new(),
            available_changed: Signal::new(),
        });

        let weak = Rc::downgrade(&monitor);
        let disconnecting = backend.disconnecting.connect(move |_| {
            if let Some(m) = weak.upgrade() {
                m.set_target(None);
            }
        });
        let weak = Rc::downgrade(&monitor);
        let removed = backend.object_removed.connect(move |object| {
            if let Some(m) = weak.upgrade() {
                if m.target().is_some_and(|t| Rc::ptr_eq(&t, object)) {
                    m.set_target(None);
                }
            }
        });
        *monitor._subscriptions.borrow_mut() = vec![disconnecting, removed];
        monitor
    }

    pub fn target(&self) -> Option<Rc<AudioObject>> {
        self.target.borrow().upgrade()
    }

    pub fn set_target(&self, target: Option<Rc<AudioObject>>) {
        let same = match (self.target(), &target) {
            (Some(a), Some(b)) => Rc::ptr_eq(&a, b),
            (None, None) => true,
            _ => false,
        };
        if same {
            return;
        }
        self.stop();
        *self.target.borrow_mut() = target.as_ref().map(Rc::downgrade).unwrap_or_default();
        self.target_changed.emit(&());

        let Some(target) = target else { return };
        if !self.backend.is_connected()
            || !self.backend.object(target.index()).is_some_and(|o| Rc::ptr_eq(&o, &target))
            || target.kind() == Kind::Card
        {
            return;
        }
        let serial = target.property(PW_KEY_OBJECT_SERIAL.to_str().unwrap());
        if serial.is_empty() {
            return;
        }
        let Ok(serial_c) = CString::new(serial) else { return };
        let sink = target.kind() == Kind::Sink;
        let sink_flag = if sink { c"true" } else { c"false" };

        let properties = unsafe { pw_properties_new(ptr::null()) };
        if properties.is_null() {
            return;
        }
        unsafe {
            pw_properties_set(properties, PW_KEY_MEDIA_TYPE.as_ptr(), c"Audio".as_ptr());
            pw_properties_set(properties, PW_KEY_MEDIA_CATEGORY.as_ptr(), c"Capture".as_ptr());
            pw_properties_set(properties, PW_KEY_NODE_NAME.as_ptr(), c"danphe.internal.monitor".as_ptr());
            pw_properties_set(properties, PW_KEY_MEDIA_ROLE.as_ptr(), c"DSP".as_ptr());
            pw_properties_set(properties, PW_KEY_TARGET_OBJECT.as_ptr(), serial_c.as_ptr());
            pw_properties_set(properties, c"stream.capture.sink".as_ptr(), sink_flag.as_ptr());
            pw_properties_set(properties, c"node.passive".as_ptr(), sink_flag.as_ptr());
            pw_properties_set(properties, c"node.dont-fallback".as_ptr(), c"true".as_ptr());
            pw_properties_set(properties, c"node.linger".as_ptr(), c"true".as_ptr());
        }

        let stream = unsafe { pw_stream_new(self.backend.core(), c"Danphe volume monitor".as_ptr(), properties) };
        if stream.is_null() {
            return;
        }
        self.stream.set(stream);
        let self_ptr = ptr::from_ref(self).cast::<c_void>().cast_mut();
        unsafe {
            pw_stream_add_listener(stream, &mut *self.listener.borrow_mut(), &STREAM_EVENTS, self_ptr);
        }

        let words = audio_raw_format(SPA_PARAM_ENUM_FORMAT, SPA_AUDIO_FORMAT_F32, 48000, &[SPA_AUDIO_CHANNEL_MONO]);
        let aligned: Vec<u64> = words
            .chunks(2)
            .map(|c| {
                let lo = c[0] as u64;
                let hi = *c.get(1).unwrap_or(&0) as u64;
                #[cfg(target_endian = "little")]
                {
                    lo | (hi << 32)
                }
                #[cfg(target_endian = "big")]
                {
                    (lo << 32) | hi
                }
            })
            .collect();
        let mut params = [aligned.as_ptr().cast::<spa_pod>()];
        let res = unsafe {
            pw_stream_connect(
                stream,
                PW_DIRECTION_INPUT,
                PW_ID_ANY,
                PW_STREAM_FLAG_AUTOCONNECT | PW_STREAM_FLAG_MAP_BUFFERS,
                params.as_mut_ptr(),
                1,
            )
        };
        if res < 0 {
            self.stop();
        }
    }

    /// 0 to 1, falling at 30 dB/s.
    pub fn volume(&self) -> f64 {
        self.volume.get()
    }

    pub fn is_available(&self) -> bool {
        self.available.get()
    }

    fn process(&self) {
        let stream = self.stream.get();
        if stream.is_null() {
            return;
        }
        let mut peak = 0.0f64;
        let mut frames = 0u32;
        loop {
            let buffer = unsafe { pw_stream_dequeue_buffer(stream) };
            if buffer.is_null() {
                break;
            }
            unsafe {
                let spa_buf = (*buffer).buffer;
                if !spa_buf.is_null() && (*spa_buf).n_datas > 0 && !(*spa_buf).datas.is_null() {
                    let data = &*(*spa_buf).datas;
                    if !data.data.is_null() && !data.chunk.is_null() && (*data.chunk).offset <= data.maxsize {
                        let size = (*data.chunk).size.min(data.maxsize - (*data.chunk).offset) as usize;
                        let samples = std::slice::from_raw_parts(
                            data.data.cast::<u8>().add((*data.chunk).offset as usize),
                            size,
                        );
                        frames += (size / size_of::<f32>()) as u32;
                        for chunk in samples.chunks_exact(4) {
                            let val = f32::from_ne_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
                            if val.is_finite() {
                                peak = peak.max((val.abs()) as f64);
                            }
                        }
                    }
                }
                pw_stream_queue_buffer(stream, buffer);
            }
        }
        if frames == 0 {
            return;
        }
        // Rise at once but fall at 30 dB/s, as a level meter does; raw
        // per-buffer peaks jump by tens of dB and make the meter flicker.
        let fall = 10.0f64.powf(-30.0 / 20.0 * frames as f64 / 48000.0);
        self.update_volume(peak.max(self.volume.get() * fall).clamp(0.0, 1.0));
    }

    fn update_volume(&self, volume: f64) {
        if self.volume.get() != volume {
            self.volume.set(volume);
            self.volume_changed.emit(&());
        }
    }

    fn update_available(&self, available: bool) {
        if self.available.get() != available {
            self.available.set(available);
            self.available_changed.emit(&());
        }
    }

    fn stop(&self) {
        let stream = self.stream.replace(ptr::null_mut());
        if !stream.is_null() {
            unsafe {
                spa_hook_remove(&mut *self.listener.borrow_mut());
                pw_stream_destroy(stream);
            }
        }
        self.update_available(false);
        self.update_volume(0.0);
    }
}

impl Drop for VolumeMonitor {
    fn drop(&mut self) {
        self.stop();
    }
}
