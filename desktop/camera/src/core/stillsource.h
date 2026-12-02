// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

#pragma once

#include "framesource.h"

#include "ui/image.h"

#include <condition_variable>
#include <mutex>

namespace camera {

// A still picture standing in for a camera, 30 times a second: for trying the app on a computer
// without one, for pictures of the app that show no one's room, and for the tests.
class StillSource : public FrameSource
{
public:
    explicit StillSource(danphe::ui::Image picture);

    // start() fails with the error, as a busy or broken camera's does.
    void setStartError(CameraError error);
    // After this many frames next() fails with the error, as when a camera is unplugged.
    void failAfter(int frames, CameraError error);
    int framesSent() const;

    CameraError start(StreamFormat& format, std::string& detail) override;
    Wait next(RawFrame& frame, int timeoutMs, CameraError& error) override;
    void release() override {}
    void stop() override;
    void wake() override;

private:
    danphe::ui::Image m_picture;
    CameraError m_startError = CameraError::None;
    int m_failAfter = -1;
    CameraError m_failure = CameraError::None;
    mutable std::mutex m_mutex;
    std::condition_variable m_wakeUp;
    bool m_woken = false;
    bool m_started = false;
    int m_sent = 0;
    int64_t m_dueUs = 0;
};

} // namespace camera
