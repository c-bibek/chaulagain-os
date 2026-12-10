// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! zlib's inflate: compressed SVG files' heads and compressed PNG text.

#![allow(non_camel_case_types, dead_code)]

use std::ffi::{c_char, c_int, c_uint, c_ulong, c_void};

use super::library;

pub const Z_OK: c_int = 0;
pub const Z_STREAM_END: c_int = 1;
pub const Z_SYNC_FLUSH: c_int = 2;
pub const Z_FINISH: c_int = 4;
pub const MAX_WBITS: c_int = 15;

#[repr(C)]
pub struct z_stream {
    pub next_in: *const u8,
    pub avail_in: c_uint,
    pub total_in: c_ulong,
    pub next_out: *mut u8,
    pub avail_out: c_uint,
    pub total_out: c_ulong,
    pub msg: *const c_char,
    pub state: *mut c_void,
    pub zalloc: *mut c_void,
    pub zfree: *mut c_void,
    pub opaque: *mut c_void,
    pub data_type: c_int,
    pub adler: c_ulong,
    pub reserved: c_ulong,
}

library! {
    pub(crate) struct Zlib("libz.so.1") {
        fn zlibVersion() -> *const c_char;
        fn inflateInit2_(*mut z_stream, c_int, *const c_char, c_int) -> c_int;
        fn inflate(*mut z_stream, c_int) -> c_int;
        fn inflateEnd(*mut z_stream) -> c_int;
    }
}

/// Inflates `data` (a gzip stream with `window_bits` 16 + 15, a zlib one
/// with 15) into at most `limit` bytes, in one call with `flush`: what
/// comes out before the end, an error or the limit.
pub(crate) fn inflate(data: &[u8], window_bits: c_int, limit: usize, flush: c_int) -> Vec<u8> {
    let Some(zlib) = Zlib::get() else { return Vec::new() };
    let mut out = vec![0u8; limit];
    // SAFETY: the stream is zeroed as zlib expects before init; the buffers
    // are alive and sized as given; the stream is ended once.
    unsafe {
        let mut stream: z_stream = std::mem::zeroed();
        if (zlib.inflateInit2_)(&mut stream, window_bits, (zlib.zlibVersion)(), size_of::<z_stream>() as c_int) != Z_OK {
            return Vec::new();
        }
        stream.next_in = data.as_ptr();
        stream.avail_in = data.len().min(c_uint::MAX as usize) as c_uint;
        stream.next_out = out.as_mut_ptr();
        stream.avail_out = limit.min(c_uint::MAX as usize) as c_uint;
        (zlib.inflate)(&mut stream, flush);
        out.truncate(limit - stream.avail_out as usize);
        (zlib.inflateEnd)(&mut stream);
    }
    out
}
