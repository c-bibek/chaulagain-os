// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

#include <map>
#include <string>

#include <gtest/gtest.h>

#include "base/file.h"
#include "dpkgstatus.h"

using store::dpkg::installedVersions;

TEST(DpkgStatusTest, ListsInstalledPackages)
{
    const std::string status = "Package: danphe-calculator\n"
                               "Status: install ok installed\n"
                               "Priority: optional\n"
                               "Section: utils\n"
                               "Installed-Size: 1290\n"
                               "Architecture: amd64\n"
                               "Version: 1.0~git20261201133638.d4d7a24-1+ci20261201134003\n"
                               "Depends: danphe-toolkit (>= 1.0)\n"
                               "Description: Danphe Calculator\n"
                               " A calculator.\n"
                               " .\n"
                               " Version: 9.9 is no field.\n"
                               "\n"
                               "Package: danphe-clock\n"
                               "Status: deinstall ok config-files\n"
                               "Version: 1.0\n"
                               "\n"
                               "Package: danphe-terminal\n"
                               "Status: install ok unpacked\n"
                               "Version: 1.0\n"
                               "\n"
                               "Package: danphe-calendar\n"
                               "Status: hold ok installed\n"
                               "Version: 2.0\n"
                               "\n"
                               "Package: libfoo\n"
                               "Architecture: i386\n"
                               "Status: install ok installed\n"
                               "Version: 1.0\n"
                               "\n"
                               "Package: libfoo\n"
                               "Architecture: amd64\n"
                               "Status: install ok installed\n"
                               "Version: 1.1\n";
    const std::map<std::string, std::string> installed = installedVersions(status);
    EXPECT_EQ(installed, (std::map<std::string, std::string>{
                                 {"danphe-calculator", "1.0~git20261201133638.d4d7a24-1+ci20261201134003"},
                                 {"danphe-calendar", "2.0"},
                                 {"libfoo", "1.1"},
                         }));
}

TEST(DpkgStatusTest, ToleratesOddText)
{
    EXPECT_TRUE(installedVersions("").empty());
    EXPECT_TRUE(installedVersions("\n\n\n").empty());
    EXPECT_TRUE(installedVersions("garbage without colons\n").empty());
    EXPECT_EQ(installedVersions("Package: a1\r\nStatus: install ok installed\r\nVersion: 1\r\n"),
              (std::map<std::string, std::string>{{"a1", "1"}}));
    // A stanza without a version is not counted.
    EXPECT_TRUE(installedVersions("Package: a1\nStatus: install ok installed\n").empty());
}

// The system's own status file, where there is one, reads without trouble.
TEST(DpkgStatusTest, ReadsThisSystem)
{
    const auto text = danphe::base::file::read(store::dpkg::kStatusPath);
    if (!text)
        GTEST_SKIP() << "no dpkg status here";
    const auto installed = installedVersions(*text);
    EXPECT_FALSE(installed.empty());
    if (installed.contains("dpkg")) {
        EXPECT_FALSE(installed.at("dpkg").empty());
    }
}
