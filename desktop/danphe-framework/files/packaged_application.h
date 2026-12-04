// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

#pragma once

#include <cstdint>
#include <optional>
#include <string>

namespace danphe::files {

// An application the Applications folder shows for an installed package, or
// its record in the Trash once moved there: the package it is.
struct ApplicationPackage
{
    std::string package;
    std::string version;
    // What the package takes installed; 0 when not known.
    uint64_t size = 0;
};

// Whether the item is an application of the Applications folder, whose move
// to the Trash removes its package, or the record of one in the Trash, which
// Put Back installs again. Reads no package database.
bool isPackagedApplication(const std::string& path);

// The name such an application, or its record in the Trash, goes by in the
// session language; empty for any other item. Reads no package database.
std::string applicationName(const std::string& path);

// The package of such an application, or of its record in the Trash; reads
// the package database, so it may take a moment.
std::optional<ApplicationPackage> applicationPackage(const std::string& path);

} // namespace danphe::files
