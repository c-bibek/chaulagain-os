// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

#include "capturesession.h"
#include "picture.h"
#include "recorder.h"

#include <utility>

namespace camera {

// How long the thread waits for a frame before it looks whether it should stop.
static constexpr int kWaitMs = 250;

CaptureSession::CaptureSession(std::unique_ptr<FrameSource> source, Events events)
    : m_source(std::move(source))
    , m_events(std::move(events))
{
}

CaptureSession::~CaptureSession()
{
    stop();
}

void CaptureSession::start()
{
    if (m_thread.joinable() || !m_source)
        return;
    m_stopping = false;
    m_thread = std::thread([this] { run(); });
}

void CaptureSession::stop()
{
    if (!m_thread.joinable())
        return;
    m_stopping = true;
    m_source->wake();
    m_thread.join();
}

void CaptureSession::setMirrored(bool mirrored)
{
    m_mirrored = mirrored;
}

bool CaptureSession::takePreview(danphe::ui::Image& image)
{
    std::lock_guard lock(m_previewMutex);
    m_notified = false;
    if (!m_hasNew)
        return false;
    std::swap(image, m_ready);
    m_hasNew = false;
    return true;
}

void CaptureSession::takePhoto(std::string path, int thumbnailSize)
{
    std::lock_guard lock(m_requestMutex);
    m_requests.push_back({std::move(path), thumbnailSize});
}

void CaptureSession::setRecorder(Recorder* recorder)
{
    std::lock_guard lock(m_recorderMutex);
    m_recorder = recorder;
}

void CaptureSession::run()
{
    StreamFormat format;
    std::string detail;
    const CameraError error = m_source->start(format, detail);
    if (error != CameraError::None) {
        if (!stopping() && m_events.failed)
            m_events.failed(error, detail);
        return;
    }
    if (m_events.started)
        m_events.started(format);

    FrameDecoder decoder;
    PictureScaler scaler;
    while (!stopping()) {
        RawFrame raw;
        CameraError failure = CameraError::None;
        const FrameSource::Wait wait = m_source->next(raw, kWaitMs, failure);
        if (wait == FrameSource::Wait::Failed) {
            if (!stopping() && m_events.failed)
                m_events.failed(failure, {});
            break;
        }
        if (wait != FrameSource::Wait::Frame)
            continue;

        // Everything that reads the frame is done before it goes back to the source.
        if (const AVFrame* picture = decoder.decode(raw)) {
            if (scaler.toImage(picture, m_back, m_mirrored.load())) {
                {
                    std::lock_guard lock(m_previewMutex);
                    std::swap(m_back, m_ready);
                    m_hasNew = true;
                }
                if (!m_notified.exchange(true) && m_events.frameReady)
                    m_events.frameReady();
            }
            {
                std::lock_guard lock(m_recorderMutex);
                if (m_recorder)
                    m_recorder->addVideo(picture, raw.timeUs);
            }
            std::vector<PhotoRequest> requests;
            {
                std::lock_guard lock(m_requestMutex);
                requests.swap(m_requests);
            }
            for (PhotoRequest& request : requests) {
                PhotoResult photo;
                photo.path = std::move(request.path);
                photo.saved = photo.path.empty() || writeJpeg(picture, photo.path, photo.error);
                if (request.thumbnailSize > 0)
                    photo.thumbnail = smallImage(picture, request.thumbnailSize);
                if (m_events.photoTaken)
                    m_events.photoTaken(std::move(photo));
            }
        }
        m_source->release();
    }
    m_source->stop();
}

} // namespace camera
