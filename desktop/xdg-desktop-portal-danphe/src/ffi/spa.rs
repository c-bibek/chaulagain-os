// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! SPA, PipeWire's plain-data layer, which is all inline C in its headers:
//! the buffer structures a stream hands out, and PODs, the typed values
//! parameters are made of. The builder writes PODs byte for byte as
//! spa/pod/builder.h does, and the reader takes them apart as
//! spa/pod/parser.h does; tests/headers.c checks both against the C.

#![allow(non_camel_case_types)]

use libc::c_void;

/// A POD's header: the size of its body and its type.
#[repr(C)]
pub struct spa_pod {
    pub size: u32,
    pub kind: u32,
}

#[repr(C)]
pub struct spa_buffer {
    pub n_metas: u32,
    pub n_datas: u32,
    pub metas: *mut spa_meta,
    pub datas: *mut spa_data,
}

#[repr(C)]
pub struct spa_meta {
    pub kind: u32,
    pub size: u32,
    pub data: *mut c_void,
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

#[repr(C)]
pub struct spa_meta_header {
    pub flags: u32,
    pub offset: u32,
    pub pts: i64,
    pub dts_offset: i64,
    pub seq: u64,
}

#[repr(C)]
pub struct spa_meta_videotransform {
    pub transform: u32,
}

#[repr(C)]
pub struct spa_point {
    pub x: i32,
    pub y: i32,
}

#[repr(C)]
pub struct spa_rectangle {
    pub width: u32,
    pub height: u32,
}

#[repr(C)]
pub struct spa_region {
    pub position: spa_point,
    pub size: spa_rectangle,
}

#[repr(C)]
pub struct spa_meta_region {
    pub region: spa_region,
}

pub const SPA_ID_INVALID: u32 = 0xffff_ffff;

pub const SPA_TYPE_NONE: u32 = 1;
pub const SPA_TYPE_ID: u32 = 3;
pub const SPA_TYPE_INT: u32 = 4;
pub const SPA_TYPE_LONG: u32 = 5;
pub const SPA_TYPE_RECTANGLE: u32 = 10;
pub const SPA_TYPE_FRACTION: u32 = 11;
pub const SPA_TYPE_OBJECT: u32 = 15;
pub const SPA_TYPE_CHOICE: u32 = 19;
pub const SPA_TYPE_OBJECT_FORMAT: u32 = 0x40003;
pub const SPA_TYPE_OBJECT_PARAM_BUFFERS: u32 = 0x40004;
pub const SPA_TYPE_OBJECT_PARAM_META: u32 = 0x40005;

pub const SPA_PARAM_ENUM_FORMAT: u32 = 3;
pub const SPA_PARAM_FORMAT: u32 = 4;
pub const SPA_PARAM_BUFFERS: u32 = 5;
pub const SPA_PARAM_META: u32 = 6;

pub const SPA_FORMAT_MEDIA_TYPE: u32 = 1;
pub const SPA_FORMAT_MEDIA_SUBTYPE: u32 = 2;
pub const SPA_FORMAT_VIDEO_FORMAT: u32 = 0x20001;
pub const SPA_FORMAT_VIDEO_MODIFIER: u32 = 0x20002;
pub const SPA_FORMAT_VIDEO_SIZE: u32 = 0x20003;
pub const SPA_FORMAT_VIDEO_FRAMERATE: u32 = 0x20004;
pub const SPA_FORMAT_VIDEO_MAX_FRAMERATE: u32 = 0x20005;
pub const SPA_MEDIA_TYPE_VIDEO: u32 = 2;
pub const SPA_MEDIA_SUBTYPE_RAW: u32 = 1;
pub const SPA_VIDEO_FORMAT_UNKNOWN: u32 = 0;
pub const SPA_VIDEO_FORMAT_BGRX: u32 = 8;
pub const SPA_VIDEO_FORMAT_BGRA: u32 = 12;

pub const SPA_POD_PROP_FLAG_MANDATORY: u32 = 1 << 3;
pub const SPA_POD_PROP_FLAG_DONT_FIXATE: u32 = 1 << 4;
pub const SPA_CHOICE_NONE: u32 = 0;
pub const SPA_CHOICE_RANGE: u32 = 1;
pub const SPA_CHOICE_ENUM: u32 = 3;
pub const SPA_CHOICE_FLAGS: u32 = 4;

pub const SPA_PARAM_BUFFERS_BUFFERS: u32 = 1;
pub const SPA_PARAM_BUFFERS_BLOCKS: u32 = 2;
pub const SPA_PARAM_BUFFERS_SIZE: u32 = 3;
pub const SPA_PARAM_BUFFERS_STRIDE: u32 = 4;
pub const SPA_PARAM_BUFFERS_ALIGN: u32 = 5;
pub const SPA_PARAM_BUFFERS_DATA_TYPE: u32 = 6;
pub const SPA_PARAM_META_TYPE: u32 = 1;
pub const SPA_PARAM_META_SIZE: u32 = 2;

pub const SPA_META_HEADER: u32 = 1;
pub const SPA_META_VIDEO_DAMAGE: u32 = 3;
pub const SPA_META_VIDEO_TRANSFORM: u32 = 8;

pub const SPA_DATA_MEMFD: u32 = 2;
pub const SPA_DATA_DMABUF: u32 = 3;
pub const SPA_DATA_FLAG_READABLE: u32 = 1 << 0;
pub const SPA_DATA_FLAG_MAPPABLE: u32 = 1 << 3;
pub const SPA_DATA_FLAG_READWRITE: u32 = 3;
pub const SPA_CHUNK_FLAG_NONE: i32 = 0;

/// spa_buffer_find_meta: the buffer's metadata of a type.
///
/// # Safety
/// `buffer` is a buffer PipeWire handed out, alive.
pub unsafe fn find_meta(buffer: *const spa_buffer, kind: u32) -> *mut spa_meta {
    unsafe {
        for index in 0..(*buffer).n_metas as usize {
            let meta = (*buffer).metas.add(index);
            if (*meta).kind == kind {
                return meta;
            }
        }
    }
    std::ptr::null_mut()
}

/// spa_buffer_find_meta_data: its data, when it holds at least `size` bytes.
///
/// # Safety
/// As [`find_meta`].
pub unsafe fn find_meta_data(buffer: *const spa_buffer, kind: u32, size: usize) -> *mut c_void {
    unsafe {
        let meta = find_meta(buffer, kind);
        if !meta.is_null() && (*meta).size as usize >= size { (*meta).data } else { std::ptr::null_mut() }
    }
}

// spa_pod_builder's state flags.
const BUILDER_BODY: u32 = 1 << 0;
const BUILDER_FIRST: u32 = 1 << 1;

struct Frame {
    offset: usize,
    size: u32,
    kind: u32,
    flags: u32,
}

/// spa_pod_builder over memory of its own, which grows as needed. Several
/// PODs may be built one after another; each pop() of an outermost frame
/// gives where that POD starts.
#[derive(Default)]
pub struct PodBuilder {
    data: Vec<u8>,
    frames: Vec<Frame>,
    flags: u32,
}

fn header(size: u32, kind: u32) -> [u8; 8] {
    let mut bytes = [0; 8];
    bytes[..4].copy_from_slice(&size.to_ne_bytes());
    bytes[4..].copy_from_slice(&kind.to_ne_bytes());
    bytes
}

impl PodBuilder {
    pub fn new() -> PodBuilder {
        PodBuilder::default()
    }

