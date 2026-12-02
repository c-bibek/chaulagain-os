// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

#pragma once

#include "ui/image.h"

#include <cstdint>
#include <cstdlib>

// A test card: four coloured quarters, red, green, blue and white from the top left, so a turned or
// mirrored picture shows.
inline danphe::ui::Image testCard(int width, int height)
{
    danphe::ui::Image image(width, height);
    for (int y = 0; y < height; ++y) {
        for (int x = 0; x < width; ++x) {
            const bool right = x >= width / 2;
            const bool bottom = y >= height / 2;
            uint32_t colour = 0xffff0000u;
            if (right && !bottom)
                colour = 0xff00ff00u;
            else if (!right && bottom)
                colour = 0xff0000ffu;
            else if (right && bottom)
                colour = 0xffffffffu;
            image.bits()[size_t(y) * size_t(width) + size_t(x)] = colour;
        }
    }
    return image;
}

// Whether two 0xAARRGGBB colours are within the tolerance in each channel.
inline bool near(uint32_t a, uint32_t b, int tolerance)
{
    for (int shift = 0; shift < 32; shift += 8) {
        const int difference = int((a >> shift) & 0xff) - int((b >> shift) & 0xff);
        if (std::abs(difference) > tolerance)
            return false;
    }
    return true;
}

inline uint32_t pixelAt(const danphe::ui::Image& image, int x, int y)
{
    return image.bits()[size_t(y) * size_t(image.width()) + size_t(x)];
}
