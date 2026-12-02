// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

#include "darkappearance.h"

#include "ui/theme.h"

using danphe::ui::Theme;

static void darken()
{
    const Theme& desktop = Theme::current();
    if (desktop.darkMode)
        return;
    const Theme dark = Theme::dark();
    Theme theme = desktop;
    theme.darkMode = true;
    theme.background = dark.background;
    theme.secondBackground = dark.secondBackground;
    theme.alternateBackground = dark.alternateBackground;
    theme.text = dark.text;
    theme.disabledText = dark.disabledText;
    theme.highlightedText = dark.highlightedText;
    Theme::setCurrent(theme);
}

danphe::base::Subscription keepDarkAppearance()
{
    darken();
    return Theme::changed().connect([] { darken(); });
}
