// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

#include "mediafiles.h"

#include "base/paths.h"

#include <cstdio>
#include <filesystem>
#include <system_error>

namespace camera {

namespace fs = std::filesystem;
using danphe::base::paths::UserDirectory;

std::string defaultPhotoFolder()
{
    return (fs::path(danphe::base::paths::userDirectory(UserDirectory::Pictures)) / "Camera").string();
}

std::string defaultVideoFolder()
{
    return (fs::path(danphe::base::paths::userDirectory(UserDirectory::Videos)) / "Camera").string();
}

std::string newFilePath(const std::string& folder, const std::string& stem, const std::tm& time,
                        const std::string& extension, const std::set<std::string>& reserved)
{
    char stamp[64];
    std::snprintf(stamp, sizeof(stamp), "%04d-%02d-%02d %02d.%02d.%02d", time.tm_year + 1900, time.tm_mon + 1,
                  time.tm_mday, time.tm_hour, time.tm_min, time.tm_sec);
    const std::string base = stem + " " + stamp;
    std::error_code error;
    for (int number = 1;; ++number) {
        const std::string name = number == 1 ? base : base + " (" + std::to_string(number) + ")";
        const fs::path path = fs::path(folder) / (name + "." + extension);
        if (!reserved.contains(path.string()) && !fs::exists(fs::symlink_status(path, error)))
            return path.string();
    }
}

bool makeFolder(const std::string& folder, std::string& error)
{
    std::error_code code;
    fs::create_directories(folder, code);
    if (code || !fs::is_directory(folder, code)) {
        error = code ? code.message() : std::string("not a folder");
        return false;
    }
    return true;
}

std::tm localTimeNow()
{
    const std::time_t now = std::time(nullptr);
    std::tm local{};
    localtime_r(&now, &local);
    return local;
}

} // namespace camera
