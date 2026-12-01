// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

// Renders the window headless over a catalog and this system's dpkg status,
// with its layout, for looking at it without a screen:
//   store-capture DIR CATALOG [SCALE [dark]]
#include <chrono>
#include <cstdio>
#include <cstdlib>
#include <filesystem>
#include <fstream>
#include <string>

#include "appicon.h"
#include "fakebackend.h"
#include "glyphs.h"
#include "pages.h"
#include "screenshotviews.h"
#include "store.h"
#include "storewindow.h"
#include "ui/application.h"
#include "ui/image.h"
#include "ui/keys.h"
#include "ui/test_driver.h"
#include "ui/theme.h"
#include "ui/window.h"

using namespace danphe;

int main(int argc, char** argv)
{
    if (argc < 3) {
        std::fprintf(stderr, "usage: %s DIR CATALOG [SCALE [dark]]\n", argv[0]);
        return 1;
    }
    const std::string directory = argv[1];
    const std::string catalog = argv[2];
    const double scale = argc > 3 ? std::atof(argv[3]) : 1;
    const bool dark = argc > 4 && std::string(argv[4]) == "dark";
    std::filesystem::create_directories(directory);

    ui::Application application(argc, argv, ui::Application::Platform::Headless);
    store::registerGlyphs();
    store::setIconCacheDirectory(directory + "/icons");
    store::setScreenshotCacheDirectory(directory + "/screenshot-cache");
    ui::Theme::setCurrent(dark ? ui::Theme::dark() : ui::Theme::light());

    FakeBackend backend;
    store::StoreOptions options;
    options.catalogPath = catalog;
    store::Store model(backend, options);
    store::StoreWindow window(model);
    window.window().setScale(scale);
    window.window().resize({980, 640});
    window.window().show();
    model.start();
    ui::TestDriver driver(window.window(), [](const std::string& message) { std::fprintf(stderr, "%s\n", message.c_str()); });
    ui::TestDriver::waitFor([&] { return model.catalogState() != store::Store::CatalogState::Loading; });

    const std::string prefix = directory + "/store" + (dark ? "-dark" : "");
    const auto capture = [&](const std::string& name) {
        // Pictures decode on a thread once laid out, and screenshots are
        // fetched and checked before that.
        for (int round = 0; round < 3; ++round) {
            driver.layout();
            const auto until = std::chrono::steady_clock::now() + std::chrono::milliseconds(500);
            ui::TestDriver::waitFor([until] { return std::chrono::steady_clock::now() >= until; });
        }
        driver.layout();
        window.window().grab().savePng(prefix + "-" + name + ".png");
        std::ofstream(prefix + "-" + name + ".txt") << window.window().layoutDump();
    };
    capture("discover");
    if (!model.apps().empty()) {
        const std::string first = model.apps().front().package;
        driver.click("tile:" + first);
        capture("app");
        if (driver.shows("app:screenshot:0")) {
            driver.click("app:screenshot:0");
            capture("viewer");
            driver.typeKey(ui::key::Escape);
        }
        model.get(model.apps().back().package);
        if (FakeTask* task = backend.task(FakeTask::Kind::Install, model.apps().back().package))
            task->advance(store::Task::Phase::Downloading, 35);
        driver.click("window:back");
        capture("progress");
        driver.click("sidebar:installed");
        capture("installed");
    }
    return 0;
}
