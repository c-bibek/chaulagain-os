// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

#pragma once

#include <optional>
#include <string>
#include <string_view>
#include <vector>

#include "app.h"

// The catalog the update server publishes beside its package lists: UTF-8
// JSON of the form
//
//   { "version": 1, "apps": [ { "package": "danphe-calculator", ... } ] }
//
// Unknown fields are ignored, and so is an app without a package name or a
// name, so a newer server can describe more than this store reads.
namespace store::catalog {

// The catalog format this store reads.
inline constexpr int kVersion = 1;

// The apps of a catalog, in its order, one per package and desktop entry
// (the newest version of one listed twice). Nothing when the text is no
// catalog of this version; `error` then says why, for the log.
std::optional<std::vector<App>> parse(std::string_view json, std::string* error = nullptr);

// Several catalogs, as several package sources may publish one: one entry
// per package and desktop entry, the newest version's, in the order first
// seen.
std::vector<App> merge(std::vector<std::vector<App>> catalogs);

// RFC 4648 base64; white space is skipped. Nothing on any other character.
std::optional<std::string> decodeBase64(std::string_view text);

// A Debian package name: lower-case letters, digits, "+", "-" and ".",
// at least two long and starting with a letter or digit.
bool isValidPackageName(std::string_view name);
// 64 lower-case hex digits.
bool isSha256(std::string_view digest);

// The APT index target APT downloads the catalogs as, and what lists the
// files: apt-get indextargets with it prints, a line each, a downloaded
// catalog's path and the address it came from.
inline constexpr const char* kIndexTarget = "DanpheStoreCatalog";
std::vector<std::string> indexTargetCommand();
// The catalogs of that output, each once, in order.
std::vector<CatalogSource> parseIndexTargets(std::string_view output);

} // namespace store::catalog
