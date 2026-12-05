// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

// The Applications folder's applications in the Trash: their packages go and
// come back through a backend of the tests' own, which stands in for dpkg,
// PackageKit and AppRuntime.

#include <gtest/gtest.h>

#include <filesystem>
#include <map>
#include <set>

#include "base/event_loop.h"
#include "base/signal.h"
#include "danphe/files/applications_folder_p.h"
#include "danphe/files/file_system_url.h"
#include "danphe/files/local_file_system.h"
#include "danphe/files/packaged_application.h"
#include "danphe/files/packaged_applications_p.h"
#include "danphe/files/task.h"
#include "danphe/files/trash_directory_p.h"
#include "testing.h"

using namespace danphe;
using namespace danphe::files;
using namespace danphe::files::testing;
namespace apps = danphe::files::internal::packaged_applications;
namespace fs = std::filesystem;

namespace {

class FakeBackend : public apps::Backend
{
public:
    std::string owner(const std::string& path) override
    {
        const auto found = owners.find(path);
        return found == owners.end() ? std::string() : found->second;
    }
    bool isBuiltIn(const std::string& package) override { return builtIn.contains(package); }
    bool isRunning(const std::string& id) override { return running.contains(id); }
    apps::PackageDetails details(const std::string& package) override
    {
        const auto found = packageDetails.find(package);
        return found == packageDetails.end() ? apps::PackageDetails() : found->second;
    }
    apps::Outcome remove(const std::string& package, OperationContext&) override
    {
        removed.push_back(package);
        if (removal == apps::Outcome::Done && onRemoved)
            onRemoved(package);
        return removal;
    }
    apps::Outcome install(const std::string& package, OperationContext&) override
    {
        installed.push_back(package);
        if (installation == apps::Outcome::Done && onInstalled)
            onInstalled(package);
        return installation;
    }

    std::map<std::string, std::string> owners;
    std::set<std::string> builtIn;
    std::set<std::string> running;
    std::map<std::string, apps::PackageDetails> packageDetails;
    apps::Outcome removal = apps::Outcome::Done;
    apps::Outcome installation = apps::Outcome::Done;
    // What the package system would do meanwhile: take the entry away, or
    // bring it back with the link the folder's tool makes.
    std::function<void(const std::string&)> onRemoved;
    std::function<void(const std::string&)> onInstalled;
    std::vector<std::string> removed;
    std::vector<std::string> installed;
};

// Counts a signal's emissions.
template<typename... Args>
class Counter
{
public:
    explicit Counter(base::Signal<Args...>& signal)
        : m_subscription(signal.connect([this](Args...) { ++count; }))
    {
    }

    int count = 0;

private:
    base::Subscription m_subscription;
};

// The error a call fails with.
template<class F>
Error failure(F action)
{
    try {
        action();
    } catch (const Failure& failure) {
        return failure.error;
    }
    return {};
}

} // namespace

