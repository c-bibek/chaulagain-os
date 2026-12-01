// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

#include "app.h"

#include <algorithm>
#include <string_view>

#include "base/i18n.h"

using danphe::i18n::trNoop;

namespace store {

namespace {

struct MainCategories
{
    const char* category;
    std::vector<std::string_view> mainCategories;
};

// The freedesktop main categories each sidebar category gathers; Settings
// and System share one, as do the media ones.
const std::vector<MainCategories>& mainCategoryTable()
{
    static const std::vector<MainCategories> table{
        {"music-video", {"AudioVideo", "Audio", "Video"}},
        {"developer-tools", {"Development"}},
        {"education", {"Education"}},
        {"games", {"Game"}},
        {"graphics-design", {"Graphics"}},
        {"internet", {"Network"}},
        {"productivity", {"Office"}},
        {"science", {"Science"}},
        {"system", {"System", "Settings"}},
        {"utilities", {"Utility"}},
    };
    return table;
}

} // namespace

const std::vector<Category>& categories()
{
    static const std::vector<Category> list{
        {"music-video", trNoop("Music & Video"), "store-music-video"},
        {"developer-tools", trNoop("Developer Tools"), "store-developer-tools"},
        {"education", trNoop("Education"), "store-education"},
        {"games", trNoop("Games"), "store-games"},
        {"graphics-design", trNoop("Graphics & Design"), "store-graphics-design"},
        {"internet", trNoop("Internet"), "store-internet"},
        {"productivity", trNoop("Productivity"), "store-productivity"},
        {"science", trNoop("Science"), "store-science"},
        {"system", trNoop("System"), "store-system"},
        {"utilities", trNoop("Utilities"), "store-utilities"},
    };
    return list;
}

const Category* findCategory(const std::string& id)
{
    for (const Category& category : categories()) {
        if (id == category.id)
            return &category;
    }
    return nullptr;
}

const Category& categoryFor(const std::string& mainCategory)
{
    for (const MainCategories& entry : mainCategoryTable()) {
        const auto& names = entry.mainCategories;
        if (std::find(names.begin(), names.end(), mainCategory) != names.end())
            return *findCategory(entry.category);
    }
    return *findCategory("utilities");
}

std::vector<const Category*> categoriesOf(const std::vector<App>& apps)
{
    std::vector<const Category*> present;
    for (const Category& category : categories()) {
        const bool used = std::any_of(apps.begin(), apps.end(), [&category](const App& app) {
            return std::string_view(categoryFor(app.category).id) == category.id;
        });
        if (used)
            present.push_back(&category);
    }
    return present;
}

} // namespace store
