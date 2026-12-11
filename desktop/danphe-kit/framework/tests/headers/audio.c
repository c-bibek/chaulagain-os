// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

// Prints the sizes, offsets, constants and POD bytes that src/audio/pipewire.rs
// and src/audio/spa.rs declare, from Debian 13's PipeWire and SPA headers.

#include <pipewire/extensions/metadata.h>
#include <pipewire/pipewire.h>
#include <spa/param/audio/format-utils.h>
#include <spa/param/audio/raw.h>
#include <spa/param/profile.h>
#include <spa/param/props.h>
#include <spa/param/route.h>
#include <spa/pod/builder.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>

#define S(ty) printf("sizeof.%s %zu\n", #ty, sizeof(struct ty))
#define O(ty, field) printf("%s.%s %zu\n", #ty, #field, offsetof(struct ty, field))
#define C(name) printf("const.%s %lld\n", #name, (long long)(name))
#define K(name) printf("key.%s %s\n", #name, (name))

int main(void)
{
    S(spa_list);
    S(spa_callbacks);
    S(spa_interface);
    O(spa_interface, version);
    O(spa_interface, cb);
    S(spa_hook);
    O(spa_hook, link);
    O(spa_hook, cb);
    O(spa_hook, removed);
    O(spa_hook, priv);
    S(spa_dict_item);
    S(spa_dict);
    O(spa_dict, flags);
    O(spa_dict, n_items);
    O(spa_dict, items);
    S(spa_param_info);
    O(spa_param_info, id);
    O(spa_param_info, flags);
    S(spa_pod);

    S(pw_core_info);
    O(pw_core_info, id);
    O(pw_core_info, props);
    S(pw_node_info);
    O(pw_node_info, change_mask);
    O(pw_node_info, state);
    O(pw_node_info, props);
    O(pw_node_info, params);
    O(pw_node_info, n_params);
    S(pw_device_info);
    O(pw_device_info, change_mask);
    O(pw_device_info, props);
    O(pw_device_info, params);
    O(pw_device_info, n_params);

    S(pw_core_events);
    O(pw_core_events, info);
    O(pw_core_events, error);
    S(pw_registry_events);
    O(pw_registry_events, global);
    O(pw_registry_events, global_remove);
    S(pw_node_events);
    O(pw_node_events, info);
    O(pw_node_events, param);
    S(pw_device_events);
    O(pw_device_events, info);
    O(pw_device_events, param);
    S(pw_metadata_events);
    O(pw_metadata_events, property);
    S(pw_metadata_methods);
    O(pw_metadata_methods, add_listener);
    O(pw_metadata_methods, set_property);
    O(pw_metadata_methods, clear);
    S(pw_stream_events);
    O(pw_stream_events, state_changed);
    O(pw_stream_events, process);
    S(pw_buffer);
    O(pw_buffer, buffer);
    O(pw_buffer, size);
    O(pw_buffer, requested);
    S(spa_buffer);
    O(spa_buffer, n_datas);
    O(spa_buffer, datas);
    S(spa_data);
    O(spa_data, maxsize);
    O(spa_data, data);
    O(spa_data, chunk);
    S(spa_chunk);
    O(spa_chunk, offset);
    O(spa_chunk, size);
    O(spa_chunk, stride);

    C(PW_ID_CORE);
    C(PW_ID_ANY);
    C(PW_PERM_W);
    C(PW_VERSION_REGISTRY);
    C(PW_VERSION_NODE);
    C(PW_VERSION_DEVICE);
    C(PW_VERSION_METADATA);
    C(PW_VERSION_CORE_EVENTS);
    C(PW_VERSION_REGISTRY_EVENTS);
    C(PW_VERSION_NODE_EVENTS);
    C(PW_VERSION_DEVICE_EVENTS);
    C(PW_VERSION_METADATA_EVENTS);
    C(PW_VERSION_STREAM_EVENTS);
    C(PW_NODE_CHANGE_MASK_STATE);
    C(PW_NODE_CHANGE_MASK_PARAMS);
    C(PW_DEVICE_CHANGE_MASK_PARAMS);
    C(PW_NODE_STATE_SUSPENDED);
    C(PW_NODE_STATE_IDLE);
    C(PW_NODE_STATE_RUNNING);
    C(PW_DIRECTION_INPUT);
    C(PW_DIRECTION_OUTPUT);
    C(PW_STREAM_STATE_STREAMING);
    C(PW_STREAM_FLAG_AUTOCONNECT);
    C(PW_STREAM_FLAG_MAP_BUFFERS);
    C(SPA_PARAM_INFO_READ);
    C(SPA_PARAM_INFO_WRITE);
    C(SPA_DIRECTION_INPUT);
    C(SPA_DIRECTION_OUTPUT);
    C(SPA_AUDIO_MAX_CHANNELS);
    C(SPA_PARAM_Props);
    C(SPA_PARAM_EnumFormat);
    C(SPA_PARAM_EnumProfile);
    C(SPA_PARAM_Profile);
    C(SPA_PARAM_EnumRoute);
    C(SPA_PARAM_Route);
    C(SPA_PARAM_AVAILABILITY_unknown);
    C(SPA_PARAM_AVAILABILITY_no);
    C(SPA_PARAM_AVAILABILITY_yes);
    C(SPA_TYPE_Bool);
    C(SPA_TYPE_Id);
    C(SPA_TYPE_Int);
    C(SPA_TYPE_Float);
    C(SPA_TYPE_String);
    C(SPA_TYPE_Array);
    C(SPA_TYPE_Object);
    C(SPA_TYPE_Pod);
    C(SPA_TYPE_OBJECT_Props);
    C(SPA_TYPE_OBJECT_Format);
    C(SPA_TYPE_OBJECT_ParamProfile);
    C(SPA_TYPE_OBJECT_ParamRoute);
    C(SPA_PROP_volume);
    C(SPA_PROP_mute);
    C(SPA_PROP_channelVolumes);
    C(SPA_PROP_channelMap);
    C(SPA_PARAM_PROFILE_index);
    C(SPA_PARAM_PROFILE_name);
    C(SPA_PARAM_PROFILE_description);
    C(SPA_PARAM_PROFILE_priority);
    C(SPA_PARAM_PROFILE_available);
    C(SPA_PARAM_PROFILE_save);
    C(SPA_PARAM_ROUTE_index);
    C(SPA_PARAM_ROUTE_direction);
    C(SPA_PARAM_ROUTE_device);
    C(SPA_PARAM_ROUTE_name);
    C(SPA_PARAM_ROUTE_description);
    C(SPA_PARAM_ROUTE_priority);
    C(SPA_PARAM_ROUTE_available);
    C(SPA_PARAM_ROUTE_profiles);
    C(SPA_PARAM_ROUTE_props);
    C(SPA_PARAM_ROUTE_devices);
    C(SPA_PARAM_ROUTE_save);
    C(SPA_AUDIO_FORMAT_F32);
    C(SPA_AUDIO_CHANNEL_MONO);
    C(SPA_AUDIO_CHANNEL_FL);
    C(SPA_AUDIO_CHANNEL_FR);

    K(PW_TYPE_INTERFACE_Node);
    K(PW_TYPE_INTERFACE_Device);
    K(PW_TYPE_INTERFACE_Link);
    K(PW_TYPE_INTERFACE_Metadata);
    K(PW_KEY_APP_NAME);
    K(PW_KEY_APP_ID);
    K(PW_KEY_NODE_NAME);
    K(PW_KEY_MEDIA_TYPE);
    K(PW_KEY_MEDIA_CATEGORY);
    K(PW_KEY_MEDIA_ROLE);
    K(PW_KEY_MEDIA_CLASS);
    K(PW_KEY_TARGET_OBJECT);
    K(PW_KEY_OBJECT_SERIAL);
    K(PW_KEY_DEVICE_ID);
    K(PW_KEY_METADATA_NAME);
    K(PW_KEY_LINK_INPUT_NODE);
    K(PW_KEY_LINK_OUTPUT_NODE);

    uint8_t props_buf[256];
    struct spa_pod_builder b1 = SPA_POD_BUILDER_INIT(props_buf, sizeof(props_buf));
    const float vols[2] = {0.125f, 1.0f};
    const struct spa_pod *props = (const struct spa_pod *)spa_pod_builder_add_object(
        &b1, SPA_TYPE_OBJECT_Props, SPA_PARAM_Props, SPA_PROP_channelVolumes,
        SPA_POD_Array(sizeof(float), SPA_TYPE_Float, 2, vols), SPA_PROP_mute, SPA_POD_Bool(true));
    const uint32_t *props_words = (const uint32_t *)props;
    const size_t props_count = (8 + SPA_ROUND_UP_N(props->size, 8)) / 4;
    printf("pod.props");
    for (size_t i = 0; i < props_count; ++i)
        printf(" %u", props_words[i]);
    printf("\n");

    uint8_t fmt_buf[256];
    struct spa_pod_builder b2 = SPA_POD_BUILDER_INIT(fmt_buf, sizeof(fmt_buf));
    struct spa_audio_info_raw info = {0};
    info.format = SPA_AUDIO_FORMAT_F32;
    info.rate = 48000;
    info.channels = 1;
    info.position[0] = SPA_AUDIO_CHANNEL_MONO;
    const struct spa_pod *fmt = spa_format_audio_raw_build(&b2, SPA_PARAM_EnumFormat, &info);
    const uint32_t *fmt_words = (const uint32_t *)fmt;
    const size_t fmt_count = (8 + SPA_ROUND_UP_N(fmt->size, 8)) / 4;
    printf("pod.format");
    for (size_t i = 0; i < fmt_count; ++i)
        printf(" %u", fmt_words[i]);
    printf("\n");
    return 0;
}
