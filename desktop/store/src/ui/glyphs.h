// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

#pragma once

#include <string_view>
#include <utility>
#include <vector>

namespace store {

// The store's single-colour glyphs, by name ("store-discover"…), as SVG
// text; built in from glyphs/.
const std::vector<std::pair<std::string_view, std::string_view>>& storeGlyphs();

// Hands them to the toolkit, which draws them tinted as its own glyphs.
void registerGlyphs();

} // namespace store