class PackagedApplicationsTest : public ::testing::Test
{
protected:
    void SetUp() override
    {
        ASSERT_TRUE(m_root.isValid());
        m_base = fs::canonical(m_root.path()).string();
        const std::string& root = m_base;
        m_folder = root + "/Applications";
        m_entries = root + "/share/applications";
        m_icons = root + "/icons";
        m_cache = root + "/cache/trashed-applications";
        for (const std::string& path : {m_folder + "/Utilities", m_entries, m_icons, root + "/pixmaps", root + "/Trash"})
            ASSERT_TRUE(makePath(path));
        writeFile(root + "/mountinfo", {});
        internal::setMountTable(root + "/mountinfo");
        internal::setHomeTrashRoot(root + "/Trash");
        internal::applications_folder::setFolder(m_folder);
        apps::setLocations({{m_entries}, m_icons, root + "/pixmaps", m_cache});

        auto backend = std::make_unique<FakeBackend>();
        m_backend = backend.get();
        apps::setBackend(std::move(backend));

        // Camera, an application from the App Store, with an icon of the theme.
        ASSERT_TRUE(makePath(m_icons + "/Danphe/apps/scalable"));
        writeFile(m_icons + "/Danphe/apps/scalable/camera-app.svg", "<svg/>");
        m_cameraEntry = m_entries + "/danphe-camera.desktop";
        writeFile(m_cameraEntry, "[Desktop Entry]\nType=Application\nName=Camera\nExec=danphe-camera\n"
                                 "Icon=camera-app\nCategories=AudioVideo;\n\n"
                                 "[Desktop Action photo]\nName=Take a Photo\nExec=danphe-camera --photo\nIcon=photo\n");
        m_camera = m_folder + "/danphe-camera.desktop";
        fs::create_symlink(m_cameraEntry, m_camera);
        m_backend->owners[m_cameraEntry] = "danphe-camera";
        m_backend->packageDetails["danphe-camera"] = {"1.2-1", 2048};
        // As the package system and the folder's tool do.
        m_backend->onRemoved = [this](const std::string&) {
            fs::remove(m_camera);
            fs::remove(m_cameraEntry);
        };
        m_backend->onInstalled = [this](const std::string&) {
            writeFile(m_cameraEntry,
                      "[Desktop Entry]\nType=Application\nName=Camera\nExec=danphe-camera\nIcon=camera-app\n");
            fs::create_symlink(m_cameraEntry, m_camera);
        };
    }

    void TearDown() override
    {
        apps::setBackend(nullptr);
        apps::setLocations({});
        internal::applications_folder::setFolder("/Applications");
        internal::setHomeTrashRoot({});
    }

    std::string trashFiles() const { return FileSystemUrl::trashRoot() + "/files"; }
    std::string trashInfo() const { return FileSystemUrl::trashRoot() + "/info"; }

    base::EventLoop m_loop;
    TemporaryDirectory m_root;
    // Its path with links resolved, as the folder's checks see it.
    std::string m_base;
    std::string m_folder;
    std::string m_entries;
    std::string m_icons;
    std::string m_cache;
    std::string m_cameraEntry;
    std::string m_camera;
    FakeBackend* m_backend = nullptr;
};

TEST_F(PackagedApplicationsTest, FindsOnlyTheLinksTheSystemKeeps)
{
    const auto camera = apps::find(m_camera);
    ASSERT_TRUE(camera);
    EXPECT_EQ(camera->link, m_camera);
    EXPECT_EQ(camera->entry, m_cameraEntry);
    EXPECT_EQ(camera->id, "danphe-camera");
    EXPECT_TRUE(isPackagedApplication(m_camera));

    writeFile(m_entries + "/danphe-terminal.desktop", "[Desktop Entry]\nType=Application\nName=Terminal\nExec=t\n");
    fs::create_symlink(m_entries + "/danphe-terminal.desktop", m_folder + "/Utilities/danphe-terminal.desktop");
    const auto terminal = apps::find(m_folder + "/Utilities/danphe-terminal.desktop");
    ASSERT_TRUE(terminal);
    EXPECT_EQ(terminal->id, "danphe-terminal");

    // A relative link counts as well.
    fs::create_symlink("../share/applications/danphe-terminal.desktop", m_folder + "/relative.desktop");
    EXPECT_TRUE(apps::find(m_folder + "/relative.desktop"));

    // Not: someone's own launcher, a link to anything else, one in another
    // folder, one leading nowhere, or one not named as an entry.
    writeFile(m_folder + "/own.desktop", "[Desktop Entry]\nType=Application\nName=Own\nExec=own\n");
    writeFile(m_base + "/elsewhere.desktop", "[Desktop Entry]\nType=Application\nName=E\nExec=e\n");
    fs::create_symlink(m_base + "/elsewhere.desktop", m_folder + "/elsewhere.desktop");
    ASSERT_TRUE(makePath(m_folder + "/Games"));
    fs::create_symlink(m_cameraEntry, m_folder + "/Games/danphe-camera.desktop");
    fs::create_symlink(m_entries + "/gone.desktop", m_folder + "/gone.desktop");
    fs::create_symlink(m_cameraEntry, m_folder + "/Camera");
    for (const char* name : {"own.desktop", "elsewhere.desktop", "Games/danphe-camera.desktop", "gone.desktop", "Camera"})
        EXPECT_FALSE(apps::find(m_folder + '/' + name)) << name;
    EXPECT_FALSE(apps::find(m_cameraEntry));
}

