// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

#include "applicationssync.h"

#include "base/file.h"

#include <gtest/gtest.h>

#include <algorithm>
#include <filesystem>
#include <grp.h>
#include <sys/stat.h>
#include <unistd.h>

namespace fs = std::filesystem;
namespace file = danphe::base::file;

class ApplicationsSyncTest : public ::testing::Test
{
protected:
    void SetUp() override
    {
        ASSERT_TRUE(m_root.isValid());
        m_folder = m_root.path() + "/Applications";
        m_local = m_root.path() + "/local/applications";
        m_system = m_root.path() + "/share/applications";
        fs::create_directories(m_folder);
        fs::create_directories(m_local);
        fs::create_directories(m_system);
        const struct group *own = getgrgid(getgid());
        ASSERT_TRUE(own);
        m_paths = {m_folder, {m_local, m_system}, own->gr_name};
    }

    // An application's desktop entry in `directory`, at `name` below it.
    static void entry(const std::string &directory, const std::string &name, const std::string &categories,
                      const std::string &extra = {})
    {
        const std::string contents = "[Desktop Entry]\nType=Application\nName=" + name + "\nExec=true\nCategories="
                + categories + "\n" + extra;
        ASSERT_TRUE(file::writeAtomically(directory + '/' + name, contents));
    }

    std::string target(const std::string &name) const
    {
        const std::string path = m_folder + '/' + name;
        return fs::is_symlink(path) ? fs::read_symlink(path).string() : std::string();
    }

    static mode_t modeOf(const std::string &path)
    {
        struct stat st;
        return ::lstat(path.c_str(), &st) == 0 ? st.st_mode & 07777 : 0;
    }

    static std::vector<std::string> sorted(std::vector<std::string> list)
    {
        std::sort(list.begin(), list.end());
        return list;
    }

    file::TemporaryDirectory m_root {fs::temp_directory_path().string(), "danphe-test-"};
    std::string m_folder;
    std::string m_local;
    std::string m_system;
    applications_sync::Paths m_paths;
};

TEST_F(ApplicationsSyncTest, SystemToolsGoToUtilities)
{
    using applications_sync::isUtility;
    EXPECT_TRUE(isUtility({"System", "TerminalEmulator"}, "danphe-terminal.desktop"));
    EXPECT_TRUE(isUtility({"System", "Monitor"}, "danphe-system-monitor.desktop"));
    EXPECT_TRUE(isUtility({"System", "Utility", "Filesystem"}, "danphe-disk-utility.desktop"));
    EXPECT_TRUE(isUtility({"Utility"}, "danphe-screenshot.desktop"));
    EXPECT_TRUE(isUtility({"System", "Utility"}, "input-methods.desktop"));
    EXPECT_TRUE(isUtility({"Settings"}, "input-method-settings.desktop"));
    EXPECT_TRUE(isUtility({"GTK", "Settings", "HardwareSettings"}, "printer-settings.desktop"));
    EXPECT_FALSE(isUtility({"System", "FileTools", "FileManager"}, "danphe-filemanager.desktop"));
    EXPECT_FALSE(isUtility({"System", "PackageManager"}, "danphe-store.desktop"));
    EXPECT_FALSE(isUtility({"Network", "WebBrowser", "System"}, "danphe-browser.desktop"));
    EXPECT_FALSE(isUtility({"Settings"}, "danphe-settings.desktop"));
    EXPECT_FALSE(isUtility({"Settings", "System"}, "danphe-settings.desktop"));
    EXPECT_FALSE(isUtility({"Utility", "Calculator"}, "danphe-calculator.desktop"));
    EXPECT_FALSE(isUtility({"AudioVideo", "Video", "Recorder"}, "danphe-camera.desktop"));
}

