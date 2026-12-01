// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

#pragma once

#include <string_view>

// Debian version numbers, [epoch:]upstream[-revision], ordered as dpkg
// orders them: "~" before anything, even the end, letters before other
// symbols, digit runs by value.
namespace store::debversion {

// Negative, zero or positive as `a` is older than, the same as or newer
// than `b`, as dpkg --compare-versions says.
int compare(std::string_view a, std::string_view b);

inline bool isNewer(std::string_view a, std::string_view b)
{
    return compare(a, b) > 0;
}

} // namespace store::debversion
