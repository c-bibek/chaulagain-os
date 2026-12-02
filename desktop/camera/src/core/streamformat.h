// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

#pragma once

#include <cstdint>
#include <optional>
#include <string>
#include <vector>

namespace camera {

// A pixel format's four-character code, as V4L2 names them.
constexpr uint32_t fourCc(char a, char b, char c, char d)
{
    return uint32_t(uint8_t(a)) | uint32_t(uint8_t(b)) << 8 | uint32_t(uint8_t(c)) << 16
            | uint32_t(uint8_t(d)) << 24;
}

// Motion JPEG: every frame a JPEG picture, as USB cameras send their larger sizes.
inline constexpr uint32_t kMotionJpeg = fourCc('M', 'J', 'P', 'G');
// Packed 4:2:2, Y0 U Y1 V.
inline constexpr uint32_t kYuyv = fourCc('Y', 'U', 'Y', 'V');
// Luma, then the two chroma planes interleaved at half size.
inline constexpr uint32_t kNv12 = fourCc('N', 'V', '1', '2');
// No camera's: 0xAARRGGBB words, as a still picture standing in for a camera has them.
inline constexpr uint32_t kArgb = fourCc('A', 'R', 'G', 'B');

// How a camera streams: a pixel format, a picture size and the time between frames.
struct StreamFormat
{
    uint32_t pixelFormat = 0;
    int width = 0;
    int height = 0;
    // Seconds between frames, as a fraction.
    uint32_t intervalNumerator = 1;
    uint32_t intervalDenominator = 30;

    double framesPerSecond() const;
    bool operator==(const StreamFormat&) const = default;
};

// The pixel formats this app reads.
bool isSupported(uint32_t pixelFormat);
// The code as text, such as "MJPG", for logs.
std::string pixelFormatName(uint32_t pixelFormat);

// The format to stream, of those the camera offers: the largest picture up to 1280x720 that comes
// 24 times a second or more (else 15, else as often as any), no more than 30 times a second when it
// can, uncompressed when that is as good. None when the camera offers nothing this app reads.
std::optional<StreamFormat> chooseFormat(const std::vector<StreamFormat>& offered);

} // namespace camera
