// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

#include <string>
#include <vector>

#include <gtest/gtest.h>

#include "base/file.h"
#include "base/hash.h"
#include "pages.h"
#include "scenario.h"
#include "ui/image.h"
#include "ui/keys.h"

using namespace danphe::ui;
namespace base = danphe::base;

namespace {

std::string picture(int width, int height, Color color)
{
    Image image(width, height);
    for (int y = 0; y < height; ++y) {
        for (int x = 0; x < width; ++x)
            image.setPixel(x, y, color);
    }
    return image.encodePng();
}

std::string sha256(const std::string& bytes)
{
    return base::CryptographicHash::hashHex(bytes, base::CryptographicHash::Algorithm::Sha256);
}

struct Pictures
{
    std::string first = picture(160, 90, Color::rgb(0x3385FF));
    std::string second = picture(160, 90, Color::rgb(0x35BF56));
    std::string third = picture(90, 160, Color::rgb(0xFF5C6D));
};

// Clock has two good screenshots and one whose file is not the one the
// catalog vouches for; Weather has only a bad one; the rest have none.
std::string catalogWithScreenshots(const Pictures& pictures)
{
    const auto shot = [](const std::string& url, const std::string& digest) {
        return R"json({"url": ")json" + url + R"json(", "sha256": ")json" + digest
                + R"json(", "width": 1600, "height": 900})json";
    };
    return R"json({"version": 1, "apps": [
        {"package": "danphe-clock", "version": "1.0", "name": "Clock", "category": "Utility",
         "desktopId": "danphe-clock.desktop", "screenshots": [)json"
            + shot("screenshots/clock-1.png", sha256(pictures.first)) + ","
            + shot("screenshots/clock-2.png", sha256(pictures.third)) + ","
            + shot("screenshots/clock-3.png", sha256(pictures.second)) + R"json(]},
        {"package": "danphe-weather", "version": "1.0", "name": "Weather", "category": "Utility",
         "screenshots": [)json" + shot("screenshots/weather-1.png", sha256(pictures.first)) + R"json(]},
        {"package": "danphe-terminal", "version": "1.0", "name": "Terminal", "category": "System"}
    ]})json";
}

void writePictures(Scenario& scenario, const Pictures& pictures)
{
    const std::string directory = scenario.directory.path() + "/screenshots/";
    base::file::writeAtomically(directory + "clock-1.png", pictures.first);
    // Not the bytes the catalog's digest is of.
    base::file::writeAtomically(directory + "clock-2.png", pictures.second);
    base::file::writeAtomically(directory + "clock-3.png", pictures.second);
    base::file::writeAtomically(directory + "weather-1.png", pictures.third);
}

store::ScreenshotStrip* strip(Scenario& scenario)
{
    return scenario.driver->find<store::ScreenshotStrip>("app:screenshots");
}

} // namespace

TEST(ScreenshotScenario, VerifiedScreenshotsShowUnderTheHeader)
{
    const Pictures pictures;
    Scenario scenario(true, catalogWithScreenshots(pictures));
    writePictures(scenario, pictures);
    TestDriver& driver = *scenario.driver;
    ASSERT_TRUE(driver.click("tile:danphe-clock"));
    store::ScreenshotStrip* shots = strip(scenario);
    ASSERT_NE(shots, nullptr);
    ASSERT_TRUE(TestDriver::waitFor([&] { return shots->loadedFiles().size() == 2; }));
    driver.layout();
    EXPECT_TRUE(driver.shows("app:screenshots"));
    EXPECT_TRUE(driver.shows("app:screenshot:0"));
    // The file that is not the catalog's goes quietly.
    EXPECT_FALSE(driver.shows("app:screenshot:1"));
    EXPECT_TRUE(driver.shows("app:screenshot:2"));
    EXPECT_EQ(shots->shownCount(), 2u);
    // Only verified files are cached.
    for (const std::string& file : shots->loadedFiles())
        EXPECT_TRUE(file.starts_with(scenario.directory.path() + "/screenshot-cache/")) << file;
    EXPECT_EQ(base::file::read(shots->loadedFiles()[0]), pictures.first);
    EXPECT_EQ(base::file::read(shots->loadedFiles()[1]), pictures.second);
}

