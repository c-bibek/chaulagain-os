/* SPDX-FileCopyrightText: 2026 Chaulagain OS
 * SPDX-License-Identifier: BSD-3-Clause
 *
 * Prints what src/ffi declares by hand, as the C headers have it: struct
 * offsets and sizes, constants, and the PipeWire parameters the screen
 * cast streams build, word by word, with SPA's own builder; then what
 * SPA's parser reads out of the formats a consumer may settle on. The
 * Rust side prints the same lines from its declarations (src/ffi.rs) and
 * the two are compared; headers.expected is this program's output with
 * Debian 13's headers.
 *
 *   cc -o headers headers.c $(pkg-config --cflags libpipewire-0.3 gbm libdrm)
 */

/* memfd_create and the file seals. */
#define _GNU_SOURCE

#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>

#include <drm_fourcc.h>
#include <fcntl.h>
#include <gbm.h>
#include <pipewire/pipewire.h>
#include <spa/buffer/meta.h>
#include <spa/param/video/format-utils.h>
#include <spa/pod/builder.h>
#include <spa/utils/hook.h>
#include <sys/mman.h>

#define O(type, name, field) printf("%s.%s %zu\n", name, #field, offsetof(type, field))
#define S(type, name) printf("sizeof.%s %zu\n", name, sizeof(type))
#define C(name) printf("const.%s %lld\n", #name, (long long)(name))
#define K(name) printf("key.%s %s\n", #name, name)

/* Two tiled modifiers of one vendor, as drm_fourcc.h numbers them. */
#define TILED_X ((1ULL << 56) | 1)
#define TILED_Y ((1ULL << 56) | 2)

static void words(const char *name, const struct spa_pod *pod)
{
    const uint32_t *word = (const uint32_t *)pod;
    printf("pod.%s", name);
    for (uint32_t i = 0; i < SPA_POD_SIZE(pod) / 4; ++i)
        printf(" %u", word[i]);
    printf("\n");
}

/* The screen cast stream's EnumFormat parameters (screencaststream.cpp's
 * buildFormats), for a 1366x768 output at up to 60 frames a second whose
 * compositor offers ARGB8888 with two modifiers, XRGB8888 linear, NV12
 * (no SPA format of ours) and ABGR8888 with no modifiers. */
static const struct {
    uint32_t format;
    uint32_t count;
    uint64_t modifiers[2];
} offered[] = {
    {DRM_FORMAT_ARGB8888, 2, {TILED_X, DRM_FORMAT_MOD_LINEAR}},
    {DRM_FORMAT_XRGB8888, 1, {DRM_FORMAT_MOD_LINEAR, 0}},
    {DRM_FORMAT_NV12, 1, {DRM_FORMAT_MOD_LINEAR, 0}},
    {DRM_FORMAT_ABGR8888, 0, {0, 0}},
};

static enum spa_video_format spa_format(uint32_t drm)
{
    switch (drm) {
    case DRM_FORMAT_ARGB8888:
        return SPA_VIDEO_FORMAT_BGRA;
    case DRM_FORMAT_XRGB8888:
        return SPA_VIDEO_FORMAT_BGRx;
    default:
        return SPA_VIDEO_FORMAT_UNKNOWN;
    }
}

static void timing(struct spa_pod_builder *b, struct spa_pod_frame *frame, int max_framerate)
{
    const struct spa_rectangle size = {1366, 768};
    const struct spa_fraction variable = {0, 1};
    const struct spa_fraction minimum = {1, 1};
    const struct spa_fraction maximum = {(uint32_t)max_framerate, 1};
    spa_pod_builder_add(b, SPA_FORMAT_VIDEO_size, SPA_POD_Rectangle(&size), SPA_FORMAT_VIDEO_framerate,
                        SPA_POD_Fraction(&variable), SPA_FORMAT_VIDEO_maxFramerate,
                        SPA_POD_CHOICE_RANGE_Fraction(&maximum, &minimum, &maximum), 0);
    words("format", spa_pod_builder_pop(b, frame));
}

