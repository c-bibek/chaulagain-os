// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

#pragma once

#include "picture.h"

#include <condition_variable>
#include <cstdint>
#include <deque>
#include <functional>
#include <mutex>
#include <string>
#include <thread>
#include <vector>

struct AVCodecContext;
struct AVFormatContext;
struct AVFrame;
struct AVPacket;
struct AVStream;

namespace camera {

struct RecordingSettings
{
    // The MP4 file to write.
    std::string path;
    // The camera's picture size; the video takes it rounded down to even numbers.
    int width = 0;
    int height = 0;
    double framesPerSecond = 30;
    // With a sound track.
    bool audio = false;
};

// Writes pictures and sound to an MP4 file, as H.264 and AAC, encoding on a thread of its own: first to
// a hidden name beside the file, renamed when the file is complete.
class Recorder
{
public:
    static constexpr int kAudioRate = 48000;

    explicit Recorder(RecordingSettings settings);
    // A recorder not finished leaves no file.
    ~Recorder();

    Recorder(const Recorder&) = delete;
    Recorder& operator=(const Recorder&) = delete;

    // Opens the file and the encoders; false with the reason.
    bool open(std::string& error);
    bool hasAudio() const;

    // The picture taken at the time (CLOCK_MONOTONIC, microseconds). From one thread only, the
    // capture thread; the first picture starts the recording's clock.
    void addVideo(const AVFrame* picture, int64_t timeUs);
    // Mono samples, the last of them heard at the time. From any thread; sound before the first
    // picture is left out.
    void addAudio(const float* samples, size_t count, int64_t timeUs);

    // Encodes what is waiting and completes the file, on the recorder's thread, then calls done there.
    void finish(std::function<void(bool saved, const std::string& error)> done);
    // Blocks until finish() has completed.
    void wait();

    // Encoding or writing failed; the reason.
    bool failed() const;
    std::string failure() const;
    // Pictures left out because the encoder fell behind.
    int droppedFrames() const;

private:
    struct Item
    {
        FramePtr video;
        std::vector<float> audio;
        int64_t timeUs = 0;
    };

    void run();
    void encodeVideo(AVFrame* frame);
    void encodeAudio(const Item& item, int64_t startUs);
    void flushAudio();
    bool send(AVCodecContext* context, AVFrame* frame, AVStream* stream);
    bool completeFile();
    void fail(const std::string& what, int code);
    void release();

    RecordingSettings m_settings;
    std::string m_temporary;

    AVFormatContext* m_format = nullptr;
    AVCodecContext* m_video = nullptr;
    AVCodecContext* m_audio = nullptr;
    AVStream* m_videoStream = nullptr;
    AVStream* m_audioStream = nullptr;
    AVPacket* m_packet = nullptr;
    FramePtr m_audioFrame;
    bool m_completed = false;
    // The capture thread's.
    PictureScaler m_scaler;

    // The encoding thread's.
    int64_t m_lastVideoPts = -1;
    int64_t m_audioNextPts = -1;
    std::vector<float> m_pendingAudio;
    bool m_wroteVideo = false;

    mutable std::mutex m_mutex;
    std::condition_variable m_wake;
    std::condition_variable m_doneWake;
    std::deque<Item> m_queue;
    int m_queuedVideo = 0;
    int m_dropped = 0;
    int64_t m_startUs = -1;
    bool m_finishing = false;
    bool m_abandoned = false;
    bool m_done = false;
    bool m_failed = false;
    std::string m_failure;
    std::function<void(bool, const std::string&)> m_onDone;
    std::thread m_thread;
};

} // namespace camera
