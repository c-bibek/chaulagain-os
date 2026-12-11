// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! PipeWire 1.4 (`libpipewire-0.3`) and SPA C ABI bindings, checked against
//! Debian 13's headers in `tests/headers/audio.c`.

#![allow(non_camel_case_types, non_upper_case_globals, dead_code)]

use std::ffi::CStr;
use std::ptr;

use libc::{c_char, c_int, c_void};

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
pub struct pw_registry {
    _private: [u8; 0],
}
#[repr(C)]
pub struct pw_proxy {
    _private: [u8; 0],
}
#[repr(C)]
pub struct pw_node {
    _private: [u8; 0],
}
#[repr(C)]
pub struct pw_device {
    _private: [u8; 0],
}
#[repr(C)]
pub struct pw_metadata {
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
#[derive(Copy, Clone)]
pub struct spa_list {
    pub next: *mut spa_list,
    pub prev: *mut spa_list,
}

impl Default for spa_list {
    fn default() -> Self {
        spa_list { next: ptr::null_mut(), prev: ptr::null_mut() }
    }
}

#[repr(C)]
#[derive(Copy, Clone)]
pub struct spa_callbacks {
    pub funcs: *const c_void,
    pub data: *mut c_void,
}

impl Default for spa_callbacks {
    fn default() -> Self {
        spa_callbacks { funcs: ptr::null(), data: ptr::null_mut() }
    }
}

#[repr(C)]
#[derive(Copy, Clone)]
pub struct spa_interface {
    pub kind: *const c_char,
    pub version: u32,
    pub cb: spa_callbacks,
}

#[repr(C)]
#[derive(Copy, Clone)]
pub struct spa_hook {
    pub link: spa_list,
    pub cb: spa_callbacks,
    pub removed: Option<unsafe extern "C" fn(hook: *mut spa_hook)>,
    pub priv_: *mut c_void,
}

impl Default for spa_hook {
    fn default() -> Self {
        spa_hook {
            link: spa_list::default(),
            cb: spa_callbacks::default(),
            removed: None,
            priv_: ptr::null_mut(),
        }
    }
}

#[repr(C)]
#[derive(Copy, Clone)]
pub struct spa_dict_item {
    pub key: *const c_char,
    pub value: *const c_char,
}

#[repr(C)]
#[derive(Copy, Clone)]
pub struct spa_dict {
    pub flags: u32,
    pub n_items: u32,
    pub items: *const spa_dict_item,
}

#[repr(C)]
#[derive(Copy, Clone)]
pub struct spa_param_info {
    pub id: u32,
    pub flags: u32,
    pub user: u32,
    pub seq: i32,
    pub padding: [u32; 4],
}

#[repr(C)]
#[derive(Copy, Clone)]
pub struct spa_pod {
    pub size: u32,
    pub kind: u32,
}

#[repr(C)]
pub struct pw_core_info {
    pub id: u32,
    pub cookie: u32,
    pub user_name: *const c_char,
    pub host_name: *const c_char,
    pub version: *const c_char,
    pub name: *const c_char,
    pub change_mask: u64,
    pub props: *mut spa_dict,
}

#[repr(C)]
pub struct pw_node_info {
    pub id: u32,
    pub max_input_ports: u32,
    pub max_output_ports: u32,
    pub change_mask: u64,
    pub n_input_ports: u32,
    pub n_output_ports: u32,
    pub state: c_int,
    pub error: *const c_char,
    pub props: *mut spa_dict,
    pub params: *mut spa_param_info,
    pub n_params: u32,
}

#[repr(C)]
pub struct pw_device_info {
    pub id: u32,
    pub change_mask: u64,
    pub props: *mut spa_dict,
    pub params: *mut spa_param_info,
    pub n_params: u32,
}

#[repr(C)]
pub struct pw_core_events {
    pub version: u32,
    pub info: Option<unsafe extern "C" fn(data: *mut c_void, info: *const pw_core_info)>,
    pub done: Option<unsafe extern "C" fn(data: *mut c_void, id: u32, seq: c_int)>,
    pub ping: Option<unsafe extern "C" fn(data: *mut c_void, id: u32, seq: c_int)>,
    pub error: Option<unsafe extern "C" fn(data: *mut c_void, id: u32, seq: c_int, res: c_int, message: *const c_char)>,
    pub remove_id: Option<unsafe extern "C" fn(data: *mut c_void, id: u32)>,
    pub bound_id: Option<unsafe extern "C" fn(data: *mut c_void, id: u32, global_id: u32)>,
    pub add_mem: Option<unsafe extern "C" fn(data: *mut c_void, id: u32, kind: u32, fd: c_int, flags: u32)>,
    pub remove_mem: Option<unsafe extern "C" fn(data: *mut c_void, id: u32)>,
    pub bound_props: Option<unsafe extern "C" fn(data: *mut c_void, id: u32, global_id: u32, props: *const spa_dict)>,
}

impl Default for pw_core_events {
    fn default() -> Self {
        pw_core_events {
            version: PW_VERSION_CORE_EVENTS,
            info: None,
            done: None,
            ping: None,
            error: None,
            remove_id: None,
            bound_id: None,
            add_mem: None,
            remove_mem: None,
            bound_props: None,
        }
    }
}

#[repr(C)]
pub struct pw_registry_events {
    pub version: u32,
    pub global: Option<
        unsafe extern "C" fn(
            data: *mut c_void,
            id: u32,
            permissions: u32,
            kind: *const c_char,
            version: u32,
            props: *const spa_dict,
        ),
    >,
    pub global_remove: Option<unsafe extern "C" fn(data: *mut c_void, id: u32)>,
}

impl Default for pw_registry_events {
    fn default() -> Self {
        pw_registry_events { version: PW_VERSION_REGISTRY_EVENTS, global: None, global_remove: None }
    }
}

#[repr(C)]
pub struct pw_node_events {
    pub version: u32,
    pub info: Option<unsafe extern "C" fn(data: *mut c_void, info: *const pw_node_info)>,
    pub param: Option<
        unsafe extern "C" fn(data: *mut c_void, seq: c_int, id: u32, index: u32, next: u32, param: *const spa_pod),
    >,
}

impl Default for pw_node_events {
    fn default() -> Self {
        pw_node_events { version: PW_VERSION_NODE_EVENTS, info: None, param: None }
    }
}

#[repr(C)]
pub struct pw_device_events {
    pub version: u32,
    pub info: Option<unsafe extern "C" fn(data: *mut c_void, info: *const pw_device_info)>,
    pub param: Option<
        unsafe extern "C" fn(data: *mut c_void, seq: c_int, id: u32, index: u32, next: u32, param: *const spa_pod),
    >,
}

impl Default for pw_device_events {
    fn default() -> Self {
        pw_device_events { version: PW_VERSION_DEVICE_EVENTS, info: None, param: None }
    }
}

#[repr(C)]
pub struct pw_metadata_events {
    pub version: u32,
    pub property: Option<
        unsafe extern "C" fn(
            data: *mut c_void,
            subject: u32,
            key: *const c_char,
            kind: *const c_char,
            value: *const c_char,
        ) -> c_int,
    >,
}

impl Default for pw_metadata_events {
    fn default() -> Self {
        pw_metadata_events { version: PW_VERSION_METADATA_EVENTS, property: None }
    }
}

#[repr(C)]
pub struct pw_metadata_methods {
    pub version: u32,
    pub add_listener: Option<
        unsafe extern "C" fn(
            object: *mut c_void,
            listener: *mut spa_hook,
            events: *const pw_metadata_events,
            data: *mut c_void,
        ) -> c_int,
    >,
    pub set_property: Option<
        unsafe extern "C" fn(
            object: *mut c_void,
            subject: u32,
            key: *const c_char,
            kind: *const c_char,
            value: *const c_char,
        ) -> c_int,
    >,
    pub clear: Option<unsafe extern "C" fn(object: *mut c_void) -> c_int>,
}

#[repr(C)]
pub struct pw_stream_events {
    pub version: u32,
    pub destroy: Option<unsafe extern "C" fn(data: *mut c_void)>,
    pub state_changed: Option<unsafe extern "C" fn(data: *mut c_void, old: c_int, state: c_int, error: *const c_char)>,
    pub control_info: Option<unsafe extern "C" fn(data: *mut c_void, id: u32, control: *const c_void)>,
    pub io_changed: Option<unsafe extern "C" fn(data: *mut c_void, id: u32, area: *mut c_void, size: u32)>,
    pub param_changed: Option<unsafe extern "C" fn(data: *mut c_void, id: u32, param: *const spa_pod)>,
    pub add_buffer: Option<unsafe extern "C" fn(data: *mut c_void, buffer: *mut pw_buffer)>,
    pub remove_buffer: Option<unsafe extern "C" fn(data: *mut c_void, buffer: *mut pw_buffer)>,
    pub process: Option<unsafe extern "C" fn(data: *mut c_void)>,
    pub drained: Option<unsafe extern "C" fn(data: *mut c_void)>,
    pub command: Option<unsafe extern "C" fn(data: *mut c_void, command: *const c_void)>,
    pub trigger_done: Option<unsafe extern "C" fn(data: *mut c_void)>,
}

impl Default for pw_stream_events {
    fn default() -> Self {
        pw_stream_events {
            version: PW_VERSION_STREAM_EVENTS,
            destroy: None,
            state_changed: None,
            control_info: None,
            io_changed: None,
            param_changed: None,
            add_buffer: None,
            remove_buffer: None,
            process: None,
            drained: None,
            command: None,
            trigger_done: None,
        }
    }
}

#[repr(C)]
pub struct pw_buffer {
    pub buffer: *mut spa_buffer,
    pub user_data: *mut c_void,
    pub size: u64,
    pub requested: u64,
    pub time: u64,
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

pub const PW_ID_CORE: u32 = 0;
pub const PW_ID_ANY: u32 = 0xffff_ffff;
pub const PW_PERM_W: u32 = 0o200;

pub const PW_VERSION_REGISTRY: u32 = 3;
pub const PW_VERSION_NODE: u32 = 3;
pub const PW_VERSION_DEVICE: u32 = 3;
pub const PW_VERSION_METADATA: u32 = 3;

pub const PW_VERSION_CORE_EVENTS: u32 = 1;
pub const PW_VERSION_REGISTRY_EVENTS: u32 = 0;
pub const PW_VERSION_NODE_EVENTS: u32 = 0;
pub const PW_VERSION_DEVICE_EVENTS: u32 = 0;
pub const PW_VERSION_METADATA_EVENTS: u32 = 0;
pub const PW_VERSION_STREAM_EVENTS: u32 = 2;

pub const PW_NODE_CHANGE_MASK_STATE: u64 = 1 << 2;
pub const PW_NODE_CHANGE_MASK_PARAMS: u64 = 1 << 4;
pub const PW_DEVICE_CHANGE_MASK_PARAMS: u64 = 1 << 1;

pub const PW_NODE_STATE_SUSPENDED: c_int = 1;
pub const PW_NODE_STATE_IDLE: c_int = 2;
pub const PW_NODE_STATE_RUNNING: c_int = 3;

pub const PW_DIRECTION_INPUT: c_int = 0;
pub const PW_DIRECTION_OUTPUT: c_int = 1;

pub const PW_STREAM_STATE_STREAMING: c_int = 3;
pub const PW_STREAM_FLAG_AUTOCONNECT: c_int = 1 << 0;
pub const PW_STREAM_FLAG_MAP_BUFFERS: c_int = 1 << 2;

pub const PW_TYPE_INTERFACE_Node: &CStr = c"PipeWire:Interface:Node";
pub const PW_TYPE_INTERFACE_Device: &CStr = c"PipeWire:Interface:Device";
pub const PW_TYPE_INTERFACE_Link: &CStr = c"PipeWire:Interface:Link";
pub const PW_TYPE_INTERFACE_Metadata: &CStr = c"PipeWire:Interface:Metadata";

pub const PW_KEY_APP_NAME: &CStr = c"application.name";
pub const PW_KEY_APP_ID: &CStr = c"application.id";
pub const PW_KEY_NODE_NAME: &CStr = c"node.name";
pub const PW_KEY_MEDIA_TYPE: &CStr = c"media.type";
pub const PW_KEY_MEDIA_CATEGORY: &CStr = c"media.category";
pub const PW_KEY_MEDIA_ROLE: &CStr = c"media.role";
pub const PW_KEY_MEDIA_CLASS: &CStr = c"media.class";
pub const PW_KEY_TARGET_OBJECT: &CStr = c"target.object";
pub const PW_KEY_OBJECT_SERIAL: &CStr = c"object.serial";
pub const PW_KEY_DEVICE_ID: &CStr = c"device.id";
pub const PW_KEY_METADATA_NAME: &CStr = c"metadata.name";
pub const PW_KEY_LINK_INPUT_NODE: &CStr = c"link.input.node";
pub const PW_KEY_LINK_OUTPUT_NODE: &CStr = c"link.output.node";

pub const SPA_PARAM_INFO_READ: u32 = 1 << 1;
pub const SPA_PARAM_INFO_WRITE: u32 = 1 << 2;

pub const SPA_DIRECTION_INPUT: u32 = 0;
pub const SPA_DIRECTION_OUTPUT: u32 = 1;

pub const SPA_AUDIO_MAX_CHANNELS: usize = 64;

pub const SPA_PARAM_PROPS: u32 = 2;
pub const SPA_PARAM_ENUM_FORMAT: u32 = 3;
pub const SPA_PARAM_ENUM_PROFILE: u32 = 8;
pub const SPA_PARAM_PROFILE: u32 = 9;
pub const SPA_PARAM_ENUM_ROUTE: u32 = 12;
pub const SPA_PARAM_ROUTE: u32 = 13;

pub const SPA_PARAM_AVAILABILITY_UNKNOWN: u32 = 0;
pub const SPA_PARAM_AVAILABILITY_NO: u32 = 1;
pub const SPA_PARAM_AVAILABILITY_YES: u32 = 2;

pub const SPA_TYPE_BOOL: u32 = 2;
pub const SPA_TYPE_ID: u32 = 3;
pub const SPA_TYPE_INT: u32 = 4;
pub const SPA_TYPE_FLOAT: u32 = 6;
pub const SPA_TYPE_STRING: u32 = 8;
pub const SPA_TYPE_ARRAY: u32 = 13;
pub const SPA_TYPE_OBJECT: u32 = 15;
pub const SPA_TYPE_POD: u32 = 20;

pub const SPA_TYPE_OBJECT_PROPS: u32 = 0x40002;
pub const SPA_TYPE_OBJECT_FORMAT: u32 = 0x40003;
pub const SPA_TYPE_OBJECT_PARAM_PROFILE: u32 = 0x40007;
pub const SPA_TYPE_OBJECT_PARAM_ROUTE: u32 = 0x40009;

pub const SPA_PROP_VOLUME: u32 = 0x10003;
pub const SPA_PROP_MUTE: u32 = 0x10004;
pub const SPA_PROP_CHANNEL_VOLUMES: u32 = 0x10008;
pub const SPA_PROP_CHANNEL_MAP: u32 = 0x1000b;

pub const SPA_PARAM_PROFILE_INDEX: u32 = 1;
pub const SPA_PARAM_PROFILE_NAME: u32 = 2;
pub const SPA_PARAM_PROFILE_DESCRIPTION: u32 = 3;
pub const SPA_PARAM_PROFILE_PRIORITY: u32 = 4;
pub const SPA_PARAM_PROFILE_AVAILABLE: u32 = 5;
pub const SPA_PARAM_PROFILE_SAVE: u32 = 8;

pub const SPA_PARAM_ROUTE_INDEX: u32 = 1;
pub const SPA_PARAM_ROUTE_DIRECTION: u32 = 2;
pub const SPA_PARAM_ROUTE_DEVICE: u32 = 3;
pub const SPA_PARAM_ROUTE_NAME: u32 = 4;
pub const SPA_PARAM_ROUTE_DESCRIPTION: u32 = 5;
pub const SPA_PARAM_ROUTE_PRIORITY: u32 = 6;
pub const SPA_PARAM_ROUTE_AVAILABLE: u32 = 7;
pub const SPA_PARAM_ROUTE_PROFILES: u32 = 9;
pub const SPA_PARAM_ROUTE_PROPS: u32 = 10;
pub const SPA_PARAM_ROUTE_DEVICES: u32 = 11;
pub const SPA_PARAM_ROUTE_SAVE: u32 = 13;

pub const SPA_FORMAT_MEDIA_TYPE: u32 = 1;
pub const SPA_FORMAT_MEDIA_SUBTYPE: u32 = 2;
pub const SPA_FORMAT_AUDIO_FORMAT: u32 = 0x10001;
pub const SPA_FORMAT_AUDIO_RATE: u32 = 0x10003;
pub const SPA_FORMAT_AUDIO_CHANNELS: u32 = 0x10004;
pub const SPA_FORMAT_AUDIO_POSITION: u32 = 0x10005;

pub const SPA_MEDIA_TYPE_AUDIO: u32 = 1;
pub const SPA_MEDIA_SUBTYPE_RAW: u32 = 1;
pub const SPA_AUDIO_FORMAT_F32: u32 = 0x11b;
pub const SPA_AUDIO_CHANNEL_MONO: u32 = 2;
pub const SPA_AUDIO_CHANNEL_FL: u32 = 3;
pub const SPA_AUDIO_CHANNEL_FR: u32 = 4;

/// `spa_hook_remove`, matching `<spa/utils/hook.h>`.
///
/// # Safety
/// `hook` must be valid and either zero-initialized or registered in a live
/// `spa_hook_list`.
pub unsafe fn spa_hook_remove(hook: *mut spa_hook) {
    unsafe {
        if !(*hook).link.prev.is_null() {
            let prev = (*hook).link.prev;
            let next = (*hook).link.next;
            (*prev).next = next;
            (*next).prev = prev;
            (*hook).link.prev = ptr::null_mut();
            (*hook).link.next = ptr::null_mut();
        }
        if let Some(removed) = (*hook).removed {
            (*hook).removed = None;
            removed(hook);
        }
    }
}

/// `pw_metadata_add_listener`, matching `<pipewire/extensions/metadata.h>`.
///
/// # Safety
/// `metadata` must be a valid `pw_metadata` proxy pointer; `listener` and
/// `events` must outlive the listener registration.
pub unsafe fn pw_metadata_add_listener(
    metadata: *mut pw_metadata,
    listener: *mut spa_hook,
    events: *const pw_metadata_events,
    data: *mut c_void,
) -> c_int {
    unsafe {
        let iface = metadata.cast::<spa_interface>();
        let funcs = (*iface).cb.funcs.cast::<pw_metadata_methods>();
        if let Some(add_listener) = funcs.as_ref().and_then(|m| m.add_listener) {
            add_listener((*iface).cb.data, listener, events, data)
        } else {
            -libc::ENOTSUP
        }
    }
}

/// `pw_metadata_set_property`, matching `<pipewire/extensions/metadata.h>`.
///
/// # Safety
/// `metadata` must be a valid `pw_metadata` proxy pointer and string pointers
/// must be NUL-terminated or null (for `value` when clearing).
pub unsafe fn pw_metadata_set_property(
    metadata: *mut pw_metadata,
    subject: u32,
    key: *const c_char,
    kind: *const c_char,
    value: *const c_char,
) -> c_int {
    unsafe {
        let iface = metadata.cast::<spa_interface>();
        let funcs = (*iface).cb.funcs.cast::<pw_metadata_methods>();
        if let Some(set_property) = funcs.as_ref().and_then(|m| m.set_property) {
            set_property((*iface).cb.data, subject, key, kind, value)
        } else {
            -libc::ENOTSUP
        }
    }
}

#[link(name = "pipewire-0.3")]
unsafe extern "C" {
    pub fn pw_init(argc: *mut c_int, argv: *mut *mut *mut c_char);
    pub fn pw_loop_new(props: *const spa_dict) -> *mut pw_loop;
    pub fn pw_loop_enter(loop_: *mut pw_loop);
    pub fn pw_loop_leave(loop_: *mut pw_loop);
    pub fn pw_loop_destroy(loop_: *mut pw_loop);
    pub fn pw_loop_get_fd(loop_: *mut pw_loop) -> c_int;
    pub fn pw_loop_iterate(loop_: *mut pw_loop, timeout: c_int) -> c_int;

    pub fn pw_context_new(main_loop: *mut pw_loop, props: *mut pw_properties, user_data_size: usize) -> *mut pw_context;
    pub fn pw_context_destroy(context: *mut pw_context);
    pub fn pw_context_connect(
        context: *mut pw_context,
        properties: *mut pw_properties,
        user_data_size: usize,
    ) -> *mut pw_core;

    pub fn pw_properties_new(key: *const c_char, ...) -> *mut pw_properties;
    pub fn pw_properties_set(properties: *mut pw_properties, key: *const c_char, value: *const c_char) -> c_int;
    pub fn pw_properties_free(properties: *mut pw_properties);

    pub fn pw_core_add_listener(
        core: *mut pw_core,
        listener: *mut spa_hook,
        events: *const pw_core_events,
        data: *mut c_void,
    ) -> c_int;
    pub fn pw_core_get_registry(core: *mut pw_core, version: u32, user_data_size: usize) -> *mut pw_registry;
    pub fn pw_core_disconnect(core: *mut pw_core) -> c_int;
    pub fn pw_core_get_context(core: *mut pw_core) -> *mut pw_context;
    pub fn pw_core_create_object(
        core: *mut pw_core,
        factory_name: *const c_char,
        kind: *const c_char,
        version: u32,
        props: *const spa_dict,
        user_data_size: usize,
    ) -> *mut c_void;
    pub fn pw_core_export(
        core: *mut pw_core,
        kind: *const c_char,
        props: *const spa_dict,
        object: *mut c_void,
        user_data_size: usize,
    ) -> *mut pw_proxy;

    pub fn pw_registry_add_listener(
        registry: *mut pw_registry,
        listener: *mut spa_hook,
        events: *const pw_registry_events,
        data: *mut c_void,
    ) -> c_int;
    pub fn pw_registry_bind(
        registry: *mut pw_registry,
        id: u32,
        kind: *const c_char,
        version: u32,
        user_data_size: usize,
    ) -> *mut c_void;

    pub fn pw_proxy_destroy(proxy: *mut pw_proxy);

    pub fn pw_node_add_listener(
        node: *mut pw_node,
        listener: *mut spa_hook,
        events: *const pw_node_events,
        data: *mut c_void,
    ) -> c_int;
    pub fn pw_node_subscribe_params(node: *mut pw_node, ids: *const u32, n_ids: u32) -> c_int;
    pub fn pw_node_set_param(node: *mut pw_node, id: u32, flags: u32, param: *const spa_pod) -> c_int;

    pub fn pw_device_add_listener(
        device: *mut pw_device,
        listener: *mut spa_hook,
        events: *const pw_device_events,
        data: *mut c_void,
    ) -> c_int;
    pub fn pw_device_enum_params(
        device: *mut pw_device,
        seq: c_int,
        id: u32,
        start: u32,
        num: u32,
        filter: *const spa_pod,
    ) -> c_int;
    pub fn pw_device_set_param(device: *mut pw_device, id: u32, flags: u32, param: *const spa_pod) -> c_int;

    pub fn pw_stream_new(core: *mut pw_core, name: *const c_char, props: *mut pw_properties) -> *mut pw_stream;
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
        n_params: u32,
    ) -> c_int;
    pub fn pw_stream_destroy(stream: *mut pw_stream);
    pub fn pw_stream_dequeue_buffer(stream: *mut pw_stream) -> *mut pw_buffer;
    pub fn pw_stream_queue_buffer(stream: *mut pw_stream, buffer: *mut pw_buffer) -> c_int;
}

#[cfg(test)]
mod tests {
    use std::fmt::Write;
    use std::mem::{offset_of, size_of};