static void begin(struct spa_pod_builder *b, struct spa_pod_frame *frame, enum spa_video_format format)
{
    spa_pod_builder_push_object(b, frame, SPA_TYPE_OBJECT_Format, SPA_PARAM_EnumFormat);
    spa_pod_builder_add(b, SPA_FORMAT_mediaType, SPA_POD_Id(SPA_MEDIA_TYPE_video), SPA_FORMAT_mediaSubtype,
                        SPA_POD_Id(SPA_MEDIA_SUBTYPE_raw), SPA_FORMAT_VIDEO_format, SPA_POD_Id(format), 0);
}

static void formats(int fixate, int dmabuf)
{
    uint8_t storage[4096];
    struct spa_pod_builder builder = SPA_POD_BUILDER_INIT(storage, sizeof(storage));
    struct spa_pod_builder *b = &builder;
    printf("formats fixate=%d dmabuf=%d\n", fixate, dmabuf);
    if (fixate) {
        struct spa_pod_frame frame;
        begin(b, &frame, spa_format(DRM_FORMAT_XRGB8888));
        spa_pod_builder_prop(b, SPA_FORMAT_VIDEO_modifier, SPA_POD_PROP_FLAG_MANDATORY);
        spa_pod_builder_long(b, (int64_t)TILED_Y);
        timing(b, &frame, 60);
    }
    if (dmabuf) {
        for (size_t i = 0; i < sizeof(offered) / sizeof(offered[0]); ++i) {
            if (spa_format(offered[i].format) == SPA_VIDEO_FORMAT_UNKNOWN || offered[i].count == 0)
                continue;
            struct spa_pod_frame frame, choice;
            begin(b, &frame, spa_format(offered[i].format));
            spa_pod_builder_prop(b, SPA_FORMAT_VIDEO_modifier,
                                 SPA_POD_PROP_FLAG_MANDATORY | SPA_POD_PROP_FLAG_DONT_FIXATE);
            spa_pod_builder_push_choice(b, &choice, SPA_CHOICE_Enum, 0);
            spa_pod_builder_long(b, (int64_t)offered[i].modifiers[0]);
            for (uint32_t m = 0; m < offered[i].count; ++m)
                spa_pod_builder_long(b, (int64_t)offered[i].modifiers[m]);
            spa_pod_builder_pop(b, &choice);
            timing(b, &frame, 60);
        }
    }
    struct spa_pod_frame frame;
    spa_pod_builder_push_object(b, &frame, SPA_TYPE_OBJECT_Format, SPA_PARAM_EnumFormat);
    spa_pod_builder_add(b, SPA_FORMAT_mediaType, SPA_POD_Id(SPA_MEDIA_TYPE_video), SPA_FORMAT_mediaSubtype,
                        SPA_POD_Id(SPA_MEDIA_SUBTYPE_raw), SPA_FORMAT_VIDEO_format,
                        SPA_POD_CHOICE_ENUM_Id(3, SPA_VIDEO_FORMAT_BGRA, SPA_VIDEO_FORMAT_BGRA, SPA_VIDEO_FORMAT_BGRx),
                        0);
    timing(b, &frame, 60);
}

/* handleFormat's Buffers and Meta parameters. */
static void buffers(int dmabuf, int blocks, int width, int height)
{
    const int stride = width * 4;
    const int size = stride * height;
    const uint32_t data_type = dmabuf ? 1 << SPA_DATA_DmaBuf : 1 << SPA_DATA_MemFd;
    uint8_t storage[2048];
    struct spa_pod_builder builder = SPA_POD_BUILDER_INIT(storage, sizeof(storage));
    printf("buffers dmabuf=%d blocks=%d size=%dx%d\n", dmabuf, blocks, width, height);
    struct spa_pod_frame frame;
    spa_pod_builder_push_object(&builder, &frame, SPA_TYPE_OBJECT_ParamBuffers, SPA_PARAM_Buffers);
    spa_pod_builder_add(&builder, SPA_PARAM_BUFFERS_buffers, SPA_POD_CHOICE_RANGE_Int(4, 2, 8),
                        SPA_PARAM_BUFFERS_blocks, SPA_POD_Int(blocks), 0);
    if (!dmabuf)
        spa_pod_builder_add(&builder, SPA_PARAM_BUFFERS_size, SPA_POD_Int(size), SPA_PARAM_BUFFERS_stride,
                            SPA_POD_Int(stride), 0);
    spa_pod_builder_add(&builder, SPA_PARAM_BUFFERS_align, SPA_POD_Int(16), SPA_PARAM_BUFFERS_dataType,
                        SPA_POD_CHOICE_FLAGS_Int(data_type), 0);
    words("buffers", spa_pod_builder_pop(&builder, &frame));
    words("meta", spa_pod_builder_add_object(&builder, SPA_TYPE_OBJECT_ParamMeta, SPA_PARAM_Meta,
                                             SPA_PARAM_META_type, SPA_POD_Id(SPA_META_Header),
                                             SPA_PARAM_META_size, SPA_POD_Int(sizeof(struct spa_meta_header))));
    words("meta", spa_pod_builder_add_object(&builder, SPA_TYPE_OBJECT_ParamMeta, SPA_PARAM_Meta,
                                             SPA_PARAM_META_type, SPA_POD_Id(SPA_META_VideoTransform),
                                             SPA_PARAM_META_size,
                                             SPA_POD_Int(sizeof(struct spa_meta_videotransform))));
    words("meta", spa_pod_builder_add_object(
                          &builder, SPA_TYPE_OBJECT_ParamMeta, SPA_PARAM_Meta, SPA_PARAM_META_type,
                          SPA_POD_Id(SPA_META_VideoDamage), SPA_PARAM_META_size,
                          SPA_POD_CHOICE_RANGE_Int(sizeof(struct spa_meta_region) * 16, sizeof(struct spa_meta_region),
                                                   sizeof(struct spa_meta_region) * 16)));
}

