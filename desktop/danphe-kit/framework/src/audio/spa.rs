// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Simple Plugin API (SPA) POD parser/builder, dictionary reading, channel
//! short names, and PipeWire metadata JSON helpers.

use std::ffi::CStr;

use super::pipewire::{
    SPA_AUDIO_CHANNEL_FL, SPA_AUDIO_CHANNEL_FR, SPA_AUDIO_MAX_CHANNELS, SPA_FORMAT_AUDIO_CHANNELS,
    SPA_FORMAT_AUDIO_FORMAT, SPA_FORMAT_AUDIO_POSITION, SPA_FORMAT_AUDIO_RATE, SPA_FORMAT_MEDIA_SUBTYPE,
    SPA_FORMAT_MEDIA_TYPE, SPA_MEDIA_SUBTYPE_RAW, SPA_MEDIA_TYPE_AUDIO, SPA_TYPE_ARRAY, SPA_TYPE_BOOL, SPA_TYPE_FLOAT,
    SPA_TYPE_ID, SPA_TYPE_INT, SPA_TYPE_OBJECT, SPA_TYPE_OBJECT_FORMAT, SPA_TYPE_STRING, spa_dict, spa_pod,
};

const fn pad8(n: usize) -> usize {
    (n + 7) & !7
}

fn read_u32(bytes: &[u8], offset: usize) -> Option<u32> {
    let slice = bytes.get(offset..offset + 4)?;
    Some(u32::from_ne_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn read_i32(bytes: &[u8], offset: usize) -> Option<i32> {
    let slice = bytes.get(offset..offset + 4)?;
    Some(i32::from_ne_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn read_f32(bytes: &[u8], offset: usize) -> Option<f32> {
    let slice = bytes.get(offset..offset + 4)?;
    Some(f32::from_ne_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

/// Reads key-value pairs from a `spa_dict`. A null value marks removal.
///
/// # Safety
/// `dict` must be null or point to a valid `spa_dict` whose `items` array has
/// `n_items` valid entries.
pub unsafe fn read_dict(dict: *const spa_dict) -> Vec<(String, Option<String>)> {
    let Some(dict) = (unsafe { dict.as_ref() }) else {
        return Vec::new();
    };
    if dict.items.is_null() || dict.n_items == 0 {
        return Vec::new();
    }
    let items = unsafe { std::slice::from_raw_parts(dict.items, dict.n_items as usize) };
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        if item.key.is_null() {
            continue;
        }
        let key = unsafe { CStr::from_ptr(item.key) }.to_string_lossy().into_owned();
        let value = if item.value.is_null() {
            None
        } else {
            Some(unsafe { CStr::from_ptr(item.value) }.to_string_lossy().into_owned())
        };
        out.push((key, value));
    }
    out
}

/// Copies the bytes of a `spa_pod` (8-byte header + padded payload).
///
/// # Safety
/// `pod` must be null or point to a valid, complete `spa_pod`.
pub unsafe fn pod_bytes<'a>(pod: *const spa_pod) -> Option<&'a [u8]> {
    let header = unsafe { pod.as_ref() }?;
    let total = 8usize.checked_add(pad8(header.size as usize))?;
    Some(unsafe { std::slice::from_raw_parts(pod.cast::<u8>(), total) })
}

/// If `pod` is a `SPA_TYPE_OBJECT`, returns `(object_type, object_id, props)`
/// where each entry in `props` is `(key, value_pod_bytes)`.
pub fn object_props(pod: &[u8]) -> Option<(u32, u32, Vec<(u32, &[u8])>)> {
    let size = read_u32(pod, 0)? as usize;
    let kind = read_u32(pod, 4)?;
    if kind != SPA_TYPE_OBJECT || size < 8 || pod.len() < 8 + size {
        return None;
    }
    let obj_type = read_u32(pod, 8)?;
    let obj_id = read_u32(pod, 12)?;
    let mut props = Vec::new();
    let mut pos = 16usize;
    let end = 8 + size;
    while pos + 16 <= end {
        let key = read_u32(pod, pos)?;
        let _flags = read_u32(pod, pos + 4)?;
        let val_size = read_u32(pod, pos + 8)? as usize;
        let _val_type = read_u32(pod, pos + 12)?;
        let val_total = 8usize.checked_add(pad8(val_size))?;
        let val_start = pos + 8;
        if val_start + val_size > end {
            break;
        }
        let slice_end = (val_start + val_total).min(pod.len());
        props.push((key, &pod[val_start..slice_end]));
        pos = val_start + val_total;
    }
    Some((obj_type, obj_id, props))
}

pub fn find_prop<'a>(props: &[(u32, &'a [u8])], key: u32) -> Option<&'a [u8]> {
    props.iter().find(|(k, _)| *k == key).map(|(_, v)| *v)
}

pub fn pod_bool(pod: &[u8]) -> Option<bool> {
    let size = read_u32(pod, 0)? as usize;
    let kind = read_u32(pod, 4)?;
    if kind != SPA_TYPE_BOOL || size < 4 {
        return None;
    }
    Some(read_u32(pod, 8)? != 0)
}

pub fn pod_int(pod: &[u8]) -> Option<i32> {
    let size = read_u32(pod, 0)? as usize;
    let kind = read_u32(pod, 4)?;
    if kind != SPA_TYPE_INT || size < 4 {
        return None;
    }
    read_i32(pod, 8)
}

pub fn pod_id(pod: &[u8]) -> Option<u32> {
    let size = read_u32(pod, 0)? as usize;
    let kind = read_u32(pod, 4)?;
    if kind != SPA_TYPE_ID || size < 4 {
        return None;
    }
    read_u32(pod, 8)
}

pub fn pod_float(pod: &[u8]) -> Option<f32> {
    let size = read_u32(pod, 0)? as usize;
    let kind = read_u32(pod, 4)?;
    if kind != SPA_TYPE_FLOAT || size < 4 {
        return None;
    }
    read_f32(pod, 8)
}

pub fn pod_string(pod: &[u8]) -> Option<String> {
    let size = read_u32(pod, 0)? as usize;
    let kind = read_u32(pod, 4)?;
    if kind != SPA_TYPE_STRING || size == 0 {
        return None;
    }
    let raw = pod.get(8..8 + size)?;
    let nul = raw.iter().position(|&b| b == 0).unwrap_or(raw.len());
    Some(String::from_utf8_lossy(&raw[..nul]).into_owned())
}

fn pod_array_words(pod: &[u8], elem_type: u32) -> Option<&[u8]> {
    let size = read_u32(pod, 0)? as usize;
    let kind = read_u32(pod, 4)?;
    if kind != SPA_TYPE_ARRAY || size < 8 || pod.len() < 8 + size {
        return None;
    }
    let child_size = read_u32(pod, 8)? as usize;
    let child_type = read_u32(pod, 12)?;
    if child_type != elem_type || child_size != 4 {
        return None;
    }
    let count = ((size - 8) / 4).min(SPA_AUDIO_MAX_CHANNELS);
    pod.get(16..16 + count * 4)
}

pub fn pod_array_f32(pod: &[u8]) -> Vec<f32> {
    let Some(bytes) = pod_array_words(pod, SPA_TYPE_FLOAT) else {
        return Vec::new();
    };
    bytes
        .chunks_exact(4)
        .map(|c| f32::from_ne_bytes([c[0], c[1], c[2], c[3]]))
        .collect()
}

pub fn pod_array_u32(pod: &[u8]) -> Vec<u32> {
    let Some(bytes) = pod_array_words(pod, SPA_TYPE_ID) else {
        return Vec::new();
    };
    bytes
        .chunks_exact(4)
        .map(|c| u32::from_ne_bytes([c[0], c[1], c[2], c[3]]))
        .collect()
}

pub fn pod_array_i32(pod: &[u8]) -> Vec<i32> {
    let Some(bytes) = pod_array_words(pod, SPA_TYPE_INT) else {
        return Vec::new();
    };
    bytes
        .chunks_exact(4)
        .map(|c| i32::from_ne_bytes([c[0], c[1], c[2], c[3]]))
        .collect()
}

/// Builds 8-byte-aligned SPA PODs in memory.
pub struct PodBuilder {
    // `u64` backing guarantees 8-byte alignment for `as_ptr().cast::<spa_pod>()`.
    words: Vec<u64>,
}

impl Default for PodBuilder {
    fn default() -> Self {
        Self::new()
    }
}

impl PodBuilder {
    pub fn new() -> Self {
        PodBuilder { words: Vec::new() }
    }

    pub fn build_object(&mut self, object_type: u32, object_id: u32, f: impl FnOnce(&mut ObjectBuilder)) -> &[u8] {
        self.words.clear();
        let mut body: Vec<u32> = vec![object_type, object_id];
        {
            let mut ob = ObjectBuilder { body: &mut body };
            f(&mut ob);
        }
        let byte_len = body.len() * 4;
        self.push_words(&[byte_len as u32, SPA_TYPE_OBJECT]);
        self.push_words(&body);
        self.as_bytes()
    }

    pub fn as_pod(&self) -> *const spa_pod {
        self.words.as_ptr().cast::<spa_pod>()
    }

    pub fn as_bytes(&self) -> &[u8] {
        unsafe { std::slice::from_raw_parts(self.words.as_ptr().cast::<u8>(), self.words.len() * 8) }
    }

    fn push_words(&mut self, src: &[u32]) {
        for pair in src.chunks(2) {
            let lo = pair[0] as u64;
            let hi = *pair.get(1).unwrap_or(&0) as u64;
            #[cfg(target_endian = "little")]
            let combined = lo | (hi << 32);
            #[cfg(target_endian = "big")]
            let combined = (lo << 32) | hi;
            self.words.push(combined);
        }
    }
}

pub struct ObjectBuilder<'a> {
    body: &'a mut Vec<u32>,
}

