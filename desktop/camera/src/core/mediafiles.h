// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

#pragma once

#include <ctime>
#include <set>
#include <string>

namespace camera {

// Where new photos go: a Camera folder in the user's Pictures folder.
std::string defaultPhotoFolder();
// Where new videos go: a Camera folder in the user's Videos folder.
std::string defaultVideoFolder();

// A path for a new file in the folder, such as "Photo 2026-12-01 18.51.07.jpg" for the stem "Photo",
// with " (2)", " (3)" and on when that name is taken, on disk or among the reserved paths (files on
// their way). Dots, not colons, in the time: other systems refuse colons in file names.
std::string newFilePath(const std::string& folder, const std::string& stem, const std::tm& time,
                        const std::string& extension, const std::set<std::string>& reserved = {});

// Makes the folder and the ones above it; false with the reason.
bool makeFolder(const std::string& folder, std::string& error);

// The local time now.
std::tm localTimeNow();

} // namespace camera