TEST_F(PackagedApplicationsTest, GoesByItsOwnNameNotItsFiles)
{
    EXPECT_EQ(applicationName(m_camera), "Camera");
    EXPECT_EQ(applicationName(m_cameraEntry), "");
    EXPECT_EQ(Task({Operation::Trash, {Url::fromLocalFile(m_camera)}}).sourceName(), "Camera");

    // Moving it reports no file as it goes: the task names the application.
    std::vector<std::string> reported;
    OperationContext ctx;
    ctx.currentItem = [&reported](const std::string& path) { reported.push_back(path); };
    const Url trashed = LocalFileSystem::trash(Url::fromLocalFile(m_camera), ctx);
    EXPECT_TRUE(reported.empty());

    // Its record in the Trash goes by the same name, and so does Put Back.
    EXPECT_EQ(applicationName(trashFiles() + "/danphe-camera.desktop"), "Camera");
    EXPECT_EQ(Task({Operation::Restore, {trashed}}).sourceName(), "Camera");
    LocalFileSystem::restore(trashed, ConflictPolicy::Ask, ctx);
    EXPECT_TRUE(reported.empty());

    // Any other launcher keeps its file name.
    const std::string own = m_base + "/own.desktop";
    writeFile(own, "[Desktop Entry]\nType=Application\nName=Own\nExec=own\n");
    EXPECT_EQ(applicationName(own), "");
    EXPECT_EQ(Task({Operation::Trash, {Url::fromLocalFile(own)}}).sourceName(), "own.desktop");
}

TEST_F(PackagedApplicationsTest, AnApplicationDanpheShipsStays)
{
    m_backend->builtIn.insert("danphe-camera");
    OperationContext ctx;
    const Error error = failure([&] { LocalFileSystem::trash(Url::fromLocalFile(m_camera), ctx); });
    EXPECT_EQ(error.code, EPERM);
    EXPECT_EQ(error.message, "“Camera” can’t be moved to the Trash because it’s required by Danphe.");
    EXPECT_TRUE(error.path.empty());
    EXPECT_TRUE(m_backend->removed.empty());
    EXPECT_TRUE(isSymbolicLink(m_camera));
    EXPECT_TRUE(entries(trashFiles()).empty());
}

TEST_F(PackagedApplicationsTest, AnOpenApplicationStays)
{
    m_backend->running.insert("danphe-camera");
    OperationContext ctx;
    const Error error = failure([&] { LocalFileSystem::trash(Url::fromLocalFile(m_camera), ctx); });
    EXPECT_EQ(error.code, EBUSY);
    EXPECT_EQ(error.message, "“Camera” can’t be moved to the Trash because it’s open. Quit it, then try again.");
    EXPECT_TRUE(m_backend->removed.empty());
    EXPECT_TRUE(isSymbolicLink(m_camera));
    EXPECT_TRUE(entries(trashFiles()).empty());
}

TEST_F(PackagedApplicationsTest, AnApplicationOthersNeedStays)
{
    m_backend->removal = apps::Outcome::NeededByOthers;
    OperationContext ctx;
    const Error error = failure([&] { LocalFileSystem::trash(Url::fromLocalFile(m_camera), ctx); });
    EXPECT_EQ(error.code, EBUSY);
    EXPECT_EQ(error.message, "“Camera” can’t be moved to the Trash because other apps need it.");
    EXPECT_EQ(m_backend->removed, std::vector<std::string>{"danphe-camera"});
    EXPECT_TRUE(isSymbolicLink(m_camera));
    EXPECT_TRUE(entries(trashFiles()).empty());
    EXPECT_TRUE(entries(m_cache).empty());
}

