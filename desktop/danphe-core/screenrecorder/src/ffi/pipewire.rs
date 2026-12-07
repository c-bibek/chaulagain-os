// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! PipeWire 1.4 (libpipewire-0.3): a capture stream on a thread loop, and
//! the SPA buffer structures it hands over. Their layouts are checked
//! against the headers (see ffi.rs).

#![allow(non_camel_case_types)]

use libc::{c_char, c_int, c_void};

#[repr(C)]
pub struct pw_thread_loop {
    _private: [u8; 0],
}
#[repr(C)]
pub struct pw_loop {
    _private: [u8; 0],
}
#[repr(C)]
pub struct pw_properties {
    _private: [u8; 0],
}
#[repr(C)]
pub struct pw_stream {
    _private: [u8; 0],
}
#[repr(C)]
pub struct spa_pod {
    _private: [u8; 0],
}

/// struct pw_stream_events, version 2; only `process` is set here.
#[repr(C)]
pub struct pw_stream_events {
    pub version: u32,
    pub destroy: Option<unsafe extern "C" fn(data: *mut c_void)>,
    pub state_changed: Option<unsafe extern "C" fn(*mut c_void, c_int, c_int, *const c_char)>,
    pub control_info: Option<unsafe extern "C" fn(*mut c_void, u32, *const c_void)>,
    pub io_changed: Option<unsafe extern "C" fn(*mut c_void, u32, *mut c_void, u32)>,
    pub param_changed: Option<unsafe extern "C" fn(*mut c_void, u32, *const spa_pod)>,
    pub add_buffer: Option<unsafe extern "C" fn(*mut c_void, *mut pw_buffer)>,
    pub remove_buffer: Option<unsafe extern "C" fn(*mut c_void, *mut pw_buffer)>,
    pub process: Option<unsafe extern "C" fn(data: *mut c_void)>,
    pub drained: Option<unsafe extern "C" fn(data: *mut c_void)>,
    pub command: Option<unsafe extern "C" fn(*mut c_void, *const c_void)>,
    pub trigger_done: Option<unsafe extern "C" fn(data: *mut c_void)>,
}

/// struct pw_buffer, up to the SPA buffer.
#[repr(C)]
pub struct pw_buffer {
    pub buffer: *mut spa_buffer,
}

#[repr(C)]
pub struct spa_buffer {
    pub n_metas: u32,
    pub n_datas: u32,
    pub metas: *mut c_void,
    pub datas: *mut spa_data,
}

#[repr(C)]
pub struct spa_data {
    pub kind: u32,
    pub flags: u32,
    pub fd: i64,
    pub mapoffset: u32,
    pub maxsize: u32,
    pub data: *mut c_void,
    pub chunk: *mut spa_chunk,
}

#[repr(C)]
pub struct spa_chunk {
    pub offset: u32,
    pub size: u32,
    pub stride: i32,
    pub flags: i32,
}

pub const PW_VERSION_STREAM_EVENTS: u32 = 2;
pub const PW_DIRECTION_INPUT: c_int = 0;
pub const PW_ID_ANY: u32 = 0xffff_ffff;
pub const PW_STREAM_FLAG_AUTOCONNECT: c_int = 1 << 0;
pub const PW_STREAM_FLAG_MAP_BUFFERS: c_int = 1 << 2;
pub const SPA_PARAM_ENUM_FORMAT: u32 = 3;

pub const PW_KEY_MEDIA_TYPE: &std::ffi::CStr = c"media.type";
pub const PW_KEY_MEDIA_CATEGORY: &std::ffi::CStr = c"media.category";
pub const PW_KEY_MEDIA_ROLE: &std::ffi::CStr = c"media.role";
pub const PW_KEY_APP_NAME: &std::ffi::CStr = c"application.name";
pub const PW_KEY_NODE_NAME: &std::ffi::CStr = c"node.name";
pub const PW_KEY_TARGET_OBJECT: &std::ffi::CStr = c"target.object";

