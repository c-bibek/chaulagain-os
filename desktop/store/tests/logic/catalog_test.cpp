// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

#include <string>

#include <gtest/gtest.h>

#include "app.h"
#include "catalog.h"

using namespace store;

static const char* kCatalog = R"json({
  "version": 1,
  "generated": "2026-12-01T13:40:03Z",
  "apps": [
    {
      "package": "danphe-calculator",
      "version": "1.0~git20261201133638.d4d7a24-1+ci20261201134003",
      "name": "Calculator",
      "summary": "Perform calculations",
      "description": "A simple calculator.\n\nIt keeps the last calculations.",
      "category": "Utility",
      "desktopId": "danphe-calculator.desktop",
      "icon": { "format": "svg", "data": "<svg xmlns=\"http://www.w3.org/2000/svg\"/>" },
      "downloadSize": 123456,
      "installedSize": 456789,
      "developer": "Chaulagain OS",
      "website": "https://github.com/c-bibek/chaulagain-os",
      "screenshots": ["ignored"]
    },
    {
      "package": "danphe-preview",
      "version": "1.0",
      "name": "Preview",
      "category": "Graphics",
      "icon": { "format": "png", "data": "iVBORw0KGgo=" }
    }
  ]
})json";

TEST(CatalogTest, ReadsEveryField)
{
    std::string error;
    const auto apps = catalog::parse(kCatalog, &error);
    ASSERT_TRUE(apps) << error;
    ASSERT_EQ(apps->size(), 2u);
    const App& calculator = (*apps)[0];
    EXPECT_EQ(calculator.package, "danphe-calculator");
    EXPECT_EQ(calculator.version, "1.0~git20261201133638.d4d7a24-1+ci20261201134003");
    EXPECT_EQ(calculator.name, "Calculator");
    EXPECT_EQ(calculator.summary, "Perform calculations");
    EXPECT_EQ(calculator.description, "A simple calculator.\n\nIt keeps the last calculations.");
    EXPECT_EQ(calculator.category, "Utility");
    EXPECT_EQ(calculator.desktopId, "danphe-calculator.desktop");
    EXPECT_EQ(calculator.iconFormat, "svg");
    EXPECT_EQ(calculator.iconData, "<svg xmlns=\"http://www.w3.org/2000/svg\"/>");
    EXPECT_EQ(calculator.downloadSize, 123456);
    EXPECT_EQ(calculator.installedSize, 456789);
    EXPECT_EQ(calculator.developer, "Chaulagain OS");
    EXPECT_EQ(calculator.website, "https://github.com/c-bibek/chaulagain-os");

    const App& preview = (*apps)[1];
    EXPECT_EQ(preview.iconFormat, "png");
    EXPECT_EQ(preview.iconData, std::string("\x89PNG\r\n\x1a\n", 8));
    EXPECT_EQ(preview.summary, "");
    EXPECT_EQ(preview.downloadSize, 0);
}

TEST(CatalogTest, RejectsWhatIsNoCatalog)
{
    std::string error;
    EXPECT_FALSE(catalog::parse("", &error));
    EXPECT_FALSE(catalog::parse("not json", &error));
    EXPECT_FALSE(catalog::parse("[]", &error));
    EXPECT_FALSE(catalog::parse(R"json({"apps": []})json", &error));
    EXPECT_FALSE(catalog::parse(R"json({"version": 2, "apps": []})json", &error));
    EXPECT_FALSE(catalog::parse(R"json({"version": "1", "apps": []})json", &error));
    EXPECT_FALSE(catalog::parse(R"json({"version": 1, "apps": {}})json", &error));
    EXPECT_FALSE(catalog::parse("{\"version\": 1, \"apps\": [], \"x\": \"\xff\"}", &error));
    EXPECT_FALSE(error.empty());
    const auto empty = catalog::parse(R"json({"version": 1, "apps": []})json");
    ASSERT_TRUE(empty);
    EXPECT_TRUE(empty->empty());
}

