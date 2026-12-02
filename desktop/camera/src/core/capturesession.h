// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

#pragma once

#include "framesource.h"

#include "ui/image.h"

#include <atomic>
#include <functional>
#include <memory>
#include <mutex>
#include <string>
#include <thread>
#include <vector>

namespace camera {

class Recorder;

// A photo the session took.
struct PhotoResult
{
    // Empty when only a thumbnail was asked for.
    std::string path;
    bool saved = false;
    std::string error;
    danphe::ui::Image thumbnail;
};

// The capture thread: pictures from a source, decoded, made ready to show, saved as photos, and handed
// to a recorder.
class CaptureSession
{
public:
    // Each is called on the capture thread.
    struct Events
    {
        std::function<void(const StreamFormat& format)> started;
        // A new picture waits for takePreview(); not called again until it is taken.
        std::function<void()> frameReady;
        // The source failed, and the session ended.
        std::function<void(CameraError error, const std::string& detail)> failed;
        std::function<void(PhotoResult photo)> photoTaken;
    };

    CaptureSession(std::unique_ptr<FrameSource> source, Events events);
    // Stops the thread.
    ~CaptureSession();

    CaptureSession(const CaptureSession&) = delete;
    CaptureSession& operator=(const CaptureSession&) = delete;

    void start();
    void stop();

    // The pictures shown turned left to right, as in a mirror; photos and videos never are.
    void setMirrored(bool mirrored);
    // Swaps the newest picture into the image, if one came since the last call: the image's memory
    // holds a later one.
    bool takePreview(danphe::ui::Image& image);
    // The next picture saved as a JPEG file at the path, with a thumbnail fitting a box of the size;
    // an empty path asks for the thumbnail alone.
    void takePhoto(std::string path, int thumbnailSize);
    // The pictures go to the recorder too while one is set; null stops that. Once this returns, the
    // capture thread has let go of the recorder it had.
    void setRecorder(Recorder* recorder);

private:
    struct PhotoRequest
    {
        std::string path;
        int thumbnailSize = 0;
    };

    void run();
    bool stopping() const { return m_stopping.load(); }

    std::unique_ptr<FrameSource> m_source;
    Events m_events;
    std::thread m_thread;
    std::atomic<bool> m_stopping = false;
    std::atomic<bool> m_mirrored = false;

    std::mutex m_previewMutex;
    danphe::ui::Image m_back;
    danphe::ui::Image m_ready;
    bool m_hasNew = false;
    std::atomic<bool> m_notified = false;

    std::mutex m_requestMutex;
    std::vector<PhotoRequest> m_requests;

    std::mutex m_recorderMutex;
    Recorder* m_recorder = nullptr;
};

} // namespace camera
