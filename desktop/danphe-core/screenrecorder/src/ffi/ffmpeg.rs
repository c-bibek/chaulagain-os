// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! FFmpeg 7.1 (libavcodec 61, libavformat 61, libavutil 59, libswscale 8),
//! as far as the recorder uses it.
//!
//! FFmpeg allocates every one of these structures; each is declared only up
//! to the last field read or written here, with the fields between as
//! padding. Their offsets are checked against the headers (see ffi.rs).

#![allow(non_camel_case_types, non_snake_case)]

use libc::{c_char, c_int, c_uint, c_void};

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AVRational {
    pub num: c_int,
    pub den: c_int,
}

/// Its fields are FFmpeg's to fill; only its address is taken here.
#[repr(C)]
pub struct AVChannelLayout {
    _order: c_int,
    _nb_channels: c_int,
    _u: u64,
    _opaque: *mut c_void,
}

#[repr(C)]
pub struct AVFormatContext {
    _av_class: *const c_void,
    pub iformat: *const AVInputFormat,
    pub oformat: *const AVOutputFormat,
    _priv_data: *mut c_void,
    pub pb: *mut AVIOContext,
    _ctx_flags: c_int,
    pub nb_streams: c_uint,
    pub streams: *mut *mut AVStream,
    _pad: [u8; 104 - 56],
    pub duration: i64,
}

#[repr(C)]
pub struct AVInputFormat {
    /// The demuxer's names, comma-separated.
    pub name: *const c_char,
}

#[repr(C)]
pub struct AVOutputFormat {
    _pad: [u8; 44],
    pub flags: c_int,
}

#[repr(C)]
pub struct AVStream {
    _av_class: *const c_void,
    pub index: c_int,
    _id: c_int,
    pub codecpar: *mut AVCodecParameters,
    _priv_data: *mut c_void,
    pub time_base: AVRational,
    _start_time: i64,
    pub duration: i64,
}

#[repr(C)]
pub struct AVCodecParameters {
    pub codec_type: c_int,
    pub codec_id: c_int,
    _pad1: [u8; 72 - 8],
    pub width: c_int,
    pub height: c_int,
    _pad2: [u8; 152 - 80],
    pub sample_rate: c_int,
}

#[repr(C)]
pub struct AVCodecContext {
    _pad0: [u8; 32],
    pub priv_data: *mut c_void,
    _pad1: [u8; 56 - 40],
    pub bit_rate: i64,
    pub flags: c_int,
    _pad2: [u8; 84 - 68],
    pub time_base: AVRational,
    _pad3: [u8; 100 - 92],
    pub framerate: AVRational,
    _pad4: [u8; 116 - 108],
    pub width: c_int,
    pub height: c_int,
    _pad5: [u8; 140 - 124],
    pub pix_fmt: c_int,
    _pad6: [u8; 148 - 144],
    pub color_primaries: c_int,
    pub color_trc: c_int,
    pub colorspace: c_int,
    pub color_range: c_int,
    _pad7: [u8; 200 - 164],
    pub max_b_frames: c_int,
    _pad8: [u8; 332 - 204],
    pub gop_size: c_int,
    _pad9: [u8; 344 - 336],
    pub sample_rate: c_int,
    pub sample_fmt: c_int,
    pub ch_layout: AVChannelLayout,
    pub frame_size: c_int,
    _pad10: [u8; 420 - 380],
    pub global_quality: c_int,
    _pad11: [u8; 552 - 424],
    pub hw_frames_ctx: *mut AVBufferRef,
    _pad12: [u8; 656 - 560],
    pub thread_count: c_int,
}

#[repr(C)]
pub struct AVFrame {
    pub data: [*mut u8; 8],
    pub linesize: [c_int; 8],
    _extended_data: *mut *mut u8,
    pub width: c_int,
    pub height: c_int,
    pub nb_samples: c_int,
    pub format: c_int,
    _pad1: [u8; 136 - 120],
    pub pts: i64,
    _pad2: [u8; 192 - 144],
    pub sample_rate: c_int,
    _pad3: [u8; 408 - 196],
    pub ch_layout: AVChannelLayout,
}

#[repr(C)]
pub struct AVPacket {
    _buf: *mut c_void,
    pub pts: i64,
    _dts: i64,
    pub data: *mut u8,
    pub size: c_int,
    pub stream_index: c_int,
    _pad: [u8; 64 - 40],
    pub duration: i64,
}

#[repr(C)]
pub struct AVBufferRef {
    _buffer: *mut c_void,
    pub data: *mut u8,
}

#[repr(C)]
pub struct AVHWFramesContext {
    _pad: [u8; 56],
    pub initial_pool_size: c_int,
    pub format: c_int,
    pub sw_format: c_int,
    pub width: c_int,
    pub height: c_int,
}

#[repr(C)]
pub struct AVHWDeviceContext {
    _pad: [u8; 16],
    pub hwctx: *mut c_void,
}

