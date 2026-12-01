// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

#pragma once

#include <functional>
#include <optional>
#include <string>
#include <string_view>

#include "app.h"

// The apps' screenshots: where they are, and their bytes, which count only
// once their SHA-256 is the one the signed catalog gives. Nothing is decoded
// or shown before that.
namespace store::screenshots {

// Where a screenshot's address leads from the catalog's own: an https
// address as it is; a relative one against the directory of the catalog's
// https address, or of its file for a catalog read from a file. Empty for
// anything else, plain http included.
std::string resolve(std::string_view url, std::string_view catalogLocation);

// Whether the bytes are those of the digest (lower-case hex SHA-256).
bool matches(std::string_view bytes, std::string_view sha256);

// $XDG_CACHE_HOME/danphe-store/screenshots, ~/.cache's without it.
std::string defaultCacheDirectory();

// Fetches the bytes at a location: over https alone, or from a file; nothing
// with a reason on failure. Blocks.
using Fetcher = std::function<std::optional<std::string>(const std::string& location, std::string* error)>;
std::optional<std::string> fetch(const std::string& location, std::string* error);

struct Loaded
{
    // The verified file, <directory>/<sha256>.png; empty on failure.
    std::string path;
    std::string error;
};

// The screenshot as a verified file: the cached one when its bytes still
// match, else fetched, checked and cached. A file whose bytes do not match
// is never kept or handed on. Blocks, so for a worker thread.
Loaded load(const Screenshot& shot, const std::string& directory, const Fetcher& fetcher = fetch);

} // namespace store::screenshots
