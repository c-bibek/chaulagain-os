// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

#include "services.h"
#include "mediafiles.h"
#include "stillsource.h"

#include "base/application_registry.h"
#include "base/dbus.h"
#include "base/mime_apps.h"
#include "base/paths.h"
#include "base/signal.h"
#include "base/url.h"
#include "ui/image.h"

#include <cstdlib>

namespace dbus = danphe::base::dbus;
namespace mimeapps = danphe::base::mimeapps;
using danphe::base::ApplicationRegistry;

// Starts what opens the type with the file, through the session's app runtime, once the installed
// applications are read.
static void openWithDefault(const std::string& path, const std::string& mimeType, const std::string& token)
{
    const auto start = [path, mimeType, token] {
        const std::string application = mimeapps::defaultApplication(mimeapps::listPaths(), mimeType);
        dbus::Connection* bus = dbus::Connection::session();
        if (application.empty() || !bus)
            return;
        dbus::Proxy runtime(bus, "org.danphe.AppRuntime", "/AppRuntime", "org.danphe.AppRuntime");
        runtime.send("launchApplication", application,
                     std::vector<std::string>{danphe::base::url::fromLocalFile(path)}, token);
    };
    ApplicationRegistry& registry = ApplicationRegistry::instance();
    if (!registry.isLoading()) {
        start();
        return;
    }
    auto waiting = std::make_shared<danphe::base::Subscription>();
    *waiting = registry.changed.connect([start, waiting] {
        if (ApplicationRegistry::instance().isLoading())
            return;
        start();
        waiting->reset();
    });
}

static void showInFileManager(const std::string& path)
{
    dbus::Connection* bus = dbus::Connection::session();
    if (!bus)
        return;
    dbus::Proxy files(bus, "org.freedesktop.FileManager1", "/org/freedesktop/FileManager1",
                      "org.freedesktop.FileManager1");
    files.send("ShowItems", std::vector<std::string>{danphe::base::url::fromLocalFile(path)}, std::string());
}

CameraServices CameraServices::system()
{
    CameraServices services;
    services.privacy = std::make_shared<camera::SystemPrivacySwitches>();
    services.photoFolder = camera::defaultPhotoFolder();
    services.videoFolder = camera::defaultVideoFolder();
    services.settingsPath = danphe::base::paths::danpheConfig("camera");
    services.openFile = openWithDefault;
    services.showInFiles = showInFileManager;

    const char* demo = std::getenv("DANPHE_CAMERA_DEMO");
    if (demo && *demo) {
        const std::string picture = demo;
        services.findCameras = [] {
            return std::vector<camera::CameraInfo>{{"demo", "Demo Camera", "demo", {}}};
        };
        services.openCamera = [picture](const camera::CameraInfo&) -> std::unique_ptr<camera::FrameSource> {
            return std::make_unique<camera::StillSource>(danphe::ui::Image::fromFile(picture));
        };
        return services;
    }
    services.findCameras = [] { return camera::findCameras("/dev"); };
    services.openCamera = [](const camera::CameraInfo& info) -> std::unique_ptr<camera::FrameSource> {
        return std::make_unique<camera::V4l2Source>(info.path);
    };
    services.deviceFolder = "/dev";
    return services;
}
