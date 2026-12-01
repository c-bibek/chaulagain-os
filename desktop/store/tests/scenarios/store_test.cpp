// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

#include <string>
#include <vector>

#include <gtest/gtest.h>

#include "pages.h"
#include "pillbutton.h"
#include "scenario.h"
#include "ui/keys.h"
#include "ui/label.h"

using namespace danphe::ui;
using store::Task;

static std::vector<std::string> gridPackages(Scenario& scenario)
{
    auto* page = dynamic_cast<store::GridPage*>(scenario.window->currentPage());
    return page ? page->apps() : std::vector<std::string>();
}

TEST(StoreScenario, SidebarListsTheCategoriesOfTheCatalog)
{
    Scenario scenario;
    TestDriver& driver = *scenario.driver;
    EXPECT_TRUE(driver.shows("sidebar:discover"));
    EXPECT_TRUE(driver.shows("sidebar:category:system"));
    EXPECT_TRUE(driver.shows("sidebar:category:utilities"));
    EXPECT_TRUE(driver.shows("sidebar:installed"));
    EXPECT_FALSE(driver.shows("sidebar:category:games"));
    EXPECT_EQ(driver.text("window:title"), "Discover");
    // One update waits, beside Installed.
    EXPECT_TRUE(driver.shows("sidebar:installed:badge"));
    EXPECT_EQ(driver.text("sidebar:installed:badge"), "1");
}

TEST(StoreScenario, DiscoverShowsGetOpenAndUpdate)
{
    Scenario scenario;
    TestDriver& driver = *scenario.driver;
    EXPECT_TRUE(driver.shows("page:discover"));
    EXPECT_EQ(gridPackages(scenario),
              (std::vector<std::string>{"danphe-calculator", "danphe-clock", "danphe-terminal", "danphe-weather"}));
    EXPECT_EQ(driver.text("tile:danphe-weather:action"), "Get");
    EXPECT_EQ(driver.text("tile:danphe-terminal:action"), "Open");
    EXPECT_EQ(driver.text("tile:danphe-clock:action"), "Open");
    EXPECT_EQ(driver.text("tile:danphe-calculator:action"), "Update");
    EXPECT_EQ(driver.text("tile:danphe-weather:name"), "Weather");
    EXPECT_EQ(driver.text("tile:danphe-weather:summary"), "Forecasts for your places");
}

TEST(StoreScenario, ATileOpensItsPageAndBackReturns)
{
    Scenario scenario;
    TestDriver& driver = *scenario.driver;
    ASSERT_TRUE(driver.click("tile:danphe-terminal"));
    EXPECT_TRUE(driver.shows("page:app:danphe-terminal"));
    EXPECT_EQ(driver.text("app:name"), "Terminal");
    EXPECT_EQ(driver.text("app:summary"), "Use the command line");
    EXPECT_EQ(driver.text("app:developer"), "Chaulagain OS");
    EXPECT_EQ(driver.text("app:action"), "Open");
    EXPECT_TRUE(driver.shows("app:remove"));
    EXPECT_FALSE(driver.shows("app:progress-area"));
    EXPECT_EQ(driver.texts("app:description"),
              (std::vector<std::string>{"A terminal for the shell.", "Tabs and themes."}));
    EXPECT_EQ(driver.text("app:info:version:value"), kOldVersion);
    EXPECT_EQ(driver.text("app:info:size:value"), "457 KB");
    EXPECT_EQ(driver.text("app:info:download:value"), "123 KB");
    EXPECT_EQ(driver.text("app:info:category:value"), "System");
    EXPECT_EQ(driver.text("app:info:website:value"), "https://github.com/c-bibek/chaulagain-os");
    // The sidebar keeps the page the app was reached from.
    ASSERT_TRUE(driver.click("app:info:website"));
    EXPECT_EQ(scenario.backend.websites, std::vector<std::string>{"https://github.com/c-bibek/chaulagain-os"});

    ASSERT_TRUE(driver.click("window:back"));
    EXPECT_TRUE(driver.shows("page:discover"));
    ASSERT_TRUE(driver.click("window:forward"));
    EXPECT_TRUE(driver.shows("page:app:danphe-terminal"));
}

