// SPDX-FileCopyrightText: 2026 Reion Wong <reionwong@gmail.com>
// SPDX-License-Identifier: BSD-3-Clause

#ifndef SYNTAXTHEME_H
#define SYNTAXTHEME_H

#include "syntax.h"

#include "ui/geometry.h"

// The text area's own colours and one per syntax style, in a light and a dark
// variant that follow the system appearance.
struct SyntaxTheme
{
    danphe::ui::Color background;
    danphe::ui::Color text;
    danphe::ui::Color gutterText;
    danphe::ui::Color currentLine;
    danphe::ui::Color selection;
    danphe::ui::Color match;
    danphe::ui::Color currentMatch;
    danphe::ui::Color bracket;
    danphe::ui::Color whitespace;
    danphe::ui::Color styles[int(SyntaxStyle::Count)];

    static SyntaxTheme theme(bool dark, danphe::ui::Color accent);
    // The background the theme gives the text area, which the window takes.
    static danphe::ui::Color windowBackground(bool dark);
};

#endif