impl ObjectBuilder<'_> {
    pub fn prop_bool(&mut self, key: u32, value: bool) {
        self.body.extend([key, 0, 4, SPA_TYPE_BOOL, u32::from(value), 0]);
    }

    pub fn prop_int(&mut self, key: u32, value: i32) {
        self.body.extend([key, 0, 4, SPA_TYPE_INT, value as u32, 0]);
    }

    pub fn prop_id(&mut self, key: u32, value: u32) {
        self.body.extend([key, 0, 4, SPA_TYPE_ID, value, 0]);
    }

    pub fn prop_float(&mut self, key: u32, value: f32) {
        self.body.extend([key, 0, 4, SPA_TYPE_FLOAT, value.to_bits(), 0]);
    }

    pub fn prop_array_f32(&mut self, key: u32, values: &[f32]) {
        let size = 8 + 4 * values.len() as u32;
        self.body.extend([key, 0, size, SPA_TYPE_ARRAY, 4, SPA_TYPE_FLOAT]);
        self.body.extend(values.iter().map(|v| v.to_bits()));
        if values.len() % 2 == 1 {
            self.body.push(0);
        }
    }

    pub fn prop_array_i32(&mut self, key: u32, values: &[i32]) {
        let size = 8 + 4 * values.len() as u32;
        self.body.extend([key, 0, size, SPA_TYPE_ARRAY, 4, SPA_TYPE_INT]);
        self.body.extend(values.iter().map(|&v| v as u32));
        if values.len() % 2 == 1 {
            self.body.push(0);
        }
    }

    pub fn prop_array_id(&mut self, key: u32, values: &[u32]) {
        let size = 8 + 4 * values.len() as u32;
        self.body.extend([key, 0, size, SPA_TYPE_ARRAY, 4, SPA_TYPE_ID]);
        self.body.extend_from_slice(values);
        if values.len() % 2 == 1 {
            self.body.push(0);
        }
    }

    pub fn prop_pod(&mut self, key: u32, pod: &[u8]) {
        self.body.extend([key, 0]);
        for chunk in pod.chunks(4) {
            let mut buf = [0u8; 4];
            buf[..chunk.len()].copy_from_slice(chunk);
            self.body.push(u32::from_ne_bytes(buf));
        }
        if pod.len() % 8 != 0 && pod.len() % 8 <= 4 {
            self.body.push(0);
        }
    }
}