TEST_F(PackagedApplicationsTest, ACancelledPasswordPromptChangesNothing)
{
    m_backend->removal = apps::Outcome::Cancelled;
    OperationContext ctx;
    EXPECT_EQ(errorCode([&] { LocalFileSystem::trash(Url::fromLocalFile(m_camera), ctx); }), ECANCELED);
    EXPECT_EQ(m_backend->removed, std::vector<std::string>{"danphe-camera"});
    EXPECT_TRUE(isSymbolicLink(m_camera));
    EXPECT_TRUE(entries(trashFiles()).empty());
    EXPECT_TRUE(entries(trashInfo()).empty());
    EXPECT_TRUE(entries(m_cache).empty());
}

TEST_F(PackagedApplicationsTest, ARemovedApplicationLeavesARecordInTheTrash)
{
    OperationContext ctx;
    const Url trashed = LocalFileSystem::trash(Url::fromLocalFile(m_camera), ctx);
    EXPECT_EQ(trashed.toString(), "trash:/home/danphe-camera.desktop");
    EXPECT_EQ(m_backend->removed, std::vector<std::string>{"danphe-camera"});

    const std::string icon = m_cache + "/danphe-camera.svg";
    EXPECT_EQ(readFile(icon), "<svg/>");
    const std::string record = trashFiles() + "/danphe-camera.desktop";
    EXPECT_EQ(readFile(record), "[Desktop Entry]\nType=Application\nName=Camera\nExec=danphe-camera\n"
                                "Icon=" + icon + "\nCategories=AudioVideo;\n\n"
                                "X-Danphe-Package=danphe-camera\nX-Danphe-Package-Version=1.2-1\n"
                                "X-Danphe-Package-Installed-Size=2048\n"
                                "[Desktop Action photo]\nName=Take a Photo\nExec=danphe-camera --photo\nIcon=photo\n");
    const std::string info = readFile(trashInfo() + "/danphe-camera.desktop.trashinfo");
    EXPECT_TRUE(info.starts_with("[Trash Info]\nPath=" + m_camera + "\nDeletionDate=")) << info;

    // Listed under the application's name, and Get Info finds its package.
    const FileItemList listed = LocalFileSystem::enumerate(Url("trash:/"));
    ASSERT_EQ(listed.size(), 1u);
    EXPECT_EQ(listed.front().originalPath(), m_camera);
    EXPECT_TRUE(isPackagedApplication(record));
    const auto package = applicationPackage(record);
    ASSERT_TRUE(package);
    EXPECT_EQ(package->package, "danphe-camera");
    EXPECT_EQ(package->version, "1.2-1");
    EXPECT_EQ(package->size, 2048u * 1024);

    // A second one does not take the first one's place.
    m_backend->onInstalled("danphe-camera");
    EXPECT_EQ(LocalFileSystem::trash(Url::fromLocalFile(m_camera), ctx).fileName().find("danphe-camera-"), 0u);
    EXPECT_EQ(entries(trashFiles()).size(), 2u);
}

TEST_F(PackagedApplicationsTest, PutBackInstallsThePackageAgain)
{
    OperationContext ctx;
    const Url trashed = LocalFileSystem::trash(Url::fromLocalFile(m_camera), ctx);
    ASSERT_FALSE(isSymbolicLink(m_camera));

    EXPECT_EQ(LocalFileSystem::restore(trashed, ConflictPolicy::Ask, ctx), Url::fromLocalFile(m_camera));
    EXPECT_EQ(m_backend->installed, std::vector<std::string>{"danphe-camera"});
    EXPECT_TRUE(isSymbolicLink(m_camera));
    EXPECT_TRUE(entries(trashFiles()).empty());
    EXPECT_TRUE(entries(trashInfo()).empty());
    EXPECT_TRUE(entries(m_cache).empty());
}