    fn raw(&mut self, bytes: &[u8]) {
        self.data.extend_from_slice(bytes);
        for frame in &mut self.frames {
            frame.size += bytes.len() as u32;
        }
    }

    fn pad(&mut self, size: usize) {
        let padding = size.div_ceil(8) * 8 - size;
        if padding > 0 {
            self.raw(&[0; 8][..padding]);
        }
    }

    // A value: whole, padded to eight bytes, or in a choice only its body
    // after the first, which brings its header along as the choice's.
    fn primitive(&mut self, kind: u32, body: &[u8]) {
        let size;
        if self.flags == BUILDER_BODY {
            self.raw(body);
            size = body.len();
        } else {
            let mut whole = header(body.len() as u32, kind).to_vec();
            whole.extend_from_slice(body);
            self.raw(&whole);
            size = whole.len();
            self.flags &= !BUILDER_FIRST;
        }
        if self.flags != BUILDER_BODY {
            self.pad(size);
        }
    }

    pub fn id(&mut self, value: u32) {
        self.primitive(SPA_TYPE_ID, &value.to_ne_bytes());
    }

    pub fn int(&mut self, value: i32) {
        self.primitive(SPA_TYPE_INT, &value.to_ne_bytes());
    }

    pub fn long(&mut self, value: i64) {
        self.primitive(SPA_TYPE_LONG, &value.to_ne_bytes());
    }