/// Builds a `SPA_TYPE_OBJECT_Format` POD for raw audio, matching
/// `spa_format_audio_raw_build`.
pub fn audio_raw_format(id: u32, format: u32, rate: u32, positions: &[u32]) -> Vec<u32> {
    let mut body = vec![SPA_TYPE_OBJECT_FORMAT, id];
    let id_prop = |b: &mut Vec<u32>, k: u32, v: u32| b.extend([k, 0, 4, SPA_TYPE_ID, v, 0]);
    let int_prop = |b: &mut Vec<u32>, k: u32, v: u32| b.extend([k, 0, 4, SPA_TYPE_INT, v, 0]);
    id_prop(&mut body, SPA_FORMAT_MEDIA_TYPE, SPA_MEDIA_TYPE_AUDIO);
    id_prop(&mut body, SPA_FORMAT_MEDIA_SUBTYPE, SPA_MEDIA_SUBTYPE_RAW);
    id_prop(&mut body, SPA_FORMAT_AUDIO_FORMAT, format);
    int_prop(&mut body, SPA_FORMAT_AUDIO_RATE, rate);
    int_prop(&mut body, SPA_FORMAT_AUDIO_CHANNELS, positions.len() as u32);
    body.extend([SPA_FORMAT_AUDIO_POSITION, 0, 8 + 4 * positions.len() as u32, SPA_TYPE_ARRAY, 4, SPA_TYPE_ID]);
    body.extend_from_slice(positions);
    if positions.len() % 2 == 1 {
        body.push(0);
    }
    let mut pod = vec![4 * body.len() as u32, SPA_TYPE_OBJECT];
    pod.extend(body);
    pod
}