TEST_F(PackagedApplicationsTest, PutBackThatFailsKeepsTheRecord)
{
    OperationContext ctx;
    const Url trashed = LocalFileSystem::trash(Url::fromLocalFile(m_camera), ctx);

    m_backend->installation = apps::Outcome::Failed;
    const Error error = failure([&] { LocalFileSystem::restore(trashed, ConflictPolicy::Ask, ctx); });
    EXPECT_EQ(error.code, EIO);
    EXPECT_EQ(error.message, "“Camera” couldn’t be put back. Check your internet connection and try again.");

    m_backend->installation = apps::Outcome::Cancelled;
    EXPECT_EQ(errorCode([&] { LocalFileSystem::restore(trashed, ConflictPolicy::Ask, ctx); }), ECANCELED);

    EXPECT_EQ(m_backend->installed, (std::vector<std::string>{"danphe-camera", "danphe-camera"}));
    EXPECT_EQ(entries(trashFiles()), std::vector<std::string>{"danphe-camera.desktop"});
    EXPECT_EQ(entries(trashInfo()), std::vector<std::string>{"danphe-camera.desktop.trashinfo"});
    EXPECT_EQ(entries(m_cache), std::vector<std::string>{"danphe-camera.svg"});
}

TEST_F(PackagedApplicationsTest, OtherFilesOfTheTrashGoBackAsBefore)
{
    // A launcher of someone's own that was trashed from elsewhere names a
    // package, and still is a file like any other.
    const std::string own = m_base + "/own.desktop";
    writeFile(own, "[Desktop Entry]\nType=Application\nName=Own\nExec=own\nX-Danphe-Package=danphe-camera\n");
    OperationContext ctx;
    const Url trashed = LocalFileSystem::trash(Url::fromLocalFile(own), ctx);
    EXPECT_FALSE(exists(own));
    EXPECT_EQ(LocalFileSystem::restore(trashed, ConflictPolicy::Ask, ctx), Url::fromLocalFile(own));
    EXPECT_TRUE(exists(own));
    EXPECT_TRUE(m_backend->removed.empty());
    EXPECT_TRUE(m_backend->installed.empty());
}

TEST_F(PackagedApplicationsTest, EmptyingTheTrashTakesTheIconAlong)
{
    OperationContext ctx;
    const Url first = LocalFileSystem::trash(Url::fromLocalFile(m_camera), ctx);
    ASSERT_EQ(entries(m_cache).size(), 1u);
    LocalFileSystem::remove(first, ctx);
    EXPECT_TRUE(entries(m_cache).empty());
    EXPECT_TRUE(entries(trashFiles()).empty());

    m_backend->onInstalled("danphe-camera");
    LocalFileSystem::trash(Url::fromLocalFile(m_camera), ctx);
    // A record that names a file outside the cache leaves that file alone.
    const std::string mine = m_base + "/mine.png";
    writeFile(mine, "png");
    const std::string forged = m_base + "/forged.desktop";
    writeFile(forged, "[Desktop Entry]\nType=Application\nName=F\nExec=f\nIcon=" + mine
                              + "\nX-Danphe-Package=danphe-camera\n");
    LocalFileSystem::trash(Url::fromLocalFile(forged), ctx);
    ASSERT_EQ(entries(m_cache).size(), 1u);

    LocalFileSystem::emptyTrash(ctx);
    EXPECT_TRUE(entries(m_cache).empty());
    EXPECT_TRUE(entries(trashFiles()).empty());
    EXPECT_EQ(readFile(mine), "png");
}

