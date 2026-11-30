// SPDX-FileCopyrightText: 2026 Reion Wong <reionwong@gmail.com>
// SPDX-License-Identifier: BSD-3-Clause

#pragma once

#include "ui/geometry.h"
#include "world/sky.h"

namespace clockapp::world {

// The colours of a city's face and card at its sky, blended continuously
// from night through twilight to day, for the window's dark page.
struct SkyPalette
{
    // The face's dial, top to bottom.
    danphe::ui::Color dialTop;
    danphe::ui::Color dialBottom;
    danphe::ui::Color rim;
    danphe::ui::Color ticks;
    danphe::ui::Color numerals;
    danphe::ui::Color hands;
    danphe::ui::Color handShadow;
    // Over the card's top, fading into the card.
    danphe::ui::Color glow;
    // Stars over the dial, 0 by day.
    double stars = 0;

    static SkyPalette of(const Sky& sky);
};

danphe::ui::Color mix(danphe::ui::Color a, danphe::ui::Color b, double t);

// The second hand, the same in every sky.
inline constexpr danphe::ui::Color kSecondHand = danphe::ui::Color::rgb(0xFF7A1A);

} // namespace clockapp::world
