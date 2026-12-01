// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

#include "screenshots.h"

#include <cstdlib>
#include <filesystem>
#include <memory>
#include <mutex>
#include <vector>

#include <curl/curl.h>

#include "base/file.h"
#include "base/hash.h"
#include "base/paths.h"
#include "base/strings.h"
#include "catalog.h"

namespace base = danphe::base;
namespace strings = danphe::base::strings;

namespace store::screenshots {

namespace {

// Larger than any screenshot of a screen.
constexpr size_t kMaximumSize = 25 * 1024 * 1024;

bool startsWithHttps(std::string_view text)
{
    return strings::startsWith(text, "https://", strings::CaseSensitivity::Insensitive);
}

// No white space, control characters or backslashes: a real address has
// them escaped.
bool isClean(std::string_view url)
{
    for (const char c : url) {
        const auto byte = static_cast<unsigned char>(c);
        if (byte <= 0x20 || byte == 0x7f || c == '\\')
            return false;
    }
    return true;
}

// The scheme before the first colon, when the address has one.
std::optional<std::string_view> scheme(std::string_view url)
{
    const size_t colon = url.find(':');
    if (colon == std::string_view::npos || colon == 0 || url.find_first_of("/?#") < colon)
        return std::nullopt;
    if (!strings::isAsciiAlpha(url[0]))
        return std::nullopt;
    for (const char c : url.substr(0, colon)) {
        if (!strings::isAsciiAlpha(c) && !strings::isAsciiDigit(c) && c != '+' && c != '-' && c != '.')
            return std::nullopt;
    }
    return url.substr(0, colon);
}

// An absolute path with "." and ".." taken out; ".." stops at the root.
std::string normalized(std::string_view path)
{
    std::vector<std::string_view> segments;
    for (const std::string_view segment : strings::splitViews(path, '/')) {
        if (segment.empty() || segment == ".")
            continue;
        if (segment == "..") {
            if (!segments.empty())
                segments.pop_back();
            continue;
        }
        segments.push_back(segment);
    }
    std::string result;
    for (const std::string_view segment : segments) {
        result += '/';
        result += segment;
    }
    return result.empty() ? "/" : result;
}

size_t writeBody(char* data, size_t size, size_t count, void* user)
{
    auto* body = static_cast<std::string*>(user);
    const size_t bytes = size * count;
    if (body->size() + bytes > kMaximumSize)
        return 0;
    body->append(data, bytes);
    return bytes;
}

// An https GET through the same library the calendar subscribes with;
// redirects stay on https.
std::optional<std::string> download(const std::string& url, std::string* error)
{
    static std::once_flag initialized;
    std::call_once(initialized, [] { curl_global_init(CURL_GLOBAL_DEFAULT); });
    const std::unique_ptr<CURL, decltype(&curl_easy_cleanup)> curl(curl_easy_init(), curl_easy_cleanup);
    if (!curl) {
        *error = "The download could not start.";
        return std::nullopt;
    }
    std::string body;
    char errorText[CURL_ERROR_SIZE] = {};
    CURL* handle = curl.get();
    curl_easy_setopt(handle, CURLOPT_URL, url.c_str());
    curl_easy_setopt(handle, CURLOPT_PROTOCOLS_STR, "https");
    curl_easy_setopt(handle, CURLOPT_REDIR_PROTOCOLS_STR, "https");
    curl_easy_setopt(handle, CURLOPT_FOLLOWLOCATION, 1L);
    curl_easy_setopt(handle, CURLOPT_MAXREDIRS, 5L);
    curl_easy_setopt(handle, CURLOPT_FAILONERROR, 1L);
    curl_easy_setopt(handle, CURLOPT_MAXFILESIZE_LARGE, curl_off_t(kMaximumSize));
    curl_easy_setopt(handle, CURLOPT_CONNECTTIMEOUT, 20L);
    curl_easy_setopt(handle, CURLOPT_LOW_SPEED_LIMIT, 1L);
    curl_easy_setopt(handle, CURLOPT_LOW_SPEED_TIME, 30L);
    // Name resolution may not raise signals on a worker thread.
    curl_easy_setopt(handle, CURLOPT_NOSIGNAL, 1L);
    curl_easy_setopt(handle, CURLOPT_USERAGENT, "danphe-store/1.0");
    curl_easy_setopt(handle, CURLOPT_WRITEFUNCTION, writeBody);
    curl_easy_setopt(handle, CURLOPT_WRITEDATA, &body);
    curl_easy_setopt(handle, CURLOPT_ERRORBUFFER, errorText);
    const CURLcode code = curl_easy_perform(handle);
    if (code != CURLE_OK) {
        *error = errorText[0] ? std::string(errorText) : std::string(curl_easy_strerror(code));
        return std::nullopt;
    }
    return body;
}

} // namespace

std::string resolve(std::string_view url, std::string_view catalogLocation)
{
    url = strings::trimmed(url);
    if (url.empty() || !isClean(url))
        return {};
    if (const std::optional<std::string_view> name = scheme(url)) {
        // Absolute: https alone, with a host.
        if (!strings::equalsIgnoreAsciiCase(*name, "https") || !url.substr(name->size() + 1).starts_with("//")
            || url.size() <= 8 || url[8] == '/')
            return {};
        return std::string(url);
    }
    // No address of another host without a scheme.
    if (url.starts_with("//"))
        return {};
    const size_t suffixStart = url.find_first_of("?#");
    const std::string_view path = url.substr(0, suffixStart);
    const std::string_view suffix = suffixStart == std::string_view::npos ? std::string_view() : url.substr(suffixStart);

    if (startsWithHttps(catalogLocation)) {
        const size_t pathStart = catalogLocation.find('/', 8);
        const std::string_view origin = catalogLocation.substr(0, pathStart);
        if (origin.size() <= 8 || !isClean(catalogLocation))
            return {};
        std::string_view basePath =
                pathStart == std::string_view::npos ? std::string_view("/") : catalogLocation.substr(pathStart);
        basePath = basePath.substr(0, basePath.find_first_of("?#"));
        const std::string_view directory = basePath.substr(0, basePath.rfind('/') + 1);
        const std::string joined = path.starts_with('/') ? std::string(path) : std::string(directory) + std::string(path);
        return std::string(origin) + normalized(joined) + std::string(suffix);
    }
    // A catalog read from a file has its screenshots in files beside it.
    if (catalogLocation.starts_with('/')) {
        if (!suffix.empty())
            return {};
        const std::string_view directory = catalogLocation.substr(0, catalogLocation.rfind('/') + 1);
        const std::string joined = path.starts_with('/') ? std::string(path) : std::string(directory) + std::string(path);
        return normalized(joined);
    }
    return {};
}

bool matches(std::string_view bytes, std::string_view sha256)
{
    return base::CryptographicHash::hashHex(bytes, base::CryptographicHash::Algorithm::Sha256) == sha256;
}

std::string defaultCacheDirectory()
{
    const char* cache = std::getenv("XDG_CACHE_HOME");
    const std::string home = cache && cache[0] == '/' ? std::string(cache) : base::paths::cacheHome();
    return home + "/danphe-store/screenshots";
}

std::optional<std::string> fetch(const std::string& location, std::string* error)
{
    if (startsWithHttps(location))
        return download(location, error);
    if (location.starts_with('/')) {
        std::optional<std::string> bytes = base::file::read(location);
        if (!bytes)
            *error = "The file cannot be read.";
        return bytes;
    }
    *error = "Screenshots come over https only.";
    return std::nullopt;
}

Loaded load(const Screenshot& shot, const std::string& directory, const Fetcher& fetcher)
{
    Loaded loaded;
    if (!catalog::isSha256(shot.sha256)) {
        loaded.error = "The catalog gives no valid SHA-256.";
        return loaded;
    }
    const std::string path = directory + "/" + shot.sha256 + ".png";
    if (const std::optional<std::string> cached = base::file::read(path)) {
        if (matches(*cached, shot.sha256)) {
            loaded.path = path;
            return loaded;
        }
        std::error_code ignored;
        std::filesystem::remove(path, ignored);
    }
    if (shot.location.empty()) {
        loaded.error = "The screenshot has no address it may be fetched from.";
        return loaded;
    }
    std::string error;
    const std::optional<std::string> bytes = fetcher(shot.location, &error);
    if (!bytes) {
        loaded.error = error.empty() ? "The screenshot could not be fetched." : error;
        return loaded;
    }
    if (!matches(*bytes, shot.sha256)) {
        loaded.error = "The screenshot is not the one the catalog vouches for.";
        return loaded;
    }
    if (!base::file::writeAtomically(path, *bytes)) {
        loaded.error = "The screenshot cannot be kept in the cache.";
        return loaded;
    }
    loaded.path = path;
    return loaded;
}

} // namespace store::screenshots