TEST_F(PackagedApplicationsTest, TheOperationSaysWhyAndUndoPutsBack)
{
    // As Files runs it: the error names no file, only why.
    m_backend->builtIn.insert("danphe-camera");
    {
        Task task({Operation::Trash, {Url::fromLocalFile(m_camera)}});
        Counter finished(task.result);
        task.start();
        ASSERT_TRUE(waitFor(m_loop, [&] { return finished.count == 1; }));
        EXPECT_EQ(task.state(), Task::State::Failed);
        EXPECT_EQ(task.errorString(), "“Camera” can’t be moved to the Trash because it’s required by Danphe.");
    }

    m_backend->builtIn.clear();
    m_backend->removal = apps::Outcome::Cancelled;
    {
        Task task({Operation::Trash, {Url::fromLocalFile(m_camera)}});
        Counter finished(task.result);
        task.start();
        ASSERT_TRUE(waitFor(m_loop, [&] { return finished.count == 1; }));
        EXPECT_EQ(task.state(), Task::State::Canceled);
    }

    m_backend->removal = apps::Outcome::Done;
    TaskController controller;
    Counter finished(controller.taskFinished);
    controller.submit({Operation::Trash, {Url::fromLocalFile(m_camera)}});
    ASSERT_TRUE(waitFor(m_loop, [&] { return finished.count == 1; }));
    EXPECT_FALSE(isSymbolicLink(m_camera));
    ASSERT_TRUE(controller.isUndoAvailable());
    EXPECT_TRUE(controller.undo());
    ASSERT_TRUE(waitFor(m_loop, [&] { return finished.count == 2; }));
    EXPECT_EQ(m_backend->installed, std::vector<std::string>{"danphe-camera"});
    EXPECT_TRUE(isSymbolicLink(m_camera));
    EXPECT_TRUE(entries(trashFiles()).empty());
}

TEST(PackagedApplicationsParsing, OwnerFromDpkgSearch)
{
    EXPECT_EQ(apps::ownerFromSearch("danphe-camera: /usr/share/applications/danphe-camera.desktop\n",
                                    "/usr/share/applications/danphe-camera.desktop"),
              "danphe-camera");
    // Diversions come first, by the package that diverts.
    EXPECT_EQ(apps::ownerFromSearch("diversion by danphe-browser from: /usr/share/applications/chromium.desktop\n"
                                    "diversion by danphe-browser to: /usr/share/applications/chromium.desktop.d\n"
                                    "chromium: /usr/share/applications/chromium.desktop\n",
                                    "/usr/share/applications/chromium.desktop"),
              "chromium");
    // A package that diverts the path and ships its own file there owns what
    // the path holds, whatever order dpkg lists the two in.
    EXPECT_EQ(apps::ownerFromSearch("diversion by danphe-settings from: /usr/share/applications/tool.desktop\n"
                                    "diversion by danphe-settings to: /usr/share/applications/tool.desktop.d\n"
                                    "other-tool, danphe-settings: /usr/share/applications/tool.desktop\n",
                                    "/usr/share/applications/tool.desktop"),
              "danphe-settings");
    EXPECT_EQ(apps::ownerFromSearch("diversion by danphe-settings from: /usr/share/applications/tool.desktop\n"
                                    "diversion by danphe-settings to: /usr/share/applications/tool.desktop.d\n"
                                    "other-tool:amd64, danphe-settings:amd64: /usr/share/applications/tool.desktop\n",
                                    "/usr/share/applications/tool.desktop"),
              "danphe-settings");
    // A diversion of some other path changes nothing.
    EXPECT_EQ(apps::ownerFromSearch("diversion by danphe-settings from: /usr/share/applications/tool.desktop.old\n"
                                    "other-tool, danphe-settings: /usr/share/applications/tool.desktop\n",
                                    "/usr/share/applications/tool.desktop"),
              "other-tool");
    EXPECT_EQ(apps::ownerFromSearch("libfoo:amd64, libfoo:i386: /usr/share/applications/foo.desktop\n",
                                    "/usr/share/applications/foo.desktop"),
              "libfoo");
    // A line for a longer path that ends the same way is not the file's.
    EXPECT_EQ(apps::ownerFromSearch("other: /opt/x/usr/share/applications/foo.desktop.bak\n",
                                    "/usr/share/applications/foo.desktop"),
              "");
    EXPECT_EQ(apps::ownerFromSearch("", "/usr/share/applications/foo.desktop"), "");
}

