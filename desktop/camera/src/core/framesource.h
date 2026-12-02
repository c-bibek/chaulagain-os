// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

#pragma once

#include "streamformat.h"

#include <cstddef>
#include <cstdint>
#include <string>

namespace camera {

// Why a camera gives no pictures.
enum class CameraError {
    None,
    // Another program is using it.
    Busy,
    // This user may not open it.
    PermissionDenied,
    // It went away: unplugged, or switched off.
    Disconnected,
    // It sends nothing this app reads.
    Unsupported,
    Failed,
};

// A frame as the source sent it; valid until FrameSource::release().
struct RawFrame
{
    const uint8_t* data = nullptr;
    size_t size = 0;
    StreamFormat format;
    // Bytes from one row to the next, for uncompressed formats.
    int stride = 0;
    // When it was taken, on CLOCK_MONOTONIC, in microseconds.
    int64_t timeUs = 0;
};

// Where pictures come from: a camera, or a still picture standing in for one. Everything but wake()
// is called from one thread, the capture thread.
class FrameSource
{
public:
    enum class Wait {
        Frame,
        Timeout,
        Woken,
        Failed,
    };

    virtual ~FrameSource() = default;

    // Opens it and starts the stream, in the format it gives.
    virtual CameraError start(StreamFormat& format, std::string& detail) = 0;
    // The next frame, waiting up to the timeout; on Failed, why.
    virtual Wait next(RawFrame& frame, int timeoutMs, CameraError& error) = 0;
    // Hands the last frame back.
    virtual void release() = 0;
    virtual void stop() = 0;
    // From any thread: ends a wait in next() early.
    virtual void wake() = 0;
};

// Now on CLOCK_MONOTONIC, in microseconds.
int64_t monotonicMicroseconds();

} // namespace camera
