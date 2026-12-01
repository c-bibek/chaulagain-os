// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

#include "colors.h"

#include "ui/theme.h"

using namespace danphe::ui;

namespace store {

static constexpr Color kWhite = Color::rgb(0xFFFFFF);

void addStoreColors(ColorMixer& mixer, const Theme& theme)
{
    const bool dark = theme.darkMode;

    // As Settings' sidebar.
    mixer[StoreColor::SidebarBackground] =
        withAlpha(dark ? lighter(ColorId::Background, 1.5) : darker(ColorId::Background, 1.05), 0.7);
    mixer[StoreColor::SidebarItemCurrent] = withAlpha(ColorId::Text, dark ? 0.1 : 0.05);
    mixer[StoreColor::SidebarSearch] = dark ? withAlpha(ColorId::Text, 0.08) : ColorRecipe(ColorId::SecondBackground);
    mixer[StoreColor::SidebarGlyph] = ColorId::Highlight;

    mixer[StoreColor::TileBackground] = ColorId::SecondBackground;
    mixer[StoreColor::TileHovered] = dark ? lighter(ColorId::SecondBackground, 1.25) : darker(ColorId::SecondBackground, 1.03);
    mixer[StoreColor::TilePressed] = dark ? lighter(ColorId::SecondBackground, 1.45) : darker(ColorId::SecondBackground, 1.07);
    mixer[StoreColor::IconPlaceholder] = withAlpha(ColorId::Text, dark ? 0.12 : 0.08);

    mixer[StoreColor::PillBackground] = withAlpha(ColorId::Text, dark ? 0.12 : 0.07);
    mixer[StoreColor::PillBackgroundPressed] = withAlpha(ColorId::Text, dark ? 0.2 : 0.14);
    mixer[StoreColor::PillText] = dark ? lighter(ColorId::Highlight, 1.15) : ColorRecipe(ColorId::Highlight);
    mixer[StoreColor::ProminentPillBackground] = ColorId::Highlight;
    mixer[StoreColor::ProminentPillBackgroundPressed] = darker(ColorId::Highlight, 1.15);
    mixer[StoreColor::ProminentPillText] = kWhite;
    mixer[StoreColor::ProgressTrack] = withAlpha(ColorId::Text, dark ? 0.18 : 0.12);

    mixer[StoreColor::Badge] = ColorId::Highlight;
    mixer[StoreColor::BadgeText] = kWhite;
    mixer[StoreColor::Link] = dark ? lighter(ColorId::Highlight, 1.15) : ColorRecipe(ColorId::Highlight);
    mixer[StoreColor::ProblemText] = ColorId::DestructiveAction;
}

} // namespace store
