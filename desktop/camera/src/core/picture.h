// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

#pragma once

#include "framesource.h"

#include "ui/image.h"

#include <cstdint>
#include <memory>
#include <string>
#include <vector>

struct AVCodecContext;
struct AVFrame;
struct AVPacket;
struct SwsContext;

namespace camera {

struct FrameDeleter
{
    void operator()(AVFrame* frame) const;
};
// An FFmpeg picture that frees itself.
using FramePtr = std::unique_ptr<AVFrame, FrameDeleter>;
FramePtr makeFrame();

// Turns the frames a source sends into pictures: Motion JPEG decoded, the rest wrapped as they are.
class FrameDecoder
{
public:
    FrameDecoder();
    ~FrameDecoder();

    FrameDecoder(const FrameDecoder&) = delete;
    FrameDecoder& operator=(const FrameDecoder&) = delete;

    // Valid until the next call, and the raw frame's release; null for a frame that cannot be read,
    // such as a damaged one.
    const AVFrame* decode(const RawFrame& frame);

private:
    AVCodecContext* m_jpeg = nullptr;
    AVPacket* m_packet = nullptr;
    FramePtr m_decoded;
    FramePtr m_wrapped;
    std::vector<uint8_t> m_padded;
};

// Converts pictures between pixel formats and sizes.
class PictureScaler
{
public:
    PictureScaler() = default;
    ~PictureScaler();

    PictureScaler(const PictureScaler&) = delete;
    PictureScaler& operator=(const PictureScaler&) = delete;

    // Into an image of the size, the picture's own when 0, turned left to right when asked.
    bool toImage(const AVFrame* picture, danphe::ui::Image& image, bool mirrored = false, int width = 0,
                 int height = 0);
    // Into the frame in the pixel format (an AVPixelFormat), at the size, the picture's own when 0;
    // its buffers are made as needed. Full range for JPEG, video range for video.
    bool toFrame(const AVFrame* picture, AVFrame* frame, int pixelFormat, bool fullRange, int width = 0,
                 int height = 0);

private:
    bool scale(const AVFrame* picture, int pixelFormat, bool fullRange, int width, int height, uint8_t* const data[],
               const int linesize[]);

    SwsContext* m_context = nullptr;
};

// The largest size of the shape that fits a square box, at least 1 by 1.
void fitInside(int width, int height, int box, int& fittedWidth, int& fittedHeight);
// The picture small, fitting a square box, for thumbnails.
danphe::ui::Image smallImage(const AVFrame* picture, int box);

// Writes the picture as a JPEG file: to a hidden name beside it first, renamed when complete. False
// with the reason.
bool writeJpeg(const AVFrame* picture, const std::string& path, std::string& error);

// FFmpeg's message for an error code.
std::string errorText(int code);
// Keeps FFmpeg's own messages, such as on every damaged camera frame, off the terminal: the app says
// what went wrong itself.
void quietMediaLibraries();

} // namespace camera
