// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! PipeWire 1.4 (libpipewire-0.3): a loop the portal iterates itself, the
//! connection to the daemon, and video source streams with the buffers
//! they hand out. Layouts and constants are checked against the headers
//! (see ffi.rs).

#![allow(non_camel_case_types)]

use std::ffi::CStr;

use libc::{c_char, c_int, c_void};

use super::spa::{spa_buffer, spa_pod};

#[repr(C)]
pub struct pw_loop {
    _private: [u8; 0],
}
#[repr(C)]
pub struct pw_context {
    _private: [u8; 0],
}
#[repr(C)]
pub struct pw_core {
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
pub struct spa_list {
    pub next: *mut spa_list,
    pub prev: *mut spa_list,
}

#[repr(C)]
pub struct spa_callbacks {
    pub funcs: *const c_void,
    pub data: *mut c_void,
}

/// A listener on a PipeWire object. It must stay where it is while
/// registered: the object links it into its list.
#[repr(C)]
pub struct spa_hook {
    pub link: spa_list,
    pub cb: spa_callbacks,
    pub removed: Option<unsafe extern "C" fn(hook: *mut spa_hook)>,
    pub private: *mut c_void,
}

impl spa_hook {
    pub fn new() -> Box<spa_hook> {
        Box::new(spa_hook {
            link: spa_list { next: std::ptr::null_mut(), prev: std::ptr::null_mut() },
            cb: spa_callbacks { funcs: std::ptr::null(), data: std::ptr::null_mut() },
            removed: None,
            private: std::ptr::null_mut(),
        })
    }
}

/// spa/utils/hook.h's spa_hook_remove, which is inline there.
///
/// # Safety
/// `hook` is a listener that was added to a list still alive, or never added.
pub unsafe fn spa_hook_remove(hook: *mut spa_hook) {
    unsafe {
        let link = &mut (*hook).link;
        if !link.prev.is_null() {
            (*link.prev).next = link.next;
            (*link.next).prev = link.prev;
        }
        if let Some(removed) = (*hook).removed {
            removed(hook);
        }
    }
}

/// struct pw_core_events, version 1; only `error` is set here.
#[repr(C)]
pub struct pw_core_events {
    pub version: u32,
    pub info: Option<unsafe extern "C" fn(*mut c_void, *const c_void)>,
    pub done: Option<unsafe extern "C" fn(*mut c_void, u32, c_int)>,
    pub ping: Option<unsafe extern "C" fn(*mut c_void, u32, c_int)>,
    pub error: Option<unsafe extern "C" fn(data: *mut c_void, id: u32, seq: c_int, res: c_int, message: *const c_char)>,
    pub remove_id: Option<unsafe extern "C" fn(*mut c_void, u32)>,
    pub bound_id: Option<unsafe extern "C" fn(*mut c_void, u32, u32)>,
    pub add_mem: Option<unsafe extern "C" fn(*mut c_void, u32, u32, c_int, u32)>,
    pub remove_mem: Option<unsafe extern "C" fn(*mut c_void, u32)>,
    pub bound_props: Option<unsafe extern "C" fn(*mut c_void, u32, u32, *const c_void)>,
}

/// struct pw_stream_events, version 2.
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

/// struct pw_buffer, up to the user data.
#[repr(C)]
pub struct pw_buffer {
    pub buffer: *mut spa_buffer,
    pub user_data: *mut c_void,
}

pub const PW_VERSION_CORE_EVENTS: u32 = 1;
pub const PW_VERSION_STREAM_EVENTS: u32 = 2;
pub const PW_DIRECTION_OUTPUT: c_int = 1;
pub const PW_ID_ANY: u32 = 0xffff_ffff;
pub const PW_ID_CORE: u32 = 0;
pub const PW_STREAM_FLAG_DRIVER: c_int = 1 << 3;
pub const PW_STREAM_FLAG_ALLOC_BUFFERS: c_int = 1 << 8;
pub const PW_STREAM_STATE_ERROR: c_int = -1;
pub const PW_STREAM_STATE_UNCONNECTED: c_int = 0;
pub const PW_STREAM_STATE_CONNECTING: c_int = 1;
pub const PW_STREAM_STATE_PAUSED: c_int = 2;
pub const PW_STREAM_STATE_STREAMING: c_int = 3;

pub const PW_KEY_MEDIA_CLASS: &CStr = c"media.class";
pub const PW_KEY_MEDIA_ROLE: &CStr = c"media.role";
pub const PW_KEY_NODE_NAME: &CStr = c"node.name";
pub const PW_KEY_NODE_DESCRIPTION: &CStr = c"node.description";

#[link(name = "pipewire-0.3")]
unsafe extern "C" {
    pub fn pw_init(argc: *mut c_int, argv: *mut *mut *mut c_char);
    pub fn pw_deinit();
    pub fn pw_loop_new(properties: *const c_void) -> *mut pw_loop;
    pub fn pw_loop_destroy(main_loop: *mut pw_loop);
    pub fn pw_loop_get_fd(main_loop: *mut pw_loop) -> c_int;
    pub fn pw_loop_enter(main_loop: *mut pw_loop);
    pub fn pw_loop_leave(main_loop: *mut pw_loop);
    pub fn pw_loop_iterate(main_loop: *mut pw_loop, timeout: c_int) -> c_int;
    pub fn pw_context_new(
        main_loop: *mut pw_loop,
        properties: *mut pw_properties,
        user_data_size: usize,
    ) -> *mut pw_context;
    pub fn pw_context_destroy(context: *mut pw_context);
    pub fn pw_context_connect(
        context: *mut pw_context,
        properties: *mut pw_properties,
        user_data_size: usize,
    ) -> *mut pw_core;
    pub fn pw_core_disconnect(core: *mut pw_core) -> c_int;
    pub fn pw_core_add_listener(
        core: *mut pw_core,
        listener: *mut spa_hook,
        events: *const pw_core_events,
        data: *mut c_void,
    ) -> c_int;
    pub fn pw_properties_new(key: *const c_char, ...) -> *mut pw_properties;
    pub fn pw_stream_new(core: *mut pw_core, name: *const c_char, properties: *mut pw_properties) -> *mut pw_stream;
    pub fn pw_stream_add_listener(
        stream: *mut pw_stream,
        listener: *mut spa_hook,
        events: *const pw_stream_events,
        data: *mut c_void,
    );
    pub fn pw_stream_connect(
        stream: *mut pw_stream,
        direction: c_int,
        target_id: u32,
        flags: c_int,
        params: *mut *const spa_pod,
        param_count: u32,
    ) -> c_int;
    pub fn pw_stream_disconnect(stream: *mut pw_stream) -> c_int;
    pub fn pw_stream_destroy(stream: *mut pw_stream);
    pub fn pw_stream_update_params(stream: *mut pw_stream, params: *mut *const spa_pod, param_count: u32) -> c_int;
    pub fn pw_stream_get_node_id(stream: *mut pw_stream) -> u32;
    pub fn pw_stream_dequeue_buffer(stream: *mut pw_stream) -> *mut pw_buffer;
    pub fn pw_stream_queue_buffer(stream: *mut pw_stream, buffer: *mut pw_buffer) -> c_int;
    pub fn pw_stream_return_buffer(stream: *mut pw_stream, buffer: *mut pw_buffer) -> c_int;
    pub fn pw_stream_trigger_process(stream: *mut pw_stream) -> c_int;
}
