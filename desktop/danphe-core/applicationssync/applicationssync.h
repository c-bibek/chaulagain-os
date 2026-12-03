// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

#pragma once

#include <string>
#include <vector>

// Keeps the shared Applications folder showing every installed application:
// a link to each system desktop entry the launchpad shows, the system tools
// in its Utilities folder. Only the links it made itself are ever changed or
// removed; what people put into the folder stays as it is.
namespace applications_sync {

// The folder for the system tools, inside the Applications folder.
inline constexpr char kUtilities[] = "Utilities";

struct Paths
{
    std::string folder = "/Applications";
    // Read in this order, each with its subfolders; the first entry of an id
    // wins, as it does for the launchpad. A user's own entries never count.
    std::vector<std::string> entryDirectories = {"/usr/local/share/applications", "/usr/share/applications"};
    // Owns Utilities when it is made by root; the group owns the folder too.
    std::string group = "sudo";
};

// A link the folder should hold.
struct Link
{
    // Inside the folder: "<id>.desktop", or "Utilities/<id>.desktop".
    std::string name;
    // The desktop entry, by its absolute path.
    std::string target;
};

// The links for the entries installed now, sorted by name.
std::vector<Link> wantedLinks(const Paths &paths);

// Whether the folder should show the entry in Utilities: a system tool, not
// one of the applications people open every day.
bool isUtility(const std::vector<std::string> &categories, const std::string &fileName);

struct Changes
{
    // Inside the folder, as Link::name.
    std::vector<std::string> added;
    std::vector<std::string> removed;
    std::vector<std::string> errors;
};

// Makes the folder hold the wanted links: missing ones are added, links of
// its own that point elsewhere replaced, and those no longer wanted removed,
// each change atomic. Makes Utilities when it is missing.
Changes sync(const Paths &paths);

} // namespace applications_sync
