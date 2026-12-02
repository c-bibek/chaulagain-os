// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

#include "shareservice.h"
#include "ui/sharewindow.h"
#include "ui/widgets.h"

#include "base/i18n.h"
#include "ui/application.h"

#include <cstdio>
#include <cstdlib>
#include <string>
#include <vector>

using namespace danphe;

static void printHelp(const char* program)
{
    std::printf("Usage: %s [options] [--send FILE...]\n"
                "Danphe Share: send and receive files with phones nearby\n\n"
                "Options:\n"
                "  --send FILE...   Opens Nearby to pick a device for these files.\n"
                "  --page PAGE      Opens nearby, received, sent or settings.\n"
                "  -h, --help       Displays help on commandline options.\n"
                "  -v, --version    Displays version information.\n",
                program);
}

// A file name made absolute, so the service finds it whatever its own folder.
static std::string absolutePath(const std::string& path)
{
    if (path.rfind("file://", 0) == 0 || (!path.empty() && path.front() == '/'))
        return path;
    char* resolved = realpath(path.c_str(), nullptr);
    if (!resolved)
        return path;
    std::string result = resolved;
    std::free(resolved);
    return result;
}

int main(int argc, char** argv)
{
    std::vector<std::string> send;
    std::string page = "nearby";
    for (int i = 1; i < argc; ++i) {
        const std::string argument = argv[i];
        if (argument == "-h" || argument == "--help") {
            printHelp(argv[0]);
            return 0;
        }
        if (argument == "-v" || argument == "--version") {
            std::printf("danphe-share %s\n", SHARE_VERSION);
            return 0;
        }
        if (argument == "--send") {
            for (++i; i < argc; ++i)
                send.push_back(absolutePath(argv[i]));
            break;
        }
        if (argument == "--page" && i + 1 < argc) {
            page = argv[++i];
            continue;
        }
        std::fprintf(stderr, "Unknown option '%s'.\n", argument.c_str());
        return 1;
    }

    ui::Application app(argc, argv);
    app.setApplicationId("danphe-share");
    i18n::setDomain("danphe-share");
    look::registerGlyphs();

    const std::unique_ptr<share::ShareService> service = share::systemShareService();
    ShareWindow window(*service);
    window.showPage(page);
    if (!send.empty())
        window.sendFiles(send);
    window.window().show();
    return app.run();
}