TEST(PackagedApplicationsParsing, PackageNamesOfRelations)
{
    EXPECT_EQ(apps::packageNames("danphe-browser (>= 1.0~git1), danphe-core, libc6:any (>= 2.36)\n"
                                 "dpkg (>= 1.21)\n"
                                 "danphe-calculator | danphe-calculator-lite, fonts-noto [amd64] <!nocheck>, "
                                 "danphe-calculator\n"),
              (std::vector<std::string>{"danphe-browser", "danphe-core", "libc6", "dpkg", "danphe-calculator",
                                        "danphe-calculator-lite", "fonts-noto"}));
    EXPECT_TRUE(apps::packageNames("\n\n\n").empty());
}

TEST(PackagedApplicationsParsing, RecordKeepsTheEntryAndAddsThePackage)
{
    EXPECT_EQ(apps::recordContents("[Desktop Entry]\r\nName=A\r\nX-Danphe-Package=forged\nIcon = a\n", "pkg",
                                   {"2", 0}, "/cache/a.png"),
              "[Desktop Entry]\r\nName=A\r\nIcon=/cache/a.png\nX-Danphe-Package=pkg\nX-Danphe-Package-Version=2\n");
    // Without an icon kept, the entry's own stays.
    EXPECT_EQ(apps::recordContents("# comment\n[Desktop Entry]\nIcon=a", "pkg", {}, {}),
              "# comment\n[Desktop Entry]\nIcon=a\nX-Danphe-Package=pkg\n");
}

TEST_F(PackagedApplicationsTest, IconsComeFromTheThemesLargestFirst)
{
    // The fixture's Danphe icon is scalable; hicolor's would come second.
    ASSERT_TRUE(makePath(m_icons + "/hicolor/256x256/apps"));
    writeFile(m_icons + "/hicolor/256x256/apps/camera-app.png", "png");
    EXPECT_EQ(apps::findIcon("camera-app"), m_icons + "/Danphe/apps/scalable/camera-app.svg");

    // A PNG's own width decides, whatever its folder says.
    const auto png = [](uint32_t width) {
        std::string header("\x89PNG\r\n\x1a\n\0\0\0\rIHDR", 16);
        for (const int shift : {24, 16, 8, 0})
            header += char((width >> shift) & 0xff);
        return header + std::string(4, '\0');
    };
    for (const char* size : {"16x16", "48x48", "128x128"})
        ASSERT_TRUE(makePath(m_icons + "/hicolor/" + size + "/apps"));
    writeFile(m_icons + "/hicolor/16x16/apps/editor.png", png(16));
    writeFile(m_icons + "/hicolor/48x48/apps/editor.png", png(512));
    writeFile(m_icons + "/hicolor/128x128/apps/editor.png", png(128));
    EXPECT_EQ(apps::findIcon("editor"), m_icons + "/hicolor/48x48/apps/editor.png");

    // Symbolic icons are no application's icon.
    ASSERT_TRUE(makePath(m_icons + "/Danphe/apps/symbolic"));
    writeFile(m_icons + "/Danphe/apps/symbolic/editor.svg", "<svg/>");
    EXPECT_EQ(apps::findIcon("editor"), m_icons + "/hicolor/48x48/apps/editor.png");

    writeFile(m_base + "/pixmaps/plain.xpm", "xpm");
    EXPECT_EQ(apps::findIcon("plain"), m_base + "/pixmaps/plain.xpm");
    EXPECT_EQ(apps::findIcon("missing"), "");
    EXPECT_EQ(apps::findIcon("../plain"), "");
}