/* A Format a consumer settled on, and what spa_format_video_raw_parse and
 * the stream read from it. */
static void parsed(const char *name, const struct spa_pod *pod)
{
    words(name, pod);
    struct spa_video_info_raw info;
    memset(&info, 0, sizeof(info));
    const int result = spa_format_video_raw_parse(pod, &info);
    printf("parse.%s %d format=%u modifier=%llu size=%ux%u framerate=%u/%u max=%u/%u\n", name, result < 0 ? -1 : 0,
           info.format, (unsigned long long)info.modifier, info.size.width, info.size.height, info.framerate.num,
           info.framerate.denom, info.max_framerate.num, info.max_framerate.denom);
    const struct spa_pod_prop *modifier = spa_pod_find_prop(pod, NULL, SPA_FORMAT_VIDEO_modifier);
    if (!modifier) {
        printf("modifier.%s none\n", name);
        return;
    }
    printf("modifier.%s flags=%u", name, modifier->flags);
    if (modifier->value.type == SPA_TYPE_Choice) {
        const struct spa_pod *choice = &modifier->value;
        const uint32_t count = SPA_POD_CHOICE_N_VALUES(choice);
        const int64_t *values = (const int64_t *)SPA_POD_CHOICE_VALUES(choice);
        printf(" choice=%u count=%u", SPA_POD_CHOICE_TYPE(choice), count);
        for (uint32_t i = 0; i < count; ++i)
            printf(" %llu", (unsigned long long)values[i]);
    }
    printf("\n");
}

