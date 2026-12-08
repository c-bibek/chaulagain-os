// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

/* What the system headers say about the structures, constants and format
 * the recorder's hand-written bindings use (src/ffi.rs): offsets, sizes,
 * values, and the audio format the recorder asks PipeWire for. Its output
 * with Debian 13's headers is headers.expected; the tests compare both with
 * the bindings. */
#include <stddef.h>
#include <stdio.h>
#include <stdint.h>
#include <errno.h>
#include <libavcodec/avcodec.h>
#include <libavformat/avformat.h>
#include <libavutil/audio_fifo.h>
#include <libavutil/channel_layout.h>
#include <libavutil/hwcontext.h>
#include <libavutil/hwcontext_vaapi.h>
#include <libavutil/opt.h>
#include <libswscale/swscale.h>
#include <va/va.h>
#include <va/va_drmcommon.h>
#include <va/va_vpp.h>
#include <gbm.h>
#include <drm_fourcc.h>
#include <linux/dma-buf.h>
#include <pipewire/pipewire.h>
#include <spa/param/audio/format-utils.h>

#define O(T, f) printf("%s.%s %zu\n", #T, #f, offsetof(T, f))
#define S(T) printf("sizeof.%s %zu\n", #T, sizeof(T))
#define C(c) printf("const.%s %lld\n", #c, (long long)(c))