    pub fn rectangle(&mut self, width: u32, height: u32) {
        let mut body = width.to_ne_bytes().to_vec();
        body.extend_from_slice(&height.to_ne_bytes());
        self.primitive(SPA_TYPE_RECTANGLE, &body);
    }

    pub fn fraction(&mut self, num: u32, denom: u32) {
        let mut body = num.to_ne_bytes().to_vec();
        body.extend_from_slice(&denom.to_ne_bytes());
        self.primitive(SPA_TYPE_FRACTION, &body);
    }

    fn push(&mut self, offset: usize, size: u32, kind: u32) {
        self.frames.push(Frame { offset, size, kind, flags: self.flags });
        if kind == SPA_TYPE_CHOICE {
            self.flags = BUILDER_FIRST | BUILDER_BODY;
        }
    }

    pub fn push_object(&mut self, kind: u32, id: u32) {
        let offset = self.data.len();
        let mut bytes = header(8, SPA_TYPE_OBJECT).to_vec();
        bytes.extend_from_slice(&kind.to_ne_bytes());
        bytes.extend_from_slice(&id.to_ne_bytes());
        self.raw(&bytes);
        self.push(offset, 8, SPA_TYPE_OBJECT);
    }

    pub fn push_choice(&mut self, kind: u32, flags: u32) {
        let offset = self.data.len();
        let mut bytes = header(8, SPA_TYPE_CHOICE).to_vec();
        bytes.extend_from_slice(&kind.to_ne_bytes());
        bytes.extend_from_slice(&flags.to_ne_bytes());
        self.raw(&bytes);
        self.push(offset, 8, SPA_TYPE_CHOICE);
    }

    pub fn prop(&mut self, key: u32, flags: u32) {
        let mut bytes = key.to_ne_bytes().to_vec();
        bytes.extend_from_slice(&flags.to_ne_bytes());
        self.raw(&bytes);
    }

    /// Closes the innermost frame; where its POD starts.
    pub fn pop(&mut self) -> usize {
        if self.flags & BUILDER_FIRST != 0 {
            self.raw(&header(0, SPA_TYPE_NONE));
        }
        let frame = self.frames.pop().expect("a frame to pop");
        self.data[frame.offset..frame.offset + 8].copy_from_slice(&header(frame.size, frame.kind));
        self.flags = frame.flags;
        self.pad(self.data.len());
        frame.offset
    }

    // spa_pod_builder_add's forms used here: a property, then its value.
    pub fn add_id(&mut self, key: u32, value: u32) {
        self.prop(key, 0);
        self.id(value);
    }

    pub fn add_int(&mut self, key: u32, value: i32) {
        self.prop(key, 0);
        self.int(value);
    }

    pub fn add_rectangle(&mut self, key: u32, width: u32, height: u32) {
        self.prop(key, 0);
        self.rectangle(width, height);
    }

    pub fn add_fraction(&mut self, key: u32, num: u32, denom: u32) {
        self.prop(key, 0);
        self.fraction(num, denom);
    }