TEST_F(ApplicationsSyncTest, LinksEveryApplicationTheLaunchpadShows)
{
    entry(m_system, "camera.desktop", "AudioVideo;Video;");
    entry(m_system, "terminal.desktop", "System;TerminalEmulator;");
    entry(m_system, "files.desktop", "System;FileTools;FileManager;");
    entry(m_system, "danphe-screenshot.desktop", "Utility;", "OnlyShowIn=Danphe;\n");
    entry(m_system, "vim.desktop", "Utility;TextEditor;", "Terminal=true\n");
    entry(m_system, "helper.desktop", "System;", "NoDisplay=true\n");
    entry(m_system, "elsewhere.desktop", "Utility;", "OnlyShowIn=Other;\n");
    entry(m_system, "missing.desktop", "Utility;", "TryExec=danphe-no-such-program\n");
    ASSERT_TRUE(file::writeAtomically(m_system + "/link.desktop", "[Desktop Entry]\nType=Link\nName=Web\nURL=x\n"));
    fs::create_directories(m_system + "/vendor");
    entry(m_system + "/vendor", "tool.desktop", "Graphics;");
    // The first entry of an id wins, a hidden one too.
    entry(m_local, "masked.desktop", "Utility;", "NoDisplay=true\n");
    entry(m_system, "masked.desktop", "Utility;");
    entry(m_local, "override.desktop", "Utility;");
    entry(m_system, "override.desktop", "Utility;");

    const std::vector<applications_sync::Link> wanted = applications_sync::wantedLinks(m_paths);
    std::vector<std::string> names;
    for (const auto &link : wanted)
        names.push_back(link.name);
    EXPECT_EQ(names, (std::vector<std::string>{"Utilities/danphe-screenshot.desktop", "Utilities/terminal.desktop",
                                               "camera.desktop", "files.desktop", "override.desktop",
                                               "vendor-tool.desktop"}));

    const applications_sync::Changes changes = applications_sync::sync(m_paths);
    EXPECT_TRUE(changes.errors.empty());
    EXPECT_TRUE(changes.removed.empty());
    EXPECT_EQ(sorted(changes.added), names);

    EXPECT_TRUE(fs::is_directory(m_folder + "/Utilities"));
    EXPECT_FALSE(fs::is_symlink(m_folder + "/Utilities"));
    EXPECT_EQ(modeOf(m_folder + "/Utilities"), mode_t(02775));
    EXPECT_EQ(target("camera.desktop"), m_system + "/camera.desktop");
    EXPECT_EQ(target("files.desktop"), m_system + "/files.desktop");
    EXPECT_EQ(target("override.desktop"), m_local + "/override.desktop");
    EXPECT_EQ(target("vendor-tool.desktop"), m_system + "/vendor/tool.desktop");
    EXPECT_EQ(target("Utilities/terminal.desktop"), m_system + "/terminal.desktop");
    EXPECT_EQ(target("Utilities/danphe-screenshot.desktop"), m_system + "/danphe-screenshot.desktop");
    EXPECT_FALSE(fs::exists(m_folder + "/vim.desktop"));
    EXPECT_FALSE(fs::exists(m_folder + "/masked.desktop"));
}

TEST_F(ApplicationsSyncTest, LeavesEverythingElseAlone)
{
    entry(m_system, "camera.desktop", "AudioVideo;");
    entry(m_system, "notes.desktop", "Office;");
    ASSERT_TRUE(file::writeAtomically(m_folder + "/notes.txt", "mine"));
    fs::create_directories(m_folder + "/Editor.app/Contents");
    fs::create_directories(m_folder + "/.danphe-staging-0123");
    fs::create_symlink("/opt/elsewhere/tool.desktop", m_folder + "/Tool.desktop");
    fs::create_symlink(m_root.path(), m_folder + "/Shortcut");
    // Someone's own item under a name the folder wants.
    ASSERT_TRUE(file::writeAtomically(m_folder + "/notes.desktop", "my own launcher"));

    const applications_sync::Changes changes = applications_sync::sync(m_paths);
    EXPECT_TRUE(changes.errors.empty());
    EXPECT_TRUE(changes.removed.empty());
    EXPECT_EQ(changes.added, (std::vector<std::string>{"camera.desktop"}));

    EXPECT_EQ(file::read(m_folder + "/notes.txt").value_or(""), "mine");
    EXPECT_EQ(file::read(m_folder + "/notes.desktop").value_or(""), "my own launcher");
    EXPECT_TRUE(fs::is_directory(m_folder + "/Editor.app/Contents"));
    EXPECT_TRUE(fs::is_directory(m_folder + "/.danphe-staging-0123"));
    EXPECT_EQ(target("Tool.desktop"), "/opt/elsewhere/tool.desktop");
    EXPECT_EQ(target("Shortcut"), m_root.path());
}

