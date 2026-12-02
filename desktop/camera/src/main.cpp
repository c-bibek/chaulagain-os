// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

#include "ui/camerawindow.h"
#include "ui/controls.h"
#include "ui/darkappearance.h"
#include "ui/services.h"
#include "picture.h"

#include "base/i18n.h"
#include "ui/application.h"

#include <cstdio>
#include <string>

using namespace danphe;

static int parseArguments(int argc, char** argv, bool* quit)
{
    *quit = false;
    for (int i = 1; i < argc; ++i) {
        const std::string argument = argv[i];
        if (argument == "-h" || argument == "--help" || argument == "-?") {
            std::printf("Usage: %s [options]\nDanphe Camera: take photos and videos\n\nOptions:\n"
                        "  -h, --help     Displays help on commandline options.\n"
                        "  -v, --version  Displays version information.\n\n"
                        "Photos go to Pictures/Camera, videos to Videos/Camera.\n",
                        argv[0]);
            *quit = true;
            return 0;
        }
        if (argument == "-v" || argument == "--version") {
            std::printf("danphe-camera %s\n", CAMERA_VERSION);
            *quit = true;
            return 0;
        }
        std::fprintf(stderr, "Unknown option '%s'.\n", argument.c_str());
        *quit = true;
        return 1;
    }
    return 0;
}

int main(int argc, char** argv)
{
    bool quit = false;
    const int status = parseArguments(argc, argv, &quit);
    if (quit)
        return status;

    camera::quietMediaLibraries();
    ui::Application app(argc, argv);
    app.setApplicationId("danphe-camera");
    i18n::setDomain("danphe-camera");
    const base::Subscription dark = keepDarkAppearance();
    look::registerGlyphs();

    CameraWindow window(CameraServices::system());
    window.window().show();
    return app.run();
}