TEST(CatalogTest, SkipsEntriesItCannotUse)
{
    const auto apps = catalog::parse(R"json({"version": 1, "apps": [
        {"name": "No package"},
        {"package": "danphe-clock"},
        {"package": "Danphe-Upper", "name": "Upper case"},
        {"package": "danphe clock", "name": "Space"},
        {"package": "x", "name": "Too short"},
        "a string",
        {"package": "danphe-clock", "name": "Clock", "website": "javascript:alert(1)",
         "desktopId": "../../etc/passwd", "downloadSize": -5, "installedSize": "big",
         "icon": {"format": "png", "data": "not base64!"}}
    ]})json");
    ASSERT_TRUE(apps);
    ASSERT_EQ(apps->size(), 1u);
    const App& clock = (*apps)[0];
    EXPECT_EQ(clock.name, "Clock");
    EXPECT_EQ(clock.website, "");
    EXPECT_EQ(clock.desktopId, "");
    EXPECT_EQ(clock.downloadSize, 0);
    EXPECT_EQ(clock.installedSize, 0);
    EXPECT_EQ(clock.iconFormat, "");
}

TEST(CatalogTest, KeepsTheNewestOfAPackageListedTwice)
{
    const auto apps = catalog::parse(R"json({"version": 1, "apps": [
        {"package": "danphe-clock", "name": "Clock", "version": "1.0~git1-1"},
        {"package": "danphe-calendar", "name": "Calendar", "version": "1.0"},
        {"package": "danphe-clock", "name": "Clock 2", "version": "1.0-1"},
        {"package": "danphe-clock", "name": "Clock 0", "version": "0.9"}
    ]})json");
    ASSERT_TRUE(apps);
    ASSERT_EQ(apps->size(), 2u);
    EXPECT_EQ((*apps)[0].name, "Clock 2");
    EXPECT_EQ((*apps)[1].name, "Calendar");
}

TEST(CatalogTest, KeepsEveryAppOfAPackage)
{
    const auto apps = catalog::parse(R"json({"version": 1, "apps": [
        {"package": "danphe-media", "name": "Music", "desktopId": "danphe-music.desktop"},
        {"package": "danphe-media", "name": "Videos", "desktopId": "danphe-videos.desktop"}
    ]})json");
    ASSERT_TRUE(apps);
    ASSERT_EQ(apps->size(), 2u);
    EXPECT_EQ((*apps)[0].name, "Music");
    EXPECT_EQ((*apps)[1].name, "Videos");
}

TEST(CatalogTest, MergesCatalogs)
{
    auto first = catalog::parse(R"json({"version": 1, "apps": [
        {"package": "danphe-clock", "name": "Clock", "version": "1.0"},
        {"package": "danphe-calendar", "name": "Calendar", "version": "2.0"}]})json");
    auto second = catalog::parse(R"json({"version": 1, "apps": [
        {"package": "danphe-calendar", "name": "Calendar old", "version": "1.0"},
        {"package": "danphe-clock", "name": "Clock new", "version": "1.1"},
        {"package": "danphe-terminal", "name": "Terminal", "version": "1.0"}]})json");
    ASSERT_TRUE(first && second);
    const std::vector<App> apps = catalog::merge({*first, *second});
    ASSERT_EQ(apps.size(), 3u);
    EXPECT_EQ(apps[0].name, "Clock new");
    EXPECT_EQ(apps[1].name, "Calendar");
    EXPECT_EQ(apps[2].name, "Terminal");
}

TEST(CatalogTest, DecodesBase64)
{
    EXPECT_EQ(catalog::decodeBase64(""), "");
    EXPECT_EQ(catalog::decodeBase64("TQ=="), "M");
    EXPECT_EQ(catalog::decodeBase64("TWE="), "Ma");
    EXPECT_EQ(catalog::decodeBase64("TWFu"), "Man");
    EXPECT_EQ(catalog::decodeBase64("TWFu\nTWE"), "ManMa");
    EXPECT_EQ(catalog::decodeBase64("+/+/"), std::string("\xfb\xff\xbf", 3));
    EXPECT_FALSE(catalog::decodeBase64("T"));
    EXPECT_FALSE(catalog::decodeBase64("TQ==TQ=="));
    EXPECT_FALSE(catalog::decodeBase64("TQ!="));
    EXPECT_FALSE(catalog::decodeBase64("T==="));
}

