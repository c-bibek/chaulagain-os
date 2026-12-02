// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

#pragma once

#include "framesource.h"

#include "ui/image.h"

#include <string>

extern "C" {
#include <libavcodec/avcodec.h>
#include <libavformat/avformat.h>
}

// The image as a frame of a still source.
inline camera::RawFrame argbFrame(const danphe::ui::Image& image)
{
    camera::RawFrame frame;
    frame.data = reinterpret_cast<const uint8_t*>(image.bits());
    frame.size = size_t(image.width()) * size_t(image.height()) * 4;
    frame.format = {camera::kArgb, image.width(), image.height(), 1, 30};
    frame.stride = image.width() * 4;
    return frame;
}

// What a media file holds, as FFmpeg reads it.
struct MediaInfo
{
    bool opened = false;
    int videoTracks = 0;
    int audioTracks = 0;
    std::string videoCodec;
    std::string audioCodec;
    int width = 0;
    int height = 0;
    double seconds = 0;
};

inline MediaInfo probeMedia(const std::string& path)
{
    MediaInfo info;
    AVFormatContext* format = nullptr;
    if (avformat_open_input(&format, path.c_str(), nullptr, nullptr) < 0)
        return info;
    info.opened = avformat_find_stream_info(format, nullptr) >= 0;
    for (unsigned i = 0; i < format->nb_streams; ++i) {
        const AVCodecParameters* parameters = format->streams[i]->codecpar;
        if (parameters->codec_type == AVMEDIA_TYPE_VIDEO) {
            ++info.videoTracks;
            info.videoCodec = avcodec_get_name(parameters->codec_id);
            info.width = parameters->width;
            info.height = parameters->height;
        } else if (parameters->codec_type == AVMEDIA_TYPE_AUDIO) {
            ++info.audioTracks;
            info.audioCodec = avcodec_get_name(parameters->codec_id);
        }
    }
    if (format->duration > 0)
        info.seconds = double(format->duration) / AV_TIME_BASE;
    avformat_close_input(&format);
    return info;
}