static void settled(void)
{
    uint8_t storage[2048];
    struct spa_pod_builder builder = SPA_POD_BUILDER_INIT(storage, sizeof(storage));
    struct spa_pod_builder *b = &builder;
    const struct spa_rectangle size = {1920, 1080};
    const struct spa_fraction zero = {0, 1};
    const struct spa_fraction thirty = {30, 1};
    const struct spa_fraction sixty = {60, 1};
    struct spa_pod_frame frame, choice;

    /* Memory, everything fixed. */
    parsed("shm", spa_pod_builder_add_object(
                          b, SPA_TYPE_OBJECT_Format, SPA_PARAM_Format, SPA_FORMAT_mediaType,
                          SPA_POD_Id(SPA_MEDIA_TYPE_video), SPA_FORMAT_mediaSubtype, SPA_POD_Id(SPA_MEDIA_SUBTYPE_raw),
                          SPA_FORMAT_VIDEO_format, SPA_POD_Id(SPA_VIDEO_FORMAT_BGRx), SPA_FORMAT_VIDEO_size,
                          SPA_POD_Rectangle(&size), SPA_FORMAT_VIDEO_framerate, SPA_POD_Fraction(&zero),
                          SPA_FORMAT_VIDEO_maxFramerate, SPA_POD_Fraction(&thirty)));

    /* A DMA-BUF modifier fixed, the rate still a range (not read). */
    spa_pod_builder_push_object(b, &frame, SPA_TYPE_OBJECT_Format, SPA_PARAM_Format);
    spa_pod_builder_add(b, SPA_FORMAT_mediaType, SPA_POD_Id(SPA_MEDIA_TYPE_video), SPA_FORMAT_mediaSubtype,
                        SPA_POD_Id(SPA_MEDIA_SUBTYPE_raw), SPA_FORMAT_VIDEO_format, SPA_POD_Id(SPA_VIDEO_FORMAT_BGRA),
                        0);
    spa_pod_builder_prop(b, SPA_FORMAT_VIDEO_modifier, SPA_POD_PROP_FLAG_MANDATORY);
    spa_pod_builder_long(b, (int64_t)TILED_X);
    spa_pod_builder_add(b, SPA_FORMAT_VIDEO_size, SPA_POD_Rectangle(&size), SPA_FORMAT_VIDEO_maxFramerate,
                        SPA_POD_CHOICE_RANGE_Fraction(&sixty, &thirty, &sixty), 0);
    parsed("fixed", spa_pod_builder_pop(b, &frame));

    /* Modifiers left to the producer: a choice with DONT_FIXATE; the rate
     * in a choice of none. */
    spa_pod_builder_push_object(b, &frame, SPA_TYPE_OBJECT_Format, SPA_PARAM_Format);
    spa_pod_builder_add(b, SPA_FORMAT_mediaType, SPA_POD_Id(SPA_MEDIA_TYPE_video), SPA_FORMAT_mediaSubtype,
                        SPA_POD_Id(SPA_MEDIA_SUBTYPE_raw), SPA_FORMAT_VIDEO_format, SPA_POD_Id(SPA_VIDEO_FORMAT_BGRx),
                        0);
    spa_pod_builder_prop(b, SPA_FORMAT_VIDEO_modifier, SPA_POD_PROP_FLAG_MANDATORY | SPA_POD_PROP_FLAG_DONT_FIXATE);
    spa_pod_builder_push_choice(b, &choice, SPA_CHOICE_Enum, 0);
    spa_pod_builder_long(b, (int64_t)TILED_Y);
    spa_pod_builder_long(b, (int64_t)TILED_Y);
    spa_pod_builder_long(b, (int64_t)TILED_X);
    spa_pod_builder_long(b, (int64_t)DRM_FORMAT_MOD_LINEAR);
    spa_pod_builder_pop(b, &choice);
    spa_pod_builder_prop(b, SPA_FORMAT_VIDEO_size, 0);
    spa_pod_builder_push_choice(b, &choice, SPA_CHOICE_None, 0);
    spa_pod_builder_rectangle(b, 1280, 720);
    spa_pod_builder_pop(b, &choice);
    spa_pod_builder_add(b, SPA_FORMAT_VIDEO_maxFramerate, SPA_POD_Fraction(&sixty), 0);
    parsed("choose", spa_pod_builder_pop(b, &frame));

    /* Not a format object at all. */
    parsed("other", spa_pod_builder_add_object(b, SPA_TYPE_OBJECT_ParamMeta, SPA_PARAM_Meta, SPA_PARAM_META_type,
                                               SPA_POD_Id(SPA_META_Header)));
}

