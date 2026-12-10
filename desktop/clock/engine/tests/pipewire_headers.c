// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

// Prints the offsets, sizes, constants and the format POD the tone player's
// PipeWire declarations rely on, from the installed headers; the test in
// src/pipewire.rs compares them with its own.

#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <pipewire/pipewire.h>
#include <spa/param/audio/format-utils.h>

#define O(type, field) printf("%s.%s %zu\n", #type, #field, offsetof(type, field))
#define S(type) printf("sizeof.%s %zu\n", #type, sizeof(type))
#define C(name) printf("const.%s %lld\n", #name, (long long)(name))
#define K(name) printf("key.%s %s\n", #name, name)

int main(void)
{
    O(struct pw_stream_events, process);
    S(struct pw_stream_events);
    C(PW_VERSION_STREAM_EVENTS);
    O(struct pw_buffer, buffer);
    O(struct pw_buffer, user_data);
    O(struct pw_buffer, size);
    O(struct pw_buffer, requested);
    O(struct pw_buffer, time);
    S(struct pw_buffer);
    O(struct spa_buffer, n_datas);
    O(struct spa_buffer, datas);
    S(struct spa_data);
    O(struct spa_data, maxsize);
    O(struct spa_data, data);
    O(struct spa_data, chunk);
    O(struct spa_chunk, offset);
    O(struct spa_chunk, size);
    O(struct spa_chunk, stride);
    C(PW_DIRECTION_OUTPUT);
    C(PW_ID_ANY);
    C(PW_STREAM_FLAG_AUTOCONNECT);
    C(PW_STREAM_FLAG_MAP_BUFFERS);
    C(PW_STREAM_FLAG_RT_PROCESS);
    C(SPA_PARAM_EnumFormat);
    K(PW_KEY_MEDIA_TYPE);
    K(PW_KEY_MEDIA_CATEGORY);
    K(PW_KEY_MEDIA_ROLE);
    K(PW_KEY_APP_NAME);
    K(PW_KEY_APP_ID);
    K(PW_KEY_APP_ICON_NAME);
    K(PW_KEY_NODE_NAME);
    K(PW_KEY_NODE_LATENCY);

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