int main(void)
{
    O(AVFormatContext, iformat); O(AVFormatContext, oformat); O(AVFormatContext, pb);
    O(AVFormatContext, nb_streams);
    O(AVFormatContext, streams); O(AVFormatContext, duration);
    O(AVInputFormat, name);
    O(AVOutputFormat, flags);
    O(AVStream, index); O(AVStream, codecpar); O(AVStream, time_base); O(AVStream, duration);
    O(AVCodecParameters, codec_type); O(AVCodecParameters, codec_id); O(AVCodecParameters, width);
    O(AVCodecParameters, height); O(AVCodecParameters, sample_rate);
    O(AVCodecContext, priv_data); O(AVCodecContext, bit_rate); O(AVCodecContext, flags);
    O(AVCodecContext, time_base); O(AVCodecContext, framerate); O(AVCodecContext, width);
    O(AVCodecContext, height); O(AVCodecContext, pix_fmt); O(AVCodecContext, color_primaries);
    O(AVCodecContext, color_trc); O(AVCodecContext, colorspace); O(AVCodecContext, color_range);
    O(AVCodecContext, max_b_frames); O(AVCodecContext, gop_size); O(AVCodecContext, sample_rate);
    O(AVCodecContext, sample_fmt); O(AVCodecContext, ch_layout); O(AVCodecContext, frame_size);
    O(AVCodecContext, global_quality); O(AVCodecContext, thread_count); O(AVCodecContext, hw_frames_ctx);
    O(AVFrame, data); O(AVFrame, linesize); O(AVFrame, width); O(AVFrame, height); O(AVFrame, nb_samples);
    O(AVFrame, format); O(AVFrame, pts); O(AVFrame, sample_rate); O(AVFrame, ch_layout);
    O(AVPacket, pts); O(AVPacket, data); O(AVPacket, size); O(AVPacket, stream_index);
    O(AVPacket, duration);
    O(AVBufferRef, data);
    O(AVHWFramesContext, format); O(AVHWFramesContext, sw_format); O(AVHWFramesContext, width);
    O(AVHWFramesContext, height); O(AVHWFramesContext, initial_pool_size);
    O(AVHWDeviceContext, hwctx);
    O(AVVAAPIDeviceContext, display);
    S(AVRational); S(AVChannelLayout);

    C(AVFMT_GLOBALHEADER); C(AV_CODEC_FLAG_GLOBAL_HEADER); C(AVCOL_RANGE_MPEG); C(AVCOL_SPC_BT709);
    C(AVCOL_PRI_BT709); C(AVCOL_TRC_BT709); C(AV_PIX_FMT_VAAPI); C(AV_PIX_FMT_NV12); C(AV_PIX_FMT_YUV420P);
    C(AV_PIX_FMT_BGRA); C(AV_HWDEVICE_TYPE_VAAPI); C(AV_CODEC_ID_AAC); C(AV_CODEC_ID_H264);
    C(AV_SAMPLE_FMT_FLTP); C(AVIO_FLAG_WRITE); C(AVERROR(EAGAIN)); C(AVERROR_EOF); C(AV_ERROR_MAX_STRING_SIZE);
    C(SWS_POINT); C(SWS_BICUBIC); C(SWS_CS_DEFAULT); C(SWS_CS_ITU709); C(AVMEDIA_TYPE_VIDEO);
    C(AVMEDIA_TYPE_AUDIO); C(AV_TIME_BASE);

    O(VADRMPRIMESurfaceDescriptor, objects); O(VADRMPRIMESurfaceDescriptor, num_layers);
    O(VADRMPRIMESurfaceDescriptor, layers); S(VADRMPRIMESurfaceDescriptor);
    O(VASurfaceAttrib, value); S(VASurfaceAttrib); O(VAGenericValue, value);
    S(VAProcPipelineParameterBuffer); O(VAProcPipelineParameterBuffer, surface_region);
    O(VAProcPipelineParameterBuffer, output_region); O(VAProcPipelineParameterBuffer, output_background_color);
    O(VAProcPipelineParameterBuffer, filter_flags); O(VAProcPipelineParameterBuffer, blend_state);
    O(VAProcPipelineParameterBuffer, input_color_properties);
    O(VAProcPipelineParameterBuffer, output_color_properties);
    O(VAProcPipelineParameterBuffer, output_hdr_metadata); O(VAProcPipelineParameterBuffer, va_reserved);
    S(VARectangle); S(VAProcColorProperties);
    C(VA_FOURCC_BGRA); C(VA_FOURCC_BGRX); C(VASurfaceAttribMemoryType); C(VASurfaceAttribExternalBufferDescriptor);
    C(VA_SURFACE_ATTRIB_SETTABLE); C(VAGenericValueTypeInteger); C(VAGenericValueTypePointer);
    C(VA_SURFACE_ATTRIB_MEM_TYPE_DRM_PRIME_2); C(VA_RT_FORMAT_RGB32); C(VAProfileNone); C(VAEntrypointVideoProc);
    C(VA_PROGRESSIVE); C(VAProcPipelineParameterBufferType); C(VAProcColorStandardBT709);
    C(VA_SOURCE_RANGE_FULL); C(VA_SOURCE_RANGE_REDUCED); C(VA_FILTER_SCALING_HQ); C(VA_INVALID_SURFACE);
    C(VA_INVALID_ID); C(VA_STATUS_SUCCESS); C(VASurfaceReady);
    O(VASurfaceAttribExternalBuffers, pitches); O(VASurfaceAttribExternalBuffers, offsets);
    O(VASurfaceAttribExternalBuffers, buffers); O(VASurfaceAttribExternalBuffers, num_buffers);
    O(VASurfaceAttribExternalBuffers, flags); O(VASurfaceAttribExternalBuffers, private_data);
    S(VASurfaceAttribExternalBuffers);
    O(VAImage, format); O(VAImage, buf); O(VAImage, width); O(VAImage, height); O(VAImage, data_size);
    O(VAImage, num_planes); O(VAImage, pitches); O(VAImage, offsets); O(VAImage, component_order);
    S(VAImage); S(VAImageFormat);
    C(VASurfaceAttribPixelFormat); C(VA_SURFACE_ATTRIB_MEM_TYPE_DRM_PRIME); C(VA_FOURCC_NV12); C(VA_LSB_FIRST);

    C(GBM_BO_USE_RENDERING); C(GBM_BO_USE_LINEAR); C(DRM_FORMAT_XRGB8888); C(DRM_FORMAT_ARGB8888);
    C(DRM_FORMAT_MOD_LINEAR); C(DRM_FORMAT_MOD_INVALID);
    C(DMA_BUF_IOCTL_SYNC); C(DMA_BUF_SYNC_WRITE); C(DMA_BUF_SYNC_START); C(DMA_BUF_SYNC_END);

    O(struct pw_stream_events, process); S(struct pw_stream_events); C(PW_VERSION_STREAM_EVENTS);
    O(struct pw_buffer, buffer); O(struct spa_buffer, n_datas); O(struct spa_buffer, datas);
    S(struct spa_data); O(struct spa_data, data); O(struct spa_data, chunk);
    O(struct spa_chunk, offset); O(struct spa_chunk, size);
    C(PW_DIRECTION_INPUT); C(PW_ID_ANY); C(PW_STREAM_FLAG_AUTOCONNECT); C(PW_STREAM_FLAG_MAP_BUFFERS);
    C(SPA_PARAM_EnumFormat);
    printf("key.PW_KEY_MEDIA_TYPE %s\nkey.PW_KEY_MEDIA_CATEGORY %s\nkey.PW_KEY_MEDIA_ROLE %s\n"
           "key.PW_KEY_APP_NAME %s\nkey.PW_KEY_NODE_NAME %s\nkey.PW_KEY_TARGET_OBJECT %s\n",
           PW_KEY_MEDIA_TYPE, PW_KEY_MEDIA_CATEGORY, PW_KEY_MEDIA_ROLE, PW_KEY_APP_NAME, PW_KEY_NODE_NAME,
           PW_KEY_TARGET_OBJECT);

    /* The format the recorder asks for, as its POD bytes. */
    uint8_t buffer[1024];
    struct spa_pod_builder builder = SPA_POD_BUILDER_INIT(buffer, sizeof(buffer));
    struct spa_audio_info_raw info = {0};
    info.format = SPA_AUDIO_FORMAT_F32;
    info.rate = 48000;
    info.channels = 2;
    info.position[0] = SPA_AUDIO_CHANNEL_FL;
    info.position[1] = SPA_AUDIO_CHANNEL_FR;
    const struct spa_pod *pod = spa_format_audio_raw_build(&builder, SPA_PARAM_EnumFormat, &info);
    printf("pod");
    for (uint32_t i = 0; i < SPA_POD_SIZE(pod); i += 4)
        printf(" %u", *(const uint32_t *)((const uint8_t *)pod + i));
    printf("\n");
    return 0;
}
