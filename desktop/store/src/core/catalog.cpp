// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

#include "catalog.h"

#include <algorithm>
#include <cmath>
#include <cstdint>
#include <map>
#include <utility>

#include "base/json.h"
#include "base/strings.h"
#include "debversion.h"

using danphe::base::json::Value;
namespace strings = danphe::base::strings;

namespace store::catalog {

namespace {

// Larger than any package, so a value past it is a mistake.
constexpr double kMaximumSize = 1e15;

std::string text(const Value& object, std::string_view key)
{
    return strings::sanitizedUtf8(object[key].toString());
}

int64_t size(const Value& object, std::string_view key)
{
    const double value = object[key].toDouble(0);
    if (!std::isfinite(value) || value < 0 || value > kMaximumSize)
        return 0;
    return int64_t(value);
}

bool isWebAddress(std::string_view address)
{
    return (strings::startsWith(address, "https://", strings::CaseSensitivity::Insensitive)
            || strings::startsWith(address, "http://", strings::CaseSensitivity::Insensitive))
            && address.find_first_of(" \t\r\n") == std::string_view::npos;
}

// The icon's bytes: SVG text as it is, PNG from base64.
void readIcon(const Value& icon, App& app)
{
    if (!icon.isObject())
        return;
    const std::string format = strings::toAsciiLower(icon["format"].toString());
    const std::string data = icon["data"].toString();
    if (data.empty())
        return;
    if (format == "svg") {
        app.iconFormat = format;
        app.iconData = data;
    } else if (format == "png") {
        std::optional<std::string> bytes = decodeBase64(data);
        if (!bytes || !strings::startsWith(*bytes, "\x89PNG"))
            return;
        app.iconFormat = format;
        app.iconData = std::move(*bytes);
    }
}

std::optional<App> readApp(const Value& entry)
{
    if (!entry.isObject())
        return std::nullopt;
    App app;
    app.package = entry["package"].toString();
    app.name = text(entry, "name");
    if (!isValidPackageName(app.package) || strings::trimmed(app.name).empty())
        return std::nullopt;
    app.version = entry["version"].toString();
    app.summary = text(entry, "summary");
    app.description = text(entry, "description");
    app.category = entry["category"].toString();
    app.desktopId = entry["desktopId"].toString();
    // A desktop file id never holds a path.
    if (app.desktopId.find('/') != std::string::npos)
        app.desktopId.clear();
    readIcon(entry["icon"], app);
    app.downloadSize = size(entry, "downloadSize");
    app.installedSize = size(entry, "installedSize");
    app.developer = text(entry, "developer");
    const std::string website = entry["website"].toString();
    if (isWebAddress(website))
        app.website = website;
    return app;
}

// Keeps the newer version of an app listed again: the same package and
// desktop entry, as a package may bring several apps.
void add(std::vector<App>& apps, std::map<std::string, size_t>& index, App app)
{
    const std::string key = app.package + '\n' + app.desktopId;
    const auto found = index.find(key);
    if (found == index.end()) {
        index.emplace(key, apps.size());
        apps.push_back(std::move(app));
    } else if (debversion::isNewer(app.version, apps[found->second].version)) {
        apps[found->second] = std::move(app);
    }
}

int sextet(char c)
{
    if (c >= 'A' && c <= 'Z')
        return c - 'A';
    if (c >= 'a' && c <= 'z')
        return c - 'a' + 26;
    if (c >= '0' && c <= '9')
        return c - '0' + 52;
    if (c == '+')
        return 62;
    if (c == '/')
        return 63;
    return -1;
}

} // namespace

std::optional<std::vector<App>> parse(std::string_view json, std::string* error)
{
    const auto fail = [error](std::string message) -> std::optional<std::vector<App>> {
        if (error)
            *error = std::move(message);
        return std::nullopt;
    };
    if (!strings::isValidUtf8(json))
        return fail("not UTF-8");
    const std::optional<Value> root = Value::parse(json);
    if (!root || !root->isObject())
        return fail("not a JSON object");
    const Value& version = (*root)["version"];
    if (!version.isNumber() || version.toDouble() != kVersion)
        return fail("not a catalog of version " + std::to_string(kVersion));
    const Value& list = (*root)["apps"];
    if (!list.isArray())
        return fail("no list of apps");

    std::vector<App> apps;
    std::map<std::string, size_t> index;
    for (const Value& entry : list.toArray()) {
        if (std::optional<App> app = readApp(entry))
            add(apps, index, std::move(*app));
    }
    return apps;
}

std::vector<App> merge(std::vector<std::vector<App>> catalogs)
{
    std::vector<App> apps;
    std::map<std::string, size_t> index;
    for (std::vector<App>& catalog : catalogs) {
        for (App& app : catalog)
            add(apps, index, std::move(app));
    }
    return apps;
}

std::optional<std::string> decodeBase64(std::string_view text)
{
    std::string bytes;
    bytes.reserve(text.size() / 4 * 3);
    uint32_t buffer = 0;
    int bits = 0;
    size_t padding = 0;
    for (const char c : text) {
        if (strings::isAsciiWhitespace(c))
            continue;
        if (c == '=') {
            ++padding;
            continue;
        }
        // Nothing but padding may follow padding.
        const int value = sextet(c);
        if (value < 0 || padding > 0)
            return std::nullopt;
        buffer = buffer << 6 | uint32_t(value);
        bits += 6;
        if (bits >= 8) {
            bits -= 8;
            bytes.push_back(char((buffer >> bits) & 0xff));
        }
    }
    // A lone sextet makes no byte; padding completes a group of four.
    if (bits >= 6 || padding > 2)
        return std::nullopt;
    return bytes;
}

std::vector<std::string> indexTargetCommand()
{
    return {"apt-get", "indextargets", "--format", "$(FILENAME)", std::string("Created-By: ") + kIndexTarget};
}

std::vector<std::string> parseIndexTargets(std::string_view output)
{
    std::vector<std::string> paths;
    for (const std::string_view line : strings::splitViews(output, '\n')) {
        const std::string path(strings::trimmed(line));
        if (path.starts_with('/') && std::find(paths.begin(), paths.end(), path) == paths.end())
            paths.push_back(path);
    }
    return paths;
}

bool isValidPackageName(std::string_view name)
{
    if (name.size() < 2)
        return false;
    const auto lowerOrDigit = [](char c) { return (c >= 'a' && c <= 'z') || (c >= '0' && c <= '9'); };
    if (!lowerOrDigit(name.front()))
        return false;
    return std::all_of(name.begin(), name.end(),
                       [&](char c) { return lowerOrDigit(c) || c == '+' || c == '-' || c == '.'; });
}

} // namespace store::catalog