TEST(ScreenshotScenario, AClickShowsThemLargeWithPreviousAndNext)
{
    const Pictures pictures;
    Scenario scenario(true, catalogWithScreenshots(pictures));
    writePictures(scenario, pictures);
    TestDriver& driver = *scenario.driver;
    ASSERT_TRUE(driver.click("tile:danphe-clock"));
    ASSERT_TRUE(TestDriver::waitFor([&] { return strip(scenario)->loadedFiles().size() == 2; }));
    driver.layout();

    ASSERT_TRUE(driver.click("app:screenshot:2"));
    EXPECT_TRUE(driver.shows("viewer"));
    EXPECT_EQ(driver.text("viewer:counter"), "2 of 2");
    EXPECT_TRUE(driver.shows("viewer:previous"));
    EXPECT_FALSE(driver.shows("viewer:next"));
    ASSERT_TRUE(driver.click("viewer:previous"));
    EXPECT_EQ(driver.text("viewer:counter"), "1 of 2");
    EXPECT_FALSE(driver.shows("viewer:previous"));
    driver.typeKey(key::Right);
    EXPECT_EQ(driver.text("viewer:counter"), "2 of 2");
    driver.typeKey(key::Escape);
    EXPECT_FALSE(driver.shows("viewer"));

    ASSERT_TRUE(driver.click("app:screenshot:0"));
    EXPECT_EQ(driver.text("viewer:counter"), "1 of 2");
    ASSERT_TRUE(driver.click("viewer:close"));
    EXPECT_FALSE(driver.shows("viewer"));
    // Going back closes it too.
    ASSERT_TRUE(driver.click("app:screenshot:0"));
    EXPECT_TRUE(driver.shows("viewer"));
    driver.typeKey(key::Left, AltModifier);
    EXPECT_FALSE(driver.shows("viewer"));
}

TEST(ScreenshotScenario, NoGoodScreenshotsNoStrip)
{
    const Pictures pictures;
    Scenario scenario(true, catalogWithScreenshots(pictures));
    writePictures(scenario, pictures);
    TestDriver& driver = *scenario.driver;
    ASSERT_TRUE(driver.click("tile:danphe-weather"));
    store::ScreenshotStrip* shots = strip(scenario);
    ASSERT_NE(shots, nullptr);
    ASSERT_TRUE(TestDriver::waitFor([&] { return !shots->isVisible(); }));
    driver.layout();
    EXPECT_FALSE(driver.shows("app:screenshots"));
    EXPECT_TRUE(shots->loadedFiles().empty());

    ASSERT_TRUE(driver.click("window:back"));
    ASSERT_TRUE(driver.click("tile:danphe-terminal"));
    EXPECT_TRUE(driver.findAll("app:screenshots").empty());
}

TEST(ScreenshotScenario, AWheelOverTheStripScrollsThePage)
{
    const Pictures pictures;
    Scenario scenario(true, catalogWithScreenshots(pictures));
    writePictures(scenario, pictures);
    TestDriver& driver = *scenario.driver;
    ASSERT_TRUE(driver.click("tile:danphe-clock"));
    ASSERT_TRUE(TestDriver::waitFor([&] { return strip(scenario)->loadedFiles().size() == 2; }));
    scenario.window->window().resize({980, 420});
    driver.layout();
    auto* page = scenario.window->currentPage();
    ASSERT_NE(page, nullptr);
    EXPECT_EQ(page->scrollPosition().y, 0);
    ScrollEvent wheel;
    wheel.deltaY = 10;
    wheel.value120Y = 120;
    ASSERT_TRUE(driver.scroll("app:screenshots", wheel));
    driver.layout();
    EXPECT_GT(page->scrollPosition().y, 0);
    EXPECT_EQ(strip(scenario)->scrollPosition().x, 0);
}
