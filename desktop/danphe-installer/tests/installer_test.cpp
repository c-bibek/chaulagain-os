// SPDX-FileCopyrightText: 2026 Reion Wong <reionwong@gmail.com>
// SPDX-License-Identifier: BSD-3-Clause

#include "common/installer.h"

#include <filesystem>
#include <fstream>
#include <gtest/gtest.h>
#include <unistd.h>

using namespace installer;

TEST(Installer, userNames)
{
    EXPECT_TRUE(isValidUserName("sita"));
    EXPECT_TRUE(isValidUserName("_build-2"));
    EXPECT_FALSE(isValidUserName(""));
    EXPECT_FALSE(isValidUserName("Sita"));
    EXPECT_FALSE(isValidUserName("2sita"));
    EXPECT_FALSE(isValidUserName("re ion"));
    EXPECT_FALSE(isValidUserName(std::string(33, 'a')));
}

TEST(Installer, hostNames)
{
    EXPECT_TRUE(isValidHostName("sita-pc"));
    EXPECT_TRUE(isValidHostName("Laptop2"));
    EXPECT_FALSE(isValidHostName("-pc"));
    EXPECT_FALSE(isValidHostName("pc-"));
    EXPECT_FALSE(isValidHostName("my.pc"));
    EXPECT_FALSE(isValidHostName(std::string(64, 'a')));
}

TEST(Installer, suggestions)
{
    EXPECT_EQ(suggestedUserName("Sita Rai"), "sita");
    EXPECT_EQ(suggestedUserName("  Ada  "), "ada");
    EXPECT_EQ(suggestedUserName("Zoë Smith"), "");
    EXPECT_EQ(suggestedUserName("3D Artist"), "");
    EXPECT_EQ(suggestedHostName("sita"), "sita-pc");
    EXPECT_EQ(suggestedHostName("_x"), "x-pc");
    EXPECT_EQ(suggestedHostName(""), "");
}

TEST(Installer, timeZones)
{
    EXPECT_TRUE(isValidTimeZone("Europe/Berlin"));
    EXPECT_TRUE(isValidTimeZone("America/Argentina/Cordoba"));
    EXPECT_TRUE(isValidTimeZone("Etc/UTC"));
    EXPECT_FALSE(isValidTimeZone("UTC"));
    EXPECT_FALSE(isValidTimeZone("../../etc/passwd"));
    EXPECT_FALSE(isValidTimeZone("Europe/../Europe/Berlin"));
    EXPECT_FALSE(isValidTimeZone("Europe/Nowhere"));
}

TEST(Installer, optionsRoundTrip)
{
    const Options options {"/dev/sda", "Sita Rai", "sita", "secret", "sita-pc", "Asia/Singapore"};
    const std::optional<Options> back = optionsFromMap(toMap(options));
    ASSERT_TRUE(back);
    EXPECT_EQ(back->disk, options.disk);
    EXPECT_EQ(back->fullName, options.fullName);
    EXPECT_EQ(back->password, options.password);
    EXPECT_EQ(back->timeZone, options.timeZone);

    danphe::base::dbus::VariantMap partial = toMap(options);
    partial.erase("hostName");
    EXPECT_FALSE(optionsFromMap(partial));
    partial = toMap(options);
    partial["disk"] = danphe::base::dbus::Variant(uint32_t(1));
    EXPECT_FALSE(optionsFromMap(partial));
}

TEST(Installer, languageOption)
{
    Options options {"/dev/sda", "Sita Rai", "sita", "secret", "sita-pc", "Asia/Singapore"};
    EXPECT_FALSE(toMap(options).contains("language"));
    EXPECT_EQ(optionsFromMap(toMap(options))->language, "");

    options.language = "de_DE.UTF-8";
    danphe::base::dbus::VariantMap map = toMap(options);
    EXPECT_EQ(optionsFromMap(map)->language, "de_DE.UTF-8");
    map["language"] = danphe::base::dbus::Variant(true);
    EXPECT_FALSE(optionsFromMap(map));
}

TEST(Installer, pictureOption)
{
    Options options {"/dev/sda", "Sita Rai", "sita", "secret", "sita-pc", "Asia/Singapore"};
    EXPECT_FALSE(toMap(options).contains("picture"));
    EXPECT_EQ(optionsFromMap(toMap(options))->picture, "");

    options.picture = "city-night.jpg";
    danphe::base::dbus::VariantMap map = toMap(options);
    EXPECT_EQ(optionsFromMap(map)->picture, "city-night.jpg");
    map["picture"] = danphe::base::dbus::Variant(true);
    EXPECT_FALSE(optionsFromMap(map));

    EXPECT_TRUE(isValidPictureName("city-night.jpg"));
    EXPECT_FALSE(isValidPictureName(""));
    EXPECT_FALSE(isValidPictureName(".."));
    EXPECT_FALSE(isValidPictureName(".hidden.jpg"));
    EXPECT_FALSE(isValidPictureName("../../etc/shadow"));
    EXPECT_FALSE(isValidPictureName("a/b.jpg"));
}

TEST(Installer, locales)
{
    const std::filesystem::path directory = std::filesystem::temp_directory_path()
            / ("installer-locales-" + std::to_string(::getpid()));
    std::filesystem::create_directories(directory);
    const std::string supported = (directory / "SUPPORTED").string();
    std::ofstream(supported) << "de_DE.UTF-8 UTF-8\nde_DE ISO-8859-1\nzh_TW.UTF-8 UTF-8\nsr_RS@latin UTF-8\n";

    EXPECT_TRUE(isValidLocale("de_DE.UTF-8", supported));
    EXPECT_TRUE(isValidLocale("zh_TW.UTF-8", supported));
    EXPECT_TRUE(isValidLocale("sr_RS@latin", supported));
    EXPECT_FALSE(isValidLocale("de_DE", supported));
    EXPECT_FALSE(isValidLocale("fr_FR.UTF-8", supported));
    EXPECT_FALSE(isValidLocale("", supported));
    EXPECT_FALSE(isValidLocale("de_DE.UTF-8 UTF-8", supported));
    EXPECT_TRUE(isValidLocale("ja_JP.UTF-8"));
    std::filesystem::remove_all(directory);
}
