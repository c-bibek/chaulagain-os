// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

#include "audiocapture.h"
#include "framesource.h"

#include <algorithm>
#include <mutex>
#include <utility>

#include <pipewire/pipewire.h>
#include <spa/param/audio/format-utils.h>

namespace camera {

const pw_stream_events& AudioCapture::streamEvents()
{
    static const pw_stream_events events = [] {
        pw_stream_events events{};
        events.version = PW_VERSION_STREAM_EVENTS;
        events.process = &AudioCapture::process;
        return events;
    }();
    return events;
}

AudioCapture::AudioCapture(Sink sink)
    : m_sink(std::move(sink))
{
}

AudioCapture::~AudioCapture()
{
    stop();
}

bool AudioCapture::start()
{
    if (m_stream)
        return true;
    static std::once_flag initialized;
    std::call_once(initialized, [] { pw_init(nullptr, nullptr); });

    m_loop = pw_thread_loop_new("danphe-camera-sound", nullptr);
    if (!m_loop)
        return false;
    pw_properties* properties = pw_properties_new(
            PW_KEY_MEDIA_TYPE, "Audio",
            PW_KEY_MEDIA_CATEGORY, "Capture",
            PW_KEY_APP_NAME, "Camera",
            PW_KEY_APP_ID, "danphe-camera",
            PW_KEY_APP_ICON_NAME, "accessories-camera",
            PW_KEY_NODE_NAME, "danphe-camera-sound",
            nullptr);
    pw_thread_loop_lock(m_loop);
    m_stream = pw_stream_new_simple(pw_thread_loop_get_loop(m_loop), "Recording", properties, &streamEvents(), this);
    if (!m_stream) {
        pw_thread_loop_unlock(m_loop);
        stop();
        return false;
    }
    uint8_t buffer[1024];
    spa_pod_builder builder = SPA_POD_BUILDER_INIT(buffer, sizeof(buffer));
    spa_audio_info_raw info{};
    info.format = SPA_AUDIO_FORMAT_F32;
    info.rate = 48000;
    info.channels = 1;
    info.position[0] = SPA_AUDIO_CHANNEL_MONO;
    const spa_pod* params[] = {spa_format_audio_raw_build(&builder, SPA_PARAM_EnumFormat, &info)};
    const int connected = pw_stream_connect(
            m_stream, PW_DIRECTION_INPUT, PW_ID_ANY,
            pw_stream_flags(PW_STREAM_FLAG_AUTOCONNECT | PW_STREAM_FLAG_MAP_BUFFERS | PW_STREAM_FLAG_RT_PROCESS),
            params, 1);
    pw_thread_loop_unlock(m_loop);
    if (connected < 0 || pw_thread_loop_start(m_loop) < 0) {
        stop();
        return false;
    }
    return true;
}

void AudioCapture::stop()
{
    if (m_loop)
        pw_thread_loop_stop(m_loop);
    if (m_stream)
        pw_stream_destroy(m_stream);
    if (m_loop)
        pw_thread_loop_destroy(m_loop);
    m_stream = nullptr;
    m_loop = nullptr;
}

void AudioCapture::process(void* data)
{
    auto* capture = static_cast<AudioCapture*>(data);
    pw_buffer* buffer = pw_stream_dequeue_buffer(capture->m_stream);
    if (!buffer)
        return;
    const spa_data& plane = buffer->buffer->datas[0];
    if (plane.data && plane.chunk && capture->m_sink) {
        const uint32_t offset = std::min(plane.chunk->offset, plane.maxsize);
        const uint32_t size = std::min(plane.chunk->size, plane.maxsize - offset);
        const auto* samples = reinterpret_cast<const float*>(static_cast<const uint8_t*>(plane.data) + offset);
        if (size >= sizeof(float))
            capture->m_sink(samples, size / sizeof(float), monotonicMicroseconds());
    }
    pw_stream_queue_buffer(capture->m_stream, buffer);
}

} // namespace camera
