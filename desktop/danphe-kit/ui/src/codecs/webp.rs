// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! libwebp's decoder and demuxer (WebP stills, animations and their ICC
//! chunk).

#![allow(non_camel_case_types, dead_code)]

use std::ffi::{c_char, c_int, c_void};

use super::library;

pub const WEBP_DECODER_ABI_VERSION: c_int = 0x0209;
pub const WEBP_DEMUX_ABI_VERSION: c_int = 0x0107;
pub const VP8_STATUS_OK: c_int = 0;
/// MODE_bgrA: premultiplied B, G, R, A bytes, the native 0xAARRGGBB words.
pub const MODE_BGRA_PREMULTIPLIED: c_int = 8;
pub const WEBP_FF_FORMAT_FLAGS: c_int = 0;
pub const ICCP_FLAG: u32 = 0x20;

#[repr(C)]
#[derive(Copy, Clone, Debug, Default)]
pub struct WebPBitstreamFeatures {
    pub width: c_int,
    pub height: c_int,
    pub has_alpha: c_int,
    pub has_animation: c_int,
    pub format: c_int,
    pub pad: [u32; 5],
}

#[repr(C)]
#[derive(Copy, Clone, Debug)]
pub struct WebPData {
    pub bytes: *const u8,
    pub size: usize,
}

#[repr(C)]
#[derive(Copy, Clone, Debug)]
pub struct WebPChunkIterator {
    pub chunk_num: c_int,
    pub num_chunks: c_int,
    pub chunk: WebPData,
    pub pad: [u32; 6],
    pub private_: *mut c_void,
}

#[repr(C)]
#[derive(Copy, Clone, Debug, Default)]
pub struct WebPAnimDecoderOptions {
    pub color_mode: c_int,
    pub use_threads: c_int,
    pub padding: [u32; 7],
}

#[repr(C)]
#[derive(Copy, Clone, Debug, Default)]
pub struct WebPAnimInfo {
    pub canvas_width: u32,
    pub canvas_height: u32,
    pub loop_count: u32,
    pub bgcolor: u32,
    pub frame_count: u32,
    pub pad: [u32; 4],
}

library! {
    pub(crate) struct WebP("libwebp.so.7") {
        fn WebPGetInfo(*const u8, usize, *mut c_int, *mut c_int) -> c_int;
        fn WebPGetFeaturesInternal(*const u8, usize, *mut WebPBitstreamFeatures, c_int) -> c_int;
        fn WebPDecodeRGBAInto(*const u8, usize, *mut u8, usize, c_int) -> *mut u8;
    }
}

library! {
    pub(crate) struct WebPDemux("libwebpdemux.so.2") {
        fn WebPDemuxInternal(*const WebPData, c_int, *mut c_int, c_int) -> *mut c_void;
        fn WebPDemuxDelete(*mut c_void);
        fn WebPDemuxGetI(*const c_void, c_int) -> u32;
        fn WebPDemuxGetChunk(*const c_void, *const c_char, c_int, *mut WebPChunkIterator) -> c_int;
        fn WebPDemuxReleaseChunkIterator(*mut WebPChunkIterator);
        fn WebPAnimDecoderOptionsInitInternal(*mut WebPAnimDecoderOptions, c_int) -> c_int;
        fn WebPAnimDecoderNewInternal(*const WebPData, *const WebPAnimDecoderOptions, c_int) -> *mut c_void;
        fn WebPAnimDecoderGetInfo(*const c_void, *mut WebPAnimInfo) -> c_int;
        fn WebPAnimDecoderHasMoreFrames(*const c_void) -> c_int;
        fn WebPAnimDecoderGetNext(*mut c_void, *mut *mut u8, *mut c_int) -> c_int;
        fn WebPAnimDecoderDelete(*mut c_void);
    }
}

/// The ICC profile in a WebP file's ICCP chunk.
pub(crate) fn icc_chunk(data: &[u8]) -> Option<Vec<u8>> {
    let demux = WebPDemux::get()?;
    let webp = WebPData { bytes: data.as_ptr(), size: data.len() };
    // SAFETY: the demuxer reads `data`, alive throughout; the chunk
    // iterator is released before the demuxer is deleted.
    unsafe {
        let demuxer = (demux.WebPDemuxInternal)(&webp, 0, std::ptr::null_mut(), WEBP_DEMUX_ABI_VERSION);
        if demuxer.is_null() {
            return None;
        }
        let mut profile = None;
        if (demux.WebPDemuxGetI)(demuxer, WEBP_FF_FORMAT_FLAGS) & ICCP_FLAG != 0 {
            let mut chunk: WebPChunkIterator = std::mem::zeroed();
            if (demux.WebPDemuxGetChunk)(demuxer, c"ICCP".as_ptr(), 1, &mut chunk) != 0 {
                if !chunk.chunk.bytes.is_null() {
                    profile = Some(std::slice::from_raw_parts(chunk.chunk.bytes, chunk.chunk.size).to_vec());
                }
                (demux.WebPDemuxReleaseChunkIterator)(&mut chunk);
            }
        }
        (demux.WebPDemuxDelete)(demuxer);
        profile
    }
}
