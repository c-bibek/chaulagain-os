// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

// Renders each page headless with a sample state, in the light and the dark appearance:
//   share-capture DIR [SCALE]
#include "fakeservice.h"
#include "sharewindow.h"
#include "widgets.h"

#include "ui/application.h"
#include "ui/test_driver.h"
#include "ui/theme.h"

#include <chrono>
#include <cstdio>
#include <cstdlib>
#include <filesystem>
#include <fstream>
#include <string>

using namespace danphe;

int main(int argc, char** argv)
{
    if (argc < 2) {
        std::fprintf(stderr, "usage: %s DIR [SCALE]\n", argv[0]);
        return 1;
    }
    const std::string directory = argv[1];
    const double scale = argc > 2 ? std::atof(argv[2]) : 1;
    std::filesystem::create_directories(directory);

    ui::Application app(argc, argv, ui::Application::Platform::Headless);
    look::registerGlyphs();

    for (const bool dark : {false, true}) {
        ui::Theme::setCurrent(dark ? ui::Theme::dark() : ui::Theme::light());
        FakeShareService service;
        service.current = FakeShareService::sample();
        ShareWindow window(service);
        window.window().setScale(scale);
        window.window().show();
        ui::TestDriver driver(window.window(),
                              [](const std::string& message) { std::fprintf(stderr, "%s\n", message.c_str()); });
        for (const std::string page : {"nearby", "qr", "received", "sent", "settings"}) {
            window.showPage(page);
            driver.layout();
            ui::TestDriver::waitFor([] { return false; }, std::chrono::milliseconds(50));
            driver.layout();
            const std::string name = directory + "/" + page + (dark ? "-dark" : "");
            window.window().grab().savePng(name + ".png");
            std::ofstream(name + ".txt") << window.window().layoutDump();
        }
    }
    return 0;
}
