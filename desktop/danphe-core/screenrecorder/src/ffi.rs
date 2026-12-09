// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The C libraries the recorder uses, bound by hand for what it uses of
//! them: FFmpeg, VA-API, GBM, PipeWire, and libwayland's connection.
//!
//! Every offset, size and constant here is checked against the headers:
//! tests/headers.c prints them from the C side, tests/headers.expected is
//! what it printed with Debian 13's headers, and the tests below compare
//! both with these declarations.

pub mod ffmpeg;
pub mod gbm;
pub mod pipewire;
pub mod va;
pub mod wayland;

#[cfg(test)]
mod tests {
    use std::fmt::Write;
    use std::mem::{offset_of, size_of};
    use std::path::Path;
    use std::process::Command;

    use super::ffmpeg::*;
    use super::gbm::*;
    use super::pipewire::*;
    use super::va::*;

    /// The lines tests/headers.c prints, from the declarations here.
    fn declared() -> String {
        let mut text = String::new();
        macro_rules! o {
            ($name:literal, $kind:ty, $($field:ident),+) => {
                $(writeln!(text, "{}.{} {}", $name, stringify!($field), offset_of!($kind, $field)).unwrap();)+
            };
        }
        macro_rules! s {
            ($name:literal, $kind:ty) => {
                writeln!(text, "sizeof.{} {}", $name, size_of::<$kind>()).unwrap();
            };
        }
        macro_rules! c {
            ($name:literal, $value:expr) => {
                writeln!(text, "const.{} {}", $name, $value as i64).unwrap();
            };
        }

        o!("AVFormatContext", AVFormatContext, iformat, oformat, pb, nb_streams, streams, duration);
        o!("AVInputFormat", AVInputFormat, name);
        o!("AVOutputFormat", AVOutputFormat, flags);
        o!("AVStream", AVStream, index, codecpar, time_base, duration);
        o!("AVCodecParameters", AVCodecParameters, codec_type, codec_id, width, height, sample_rate);
        o!(
            "AVCodecContext",
            AVCodecContext,
            priv_data,
            bit_rate,
            flags,
            time_base,
            framerate,
            width,
            height,
            pix_fmt,
            color_primaries,
            color_trc,
            colorspace,
            color_range,
            max_b_frames,
            gop_size,
            sample_rate,
            sample_fmt,
            ch_layout,
            frame_size,
            global_quality,
            thread_count,
            hw_frames_ctx
        );
        o!("AVFrame", AVFrame, data, linesize, width, height, nb_samples, format, pts, sample_rate, ch_layout);
        o!("AVPacket", AVPacket, pts, data, size, stream_index, duration);
        o!("AVBufferRef", AVBufferRef, data);
        o!("AVHWFramesContext", AVHWFramesContext, format, sw_format, width, height, initial_pool_size);
        o!("AVHWDeviceContext", AVHWDeviceContext, hwctx);
        o!("AVVAAPIDeviceContext", AVVAAPIDeviceContext, display);
        s!("AVRational", AVRational);
        s!("AVChannelLayout", AVChannelLayout);

        c!("AVFMT_GLOBALHEADER", AVFMT_GLOBALHEADER);
        c!("AV_CODEC_FLAG_GLOBAL_HEADER", AV_CODEC_FLAG_GLOBAL_HEADER);
        c!("AVCOL_RANGE_MPEG", AVCOL_RANGE_MPEG);
        c!("AVCOL_SPC_BT709", AVCOL_SPC_BT709);
        c!("AVCOL_PRI_BT709", AVCOL_PRI_BT709);
        c!("AVCOL_TRC_BT709", AVCOL_TRC_BT709);
        c!("AV_PIX_FMT_VAAPI", AV_PIX_FMT_VAAPI);
        c!("AV_PIX_FMT_NV12", AV_PIX_FMT_NV12);
        c!("AV_PIX_FMT_YUV420P", AV_PIX_FMT_YUV420P);
        c!("AV_PIX_FMT_BGRA", AV_PIX_FMT_BGRA);
        c!("AV_HWDEVICE_TYPE_VAAPI", AV_HWDEVICE_TYPE_VAAPI);
        c!("AV_CODEC_ID_AAC", AV_CODEC_ID_AAC);
        c!("AV_CODEC_ID_H264", AV_CODEC_ID_H264);
        c!("AV_SAMPLE_FMT_FLTP", AV_SAMPLE_FMT_FLTP);
        c!("AVIO_FLAG_WRITE", AVIO_FLAG_WRITE);
        c!("AVERROR(EAGAIN)", AVERROR_EAGAIN);
        c!("AVERROR_EOF", AVERROR_EOF);
        c!("AV_ERROR_MAX_STRING_SIZE", AV_ERROR_MAX_STRING_SIZE);
        c!("SWS_POINT", SWS_POINT);
        c!("SWS_BICUBIC", SWS_BICUBIC);
        c!("SWS_CS_DEFAULT", SWS_CS_DEFAULT);
        c!("SWS_CS_ITU709", SWS_CS_ITU709);
        c!("AVMEDIA_TYPE_VIDEO", AVMEDIA_TYPE_VIDEO);
        c!("AVMEDIA_TYPE_AUDIO", AVMEDIA_TYPE_AUDIO);
        c!("AV_TIME_BASE", AV_TIME_BASE);

        o!("VADRMPRIMESurfaceDescriptor", VADRMPRIMESurfaceDescriptor, objects, num_layers, layers);
        s!("VADRMPRIMESurfaceDescriptor", VADRMPRIMESurfaceDescriptor);
        o!("VASurfaceAttrib", VASurfaceAttrib, value);
        s!("VASurfaceAttrib", VASurfaceAttrib);
        o!("VAGenericValue", VAGenericValue, value);
        s!("VAProcPipelineParameterBuffer", VAProcPipelineParameterBuffer);
        o!(
            "VAProcPipelineParameterBuffer",
            VAProcPipelineParameterBuffer,
            surface_region,
            output_region,
            output_background_color,
            filter_flags,
            blend_state,
            input_color_properties,
            output_color_properties,
            output_hdr_metadata,
            va_reserved
        );
        s!("VARectangle", VARectangle);
        s!("VAProcColorProperties", VAProcColorProperties);
        c!("VA_FOURCC_BGRA", VA_FOURCC_BGRA);
        c!("VA_FOURCC_BGRX", VA_FOURCC_BGRX);
        c!("VASurfaceAttribMemoryType", VASurfaceAttribMemoryType);
        c!("VASurfaceAttribExternalBufferDescriptor", VASurfaceAttribExternalBufferDescriptor);
        c!("VA_SURFACE_ATTRIB_SETTABLE", VA_SURFACE_ATTRIB_SETTABLE);
        c!("VAGenericValueTypeInteger", VAGenericValueTypeInteger);
        c!("VAGenericValueTypePointer", VAGenericValueTypePointer);
        c!("VA_SURFACE_ATTRIB_MEM_TYPE_DRM_PRIME_2", VA_SURFACE_ATTRIB_MEM_TYPE_DRM_PRIME_2);
        c!("VA_RT_FORMAT_RGB32", VA_RT_FORMAT_RGB32);
        c!("VAProfileNone", VAProfileNone);
        c!("VAEntrypointVideoProc", VAEntrypointVideoProc);
        c!("VA_PROGRESSIVE", VA_PROGRESSIVE);
        c!("VAProcPipelineParameterBufferType", VAProcPipelineParameterBufferType);
        c!("VAProcColorStandardBT709", VAProcColorStandardBT709);
        c!("VA_SOURCE_RANGE_FULL", VA_SOURCE_RANGE_FULL);
        c!("VA_SOURCE_RANGE_REDUCED", VA_SOURCE_RANGE_REDUCED);
        c!("VA_FILTER_SCALING_HQ", VA_FILTER_SCALING_HQ);
        c!("VA_INVALID_SURFACE", VA_INVALID_SURFACE);
        c!("VA_INVALID_ID", VA_INVALID_ID);
        c!("VA_STATUS_SUCCESS", VA_STATUS_SUCCESS);
        c!("VASurfaceReady", VASurfaceReady);
        o!(
            "VASurfaceAttribExternalBuffers",
            VASurfaceAttribExternalBuffers,
            pitches,
            offsets,
            buffers,
            num_buffers,
            flags,
            private_data
        );
        s!("VASurfaceAttribExternalBuffers", VASurfaceAttribExternalBuffers);
        o!("VAImage", VAImage, format, buf, width, height, data_size, num_planes, pitches, offsets, component_order);
        s!("VAImage", VAImage);
        s!("VAImageFormat", VAImageFormat);
        c!("VASurfaceAttribPixelFormat", VASurfaceAttribPixelFormat);
        c!("VA_SURFACE_ATTRIB_MEM_TYPE_DRM_PRIME", VA_SURFACE_ATTRIB_MEM_TYPE_DRM_PRIME);
        c!("VA_FOURCC_NV12", VA_FOURCC_NV12);
        c!("VA_LSB_FIRST", VA_LSB_FIRST);

        c!("GBM_BO_USE_RENDERING", GBM_BO_USE_RENDERING);
        c!("GBM_BO_USE_LINEAR", GBM_BO_USE_LINEAR);
        c!("DRM_FORMAT_XRGB8888", DRM_FORMAT_XRGB8888);
        c!("DRM_FORMAT_ARGB8888", DRM_FORMAT_ARGB8888);
        c!("DRM_FORMAT_MOD_LINEAR", DRM_FORMAT_MOD_LINEAR);
        c!("DRM_FORMAT_MOD_INVALID", DRM_FORMAT_MOD_INVALID);
        c!("DMA_BUF_IOCTL_SYNC", DMA_BUF_IOCTL_SYNC);
        c!("DMA_BUF_SYNC_WRITE", DMA_BUF_SYNC_WRITE);
        c!("DMA_BUF_SYNC_START", DMA_BUF_SYNC_START);
        c!("DMA_BUF_SYNC_END", DMA_BUF_SYNC_END);

        o!("struct pw_stream_events", pw_stream_events, process);
        s!("struct pw_stream_events", pw_stream_events);
        c!("PW_VERSION_STREAM_EVENTS", PW_VERSION_STREAM_EVENTS);
        o!("struct pw_buffer", pw_buffer, buffer);
        o!("struct spa_buffer", spa_buffer, n_datas, datas);
        s!("struct spa_data", spa_data);
        o!("struct spa_data", spa_data, data, chunk);
        o!("struct spa_chunk", spa_chunk, offset, size);
        c!("PW_DIRECTION_INPUT", PW_DIRECTION_INPUT);
        c!("PW_ID_ANY", PW_ID_ANY);
        c!("PW_STREAM_FLAG_AUTOCONNECT", PW_STREAM_FLAG_AUTOCONNECT);
        c!("PW_STREAM_FLAG_MAP_BUFFERS", PW_STREAM_FLAG_MAP_BUFFERS);
        c!("SPA_PARAM_EnumFormat", SPA_PARAM_ENUM_FORMAT);
        for (name, value) in [
            ("PW_KEY_MEDIA_TYPE", PW_KEY_MEDIA_TYPE),
            ("PW_KEY_MEDIA_CATEGORY", PW_KEY_MEDIA_CATEGORY),
            ("PW_KEY_MEDIA_ROLE", PW_KEY_MEDIA_ROLE),
            ("PW_KEY_APP_NAME", PW_KEY_APP_NAME),
            ("PW_KEY_NODE_NAME", PW_KEY_NODE_NAME),
            ("PW_KEY_TARGET_OBJECT", PW_KEY_TARGET_OBJECT),
        ] {
            writeln!(text, "key.{name} {}", value.to_str().unwrap()).unwrap();
        }
        let pod = audio_raw_format(
            SPA_PARAM_ENUM_FORMAT,
            SPA_AUDIO_FORMAT_F32,
            48000,
            &[SPA_AUDIO_CHANNEL_FL, SPA_AUDIO_CHANNEL_FR],
        );
        writeln!(text, "pod{}", pod.iter().map(|word| format!(" {word}")).collect::<String>()).unwrap();
        text
    }

