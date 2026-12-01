// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

#pragma once

#include <cstdint>
#include <string>
#include <string_view>
#include <vector>

#include "app.h"

namespace store::text {

// Unicode case folded, so "Ä" and "ä" compare equal.
std::string folded(std::string_view text);

// Whether each word of the query starts a word of the app's name or
// summary, case folded: "cal" finds Calculator and Calendar, "lator" finds
// nothing. Chinese, Japanese and Korean words, written without spaces,
// match anywhere. An empty query matches every app.
bool matches(const App& app, std::string_view query);

// A size in bytes as people read it: "840 KB", "12.4 MB", "1.2 GB", with
// 1000 to the next unit; empty for 0.
std::string formatSize(int64_t bytes);

// The description's paragraphs, without the blank lines between them.
std::vector<std::string> paragraphs(std::string_view description);

} // namespace store::text