TEST(StoreScenario, GetShowsProgressAndCanBeStopped)
{
    Scenario scenario;
    TestDriver& driver = *scenario.driver;
    ASSERT_TRUE(driver.click("tile:danphe-weather:action"));
    FakeTask* task = scenario.backend.task(FakeTask::Kind::Install, "danphe-weather");
    ASSERT_NE(task, nullptr);
    driver.layout();
    auto* pill = driver.find<store::PillButton>("tile:danphe-weather:action");
    ASSERT_NE(pill, nullptr);
    EXPECT_EQ(pill->progress(), -1);
    task->advance(Task::Phase::Downloading, 40);
    driver.layout();
    EXPECT_EQ(pill->progress(), 40);
    EXPECT_FALSE(pill->isCancellable());

    ASSERT_TRUE(driver.click("tile:danphe-weather"));
    EXPECT_TRUE(driver.shows("app:progress-area"));
    EXPECT_FALSE(driver.shows("app:action"));
    EXPECT_EQ(driver.text("app:status"), "Downloading… 40%");
    task->cancellable = true;
    task->advance(Task::Phase::Downloading, 45);
    driver.layout();
    ASSERT_TRUE(driver.click("app:cancel"));
    EXPECT_TRUE(task->cancelRequested);
    driver.layout();
    EXPECT_TRUE(driver.shows("app:action"));
    EXPECT_EQ(driver.text("app:action"), "Get");
    EXPECT_FALSE(driver.shows("app:problem"));
}

TEST(StoreScenario, AnInstalledAppTurnsToOpen)
{
    Scenario scenario;
    TestDriver& driver = *scenario.driver;
    ASSERT_TRUE(driver.click("tile:danphe-weather"));
    ASSERT_TRUE(driver.click("app:action"));
    FakeTask* task = scenario.backend.task(FakeTask::Kind::Install, "danphe-weather");
    ASSERT_NE(task, nullptr);
    task->advance(Task::Phase::Installing, 80);
    driver.layout();
    EXPECT_EQ(driver.text("app:status"), "Installing… 80%");
    scenario.writeStatus({{"danphe-terminal", kOldVersion}, {"danphe-weather", kOldVersion}});
    task->succeed();
    driver.layout();
    EXPECT_EQ(driver.text("app:action"), "Open");
    EXPECT_TRUE(driver.shows("app:remove"));
    ASSERT_TRUE(driver.click("app:action"));
    ASSERT_EQ(scenario.backend.launched.size(), 1u);
    EXPECT_EQ(scenario.backend.launched[0].first, "danphe-weather.desktop");
}

TEST(StoreScenario, RemoveAsksFirstAndSaysWhyItCannot)
{
    Scenario scenario;
    TestDriver& driver = *scenario.driver;
    ASSERT_TRUE(driver.click("tile:danphe-terminal"));
    ASSERT_TRUE(driver.click("app:remove"));
    Window* dialog = driver.dialog();
    ASSERT_NE(dialog, nullptr);
    TestDriver confirm(*dialog, [](const std::string& message) { ADD_FAILURE() << message; });
    confirm.layout();
    EXPECT_TRUE(confirm.showsText("Remove Terminal?"));
    ASSERT_TRUE(confirm.clickText("Remove"));
    FakeTask* task = scenario.backend.task(FakeTask::Kind::Remove, "danphe-terminal");
    ASSERT_NE(task, nullptr);
    task->advance(Task::Phase::Waiting, -1);
    driver.layout();
    EXPECT_EQ(driver.text("app:status"), "Preparing…");
    task->fail(Task::Problem::NeededByOthers, {}, {"Danphe desktop environment"});
    driver.layout();
    EXPECT_TRUE(driver.shows("app:problem"));
    EXPECT_EQ(driver.text("app:problem"), "Terminal can't be removed on its own, because other software needs it: "
                                          "Danphe desktop environment.");
    EXPECT_EQ(driver.text("app:action"), "Open");
}

TEST(StoreScenario, SearchFindsByNameAndSummary)
{
    Scenario scenario;
    TestDriver& driver = *scenario.driver;
    ASSERT_TRUE(driver.focus("sidebar:search"));
    driver.typeText("calc");
    EXPECT_TRUE(driver.shows("page:search"));
    EXPECT_EQ(gridPackages(scenario), std::vector<std::string>{"danphe-calculator"});
    EXPECT_EQ(driver.text("window:title"), "Results for “calc”");
    driver.typeText(" xyz");
    EXPECT_TRUE(gridPackages(scenario).empty());
    EXPECT_TRUE(driver.shows("grid:empty"));
    for (int i = 0; i < 4; ++i)
        driver.typeKey(key::BackSpace);
    EXPECT_EQ(gridPackages(scenario), std::vector<std::string>{"danphe-calculator"});

    // A result's page, and back to the results.
    ASSERT_TRUE(driver.click("tile:danphe-calculator"));
    EXPECT_TRUE(driver.shows("page:app:danphe-calculator"));
    ASSERT_TRUE(driver.click("window:back"));
    EXPECT_TRUE(driver.shows("page:search"));

    // By the summary.
    ASSERT_TRUE(driver.focus("sidebar:search"));
    driver.typeKey(key::Escape);
    EXPECT_TRUE(driver.shows("page:discover"));
    ASSERT_TRUE(driver.focus("sidebar:search"));
    driver.typeText("forecast");
    EXPECT_EQ(gridPackages(scenario), std::vector<std::string>{"danphe-weather"});

    // The sidebar leaves the search.
    ASSERT_TRUE(driver.click("sidebar:installed"));
    EXPECT_TRUE(driver.shows("page:installed"));
    ASSERT_TRUE(driver.click("window:back"));
    EXPECT_TRUE(driver.shows("page:search"));
}

