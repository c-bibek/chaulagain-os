// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

#pragma once

#include <cstddef>
#include <cstdint>
#include <functional>

struct pw_stream;
struct pw_stream_events;
struct pw_thread_loop;

namespace camera {

// Sound from the default microphone, mono at 48 kHz, through PipeWire.
class AudioCapture
{
public:
    // On PipeWire's thread: samples, the last of them heard at the time (CLOCK_MONOTONIC, microseconds).
    using Sink = std::function<void(const float* samples, size_t count, int64_t timeUs)>;

    explicit AudioCapture(Sink sink);
    ~AudioCapture();

    AudioCapture(const AudioCapture&) = delete;
    AudioCapture& operator=(const AudioCapture&) = delete;

    // False when there is no sound server to ask.
    bool start();
    // The sink is not called once this returns.
    void stop();

private:
    static const pw_stream_events& streamEvents();
    static void process(void* data);

    Sink m_sink;
    pw_thread_loop* m_loop = nullptr;
    pw_stream* m_stream = nullptr;
};

} // namespace camera
