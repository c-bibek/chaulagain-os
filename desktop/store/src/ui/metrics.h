// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

#pragma once

// The store's spacing, on a 4 px grid, and its sizes; the sidebar and the
// pages keep Settings' measures so the two windows look alike.
namespace store::metrics {

inline constexpr double xs = 4;
inline constexpr double s = 8;
inline constexpr double m = 12;
inline constexpr double l = 16;
inline constexpr double xl = 24;
inline constexpr double xxl = 32;

// Room for the window buttons with as much space below them as above.
inline constexpr double headerHeight = 40;
inline constexpr double headerTitlePointSize = 10;

inline constexpr double sidebarWidth = 216;
inline constexpr double sidebarMinimumWidth = 180;
inline constexpr double sidebarMargin = m;
inline constexpr double sidebarTopMargin = s;
inline constexpr double sidebarSearchHeight = 28;
inline constexpr double sidebarItemHeight = 32;
inline constexpr double sidebarItemSpacing = 2;
inline constexpr double sidebarGroupSpacing = l;
inline constexpr double sidebarGlyph = 16;
inline constexpr double sidebarItemPointSize = 8;

inline constexpr double pageMargin = xl;
inline constexpr double pageTopMargin = m;
inline constexpr double sectionSpacing = xl;

// A tile of the app grids: the icon, the name over the summary, the button.
inline constexpr double tileMinimumWidth = 280;
inline constexpr double tileHeight = 84;
inline constexpr double tileSpacing = m;
inline constexpr double tilePadding = m;
inline constexpr double tileIcon = 56;

inline constexpr double pillHeight = 26;
inline constexpr double largePillHeight = 30;
inline constexpr double pillMinimumWidth = 72;
inline constexpr double pillPadding = 14;
inline constexpr double progressRing = 22;

// The app page.
inline constexpr double pageIcon = 112;
inline constexpr double titlePointSize = 18;
inline constexpr double infoRowHeight = 40;
inline constexpr double textMaximumWidth = 680;

// Font sizes are kept in points, as the appearance settings give them.
constexpr double points(double pointSize)
{
    return pointSize * 4 / 3;
}

} // namespace store::metrics