    use super::*;
    use crate::audio::spa::{PodBuilder, audio_raw_format};

    #[test]
    fn declarations_match_the_headers() {
        let mut text = String::new();
        macro_rules! s {
            ($name:literal, $ty:ty) => {
                writeln!(text, "sizeof.{} {}", $name, size_of::<$ty>()).unwrap();
            };
        }
        macro_rules! o {
            ($name:literal, $ty:ty, $($field:ident),+) => {
                $(writeln!(text, "{}.{} {}", $name, stringify!($field), offset_of!($ty, $field)).unwrap();)+
            };
        }
        macro_rules! o_named {
            ($name:literal, $ty:ty, $c_field:literal, $field:ident) => {
                writeln!(text, "{}.{} {}", $name, $c_field, offset_of!($ty, $field)).unwrap();
            };
        }
        macro_rules! c {
            ($name:literal, $val:expr) => {
                writeln!(text, "const.{} {}", $name, $val as i64).unwrap();
            };
        }
        macro_rules! k {
            ($name:literal, $val:expr) => {
                writeln!(text, "key.{} {}", $name, $val.to_str().unwrap()).unwrap();
            };
        }

        s!("spa_list", spa_list);
        s!("spa_callbacks", spa_callbacks);
        s!("spa_interface", spa_interface);
        o!("spa_interface", spa_interface, version, cb);
        s!("spa_hook", spa_hook);
        o!("spa_hook", spa_hook, link, cb, removed);
        o_named!("spa_hook", spa_hook, "priv", priv_);
        s!("spa_dict_item", spa_dict_item);
        s!("spa_dict", spa_dict);
        o!("spa_dict", spa_dict, flags, n_items, items);
        s!("spa_param_info", spa_param_info);
        o!("spa_param_info", spa_param_info, id, flags);
        s!("spa_pod", spa_pod);

        s!("pw_core_info", pw_core_info);
        o!("pw_core_info", pw_core_info, id, props);
        s!("pw_node_info", pw_node_info);
        o!("pw_node_info", pw_node_info, change_mask, state, props, params, n_params);
        s!("pw_device_info", pw_device_info);
        o!("pw_device_info", pw_device_info, change_mask, props, params, n_params);

        s!("pw_core_events", pw_core_events);
        o!("pw_core_events", pw_core_events, info, error);
        s!("pw_registry_events", pw_registry_events);
        o!("pw_registry_events", pw_registry_events, global, global_remove);
        s!("pw_node_events", pw_node_events);
        o!("pw_node_events", pw_node_events, info, param);
        s!("pw_device_events", pw_device_events);
        o!("pw_device_events", pw_device_events, info, param);
        s!("pw_metadata_events", pw_metadata_events);
        o!("pw_metadata_events", pw_metadata_events, property);
        s!("pw_metadata_methods", pw_metadata_methods);
        o!("pw_metadata_methods", pw_metadata_methods, add_listener, set_property, clear);
        s!("pw_stream_events", pw_stream_events);
        o!("pw_stream_events", pw_stream_events, state_changed, process);
        s!("pw_buffer", pw_buffer);
        o!("pw_buffer", pw_buffer, buffer, size, requested);
        s!("spa_buffer", spa_buffer);
        o!("spa_buffer", spa_buffer, n_datas, datas);
        s!("spa_data", spa_data);
        o!("spa_data", spa_data, maxsize, data, chunk);
        s!("spa_chunk", spa_chunk);
        o!("spa_chunk", spa_chunk, offset, size, stride);

        c!("PW_ID_CORE", PW_ID_CORE);
        c!("PW_ID_ANY", PW_ID_ANY);
        c!("PW_PERM_W", PW_PERM_W);
        c!("PW_VERSION_REGISTRY", PW_VERSION_REGISTRY);
        c!("PW_VERSION_NODE", PW_VERSION_NODE);
        c!("PW_VERSION_DEVICE", PW_VERSION_DEVICE);
        c!("PW_VERSION_METADATA", PW_VERSION_METADATA);
        c!("PW_VERSION_CORE_EVENTS", PW_VERSION_CORE_EVENTS);
        c!("PW_VERSION_REGISTRY_EVENTS", PW_VERSION_REGISTRY_EVENTS);
        c!("PW_VERSION_NODE_EVENTS", PW_VERSION_NODE_EVENTS);
        c!("PW_VERSION_DEVICE_EVENTS", PW_VERSION_DEVICE_EVENTS);
        c!("PW_VERSION_METADATA_EVENTS", PW_VERSION_METADATA_EVENTS);
        c!("PW_VERSION_STREAM_EVENTS", PW_VERSION_STREAM_EVENTS);
        c!("PW_NODE_CHANGE_MASK_STATE", PW_NODE_CHANGE_MASK_STATE);
        c!("PW_NODE_CHANGE_MASK_PARAMS", PW_NODE_CHANGE_MASK_PARAMS);
        c!("PW_DEVICE_CHANGE_MASK_PARAMS", PW_DEVICE_CHANGE_MASK_PARAMS);
        c!("PW_NODE_STATE_SUSPENDED", PW_NODE_STATE_SUSPENDED);
        c!("PW_NODE_STATE_IDLE", PW_NODE_STATE_IDLE);
        c!("PW_NODE_STATE_RUNNING", PW_NODE_STATE_RUNNING);
        c!("PW_DIRECTION_INPUT", PW_DIRECTION_INPUT);
        c!("PW_DIRECTION_OUTPUT", PW_DIRECTION_OUTPUT);
        c!("PW_STREAM_STATE_STREAMING", PW_STREAM_STATE_STREAMING);
        c!("PW_STREAM_FLAG_AUTOCONNECT", PW_STREAM_FLAG_AUTOCONNECT);
        c!("PW_STREAM_FLAG_MAP_BUFFERS", PW_STREAM_FLAG_MAP_BUFFERS);
        c!("SPA_PARAM_INFO_READ", SPA_PARAM_INFO_READ);
        c!("SPA_PARAM_INFO_WRITE", SPA_PARAM_INFO_WRITE);
        c!("SPA_DIRECTION_INPUT", SPA_DIRECTION_INPUT);
        c!("SPA_DIRECTION_OUTPUT", SPA_DIRECTION_OUTPUT);
        c!("SPA_AUDIO_MAX_CHANNELS", SPA_AUDIO_MAX_CHANNELS);
        c!("SPA_PARAM_Props", SPA_PARAM_PROPS);
        c!("SPA_PARAM_EnumFormat", SPA_PARAM_ENUM_FORMAT);
        c!("SPA_PARAM_EnumProfile", SPA_PARAM_ENUM_PROFILE);
        c!("SPA_PARAM_Profile", SPA_PARAM_PROFILE);
        c!("SPA_PARAM_EnumRoute", SPA_PARAM_ENUM_ROUTE);
        c!("SPA_PARAM_Route", SPA_PARAM_ROUTE);
        c!("SPA_PARAM_AVAILABILITY_unknown", SPA_PARAM_AVAILABILITY_UNKNOWN);
        c!("SPA_PARAM_AVAILABILITY_no", SPA_PARAM_AVAILABILITY_NO);
        c!("SPA_PARAM_AVAILABILITY_yes", SPA_PARAM_AVAILABILITY_YES);
        c!("SPA_TYPE_Bool", SPA_TYPE_BOOL);
        c!("SPA_TYPE_Id", SPA_TYPE_ID);
        c!("SPA_TYPE_Int", SPA_TYPE_INT);
        c!("SPA_TYPE_Float", SPA_TYPE_FLOAT);
        c!("SPA_TYPE_String", SPA_TYPE_STRING);
        c!("SPA_TYPE_Array", SPA_TYPE_ARRAY);
        c!("SPA_TYPE_Object", SPA_TYPE_OBJECT);
        c!("SPA_TYPE_Pod", SPA_TYPE_POD);
        c!("SPA_TYPE_OBJECT_Props", SPA_TYPE_OBJECT_PROPS);
        c!("SPA_TYPE_OBJECT_Format", SPA_TYPE_OBJECT_FORMAT);
        c!("SPA_TYPE_OBJECT_ParamProfile", SPA_TYPE_OBJECT_PARAM_PROFILE);
        c!("SPA_TYPE_OBJECT_ParamRoute", SPA_TYPE_OBJECT_PARAM_ROUTE);
        c!("SPA_PROP_volume", SPA_PROP_VOLUME);
        c!("SPA_PROP_mute", SPA_PROP_MUTE);
        c!("SPA_PROP_channelVolumes", SPA_PROP_CHANNEL_VOLUMES);
        c!("SPA_PROP_channelMap", SPA_PROP_CHANNEL_MAP);
        c!("SPA_PARAM_PROFILE_index", SPA_PARAM_PROFILE_INDEX);
        c!("SPA_PARAM_PROFILE_name", SPA_PARAM_PROFILE_NAME);
        c!("SPA_PARAM_PROFILE_description", SPA_PARAM_PROFILE_DESCRIPTION);
        c!("SPA_PARAM_PROFILE_priority", SPA_PARAM_PROFILE_PRIORITY);
        c!("SPA_PARAM_PROFILE_available", SPA_PARAM_PROFILE_AVAILABLE);
        c!("SPA_PARAM_PROFILE_save", SPA_PARAM_PROFILE_SAVE);
        c!("SPA_PARAM_ROUTE_index", SPA_PARAM_ROUTE_INDEX);
        c!("SPA_PARAM_ROUTE_direction", SPA_PARAM_ROUTE_DIRECTION);
        c!("SPA_PARAM_ROUTE_device", SPA_PARAM_ROUTE_DEVICE);
        c!("SPA_PARAM_ROUTE_name", SPA_PARAM_ROUTE_NAME);
        c!("SPA_PARAM_ROUTE_description", SPA_PARAM_ROUTE_DESCRIPTION);
        c!("SPA_PARAM_ROUTE_priority", SPA_PARAM_ROUTE_PRIORITY);
        c!("SPA_PARAM_ROUTE_available", SPA_PARAM_ROUTE_AVAILABLE);
        c!("SPA_PARAM_ROUTE_profiles", SPA_PARAM_ROUTE_PROFILES);
        c!("SPA_PARAM_ROUTE_props", SPA_PARAM_ROUTE_PROPS);
        c!("SPA_PARAM_ROUTE_devices", SPA_PARAM_ROUTE_DEVICES);
        c!("SPA_PARAM_ROUTE_save", SPA_PARAM_ROUTE_SAVE);
        c!("SPA_AUDIO_FORMAT_F32", SPA_AUDIO_FORMAT_F32);
        c!("SPA_AUDIO_CHANNEL_MONO", SPA_AUDIO_CHANNEL_MONO);
        c!("SPA_AUDIO_CHANNEL_FL", SPA_AUDIO_CHANNEL_FL);
        c!("SPA_AUDIO_CHANNEL_FR", SPA_AUDIO_CHANNEL_FR);

        k!("PW_TYPE_INTERFACE_Node", PW_TYPE_INTERFACE_Node);
        k!("PW_TYPE_INTERFACE_Device", PW_TYPE_INTERFACE_Device);
        k!("PW_TYPE_INTERFACE_Link", PW_TYPE_INTERFACE_Link);
        k!("PW_TYPE_INTERFACE_Metadata", PW_TYPE_INTERFACE_Metadata);
        k!("PW_KEY_APP_NAME", PW_KEY_APP_NAME);
        k!("PW_KEY_APP_ID", PW_KEY_APP_ID);
        k!("PW_KEY_NODE_NAME", PW_KEY_NODE_NAME);
        k!("PW_KEY_MEDIA_TYPE", PW_KEY_MEDIA_TYPE);
        k!("PW_KEY_MEDIA_CATEGORY", PW_KEY_MEDIA_CATEGORY);
        k!("PW_KEY_MEDIA_ROLE", PW_KEY_MEDIA_ROLE);
        k!("PW_KEY_MEDIA_CLASS", PW_KEY_MEDIA_CLASS);
        k!("PW_KEY_TARGET_OBJECT", PW_KEY_TARGET_OBJECT);
        k!("PW_KEY_OBJECT_SERIAL", PW_KEY_OBJECT_SERIAL);
        k!("PW_KEY_DEVICE_ID", PW_KEY_DEVICE_ID);
        k!("PW_KEY_METADATA_NAME", PW_KEY_METADATA_NAME);
        k!("PW_KEY_LINK_INPUT_NODE", PW_KEY_LINK_INPUT_NODE);
        k!("PW_KEY_LINK_OUTPUT_NODE", PW_KEY_LINK_OUTPUT_NODE);

        let mut builder = PodBuilder::new();
        let props_pod = builder.build_object(SPA_TYPE_OBJECT_PROPS, SPA_PARAM_PROPS, |b| {
            b.prop_array_f32(SPA_PROP_CHANNEL_VOLUMES, &[0.125, 1.0]);
            b.prop_bool(SPA_PROP_MUTE, true);
        });
        let props_words: Vec<u32> = props_pod
            .chunks_exact(4)
            .map(|c| u32::from_ne_bytes([c[0], c[1], c[2], c[3]]))
            .collect();
        writeln!(text, "pod.props{}", props_words.iter().map(|w| format!(" {w}")).collect::<String>()).unwrap();

        let format_pod = audio_raw_format(SPA_PARAM_ENUM_FORMAT, SPA_AUDIO_FORMAT_F32, 48000, &[SPA_AUDIO_CHANNEL_MONO]);
        writeln!(text, "pod.format{}", format_pod.iter().map(|w| format!(" {w}")).collect::<String>()).unwrap();

        crate::headers::check("audio", &text, &["libpipewire-0.3", "libspa-0.2"]);
    }
}