int main(void)
{
    S(struct spa_list, "struct spa_list");
    O(struct spa_hook, "struct spa_hook", link);
    O(struct spa_hook, "struct spa_hook", cb);
    O(struct spa_hook, "struct spa_hook", removed);
    O(struct spa_hook, "struct spa_hook", priv);
    S(struct spa_hook, "struct spa_hook");
    O(struct pw_core_events, "struct pw_core_events", error);
    S(struct pw_core_events, "struct pw_core_events");
    C(PW_VERSION_CORE_EVENTS);
    O(struct pw_stream_events, "struct pw_stream_events", state_changed);
    O(struct pw_stream_events, "struct pw_stream_events", param_changed);
    O(struct pw_stream_events, "struct pw_stream_events", add_buffer);
    O(struct pw_stream_events, "struct pw_stream_events", remove_buffer);
    O(struct pw_stream_events, "struct pw_stream_events", process);
    S(struct pw_stream_events, "struct pw_stream_events");
    C(PW_VERSION_STREAM_EVENTS);
    O(struct pw_buffer, "struct pw_buffer", buffer);
    O(struct pw_buffer, "struct pw_buffer", user_data);
    O(struct spa_buffer, "struct spa_buffer", n_metas);
    O(struct spa_buffer, "struct spa_buffer", n_datas);
    O(struct spa_buffer, "struct spa_buffer", metas);
    O(struct spa_buffer, "struct spa_buffer", datas);
    O(struct spa_meta, "struct spa_meta", type);
    O(struct spa_meta, "struct spa_meta", size);
    O(struct spa_meta, "struct spa_meta", data);
    S(struct spa_meta, "struct spa_meta");
    O(struct spa_data, "struct spa_data", type);
    O(struct spa_data, "struct spa_data", flags);
    O(struct spa_data, "struct spa_data", fd);
    O(struct spa_data, "struct spa_data", mapoffset);
    O(struct spa_data, "struct spa_data", maxsize);
    O(struct spa_data, "struct spa_data", data);
    O(struct spa_data, "struct spa_data", chunk);
    S(struct spa_data, "struct spa_data");
    O(struct spa_chunk, "struct spa_chunk", offset);
    O(struct spa_chunk, "struct spa_chunk", size);
    O(struct spa_chunk, "struct spa_chunk", stride);
    O(struct spa_chunk, "struct spa_chunk", flags);
    O(struct spa_meta_header, "struct spa_meta_header", flags);
    O(struct spa_meta_header, "struct spa_meta_header", offset);
    O(struct spa_meta_header, "struct spa_meta_header", pts);
    O(struct spa_meta_header, "struct spa_meta_header", dts_offset);
    O(struct spa_meta_header, "struct spa_meta_header", seq);
    S(struct spa_meta_header, "struct spa_meta_header");
    S(struct spa_meta_videotransform, "struct spa_meta_videotransform");
    S(struct spa_meta_region, "struct spa_meta_region");
    O(struct spa_region, "struct spa_region", position);
    O(struct spa_region, "struct spa_region", size);

    C(PW_DIRECTION_OUTPUT);
    C(PW_ID_ANY);
    C(PW_ID_CORE);
    C(PW_STREAM_FLAG_DRIVER);
    C(PW_STREAM_FLAG_ALLOC_BUFFERS);
    C(PW_STREAM_STATE_ERROR);
    C(PW_STREAM_STATE_UNCONNECTED);
    C(PW_STREAM_STATE_CONNECTING);
    C(PW_STREAM_STATE_PAUSED);
    C(PW_STREAM_STATE_STREAMING);
    C(SPA_ID_INVALID);
    C(SPA_PARAM_Format);
    C(SPA_DATA_MemFd);
    C(SPA_DATA_DmaBuf);
    C(SPA_DATA_FLAG_READABLE);
    C(SPA_DATA_FLAG_MAPPABLE);
    C(SPA_DATA_FLAG_READWRITE);
    C(SPA_CHUNK_FLAG_NONE);
    C(SPA_META_Header);
    C(SPA_META_VideoDamage);
    C(SPA_META_VideoTransform);
    C(SPA_TYPE_Choice);
    C(SPA_VIDEO_FORMAT_UNKNOWN);
    C(SPA_VIDEO_FORMAT_BGRA);
    C(SPA_VIDEO_FORMAT_BGRx);
    C(SPA_FORMAT_VIDEO_modifier);
    C(SPA_POD_PROP_FLAG_DONT_FIXATE);
    K(PW_KEY_MEDIA_CLASS);
    K(PW_KEY_MEDIA_ROLE);
    K(PW_KEY_NODE_NAME);
    K(PW_KEY_NODE_DESCRIPTION);

    C(GBM_BO_USE_RENDERING);
    C(GBM_BO_USE_LINEAR);
    C(DRM_FORMAT_ARGB8888);
    C(DRM_FORMAT_XRGB8888);
    C(DRM_FORMAT_INVALID);
    C(DRM_FORMAT_MOD_LINEAR);
    C(DRM_FORMAT_MOD_INVALID);
    C(MFD_CLOEXEC);
    C(MFD_ALLOW_SEALING);
    C(F_ADD_SEALS);
    C(F_SEAL_SHRINK);
    C(F_SEAL_SEAL);

    formats(0, 0);
    formats(0, 1);
    formats(1, 1);
    buffers(0, 1, 1366, 768);
    buffers(1, 2, 1920, 1080);
    settled();
    return 0;
}