TEST(CatalogTest, ReadsIndexTargets)
{
    const std::string output =
            "/var/lib/apt/lists/a_main_store_catalog.json https://a.example/debian/dists/x/main/store/catalog.json\n"
            "\n"
            "  /var/lib/apt/lists/b_main_store_catalog.json  \n"
            "relative/path https://a.example/catalog.json\n"
            "/var/lib/apt/lists/a_main_store_catalog.json https://other.example/catalog.json\n";
    EXPECT_EQ(catalog::parseIndexTargets(output),
              (std::vector<CatalogSource>{
                      {"/var/lib/apt/lists/a_main_store_catalog.json",
                       "https://a.example/debian/dists/x/main/store/catalog.json"},
                      {"/var/lib/apt/lists/b_main_store_catalog.json", ""},
              }));
    const std::vector<std::string> command = catalog::indexTargetCommand();
    ASSERT_EQ(command.size(), 5u);
    EXPECT_EQ(command[0], "apt-get");
    EXPECT_EQ(command[1], "indextargets");
    EXPECT_EQ(command[3], "$(FILENAME) $(URI)");
    EXPECT_EQ(command[4], "Created-By: DanpheStoreCatalog");
}

TEST(CatalogTest, Categories)
{
    EXPECT_STREQ(categoryFor("Utility").id, "utilities");
    EXPECT_STREQ(categoryFor("AudioVideo").id, "music-video");
    EXPECT_STREQ(categoryFor("Video").id, "music-video");
    EXPECT_STREQ(categoryFor("Development").id, "developer-tools");
    EXPECT_STREQ(categoryFor("Game").id, "games");
    EXPECT_STREQ(categoryFor("Graphics").id, "graphics-design");
    EXPECT_STREQ(categoryFor("Network").id, "internet");
    EXPECT_STREQ(categoryFor("Office").id, "productivity");
    EXPECT_STREQ(categoryFor("Science").id, "science");
    EXPECT_STREQ(categoryFor("Education").id, "education");
    EXPECT_STREQ(categoryFor("System").id, "system");
    EXPECT_STREQ(categoryFor("Settings").id, "system");
    EXPECT_STREQ(categoryFor("").id, "utilities");
    EXPECT_STREQ(categoryFor("Whatever").id, "utilities");
    EXPECT_STREQ(categoryFor("Graphics").title, "Graphics & Design");

    std::vector<App> apps(3);
    apps[0].category = "System";
    apps[1].category = "Utility";
    apps[2].category = "AudioVideo";
    const std::vector<const Category*> present = categoriesOf(apps);
    ASSERT_EQ(present.size(), 3u);
    EXPECT_STREQ(present[0]->id, "music-video");
    EXPECT_STREQ(present[1]->id, "system");
    EXPECT_STREQ(present[2]->id, "utilities");
}

TEST(CatalogTest, ReadsScreenshotsWithTheirDigests)
{
    const std::string good(64, 'a');
    const auto apps = catalog::parse(R"json({"version": 1, "apps": [{"package": "danphe-clock", "name": "Clock",
        "screenshots": [
            {"url": "screenshots/danphe-clock/1.png", "sha256": ")json" + good + R"json(", "width": 1366, "height": 768},
            {"url": "screenshots/danphe-clock/2.png", "sha256": ")json" + std::string(64, 'B') + R"json("},
            {"url": "screenshots/danphe-clock/3.png", "sha256": "abc"},
            {"url": "screenshots/danphe-clock/4.png"},
            {"sha256": ")json" + good + R"json("},
            {"url": "screenshots/danphe-clock/5.png", "sha256": ")json" + std::string(64, 'g') + R"json("},
            "not an object",
            {"url": "screenshots/danphe-clock/6.png", "sha256": ")json" + good + R"json(", "width": -3, "height": "x"}
        ]}]})json");
    ASSERT_TRUE(apps);
    ASSERT_EQ(apps->size(), 1u);
    const std::vector<Screenshot>& shots = (*apps)[0].screenshots;
    ASSERT_EQ(shots.size(), 3u);
    EXPECT_EQ(shots[0].url, "screenshots/danphe-clock/1.png");
    EXPECT_EQ(shots[0].sha256, good);
    EXPECT_EQ(shots[0].width, 1366);
    EXPECT_EQ(shots[0].height, 768);
    // Upper-case hex is read as lower-case.
    EXPECT_EQ(shots[1].sha256, std::string(64, 'b'));
    EXPECT_EQ(shots[2].url, "screenshots/danphe-clock/6.png");
    EXPECT_EQ(shots[2].width, 0);
    EXPECT_EQ(shots[2].height, 0);
    // Where they are fetched from is the store's to say.
    EXPECT_EQ(shots[0].location, "");
}