#[repr(C)]
pub struct AVVAAPIDeviceContext {
    pub display: *mut c_void,
}

// Never looked into.
#[repr(C)]
pub struct AVCodec {
    _private: [u8; 0],
}
#[repr(C)]
pub struct AVIOContext {
    _private: [u8; 0],
}
#[repr(C)]
pub struct AVDictionary {
    _private: [u8; 0],
}
#[repr(C)]
pub struct AVAudioFifo {
    _private: [u8; 0],
}
#[repr(C)]
pub struct SwsContext {
    _private: [u8; 0],
}

pub const AVFMT_GLOBALHEADER: c_int = 0x0040;
pub const AV_CODEC_FLAG_GLOBAL_HEADER: c_int = 1 << 22;
pub const AVCOL_RANGE_MPEG: c_int = 1;
pub const AVCOL_SPC_BT709: c_int = 1;
pub const AVCOL_PRI_BT709: c_int = 1;
pub const AVCOL_TRC_BT709: c_int = 1;
pub const AV_PIX_FMT_YUV420P: c_int = 0;
pub const AV_PIX_FMT_NV12: c_int = 23;
pub const AV_PIX_FMT_BGRA: c_int = 28;
pub const AV_PIX_FMT_VAAPI: c_int = 44;
pub const AV_HWDEVICE_TYPE_VAAPI: c_int = 3;
pub const AV_CODEC_ID_H264: c_int = 27;
pub const AV_CODEC_ID_AAC: c_int = 0x15002;
pub const AV_SAMPLE_FMT_FLTP: c_int = 8;
pub const AVIO_FLAG_WRITE: c_int = 2;
pub const AVERROR_EAGAIN: c_int = -libc::EAGAIN;
/// FFERRTAG('E','O','F',' ')
pub const AVERROR_EOF: c_int = -(b'E' as c_int | (b'O' as c_int) << 8 | (b'F' as c_int) << 16 | (b' ' as c_int) << 24);
pub const AV_ERROR_MAX_STRING_SIZE: usize = 64;
pub const SWS_BICUBIC: c_int = 4;
pub const SWS_POINT: c_int = 0x10;
pub const SWS_CS_ITU709: c_int = 1;
pub const SWS_CS_DEFAULT: c_int = 5;
pub const AVMEDIA_TYPE_VIDEO: c_int = 0;
pub const AVMEDIA_TYPE_AUDIO: c_int = 1;
pub const AV_TIME_BASE: i64 = 1_000_000;

#[link(name = "avutil")]
unsafe extern "C" {
    pub fn av_strerror(errnum: c_int, errbuf: *mut c_char, errbuf_size: usize) -> c_int;
    pub fn av_rescale_q(a: i64, bq: AVRational, cq: AVRational) -> i64;
    pub fn av_rescale(a: i64, b: i64, c: i64) -> i64;
    pub fn av_hwdevice_ctx_create(
        device_ctx: *mut *mut AVBufferRef,
        kind: c_int,
        device: *const c_char,
        opts: *mut AVDictionary,
        flags: c_int,
    ) -> c_int;
    pub fn av_hwframe_ctx_alloc(device_ctx: *mut AVBufferRef) -> *mut AVBufferRef;
    pub fn av_hwframe_ctx_init(reference: *mut AVBufferRef) -> c_int;
    pub fn av_hwframe_get_buffer(hwframe_ctx: *mut AVBufferRef, frame: *mut AVFrame, flags: c_int) -> c_int;
    pub fn av_hwframe_transfer_data(dst: *mut AVFrame, src: *const AVFrame, flags: c_int) -> c_int;
    pub fn av_buffer_unref(buf: *mut *mut AVBufferRef);
    pub fn av_opt_set(obj: *mut c_void, name: *const c_char, val: *const c_char, search_flags: c_int) -> c_int;
    pub fn av_dict_set(pm: *mut *mut AVDictionary, key: *const c_char, value: *const c_char, flags: c_int) -> c_int;
    pub fn av_dict_free(m: *mut *mut AVDictionary);
    pub fn av_frame_alloc() -> *mut AVFrame;
    pub fn av_frame_free(frame: *mut *mut AVFrame);
    pub fn av_frame_unref(frame: *mut AVFrame);
    pub fn av_frame_get_buffer(frame: *mut AVFrame, align: c_int) -> c_int;
    pub fn av_frame_make_writable(frame: *mut AVFrame) -> c_int;
    pub fn av_channel_layout_default(ch_layout: *mut AVChannelLayout, nb_channels: c_int);
    pub fn av_channel_layout_copy(dst: *mut AVChannelLayout, src: *const AVChannelLayout) -> c_int;
    pub fn av_audio_fifo_alloc(sample_fmt: c_int, channels: c_int, nb_samples: c_int) -> *mut AVAudioFifo;
    pub fn av_audio_fifo_write(af: *mut AVAudioFifo, data: *const *mut c_void, nb_samples: c_int) -> c_int;
    pub fn av_audio_fifo_read(af: *mut AVAudioFifo, data: *const *mut c_void, nb_samples: c_int) -> c_int;
    pub fn av_audio_fifo_size(af: *mut AVAudioFifo) -> c_int;
    pub fn av_audio_fifo_free(af: *mut AVAudioFifo);
}

