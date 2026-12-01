// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

#pragma once

#include <memory>
#include <string>
#include <utility>
#include <vector>

#include <gtest/gtest.h>

#include "appicon.h"
#include "screenshotviews.h"
#include "base/file.h"
#include "fakebackend.h"
#include "store.h"
#include "storewindow.h"
#include "ui/test_driver.h"
#include "ui/window.h"

inline constexpr const char* kOldVersion = "1.0~git20261201133638.d4d7a24-1+ci20261201134003";
inline constexpr const char* kNewVersion = "1.0~git20261202081500.0a1b2c3-1+ci20261202082000";

// Terminal installed, Calculator installed with an update waiting, Clock
// installed, Weather not installed.
inline std::string scenarioCatalog()
{
    return catalogJson({
        {"danphe-terminal", kOldVersion, "Terminal", "Use the command line", "System",
         "A terminal for the shell.\\n\\nTabs and themes."},
        {"danphe-calculator", kNewVersion, "Calculator", "Perform calculations", "Utility", "Adds up."},
        {"danphe-clock", kOldVersion, "Clock", "World clocks and alarms", "Utility", ""},
        {"danphe-weather", kOldVersion, "Weather", "Forecasts for your places", "Utility", ""},
    });
}

// The store's window over a fake backend, on a catalog and a dpkg status of
// its own, shown and worked only through the driver.
class Scenario
{
public:
    explicit Scenario(bool withCatalog = true, const std::string& catalog = scenarioCatalog())
    {
        catalogPath = directory.path() + "/catalog.json";
        statusPath = directory.path() + "/status";
        store::setIconCacheDirectory(directory.path() + "/icons");
        store::setScreenshotCacheDirectory(directory.path() + "/screenshot-cache");
        if (withCatalog)
            danphe::base::file::writeAtomically(catalogPath, catalog);
        writeStatus({{"danphe-terminal", kOldVersion}, {"danphe-calculator", kOldVersion}, {"danphe-clock", kOldVersion}});
        backend.sinceRefresh = std::chrono::seconds(60);
        if (withCatalog)
            backend.catalogs = {catalogPath};
        store::StoreOptions options;
        options.statusPath = statusPath;
        options.aptStampPath = directory.path() + "/no-stamp";
        options.aptListsPath = directory.path();
        model = std::make_unique<store::Store>(backend, options);
        window = std::make_unique<store::StoreWindow>(*model);
        window->window().resize({980, 640});
        window->window().show();
        model->start();
        driver = std::make_unique<danphe::ui::TestDriver>(window->window(), [](const std::string& message) {
            ADD_FAILURE() << message;
        });
        danphe::ui::TestDriver::waitFor(
                [this] { return model->catalogState() != store::Store::CatalogState::Loading; });
        driver->layout();
    }

    ~Scenario()
    {
        driver.reset();
        window.reset();
        model.reset();
        settle();
    }

    void writeStatus(const std::vector<std::pair<std::string, std::string>>& installed)
    {
        danphe::base::file::writeAtomically(statusPath, dpkgStatus(installed));
    }

    danphe::base::file::TemporaryDirectory directory{"/tmp", "store-scenario"};
    std::string catalogPath;
    std::string statusPath;
    FakeBackend backend;
    std::unique_ptr<store::Store> model;
    std::unique_ptr<store::StoreWindow> window;
    std::unique_ptr<danphe::ui::TestDriver> driver;
};