    /// SPA_POD_CHOICE_ENUM_Id and the like: a choice of `kind` over `values`.
    pub fn add_choice_ids(&mut self, key: u32, kind: u32, values: &[u32]) {
        self.prop(key, 0);
        self.push_choice(kind, 0);
        for &value in values {
            self.id(value);
        }
        self.pop();
    }

    pub fn add_choice_ints(&mut self, key: u32, kind: u32, values: &[i32]) {
        self.prop(key, 0);
        self.push_choice(kind, 0);
        for &value in values {
            self.int(value);
        }
        self.pop();
    }

    pub fn add_choice_fractions(&mut self, key: u32, kind: u32, values: &[(u32, u32)]) {
        self.prop(key, 0);
        self.push_choice(kind, 0);
        for &(num, denom) in values {
            self.fraction(num, denom);
        }
        self.pop();
    }

    /// The POD starting at `offset`, as pop() gave it.
    pub fn pod(&self, offset: usize) -> &[u8] {
        let size = u32::from_ne_bytes(self.data[offset..offset + 4].try_into().unwrap()) as usize;
        &self.data[offset..offset + 8 + size]
    }

    pub fn data(&self) -> &[u8] {
        &self.data
    }
}

fn word(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_ne_bytes(bytes.get(at..at + 4)?.try_into().ok()?))
}

fn long_at(bytes: &[u8], at: usize) -> Option<i64> {
    Some(i64::from_ne_bytes(bytes.get(at..at + 8)?.try_into().ok()?))
}

/// The POD a pointer from PipeWire points at, header and body.
///
/// # Safety
/// `pod` points at a whole POD that stays valid for the lifetime given.
pub unsafe fn pod_bytes<'a>(pod: *const spa_pod) -> &'a [u8] {
    unsafe { std::slice::from_raw_parts(pod.cast::<u8>(), 8 + (*pod).size as usize) }
}

/// A POD's size and type, and its body as far as it is there.
pub fn pod_parts(pod: &[u8]) -> Option<(u32, u32, &[u8])> {
    let size = word(pod, 0)?;
    let kind = word(pod, 4)?;
    let body = pod.get(8..(8 + size as usize).min(pod.len()))?;
    Some((size, kind, body))
}

/// A property of an object: its key, flags and value POD.
pub struct Prop<'a> {
    // Where it starts in the object's body.
    at: usize,
    pub key: u32,
    pub flags: u32,
    pub value: &'a [u8],
}

fn is_object(pod: &[u8]) -> bool {
    pod_parts(pod).is_some_and(|(size, kind, _)| kind == SPA_TYPE_OBJECT && size >= 8)
}

// spa_pod_prop_is_inside: the property's header in the body, and its value
// in what remains.
fn prop_at(body: &[u8], size: usize, at: usize) -> Option<Prop<'_>> {
    if at + 16 > size || at + 16 > body.len() {
        return None;
    }
    let value_size = word(body, at + 8)? as usize;
    if size - (at + 16) < value_size {
        return None;
    }
    Some(Prop { at, key: word(body, at)?, flags: word(body, at + 4)?, value: body.get(at + 8..at + 16 + value_size)? })
}

// spa_pod_prop_next: past the value, rounded up to eight bytes.
fn next_prop(prop: &Prop) -> usize {
    prop.at + (16 + prop.value.len() - 8).div_ceil(8) * 8
}

/// spa_pod_object_find_prop: the property `key` at or after the one after
/// `start`, else from the first on; None when there is none.
pub fn find_prop<'a>(pod: &'a [u8], start: Option<&Prop>, key: u32) -> Option<Prop<'a>> {
    if !is_object(pod) {
        return None;
    }
    let (size, _, body) = pod_parts(pod)?;
    let size = size as usize;
    let first = 8;
    let begin = start.map_or(first, next_prop);
    let mut at = begin;
    while let Some(prop) = prop_at(body, size, at) {
        if prop.key == key {
            return Some(prop);
        }
        at = next_prop(&prop);
    }
    let mut at = first;
    while at != begin {
        let prop = prop_at(body, size, at)?;
        if prop.key == key {
            return Some(prop);
        }
        at = next_prop(&prop);
    }
    None
}