pub fn raw_format_words_stereo(id: u32, format: u32, rate: u32) -> Vec<u32> {
    audio_raw_format(id, format, rate, &[SPA_AUDIO_CHANNEL_FL, SPA_AUDIO_CHANNEL_FR])
}

/// Short name of a `enum spa_audio_channel` value, matching
/// `spa_debug_type_find_short_name(spa_type_audio_channel, channel)`.
pub fn channel_short_name(channel: u32) -> String {
    const NAMED: &[&str] = &[
        "UNK", "NA", "MONO", "FL", "FR", "FC", "LFE", "SL", "SR", "FLC", "FRC", "RC", "RL", "RR", "TC", "TFL", "TFC",
        "TFR", "TRL", "TRC", "TRR", "RLC", "RRC", "FLW", "FRW", "LFE2", "FLH", "FCH", "FRH", "TFLC", "TFRC", "TSL",
        "TSR", "LLFE", "RLFE", "BC", "BLC", "BRC",
    ];
    if let Some(name) = NAMED.get(channel as usize) {
        return (*name).to_owned();
    }
    if (0x1000..=0x103f).contains(&channel) {
        return format!("AUX{}", channel - 0x1000);
    }
    "UNKNOWN".to_owned()
}

/// Extracts the `"name"` string from a PipeWire metadata JSON object such as
/// `{"name":"alsa_output.pci"}`.
pub fn json_name(value: Option<&str>) -> String {
    let Some(text) = value else { return String::new() };
    let bytes = text.as_bytes();
    let mut i = skip_ws(bytes, 0);
    if bytes.get(i) != Some(&b'{') {
        return String::new();
    }
    i = skip_ws(bytes, i + 1);
    while i < bytes.len() {
        if bytes[i] == b'}' {
            return String::new();
        }
        let Some((key, next)) = parse_json_string(bytes, i) else {
            return String::new();
        };
        i = skip_ws(bytes, next);
        if bytes.get(i) != Some(&b':') {
            return String::new();
        }
        i = skip_ws(bytes, i + 1);
        if key == "name" {
            if bytes.get(i) == Some(&b'"') {
                return parse_json_string(bytes, i).map(|(s, _)| s).unwrap_or_default();
            }
            return String::new();
        }
        i = skip_json_value(bytes, i).unwrap_or(bytes.len());
        i = skip_ws(bytes, i);
        if bytes.get(i) == Some(&b',') {
            i = skip_ws(bytes, i + 1);
        }
    }
    String::new()
}