// What spa/param/audio/raw-utils.h's spa_format_audio_raw_build writes; it
// is inline there, so built here the same way, word by word.
const SPA_TYPE_ID: u32 = 3;
const SPA_TYPE_INT: u32 = 4;
const SPA_TYPE_ARRAY: u32 = 13;
const SPA_TYPE_OBJECT: u32 = 15;
const SPA_TYPE_OBJECT_FORMAT: u32 = 0x40003;
const SPA_FORMAT_MEDIA_TYPE: u32 = 1;
const SPA_FORMAT_MEDIA_SUBTYPE: u32 = 2;
const SPA_FORMAT_AUDIO_FORMAT: u32 = 0x10001;
const SPA_FORMAT_AUDIO_RATE: u32 = 0x10003;
const SPA_FORMAT_AUDIO_CHANNELS: u32 = 0x10004;
const SPA_FORMAT_AUDIO_POSITION: u32 = 0x10005;
const SPA_MEDIA_TYPE_AUDIO: u32 = 1;
const SPA_MEDIA_SUBTYPE_RAW: u32 = 1;
pub const SPA_AUDIO_FORMAT_F32: u32 = 0x11b;
pub const SPA_AUDIO_CHANNEL_FL: u32 = 3;
pub const SPA_AUDIO_CHANNEL_FR: u32 = 4;

/// A Format object for raw audio of `format` at `rate` with a channel at
/// each of `positions`, as the POD's 32-bit words (8-byte aligned once
/// stored in a `u64` buffer).
pub fn audio_raw_format(id: u32, format: u32, rate: u32, positions: &[u32]) -> Vec<u32> {
    let mut body = vec![SPA_TYPE_OBJECT_FORMAT, id];
    // A property: key, flags, then its value, padded to eight bytes.
    let id_property = |body: &mut Vec<u32>, key: u32, value: u32| body.extend([key, 0, 4, SPA_TYPE_ID, value, 0]);
    let int_property = |body: &mut Vec<u32>, key: u32, value: u32| body.extend([key, 0, 4, SPA_TYPE_INT, value, 0]);
    id_property(&mut body, SPA_FORMAT_MEDIA_TYPE, SPA_MEDIA_TYPE_AUDIO);
    id_property(&mut body, SPA_FORMAT_MEDIA_SUBTYPE, SPA_MEDIA_SUBTYPE_RAW);
    id_property(&mut body, SPA_FORMAT_AUDIO_FORMAT, format);
    int_property(&mut body, SPA_FORMAT_AUDIO_RATE, rate);
    int_property(&mut body, SPA_FORMAT_AUDIO_CHANNELS, positions.len() as u32);
    // An array of ids: its child's size and type, then the values.
    body.extend([SPA_FORMAT_AUDIO_POSITION, 0, 8 + 4 * positions.len() as u32, SPA_TYPE_ARRAY, 4, SPA_TYPE_ID]);
    body.extend_from_slice(positions);
    if positions.len() % 2 == 1 {
        body.push(0);
    }
    let mut pod = vec![4 * body.len() as u32, SPA_TYPE_OBJECT];
    pod.extend(body);
    pod
}

#[link(name = "pipewire-0.3")]
unsafe extern "C" {
    pub fn pw_init(argc: *mut c_int, argv: *mut *mut *mut c_char);
    pub fn pw_deinit();
    pub fn pw_thread_loop_new(name: *const c_char, properties: *const c_void) -> *mut pw_thread_loop;
    pub fn pw_thread_loop_get_loop(thread_loop: *mut pw_thread_loop) -> *mut pw_loop;
    pub fn pw_thread_loop_lock(thread_loop: *mut pw_thread_loop);
    pub fn pw_thread_loop_unlock(thread_loop: *mut pw_thread_loop);
    pub fn pw_thread_loop_start(thread_loop: *mut pw_thread_loop) -> c_int;
    pub fn pw_thread_loop_stop(thread_loop: *mut pw_thread_loop);
    pub fn pw_thread_loop_destroy(thread_loop: *mut pw_thread_loop);
    pub fn pw_properties_new(key: *const c_char, ...) -> *mut pw_properties;
    pub fn pw_properties_set(properties: *mut pw_properties, key: *const c_char, value: *const c_char) -> c_int;
    pub fn pw_stream_new_simple(
        main_loop: *mut pw_loop,
        name: *const c_char,
        properties: *mut pw_properties,
        events: *const pw_stream_events,
        data: *mut c_void,
    ) -> *mut pw_stream;
    pub fn pw_stream_connect(
        stream: *mut pw_stream,
        direction: c_int,
        target_id: u32,
        flags: c_int,
        params: *mut *const spa_pod,
        param_count: u32,
    ) -> c_int;
    pub fn pw_stream_destroy(stream: *mut pw_stream);
    pub fn pw_stream_dequeue_buffer(stream: *mut pw_stream) -> *mut pw_buffer;
    pub fn pw_stream_queue_buffer(stream: *mut pw_stream, buffer: *mut pw_buffer) -> c_int;
}