TEST(StoreScenario, CategoriesAndInstalled)
{
    Scenario scenario;
    TestDriver& driver = *scenario.driver;
    ASSERT_TRUE(driver.click("sidebar:category:utilities"));
    EXPECT_TRUE(driver.shows("page:category:utilities"));
    EXPECT_EQ(driver.text("window:title"), "Utilities");
    EXPECT_EQ(gridPackages(scenario),
              (std::vector<std::string>{"danphe-calculator", "danphe-clock", "danphe-weather"}));
    ASSERT_TRUE(driver.click("sidebar:installed"));
    EXPECT_EQ(gridPackages(scenario),
              (std::vector<std::string>{"danphe-calculator", "danphe-clock", "danphe-terminal"}));

    // A change made elsewhere shows up.
    scenario.writeStatus({{"danphe-terminal", kOldVersion}, {"danphe-calculator", kNewVersion}});
    ASSERT_TRUE(TestDriver::waitFor([&] { return gridPackages(scenario).size() == 2; }));
    driver.layout();
    EXPECT_EQ(gridPackages(scenario), (std::vector<std::string>{"danphe-calculator", "danphe-terminal"}));
    EXPECT_EQ(driver.text("tile:danphe-calculator:action"), "Open");
    EXPECT_FALSE(driver.shows("sidebar:installed:badge"));
}

TEST(StoreScenario, NoCatalogOffersTryAgain)
{
    Scenario scenario(false);
    TestDriver& driver = *scenario.driver;
    // With no catalog at all, the store fetches the lists as it opens.
    FakeTask* opening = scenario.backend.task(FakeTask::Kind::Refresh);
    ASSERT_NE(opening, nullptr);
    EXPECT_FALSE(opening->interactive);
    EXPECT_EQ(driver.text("message:title"), "Checking for Apps…");
    opening->succeed();
    driver.layout();
    EXPECT_TRUE(driver.shows("page:message"));
    EXPECT_EQ(driver.text("message:title"), "No Apps Yet");
    EXPECT_TRUE(driver.shows("message:retry"));
    EXPECT_FALSE(driver.shows("sidebar:category:utilities"));

    ASSERT_TRUE(driver.click("message:retry"));
    FakeTask* refresh = scenario.backend.task(FakeTask::Kind::Refresh);
    ASSERT_NE(refresh, nullptr);
    EXPECT_TRUE(refresh->interactive);
    driver.layout();
    EXPECT_EQ(driver.text("message:title"), "Checking for Apps…");
    EXPECT_FALSE(driver.shows("message:retry"));

    danphe::base::file::writeAtomically(scenario.catalogPath, scenarioCatalog());
    scenario.backend.catalogs = {scenario.catalogPath};
    refresh->succeed();
    ASSERT_TRUE(TestDriver::waitFor([&] { return !scenario.model->apps().empty(); }));
    driver.layout();
    EXPECT_TRUE(driver.shows("page:discover"));
    EXPECT_EQ(gridPackages(scenario).size(), 4u);
    EXPECT_TRUE(driver.shows("sidebar:category:utilities"));
}

TEST(StoreScenario, AFailedTryAgainIsToldAsAToast)
{
    Scenario scenario(false);
    TestDriver& driver = *scenario.driver;
    // The fetch on opening fails without a word; Try Again's does not.
    scenario.backend.task(FakeTask::Kind::Refresh)->fail(Task::Problem::Offline);
    driver.layout();
    EXPECT_FALSE(driver.showsText("The app list could not be fetched. Check the network connection and try again."));
    ASSERT_TRUE(driver.click("message:retry"));
    scenario.backend.task(FakeTask::Kind::Refresh)->fail(Task::Problem::Offline);
    driver.layout();
    EXPECT_TRUE(driver.showsText("The app list could not be fetched. Check the network connection and try again."));
    EXPECT_TRUE(driver.shows("message:retry"));
}
