// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

// Renders the window headless, its picture a still one, with its layout:
//   camera-capture DIR [SCALE [PICTURE]]
#include "camerawindow.h"
#include "controls.h"
#include "darkappearance.h"
#include "picture.h"
#include "stillsource.h"
#include "viewfinder.h"

#include "ui/application.h"
#include "ui/test_driver.h"

#include <chrono>
#include <cstdio>
#include <cstdlib>
#include <filesystem>
#include <fstream>
#include <string>

using namespace danphe;

// A soft gradient, when no picture is given.
static ui::Image gradient(int width, int height)
{
    ui::Image image(width, height);
    for (int y = 0; y < height; ++y) {
        for (int x = 0; x < width; ++x) {
            const uint32_t r = uint32_t(40 + 120 * x / width);
            const uint32_t g = uint32_t(70 + 90 * y / height);
            const uint32_t b = 150;
            image.bits()[size_t(y) * size_t(width) + size_t(x)] = 0xff000000u | r << 16 | g << 8 | b;
        }
    }
    return image;
}

int main(int argc, char** argv)
{
    if (argc < 2) {
        std::fprintf(stderr, "usage: %s DIR [SCALE [PICTURE]]\n", argv[0]);
        return 1;
    }
    const std::string directory = argv[1];
    const double scale = argc > 2 ? std::atof(argv[2]) : 1;
    const std::string picturePath = argc > 3 ? argv[3] : std::string();
    std::filesystem::create_directories(directory);

    camera::quietMediaLibraries();
    ui::Application app(argc, argv, ui::Application::Platform::Headless);
    const base::Subscription dark = keepDarkAppearance();
    look::registerGlyphs();
    const ui::Image picture = picturePath.empty() ? gradient(1280, 720) : ui::Image::fromFile(picturePath);

    CameraServices services;
    services.findCameras = [] { return std::vector<camera::CameraInfo>{{"still", "Still Picture", "still", {}}}; };
    services.openCamera = [picture](const camera::CameraInfo&) -> std::unique_ptr<camera::FrameSource> {
        return std::make_unique<camera::StillSource>(picture);
    };
    services.sound = false;
    services.photoFolder = directory + "/Pictures";
    services.videoFolder = directory + "/Videos";

    CameraWindow window(std::move(services));
    window.window().setScale(scale);
    window.window().show();
    ui::TestDriver driver(window.window(),
                          [](const std::string& message) { std::fprintf(stderr, "%s\n", message.c_str()); });
    // Frames tick the animations, as the compositor's would.
    const auto settle = [&driver](std::chrono::milliseconds time) {
        const auto until = std::chrono::steady_clock::now() + time;
        while (std::chrono::steady_clock::now() < until) {
            ui::TestDriver::waitFor([] { return false; }, std::chrono::milliseconds(16));
            driver.layout();
        }
    };
    ui::TestDriver::waitFor([&] { return window.state() == CameraWindow::State::Live; });
    // A photo for the thumbnail.
    window.pressShutter();
    ui::TestDriver::waitFor([&] { return !window.lastCapture().empty(); });
    settle(std::chrono::milliseconds(600));
    window.window().grab().savePng(directory + "/camera.png");
    std::ofstream(directory + "/camera.txt") << window.window().layoutDump();
    return 0;
}
