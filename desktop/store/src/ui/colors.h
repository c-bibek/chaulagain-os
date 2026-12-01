// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

#pragma once

#include <cstdint>

#include "ui/color_provider.h"

namespace store {

// The store's own colours, after the toolkit's; colors.cpp gives them for
// each theme.
enum class StoreColor : uint16_t {
    SidebarBackground = uint16_t(danphe::ui::ColorId::ApplicationFirst),
    SidebarItemCurrent,
    SidebarSearch,
    SidebarGlyph,

    TileBackground,
    TileHovered,
    TilePressed,
    IconPlaceholder,

    // The grey pill of the tiles, its text in the accent colour.
    PillBackground,
    PillBackgroundPressed,
    PillText,
    // The app page's own button, filled with the accent colour.
    ProminentPillBackground,
    ProminentPillBackgroundPressed,
    ProminentPillText,
    ProgressTrack,

    Badge,
    BadgeText,
    Link,
    ProblemText,
};

void addStoreColors(danphe::ui::ColorMixer& mixer, const danphe::ui::Theme& theme);

// Added before main by every program that names one of the colours.
[[maybe_unused]] inline const bool storeColorsAdded = (danphe::ui::ColorProvider::addMixer(addStoreColors), true);

} // namespace store