#[link(name = "avcodec")]
unsafe extern "C" {
    pub fn avcodec_find_encoder_by_name(name: *const c_char) -> *const AVCodec;
    pub fn avcodec_find_encoder(id: c_int) -> *const AVCodec;
    pub fn avcodec_find_decoder(id: c_int) -> *const AVCodec;
    pub fn avcodec_alloc_context3(codec: *const AVCodec) -> *mut AVCodecContext;
    pub fn avcodec_free_context(context: *mut *mut AVCodecContext);
    pub fn avcodec_open2(context: *mut AVCodecContext, codec: *const AVCodec, options: *mut *mut AVDictionary)
    -> c_int;
    pub fn avcodec_parameters_from_context(par: *mut AVCodecParameters, codec: *const AVCodecContext) -> c_int;
    pub fn avcodec_parameters_to_context(codec: *mut AVCodecContext, par: *const AVCodecParameters) -> c_int;
    pub fn avcodec_send_frame(context: *mut AVCodecContext, frame: *const AVFrame) -> c_int;
    pub fn avcodec_receive_packet(context: *mut AVCodecContext, packet: *mut AVPacket) -> c_int;
    pub fn avcodec_send_packet(context: *mut AVCodecContext, packet: *const AVPacket) -> c_int;
    pub fn avcodec_receive_frame(context: *mut AVCodecContext, frame: *mut AVFrame) -> c_int;
    pub fn av_packet_alloc() -> *mut AVPacket;
    pub fn av_packet_free(packet: *mut *mut AVPacket);
    pub fn av_packet_unref(packet: *mut AVPacket);
    pub fn av_packet_rescale_ts(packet: *mut AVPacket, tb_src: AVRational, tb_dst: AVRational);
}

#[link(name = "avformat")]
unsafe extern "C" {
    pub fn avformat_alloc_output_context2(
        context: *mut *mut AVFormatContext,
        oformat: *const AVOutputFormat,
        format_name: *const c_char,
        filename: *const c_char,
    ) -> c_int;
    pub fn avformat_new_stream(context: *mut AVFormatContext, codec: *const AVCodec) -> *mut AVStream;
    pub fn avio_open(context: *mut *mut AVIOContext, url: *const c_char, flags: c_int) -> c_int;
    pub fn avio_closep(context: *mut *mut AVIOContext) -> c_int;
    pub fn avformat_write_header(context: *mut AVFormatContext, options: *mut *mut AVDictionary) -> c_int;
    pub fn av_write_trailer(context: *mut AVFormatContext) -> c_int;
    pub fn av_interleaved_write_frame(context: *mut AVFormatContext, packet: *mut AVPacket) -> c_int;
    pub fn avformat_free_context(context: *mut AVFormatContext);
    pub fn avformat_open_input(
        context: *mut *mut AVFormatContext,
        url: *const c_char,
        format: *const c_void,
        options: *mut *mut AVDictionary,
    ) -> c_int;
    pub fn avformat_find_stream_info(context: *mut AVFormatContext, options: *mut *mut AVDictionary) -> c_int;
    pub fn avformat_close_input(context: *mut *mut AVFormatContext);
    pub fn av_read_frame(context: *mut AVFormatContext, packet: *mut AVPacket) -> c_int;
    pub fn av_find_best_stream(
        context: *mut AVFormatContext,
        kind: c_int,
        wanted_stream: c_int,
        related_stream: c_int,
        decoder: *mut *const AVCodec,
        flags: c_int,
    ) -> c_int;
}

#[link(name = "swscale")]
unsafe extern "C" {
    pub fn sws_getCachedContext(
        context: *mut SwsContext,
        source_width: c_int,
        source_height: c_int,
        source_format: c_int,
        width: c_int,
        height: c_int,
        format: c_int,
        flags: c_int,
        source_filter: *mut c_void,
        filter: *mut c_void,
        param: *const f64,
    ) -> *mut SwsContext;
    pub fn sws_setColorspaceDetails(
        context: *mut SwsContext,
        inverse_table: *const c_int,
        source_range: c_int,
        table: *const c_int,
        range: c_int,
        brightness: c_int,
        contrast: c_int,
        saturation: c_int,
    ) -> c_int;
    pub fn sws_getCoefficients(colorspace: c_int) -> *const c_int;
    pub fn sws_scale(
        context: *mut SwsContext,
        source_slice: *const *const u8,
        source_stride: *const c_int,
        source_slice_y: c_int,
        source_slice_height: c_int,
        target: *const *mut u8,
        target_stride: *const c_int,
    ) -> c_int;
    pub fn sws_freeContext(context: *mut SwsContext);
}