    #[test]
    fn declarations_match_debian_13s_headers() {
        let expected = include_str!("../tests/headers.expected");
        let declared = declared();
        for (line, (ours, theirs)) in declared.lines().zip(expected.lines()).enumerate() {
            assert_eq!(ours, theirs, "line {}", line + 1);
        }
        assert_eq!(declared.lines().count(), expected.lines().count());
    }

    // The headers of the system at hand, where a C compiler and the
    // development packages are: on a later FFmpeg, libva or PipeWire this
    // says which declaration no longer fits.
    #[test]
    fn declarations_match_the_headers_installed() {
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/headers.c");
        let flags = Command::new("pkg-config")
            .args(["--cflags", "libavcodec", "libavformat", "libavutil", "libswscale", "libva", "gbm", "libdrm"])
            .arg("libpipewire-0.3")
            .output();
        let Some(flags) = flags.ok().filter(|output| output.status.success()) else {
            eprintln!("skipped: no pkg-config or development packages");
            return;
        };
        let directory = tempfile::tempdir().unwrap();
        let program = directory.path().join("headers");
        let flags = String::from_utf8(flags.stdout).unwrap();
        let compiled = Command::new("cc").arg("-o").arg(&program).arg(&source).args(flags.split_whitespace()).status();
        match compiled {
            Err(_) => {
                eprintln!("skipped: no C compiler for the headers");
                return;
            }
            // With a compiler and the headers at hand, the program must build.
            Ok(status) => assert!(status.success(), "the header check program does not build"),
        }
        let output = Command::new(&program).output().unwrap();
        let printed = String::from_utf8(output.stdout).unwrap();
        let declared = declared();
        for (line, (ours, theirs)) in declared.lines().zip(printed.lines()).enumerate() {
            assert_eq!(ours, theirs, "line {}", line + 1);
        }
        assert_eq!(declared.lines().count(), printed.lines().count());
    }
}