TEST_F(ApplicationsSyncTest, MovesReplacesAndRemovesItsOwnLinks)
{
    entry(m_system, "camera.desktop", "AudioVideo;");
    entry(m_system, "terminal.desktop", "System;TerminalEmulator;");
    entry(m_system, "files.desktop", "System;FileManager;");
    fs::create_directories(m_folder + "/Utilities");
    // In the wrong folder.
    fs::create_symlink(m_system + "/camera.desktop", m_folder + "/Utilities/camera.desktop");
    fs::create_symlink(m_system + "/terminal.desktop", m_folder + "/terminal.desktop");
    // Pointing at another entry.
    fs::create_symlink(m_system + "/camera.desktop", m_folder + "/files.desktop");
    // For an application no longer installed, one of them relative.
    fs::create_symlink(m_system + "/gone.desktop", m_folder + "/gone.desktop");
    fs::create_symlink("../share/applications/old.desktop", m_folder + "/old.desktop");
    // Left by a run that stopped.
    fs::create_symlink(m_system + "/camera.desktop", m_folder + "/.danphe-sync-0123");

    const applications_sync::Changes changes = applications_sync::sync(m_paths);
    EXPECT_TRUE(changes.errors.empty());
    EXPECT_EQ(sorted(changes.removed), (std::vector<std::string>{"Utilities/camera.desktop", "gone.desktop",
                                                                 "old.desktop", "terminal.desktop"}));
    EXPECT_EQ(sorted(changes.added),
              (std::vector<std::string>{"Utilities/terminal.desktop", "camera.desktop", "files.desktop"}));

    EXPECT_EQ(target("camera.desktop"), m_system + "/camera.desktop");
    EXPECT_EQ(target("files.desktop"), m_system + "/files.desktop");
    EXPECT_EQ(target("Utilities/terminal.desktop"), m_system + "/terminal.desktop");
    EXPECT_FALSE(fs::is_symlink(m_folder + "/Utilities/camera.desktop"));
    EXPECT_FALSE(fs::is_symlink(m_folder + "/terminal.desktop"));
    EXPECT_FALSE(fs::is_symlink(m_folder + "/gone.desktop"));
    EXPECT_FALSE(fs::is_symlink(m_folder + "/old.desktop"));
    EXPECT_FALSE(fs::is_symlink(m_folder + "/.danphe-sync-0123"));
}

TEST_F(ApplicationsSyncTest, FollowsInstallsAndRemovals)
{
    entry(m_system, "camera.desktop", "AudioVideo;");
    ASSERT_TRUE(applications_sync::sync(m_paths).errors.empty());

    const applications_sync::Changes again = applications_sync::sync(m_paths);
    EXPECT_TRUE(again.added.empty());
    EXPECT_TRUE(again.removed.empty());
    EXPECT_TRUE(again.errors.empty());

    entry(m_system, "monitor.desktop", "System;Monitor;");
    fs::remove(m_system + "/camera.desktop");
    const applications_sync::Changes changes = applications_sync::sync(m_paths);
    EXPECT_TRUE(changes.errors.empty());
    EXPECT_EQ(changes.added, (std::vector<std::string>{"Utilities/monitor.desktop"}));
    EXPECT_EQ(changes.removed, (std::vector<std::string>{"camera.desktop"}));
    EXPECT_FALSE(fs::is_symlink(m_folder + "/camera.desktop"));
}

TEST_F(ApplicationsSyncTest, WithoutUtilitiesEverythingShowsAtTheTop)
{
    entry(m_system, "terminal.desktop", "System;TerminalEmulator;");
    ASSERT_TRUE(file::writeAtomically(m_folder + "/Utilities", "a file of someone's"));

    const applications_sync::Changes changes = applications_sync::sync(m_paths);
    EXPECT_EQ(changes.errors.size(), 1u);
    EXPECT_EQ(changes.added, (std::vector<std::string>{"terminal.desktop"}));
    EXPECT_EQ(target("terminal.desktop"), m_system + "/terminal.desktop");
    EXPECT_EQ(file::read(m_folder + "/Utilities").value_or(""), "a file of someone's");
}

TEST_F(ApplicationsSyncTest, AMissingFolderIsAnError)
{
    m_paths.folder = m_root.path() + "/Nowhere";
    entry(m_system, "camera.desktop", "AudioVideo;");
    const applications_sync::Changes changes = applications_sync::sync(m_paths);
    EXPECT_EQ(changes.errors.size(), 1u);
    EXPECT_TRUE(changes.added.empty());
    EXPECT_FALSE(fs::exists(m_paths.folder));
}
