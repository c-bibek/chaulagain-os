// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

#include "stillsource.h"

#include <algorithm>
#include <chrono>
#include <utility>

namespace camera {

static constexpr int64_t kFrameIntervalUs = 1000000 / 30;

StillSource::StillSource(danphe::ui::Image picture)
    : m_picture(std::move(picture))
{
}

void StillSource::setStartError(CameraError error)
{
    std::lock_guard lock(m_mutex);
    m_startError = error;
}

void StillSource::failAfter(int frames, CameraError error)
{
    std::lock_guard lock(m_mutex);
    m_failAfter = frames;
    m_failure = error;
}

int StillSource::framesSent() const
{
    std::lock_guard lock(m_mutex);
    return m_sent;
}

CameraError StillSource::start(StreamFormat& format, std::string& detail)
{
    std::lock_guard lock(m_mutex);
    if (m_startError != CameraError::None) {
        detail = "as asked";
        return m_startError;
    }
    if (m_picture.isNull())
        return CameraError::Unsupported;
    format = {kArgb, m_picture.width(), m_picture.height(), 1, 30};
    m_started = true;
    m_dueUs = monotonicMicroseconds();
    return CameraError::None;
}

FrameSource::Wait StillSource::next(RawFrame& frame, int timeoutMs, CameraError& error)
{
    std::unique_lock lock(m_mutex);
    if (!m_started) {
        error = CameraError::Failed;
        return Wait::Failed;
    }
    if (m_failAfter >= 0 && m_sent >= m_failAfter) {
        error = m_failure;
        return Wait::Failed;
    }
    const int64_t now = monotonicMicroseconds();
    const int64_t waitUs = std::min<int64_t>(m_dueUs - now, int64_t(timeoutMs) * 1000);
    if (waitUs > 0)
        m_wakeUp.wait_for(lock, std::chrono::microseconds(waitUs), [this] { return m_woken; });
    if (m_woken) {
        m_woken = false;
        return Wait::Woken;
    }
    if (monotonicMicroseconds() < m_dueUs)
        return Wait::Timeout;
    m_dueUs += kFrameIntervalUs;
    // A slow reader skips frames rather than catching up on them.
    if (m_dueUs < monotonicMicroseconds())
        m_dueUs = monotonicMicroseconds() + kFrameIntervalUs;
    ++m_sent;
    frame.data = reinterpret_cast<const uint8_t*>(m_picture.bits());
    frame.size = size_t(m_picture.width()) * size_t(m_picture.height()) * 4;
    frame.format = {kArgb, m_picture.width(), m_picture.height(), 1, 30};
    frame.stride = m_picture.width() * 4;
    frame.timeUs = monotonicMicroseconds();
    return Wait::Frame;
}

void StillSource::stop()
{
    std::lock_guard lock(m_mutex);
    m_started = false;
}

void StillSource::wake()
{
    {
        std::lock_guard lock(m_mutex);
        m_woken = true;
    }
    m_wakeUp.notify_all();
}

} // namespace camera
