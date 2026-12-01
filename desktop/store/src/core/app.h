// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

#pragma once

#include <cstdint>
#include <string>
#include <vector>

namespace store {

// An app as the catalog on the update server describes it.
struct App
{
    // The store's name for the app: its package's name, or with the desktop
    // entry after it when a package brings several apps. Set by the Store.
    std::string id;
    std::string package;
    // The version the update server has, as Debian writes it.
    std::string version;
    std::string name;
    std::string summary;
    // Plain text; paragraphs are separated by a blank line.
    std::string description;
    // The first freedesktop main category of the app's desktop file.
    std::string category;
    // Such as "danphe-calculator.desktop".
    std::string desktopId;
    // "svg" or "png", and the picture's bytes; empty without an icon.
    std::string iconFormat;
    std::string iconData;
    // In bytes; 0 when unknown.
    int64_t downloadSize = 0;
    int64_t installedSize = 0;
    std::string developer;
    // An http or https address; empty otherwise.
    std::string website;

    bool operator==(const App&) const = default;
};

// A sidebar entry gathering apps of some freedesktop main categories.
struct Category
{
    // Stable, for names and tests: "utilities", "system"…
    const char* id;
    // Untranslated; shown through tr().
    const char* title;
    // The toolkit glyph registered for it.
    const char* glyph;
};

// Every category the sidebar may show, in its order.
const std::vector<Category>& categories();
// The category an app's main category belongs to; Utilities for one the
// store does not know.
const Category& categoryFor(const std::string& mainCategory);
// The categories some of the apps belong to, in the sidebar's order.
std::vector<const Category*> categoriesOf(const std::vector<App>& apps);
// Null for an unknown id.
const Category* findCategory(const std::string& id);

} // namespace store
