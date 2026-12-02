// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

#include "picture.h"

#include <algorithm>
#include <cerrno>
#include <cmath>
#include <cstdio>
#include <cstring>
#include <filesystem>
#include <unistd.h>

extern "C" {
#include <libavcodec/avcodec.h>
#include <libavutil/imgutils.h>
#include <libavutil/pixdesc.h>
#include <libswscale/swscale.h>
}

namespace camera {

void FrameDeleter::operator()(AVFrame* frame) const
{
    av_frame_free(&frame);
}

FramePtr makeFrame()
{
    return FramePtr(av_frame_alloc());
}

std::string errorText(int code)
{
    char text[AV_ERROR_MAX_STRING_SIZE] = {};
    av_strerror(code, text, sizeof(text));
    return text;
}

void quietMediaLibraries()
{
    av_log_set_level(AV_LOG_FATAL);
}

FrameDecoder::FrameDecoder() = default;

FrameDecoder::~FrameDecoder()
{
    avcodec_free_context(&m_jpeg);
    av_packet_free(&m_packet);
}

const AVFrame* FrameDecoder::decode(const RawFrame& frame)
{
    const StreamFormat& format = frame.format;
    if (!frame.data || format.width <= 0 || format.height <= 0)
        return nullptr;
    if (format.pixelFormat == kMotionJpeg) {
        if (!m_jpeg) {
            const AVCodec* codec = avcodec_find_decoder(AV_CODEC_ID_MJPEG);
            m_jpeg = codec ? avcodec_alloc_context3(codec) : nullptr;
            if (!m_jpeg || avcodec_open2(m_jpeg, codec, nullptr) < 0) {
                avcodec_free_context(&m_jpeg);
                return nullptr;
            }
            m_packet = av_packet_alloc();
            m_decoded = makeFrame();
        }
        // The decoder reads a little past the end of its input.
        m_padded.resize(frame.size + AV_INPUT_BUFFER_PADDING_SIZE);
        std::memcpy(m_padded.data(), frame.data, frame.size);
        std::memset(m_padded.data() + frame.size, 0, AV_INPUT_BUFFER_PADDING_SIZE);
        m_packet->data = m_padded.data();
        m_packet->size = int(frame.size);
        if (avcodec_send_packet(m_jpeg, m_packet) < 0)
            return nullptr;
        av_frame_unref(m_decoded.get());
        if (avcodec_receive_frame(m_jpeg, m_decoded.get()) < 0)
            return nullptr;
        return m_decoded.get();
    }

    if (!m_wrapped)
        m_wrapped = makeFrame();
    AVFrame* wrapped = m_wrapped.get();
    av_frame_unref(wrapped);
    wrapped->width = format.width;
    wrapped->height = format.height;
    const size_t stride = size_t(std::max(frame.stride, 0));
    const size_t rows = size_t(format.height);
    auto* data = const_cast<uint8_t*>(frame.data);
    switch (format.pixelFormat) {
    case kYuyv:
        if (stride < size_t(format.width) * 2 || frame.size < stride * rows)
            return nullptr;
        wrapped->format = AV_PIX_FMT_YUYV422;
        wrapped->data[0] = data;
        wrapped->linesize[0] = int(stride);
        wrapped->color_range = AVCOL_RANGE_MPEG;
        break;
    case kNv12:
        if (stride < size_t(format.width) || frame.size < stride * rows + stride * ((rows + 1) / 2))
            return nullptr;
        wrapped->format = AV_PIX_FMT_NV12;
        wrapped->data[0] = data;
        wrapped->data[1] = data + stride * rows;
        wrapped->linesize[0] = int(stride);
        wrapped->linesize[1] = int(stride);
        wrapped->color_range = AVCOL_RANGE_MPEG;
        break;
    case kArgb:
        if (stride < size_t(format.width) * 4 || frame.size < stride * rows)
            return nullptr;
        // 0xAARRGGBB words lie in memory as B, G, R, A.
        wrapped->format = AV_PIX_FMT_BGRA;
        wrapped->data[0] = data;
        wrapped->linesize[0] = int(stride);
        break;
    default:
        return nullptr;
    }
    return wrapped;
}

// The full-range formats FFmpeg keeps for JPEG, as the plain ones: the range goes to the scaler apart.
static AVPixelFormat plainFormat(int format, bool& fullRange)
{
    switch (format) {
    case AV_PIX_FMT_YUVJ420P:
        fullRange = true;
        return AV_PIX_FMT_YUV420P;
    case AV_PIX_FMT_YUVJ422P:
        fullRange = true;
        return AV_PIX_FMT_YUV422P;
    case AV_PIX_FMT_YUVJ444P:
        fullRange = true;
        return AV_PIX_FMT_YUV444P;
    case AV_PIX_FMT_YUVJ440P:
        fullRange = true;
        return AV_PIX_FMT_YUV440P;
    case AV_PIX_FMT_YUVJ411P:
        fullRange = true;
        return AV_PIX_FMT_YUV411P;
    default:
        return AVPixelFormat(format);
    }
}

PictureScaler::~PictureScaler()
{
    sws_freeContext(m_context);
}

bool PictureScaler::scale(const AVFrame* picture, int pixelFormat, bool fullRange, int width, int height,
                          uint8_t* const data[], const int linesize[])
{
    bool sourceFull = picture->color_range == AVCOL_RANGE_JPEG;
    const AVPixelFormat source = plainFormat(picture->format, sourceFull);
    const bool resized = width != picture->width || height != picture->height;
    m_context = sws_getCachedContext(m_context, picture->width, picture->height, source, width, height,
                                     AVPixelFormat(pixelFormat), resized ? SWS_BICUBIC : SWS_BILINEAR, nullptr,
                                     nullptr, nullptr);
    if (!m_context)
        return false;
    // Cameras and JPEG use the BT.601 colours. A scaler that converts between RGB formats has no
    // colour details to set, which is no failure.
    const int* coefficients = sws_getCoefficients(SWS_CS_ITU601);
    sws_setColorspaceDetails(m_context, coefficients, sourceFull ? 1 : 0, coefficients, fullRange ? 1 : 0, 0,
                             1 << 16, 1 << 16);
    return sws_scale(m_context, picture->data, picture->linesize, 0, picture->height, data, linesize) > 0;
}

bool PictureScaler::toImage(const AVFrame* picture, danphe::ui::Image& image, bool mirrored, int width, int height)
{
    if (!picture || picture->width <= 0 || picture->height <= 0)
        return false;
    if (width <= 0 || height <= 0) {
        width = picture->width;
        height = picture->height;
    }
    if (image.width() != width || image.height() != height)
        image = danphe::ui::Image(width, height);
    uint8_t* data[4] = {reinterpret_cast<uint8_t*>(image.bits()), nullptr, nullptr, nullptr};
    const int linesize[4] = {width * 4, 0, 0, 0};
    if (!scale(picture, AV_PIX_FMT_BGRA, true, width, height, data, linesize))
        return false;
    // A picture without alpha is opaque, whatever the scaler leaves in the alpha bytes.
    const bool opaque = !(av_pix_fmt_desc_get(AVPixelFormat(picture->format))->flags & AV_PIX_FMT_FLAG_ALPHA);
    for (int y = 0; y < height; ++y) {
        uint32_t* row = image.bits() + size_t(y) * size_t(width);
        if (opaque) {
            for (int x = 0; x < width; ++x)
                row[x] |= 0xff000000u;
        }
        if (mirrored)
            std::reverse(row, row + width);
    }
    return true;
}

bool PictureScaler::toFrame(const AVFrame* picture, AVFrame* frame, int pixelFormat, bool fullRange, int width,
                            int height)
{
    if (!picture || !frame || picture->width <= 0 || picture->height <= 0)
        return false;
    if (width <= 0 || height <= 0) {
        width = picture->width;
        height = picture->height;
    }
    if (frame->format != pixelFormat || frame->width != width || frame->height != height || !frame->data[0]) {
        av_frame_unref(frame);
        frame->format = pixelFormat;
        frame->width = width;
        frame->height = height;
        if (av_frame_get_buffer(frame, 0) < 0)
            return false;
    } else if (av_frame_make_writable(frame) < 0) {
        return false;
    }
    frame->color_range = fullRange ? AVCOL_RANGE_JPEG : AVCOL_RANGE_MPEG;
    return scale(picture, pixelFormat, fullRange, width, height, frame->data, frame->linesize);
}

void fitInside(int width, int height, int box, int& fittedWidth, int& fittedHeight)
{
    width = std::max(width, 1);
    height = std::max(height, 1);
    const double scale = std::min(1.0, double(box) / std::max(width, height));
    fittedWidth = std::max(1, int(std::lround(width * scale)));
    fittedHeight = std::max(1, int(std::lround(height * scale)));
}

danphe::ui::Image smallImage(const AVFrame* picture, int box)
{
    danphe::ui::Image image;
    if (!picture)
        return image;
    int width = 0;
    int height = 0;
    fitInside(picture->width, picture->height, box, width, height);
    PictureScaler scaler;
    if (!scaler.toImage(picture, image, false, width, height))
        return {};
    return image;
}

static bool writeFile(const std::string& path, const uint8_t* data, size_t size, std::string& error)
{
    const std::filesystem::path target(path);
    const std::string temporary = (target.parent_path() / ("." + target.filename().string() + ".part")).string();
    FILE* file = std::fopen(temporary.c_str(), "wb");
    if (!file) {
        error = std::strerror(errno);
        return false;
    }
    bool written = std::fwrite(data, 1, size, file) == size && std::fflush(file) == 0 && fsync(fileno(file)) == 0;
    if (!written)
        error = std::strerror(errno);
    if (std::fclose(file) != 0 && written) {
        error = std::strerror(errno);
        written = false;
    }
    if (written && std::rename(temporary.c_str(), path.c_str()) != 0) {
        error = std::strerror(errno);
        written = false;
    }
    if (!written)
        std::remove(temporary.c_str());
    return written;
}

bool writeJpeg(const AVFrame* picture, const std::string& path, std::string& error)
{
    if (!picture || picture->width <= 0 || picture->height <= 0) {
        error = "no picture";
        return false;
    }
    const AVCodec* codec = avcodec_find_encoder(AV_CODEC_ID_MJPEG);
    if (!codec) {
        error = "no JPEG encoder";
        return false;
    }
    // Plain 4:2:0 at full range, as JPEG files have it; the older full-range format if the encoder
    // takes only that.
    AVCodecContext* context = nullptr;
    int opened = -1;
    for (const AVPixelFormat format : {AV_PIX_FMT_YUV420P, AV_PIX_FMT_YUVJ420P}) {
        context = avcodec_alloc_context3(codec);
        if (!context)
            break;
        context->width = picture->width;
        context->height = picture->height;
        context->time_base = {1, 25};
        context->pix_fmt = format;
        context->color_range = AVCOL_RANGE_JPEG;
        context->flags |= AV_CODEC_FLAG_QSCALE;
        context->global_quality = FF_QP2LAMBDA * 2;
        opened = avcodec_open2(context, codec, nullptr);
        if (opened >= 0)
            break;
        avcodec_free_context(&context);
    }
    if (!context || opened < 0) {
        error = "the JPEG encoder would not start: " + errorText(opened);
        return false;
    }

    FramePtr frame = makeFrame();
    AVPacket* packet = av_packet_alloc();
    PictureScaler scaler;
    bool done = false;
    if (frame && packet && scaler.toFrame(picture, frame.get(), context->pix_fmt, true)) {
        frame->quality = context->global_quality;
        frame->pts = 0;
        int result = avcodec_send_frame(context, frame.get());
        if (result >= 0)
            result = avcodec_receive_packet(context, packet);
        if (result >= 0)
            done = writeFile(path, packet->data, size_t(packet->size), error);
        else
            error = errorText(result);
    } else if (error.empty()) {
        error = "the picture could not be converted";
    }
    av_packet_free(&packet);
    avcodec_free_context(&context);
    return done;
}

} // namespace camera