/// spa_pod_parser_can_collect for a value: the value itself, or the one
/// value of a choice of none; None for any other choice.
fn collectable(value: &[u8], kind: u32, minimum: u32) -> Option<&[u8]> {
    let (size, mut found, mut body) = pod_parts(value)?;
    let mut size = size;
    if found == SPA_TYPE_CHOICE {
        if size < 16 || word(body, 0)? != SPA_CHOICE_NONE {
            return None;
        }
        let child = body.get(8..)?;
        (size, found, body) = pod_parts(child)?;
    }
    (found == kind && size >= minimum).then_some(body)
}

/// struct spa_video_info_raw, the part the streams read.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct VideoInfoRaw {
    pub format: u32,
    pub modifier: u64,
    pub size: (u32, u32),
    pub framerate: (u32, u32),
    pub max_framerate: (u32, u32),
}

/// spa_format_video_raw_parse: what a Format object holds, each value left
/// as it was where the object has none it can read; negative when the POD
/// is not a Format object.
pub fn format_video_raw_parse(pod: &[u8], info: &mut VideoInfoRaw) -> i32 {
    if !is_object(pod) {
        return -libc::EINVAL;
    }
    if word(pod, 8) != Some(SPA_TYPE_OBJECT_FORMAT) {
        return -libc::EPROTO;
    }
    let pair = |body: &[u8]| (word(body, 0).unwrap_or(0), word(body, 4).unwrap_or(0));
    let mut count = 0;
    let mut previous: Option<Prop> = None;
    for key in [
        SPA_FORMAT_VIDEO_FORMAT,
        SPA_FORMAT_VIDEO_MODIFIER,
        SPA_FORMAT_VIDEO_SIZE,
        SPA_FORMAT_VIDEO_FRAMERATE,
        SPA_FORMAT_VIDEO_MAX_FRAMERATE,
    ] {
        let prop = find_prop(pod, previous.as_ref(), key);
        if let Some(found) = &prop {
            let read = match key {
                SPA_FORMAT_VIDEO_FORMAT => {
                    collectable(found.value, SPA_TYPE_ID, 4).map(|body| info.format = word(body, 0).unwrap_or(0))
                }
                SPA_FORMAT_VIDEO_MODIFIER => collectable(found.value, SPA_TYPE_LONG, 8)
                    .map(|body| info.modifier = long_at(body, 0).unwrap_or(0) as u64),
                SPA_FORMAT_VIDEO_SIZE => {
                    collectable(found.value, SPA_TYPE_RECTANGLE, 8).map(|body| info.size = pair(body))
                }
                SPA_FORMAT_VIDEO_FRAMERATE => {
                    collectable(found.value, SPA_TYPE_FRACTION, 8).map(|body| info.framerate = pair(body))
                }
                _ => collectable(found.value, SPA_TYPE_FRACTION, 8).map(|body| info.max_framerate = pair(body)),
            };
            if read.is_some() {
                count += 1;
            }
        }
        previous = prop;
    }
    count
}

/// A choice's kind and values, each read as a 64-bit number, as the
/// stream reads a modifier choice (SPA_POD_CHOICE_N_VALUES and
/// SPA_POD_CHOICE_VALUES); None for a value that is not a choice.
pub fn choice_longs(value: &[u8]) -> Option<(u32, Vec<i64>)> {
    let (size, kind, body) = pod_parts(value)?;
    if kind != SPA_TYPE_CHOICE || size < 16 {
        return None;
    }
    let choice = word(body, 0)?;
    let value_size = word(body, 8)? as usize;
    let count = if value_size == 0 { 0 } else { (size as usize - 16) / value_size };
    let values = (0..count).map_while(|index| long_at(body, 16 + index * 8)).collect();
    Some((choice, values))
}
