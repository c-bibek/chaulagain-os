// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

#include "streamformat.h"

#include <algorithm>
#include <tuple>

namespace camera {

// Larger pictures cost more to decode, show and encode than an older laptop has to spare.
static constexpr int kLargestWidth = 1280;
static constexpr int kLargestHeight = 720;

double StreamFormat::framesPerSecond() const
{
    return intervalNumerator ? double(intervalDenominator) / intervalNumerator : 0;
}

bool isSupported(uint32_t pixelFormat)
{
    return pixelFormat == kMotionJpeg || pixelFormat == kYuyv || pixelFormat == kNv12 || pixelFormat == kArgb;
}

std::string pixelFormatName(uint32_t pixelFormat)
{
    std::string name;
    for (int shift = 0; shift < 32; shift += 8) {
        const char c = char((pixelFormat >> shift) & 0xff);
        name += c >= 32 && c < 127 ? c : '?';
    }
    return name;
}

std::optional<StreamFormat> chooseFormat(const std::vector<StreamFormat>& offered)
{
    // Compared in turn: whether it fits the limit, how smooth it is, its size (within the limit the
    // larger, past it the smaller), its rate up to 30, the lower rate past that, and uncompressed.
    const auto rank = [](const StreamFormat& format) {
        const bool fits = format.width <= kLargestWidth && format.height <= kLargestHeight;
        const double rate = format.framesPerSecond();
        const int smooth = rate >= 23.5 ? 2 : rate >= 14.5 ? 1 : 0;
        const int64_t area = int64_t(format.width) * format.height;
        return std::tuple(fits, smooth, fits ? area : -area, std::min(rate, 30.0), -rate,
                          format.pixelFormat != kMotionJpeg);
    };
    std::optional<StreamFormat> best;
    for (const StreamFormat& format : offered) {
        if (!isSupported(format.pixelFormat) || format.width <= 0 || format.height <= 0
            || format.framesPerSecond() <= 0)
            continue;
        if (!best || rank(format) > rank(*best))
            best = format;
    }
    return best;
}

} // namespace camera
