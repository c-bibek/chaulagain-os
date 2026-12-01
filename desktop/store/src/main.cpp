// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

#include <cstdio>
#include <cstdlib>
#include <string>

#include "base/dbus.h"
#include "base/i18n.h"
#include "glyphs.h"
#include "store.h"
#include "storewindow.h"
#include "systembackend.h"
#include "ui/application.h"
#include "ui/window.h"

using namespace danphe;

static constexpr const char* kService = "org.danphe.AppStore";
static constexpr const char* kPath = "/AppStore";

static void printHelp(const char* program)
{
    std::printf("Usage: %s [options]\n"
                "Danphe App Store\n"
                "\n"
                "Options:\n"
                "  -h, --help        Displays help on commandline options.\n"
                "  -v, --version     Displays version information.\n"
                "  --catalog <file>  Reads the apps from this catalog instead of the ones\n"
                "                    the update server sent; DANPHE_STORE_CATALOG does the same.\n",
                program);
}

int main(int argc, char** argv)
{
    std::string catalog;
    if (const char* fromEnvironment = std::getenv("DANPHE_STORE_CATALOG"))
        catalog = fromEnvironment;
    for (int i = 1; i < argc; ++i) {
        const std::string argument = argv[i];
        if (argument == "-h" || argument == "--help") {
            printHelp(argv[0]);
            return 0;
        }
        if (argument == "-v" || argument == "--version") {
            std::printf("danphe-store %s\n", STORE_VERSION);
            return 0;
        }
        if (argument == "--catalog") {
            if (i + 1 >= argc) {
                std::fprintf(stderr, "Missing value after '%s'.\n", argument.c_str());
                return 1;
            }
            catalog = argv[++i];
            continue;
        }
        if (argument.starts_with("--catalog=")) {
            catalog = argument.substr(10);
            continue;
        }
        std::fprintf(stderr, "Unknown option '%s'.\n", argument.c_str());
        return 1;
    }

    ui::Application application(argc, argv);
    application.setApplicationId("danphe-store");
    i18n::setDomain("danphe-store");
    store::registerGlyphs();

    // A running store comes forward instead, and this process ends.
    base::dbus::Connection* session = application.sessionBus();
    if (session && !session->requestName(kService)) {
        base::dbus::Proxy existing(session, kService, kPath, kService);
        existing.call("activate", application.takeActivationToken());
        return 0;
    }

    store::SystemBackend backend(base::dbus::Connection::system(), session);
    store::StoreOptions options;
    options.catalogPath = catalog;
    store::Store model(backend, options);
    store::StoreWindow window(model);

    base::dbus::Object object(session, kPath, kService);
    object.addMethod("activate", [&window](const std::string& token) { window.window().activate(token); });
    if (session)
        object.publish();

    model.start();
    window.window().show();
    return application.run();
}