fn skip_ws(bytes: &[u8], mut i: usize) -> usize {
    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    i
}

fn parse_json_string(bytes: &[u8], start: usize) -> Option<(String, usize)> {
    if bytes.get(start) != Some(&b'"') {
        return None;
    }
    let mut i = start + 1;
    let mut out = String::new();
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'"' {
            return Some((out, i + 1));
        }
        if b == b'\\' {
            i += 1;
            let esc = *bytes.get(i)?;
            match esc {
                b'"' => out.push('"'),
                b'\\' => out.push('\\'),
                b'/' => out.push('/'),
                b'b' => out.push('\x08'),
                b'f' => out.push('\x0c'),
                b'n' => out.push('\n'),
                b'r' => out.push('\r'),
                b't' => out.push('\t'),
                b'u' => {
                    let hex = std::str::from_utf8(bytes.get(i + 1..i + 5)?).ok()?;
                    let code = u16::from_str_radix(hex, 16).ok()?;
                    if let Some(ch) = char::from_u32(code as u32) {
                        out.push(ch);
                    }
                    i += 4;
                }
                _ => out.push(esc as char),
            }
            i += 1;
        } else {
            let rest = std::str::from_utf8(&bytes[i..]).ok()?;
            let ch = rest.chars().next()?;
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    None
}

fn skip_json_value(bytes: &[u8], i: usize) -> Option<usize> {
    let b = *bytes.get(i)?;
    match b {
        b'"' => parse_json_string(bytes, i).map(|(_, next)| next),
        b'{' | b'[' => {
            let mut depth = 0usize;
            let mut pos = i;
            while pos < bytes.len() {
                match bytes[pos] {
                    b'"' => pos = parse_json_string(bytes, pos)?.1,
                    b'{' | b'[' => {
                        depth += 1;
                        pos += 1;
                    }
                    b'}' | b']' => {
                        depth -= 1;
                        pos += 1;
                        if depth == 0 {
                            return Some(pos);
                        }
                    }
                    _ => pos += 1,
                }
            }
            None
        }
        _ => {
            let mut pos = i;
            while pos < bytes.len() && !matches!(bytes[pos], b',' | b'}' | b']' | b' ' | b'\t' | b'\r' | b'\n') {
                pos += 1;
            }
            Some(pos)
        }
    }
}

/// Formats `{"name":"<name>"}` as compact JSON.
pub fn json_name_document(name: &str) -> String {
    let mut doc = String::from("{\"name\":\"");
    for b in name.bytes() {
        match b {
            b'"' => doc.push_str("\\\""),
            b'\\' => doc.push_str("\\\\"),
            b'\x08' => doc.push_str("\\b"),
            b'\x0c' => doc.push_str("\\f"),
            b'\n' => doc.push_str("\\n"),
            b'\r' => doc.push_str("\\r"),
            b'\t' => doc.push_str("\\t"),
            c if c < 0x20 => doc.push_str(&format!("\\u{c:04x}")),
            c => doc.push(c as char),
        }
    }
    doc.push_str("\"}");
    doc
}
