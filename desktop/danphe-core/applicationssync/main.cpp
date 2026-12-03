// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

// danphe-applications-sync [--folder PATH] [--verbose]
//
// Brings the Applications folder up to date with the applications installed
// now. Run as root by danphe-core's package scripts whenever packages add or
// remove desktop entries; --folder points it at another folder, for a try.

#include "applicationssync.h"

#include <cstdio>
#include <string_view>

int main(int argc, char *argv[])
{
    applications_sync::Paths paths;
    bool verbose = false;
    for (int i = 1; i < argc; ++i) {
        const std::string_view argument = argv[i];
        if (argument == "--folder" && i + 1 < argc) {
            paths.folder = argv[++i];
        } else if (argument == "--verbose") {
            verbose = true;
        } else {
            std::fprintf(stderr, "Usage: %s [--folder PATH] [--verbose]\n", argv[0]);
            return 2;
        }
    }

    const applications_sync::Changes changes = applications_sync::sync(paths);
    if (verbose) {
        for (const std::string &name : changes.removed)
            std::printf("Removed %s\n", name.c_str());
        for (const std::string &name : changes.added)
            std::printf("Added %s\n", name.c_str());
    }
    for (const std::string &error : changes.errors)
        std::fprintf(stderr, "danphe-applications-sync: %s\n", error.c_str());
    return changes.errors.empty() ? 0 : 1;
}
