// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

#include <string>

#include "glyphs.h"
#include "ui/icon.h"

namespace store {

void registerGlyphs()
{
    for (const auto& [name, svg] : storeGlyphs())
        danphe::ui::Icon::registerGlyph(std::string(name), std::string(svg));
}

} // namespace store
