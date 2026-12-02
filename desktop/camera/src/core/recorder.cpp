// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

#include "recorder.h"

#include <algorithm>
#include <cerrno>
#include <cmath>
#include <cstdio>
#include <cstring>
#include <filesystem>
#include <utility>

extern "C" {
#include <libavcodec/avcodec.h>
#include <libavformat/avformat.h>
#include <libavutil/channel_layout.h>
#include <libavutil/mathematics.h>
}

namespace camera {

// Pictures waiting for the encoder at most; while it is that far behind, new ones are left out.
static constexpr int kMostQueuedFrames = 45;
static constexpr AVRational kVideoTimeBase{1, 90000};
static constexpr AVRational kMicroseconds{1, 1000000};

Recorder::Recorder(RecordingSettings settings)
    : m_settings(std::move(settings))
{
}

Recorder::~Recorder()
{
    {
        std::lock_guard lock(m_mutex);
        if (!m_finishing) {
            m_finishing = true;
            m_abandoned = true;
        }
    }
    m_wake.notify_all();
    if (m_thread.joinable())
        m_thread.join();
    release();
    if (!m_completed && !m_temporary.empty())
        std::remove(m_temporary.c_str());
}

void Recorder::release()
{
    avcodec_free_context(&m_video);
    avcodec_free_context(&m_audio);
    av_packet_free(&m_packet);
    m_audioFrame.reset();
    if (m_format) {
        if (m_format->pb)
            avio_closep(&m_format->pb);
        avformat_free_context(m_format);
        m_format = nullptr;
    }
}

bool Recorder::open(std::string& error)
{
    const std::filesystem::path target(m_settings.path);
    m_temporary = (target.parent_path() / ("." + target.filename().string() + ".part")).string();
    int result = avformat_alloc_output_context2(&m_format, nullptr, "mp4", m_temporary.c_str());
    if (result < 0 || !m_format) {
        error = "MP4 files cannot be written: " + errorText(result);
        return false;
    }

    const AVCodec* codec = avcodec_find_encoder_by_name("libx264");
    if (!codec)
        codec = avcodec_find_encoder(AV_CODEC_ID_H264);
    if (!codec)
        codec = avcodec_find_encoder(AV_CODEC_ID_MPEG4);
    if (!codec) {
        error = "there is no video encoder";
        return false;
    }
    const double rate = m_settings.framesPerSecond > 0 ? m_settings.framesPerSecond : 30;
    m_video = avcodec_alloc_context3(codec);
    if (!m_video) {
        error = "out of memory";
        return false;
    }
    m_video->width = std::max(2, m_settings.width & ~1);
    m_video->height = std::max(2, m_settings.height & ~1);
    m_video->pix_fmt = AV_PIX_FMT_YUV420P;
    m_video->time_base = kVideoTimeBase;
    m_video->framerate = av_d2q(rate, 1001000);
    m_video->gop_size = std::max(1, int(std::lround(rate * 2)));
    m_video->color_range = AVCOL_RANGE_MPEG;
    m_video->colorspace = AVCOL_SPC_SMPTE170M;
    m_video->color_primaries = AVCOL_PRI_SMPTE170M;
    m_video->color_trc = AVCOL_TRC_SMPTE170M;
    if (m_format->oformat->flags & AVFMT_GLOBALHEADER)
        m_video->flags |= AV_CODEC_FLAG_GLOBAL_HEADER;
    AVDictionary* options = nullptr;
    if (std::strcmp(codec->name, "libx264") == 0) {
        // Fast enough for a laptop of 2013 at 720p, and a file of a few megabytes a minute.
        av_dict_set(&options, "preset", "veryfast", 0);
        av_dict_set(&options, "crf", "23", 0);
    } else {
        m_video->bit_rate = 4000000;
    }
    result = avcodec_open2(m_video, codec, &options);
    av_dict_free(&options);
    if (result < 0) {
        error = "the video encoder would not start: " + errorText(result);
        return false;
    }
    m_videoStream = avformat_new_stream(m_format, nullptr);
    if (!m_videoStream || avcodec_parameters_from_context(m_videoStream->codecpar, m_video) < 0) {
        error = "the video track could not be made";
        return false;
    }
    m_videoStream->time_base = m_video->time_base;
    m_videoStream->avg_frame_rate = m_video->framerate;

    if (m_settings.audio) {
        // Without sound when no AAC encoder starts.
        if (const AVCodec* aac = avcodec_find_encoder(AV_CODEC_ID_AAC)) {
            m_audio = avcodec_alloc_context3(aac);
            if (m_audio) {
                m_audio->sample_fmt = AV_SAMPLE_FMT_FLTP;
                m_audio->sample_rate = kAudioRate;
                av_channel_layout_default(&m_audio->ch_layout, 1);
                m_audio->bit_rate = 96000;
                m_audio->time_base = {1, kAudioRate};
                if (m_format->oformat->flags & AVFMT_GLOBALHEADER)
                    m_audio->flags |= AV_CODEC_FLAG_GLOBAL_HEADER;
                if (avcodec_open2(m_audio, aac, nullptr) < 0)
                    avcodec_free_context(&m_audio);
            }
        }
        if (m_audio) {
            m_audioStream = avformat_new_stream(m_format, nullptr);
            m_audioFrame = makeFrame();
            if (!m_audioStream || !m_audioFrame
                || avcodec_parameters_from_context(m_audioStream->codecpar, m_audio) < 0) {
                error = "the sound track could not be made";
                return false;
            }
            m_audioStream->time_base = m_audio->time_base;
            m_audioFrame->format = AV_SAMPLE_FMT_FLTP;
            m_audioFrame->sample_rate = kAudioRate;
            av_channel_layout_copy(&m_audioFrame->ch_layout, &m_audio->ch_layout);
            m_audioFrame->nb_samples = m_audio->frame_size > 0 ? m_audio->frame_size : 1024;
            if (av_frame_get_buffer(m_audioFrame.get(), 0) < 0) {
                error = "out of memory";
                return false;
            }
        }
    }

    m_packet = av_packet_alloc();
    if (!m_packet) {
        error = "out of memory";
        return false;
    }
    result = avio_open(&m_format->pb, m_temporary.c_str(), AVIO_FLAG_WRITE);
    if (result < 0) {
        error = errorText(result);
        return false;
    }
    result = avformat_write_header(m_format, nullptr);
    if (result < 0) {
        error = "the file could not be started: " + errorText(result);
        return false;
    }
    m_thread = std::thread([this] { run(); });
    return true;
}

bool Recorder::hasAudio() const
{
    return m_audio != nullptr;
}

void Recorder::addVideo(const AVFrame* picture, int64_t timeUs)
{
    {
        std::lock_guard lock(m_mutex);
        if (m_finishing || m_failed || !m_video)
            return;
        if (m_queuedVideo >= kMostQueuedFrames) {
            ++m_dropped;
            return;
        }
    }
    FramePtr frame = makeFrame();
    if (!frame
        || !m_scaler.toFrame(picture, frame.get(), AV_PIX_FMT_YUV420P, false, m_video->width, m_video->height))
        return;
    std::lock_guard lock(m_mutex);
    if (m_finishing)
        return;
    if (m_startUs < 0)
        m_startUs = timeUs;
    frame->pts = av_rescale_q(std::max<int64_t>(0, timeUs - m_startUs), kMicroseconds, kVideoTimeBase);
    m_queue.push_back(Item{std::move(frame), {}, timeUs});
    ++m_queuedVideo;
    m_wake.notify_one();
}

void Recorder::addAudio(const float* samples, size_t count, int64_t timeUs)
{
    if (!samples || count == 0)
        return;
    std::lock_guard lock(m_mutex);
    if (!m_audio || m_finishing || m_failed || m_startUs < 0)
        return;
    Item item;
    item.audio.assign(samples, samples + count);
    // When the first of them was heard.
    item.timeUs = timeUs - int64_t(count) * 1000000 / kAudioRate;
    m_queue.push_back(std::move(item));
    m_wake.notify_one();
}

void Recorder::finish(std::function<void(bool saved, const std::string& error)> done)
{
    if (!m_thread.joinable()) {
        std::string failure;
        {
            std::lock_guard lock(m_mutex);
            m_finishing = true;
            m_done = true;
            failure = m_failure.empty() ? std::string("the file was never opened") : m_failure;
        }
        if (done)
            done(false, failure);
        return;
    }
    {
        std::lock_guard lock(m_mutex);
        m_onDone = std::move(done);
        m_finishing = true;
    }
    m_wake.notify_all();
}

void Recorder::wait()
{
    std::unique_lock lock(m_mutex);
    m_doneWake.wait(lock, [this] { return m_done; });
}

bool Recorder::failed() const
{
    std::lock_guard lock(m_mutex);
    return m_failed;
}

std::string Recorder::failure() const
{
    std::lock_guard lock(m_mutex);
    return m_failure;
}

int Recorder::droppedFrames() const
{
    std::lock_guard lock(m_mutex);
    return m_dropped;
}

void Recorder::fail(const std::string& what, int code)
{
    std::lock_guard lock(m_mutex);
    if (m_failed)
        return;
    m_failed = true;
    m_failure = code < 0 ? what + ": " + errorText(code) : what;
}

void Recorder::run()
{
    for (;;) {
        Item item;
        int64_t startUs = 0;
        bool abandoned = false;
        {
            std::unique_lock lock(m_mutex);
            m_wake.wait(lock, [this] { return !m_queue.empty() || m_finishing; });
            if (m_queue.empty())
                break;
            item = std::move(m_queue.front());
            m_queue.pop_front();
            if (item.video)
                --m_queuedVideo;
            startUs = m_startUs;
            abandoned = m_abandoned;
        }
        if (abandoned || failed())
            continue;
        if (item.video)
            encodeVideo(item.video.get());
        else
            encodeAudio(item, startUs);
    }

    bool abandoned = false;
    {
        std::lock_guard lock(m_mutex);
        abandoned = m_abandoned;
    }
    const bool saved = !abandoned && !failed() && completeFile();
    std::function<void(bool, const std::string&)> done;
    std::string failure;
    {
        std::lock_guard lock(m_mutex);
        done = std::move(m_onDone);
        failure = m_failure;
    }
    // done must not destroy the recorder: its owner does that once this thread has ended.
    if (done)
        done(saved, failure);
    {
        std::lock_guard lock(m_mutex);
        m_done = true;
    }
    m_doneWake.notify_all();
}

void Recorder::encodeVideo(AVFrame* frame)
{
    // Two pictures of the same moment still need times one after the other.
    if (frame->pts <= m_lastVideoPts)
        frame->pts = m_lastVideoPts + 1;
    m_lastVideoPts = frame->pts;
    frame->pict_type = AV_PICTURE_TYPE_NONE;
    if (send(m_video, frame, m_videoStream))
        m_wroteVideo = true;
}

void Recorder::encodeAudio(const Item& item, int64_t startUs)
{
    if (!m_audio || !m_audioFrame)
        return;
    // The first sound goes at its time from the first picture's; the rest follow it sample by sample.
    if (m_audioNextPts < 0)
        m_audioNextPts = std::max<int64_t>(0, av_rescale(item.timeUs - startUs, kAudioRate, 1000000));
    m_pendingAudio.insert(m_pendingAudio.end(), item.audio.begin(), item.audio.end());
    const size_t frameSize = size_t(m_audioFrame->nb_samples);
    size_t used = 0;
    while (m_pendingAudio.size() - used >= frameSize && !failed()) {
        if (av_frame_make_writable(m_audioFrame.get()) < 0) {
            fail("out of memory", 0);
            break;
        }
        std::memcpy(m_audioFrame->data[0], m_pendingAudio.data() + used, frameSize * sizeof(float));
        m_audioFrame->pts = m_audioNextPts;
        m_audioNextPts += int64_t(frameSize);
        send(m_audio, m_audioFrame.get(), m_audioStream);
        used += frameSize;
    }
    m_pendingAudio.erase(m_pendingAudio.begin(), m_pendingAudio.begin() + std::ptrdiff_t(used));
}

void Recorder::flushAudio()
{
    if (!m_audio || !m_audioFrame || m_pendingAudio.empty() || m_audioNextPts < 0)
        return;
    // The last few samples, made a whole frame with silence.
    m_pendingAudio.resize(size_t(m_audioFrame->nb_samples), 0.0f);
    if (av_frame_make_writable(m_audioFrame.get()) < 0)
        return;
    std::memcpy(m_audioFrame->data[0], m_pendingAudio.data(), m_pendingAudio.size() * sizeof(float));
    m_audioFrame->pts = m_audioNextPts;
    m_audioNextPts += int64_t(m_pendingAudio.size());
    m_pendingAudio.clear();
    send(m_audio, m_audioFrame.get(), m_audioStream);
}

bool Recorder::send(AVCodecContext* context, AVFrame* frame, AVStream* stream)
{
    int result = avcodec_send_frame(context, frame);
    if (result < 0 && result != AVERROR_EOF) {
        fail("encoding failed", result);
        return false;
    }
    for (;;) {
        result = avcodec_receive_packet(context, m_packet);
        if (result == AVERROR(EAGAIN) || result == AVERROR_EOF)
            return true;
        if (result < 0) {
            fail("encoding failed", result);
            return false;
        }
        av_packet_rescale_ts(m_packet, context->time_base, stream->time_base);
        m_packet->stream_index = stream->index;
        result = av_interleaved_write_frame(m_format, m_packet);
        if (result < 0) {
            fail("the file could not be written", result);
            return false;
        }
    }
}

bool Recorder::completeFile()
{
    if (!m_wroteVideo) {
        fail("no picture was recorded", 0);
        return false;
    }
    flushAudio();
    if (m_audio)
        send(m_audio, nullptr, m_audioStream);
    send(m_video, nullptr, m_videoStream);
    if (failed())
        return false;
    int result = av_write_trailer(m_format);
    if (result < 0) {
        fail("the file could not be completed", result);
        return false;
    }
    result = avio_closep(&m_format->pb);
    if (result < 0) {
        fail("the file could not be completed", result);
        return false;
    }
    if (std::rename(m_temporary.c_str(), m_settings.path.c_str()) != 0) {
        fail(std::string("the file could not be named: ") + std::strerror(errno), 0);
        return false;
    }
    m_completed = true;
    return true;
}

} // namespace camera
