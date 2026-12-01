// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

#include <chrono>
#include <filesystem>
#include <memory>
#include <string>
#include <vector>

#include <gtest/gtest.h>

#include "base/event_loop.h"
#include "base/file.h"
#include "fakebackend.h"
#include "store.h"

using namespace store;
using namespace std::chrono_literals;
namespace base = danphe::base;

namespace {

constexpr const char* kOld = "1.0~git20261201133638.d4d7a24-1+ci20261201134003";
constexpr const char* kNew = "1.0~git20261202081500.0a1b2c3-1+ci20261202082000";

std::string sampleCatalog()
{
    return catalogJson({
        {"danphe-terminal", kOld, "Terminal", "Use the command line", "System"},
        {"danphe-calculator", kNew, "Calculator", "Perform calculations", "Utility"},
        {"danphe-clock", kOld, "Clock", "World clocks and alarms", "Utility"},
        {"danphe-weather", kOld, "Weather", "Forecasts", "Utility"},
    });
}

class StoreTest : public testing::Test
{
protected:
    void SetUp() override
    {
        ASSERT_TRUE(directory.isValid());
        catalogPath = directory.path() + "/catalog.json";
        statusPath = directory.path() + "/status";
        ASSERT_TRUE(base::file::writeAtomically(catalogPath, sampleCatalog()));
        writeStatus({{"danphe-terminal", kOld}, {"danphe-calculator", kOld}, {"danphe-clock", kNew}});
    }

    void writeStatus(const std::vector<std::pair<std::string, std::string>>& installed)
    {
        ASSERT_TRUE(base::file::writeAtomically(statusPath, dpkgStatus(installed)));
    }

    std::unique_ptr<Store> makeStore(bool override = true)
    {
        StoreOptions options;
        if (override)
            options.catalogPath = catalogPath;
        options.statusPath = statusPath;
        options.aptStampPath = directory.path() + "/no-stamp";
        options.aptListsPath = directory.path();
        auto made = std::make_unique<Store>(backend, options);
        notices = std::make_shared<std::vector<std::string>>();
        subscription = made->notice.connect([notices = notices](const std::string& text) { notices->push_back(text); });
        made->start();
        return made;
    }

    static bool loaded(const Store& store) { return store.catalogState() != Store::CatalogState::Loading; }

    base::EventLoop loop;
    base::file::TemporaryDirectory directory{"/tmp", "store-test"};
    std::string catalogPath;
    std::string statusPath;
    FakeBackend backend;
    std::shared_ptr<std::vector<std::string>> notices;
    base::Subscription subscription;
};

} // namespace

TEST_F(StoreTest, LoadsTheCatalogSortedByName)
{
    auto store = makeStore();
    EXPECT_EQ(store->catalogState(), Store::CatalogState::Loading);
    ASSERT_TRUE(waitUntil([&] { return loaded(*store); }));
    EXPECT_EQ(store->catalogState(), Store::CatalogState::Ready);
    ASSERT_EQ(store->apps().size(), 4u);
    EXPECT_EQ(store->apps()[0].name, "Calculator");
    EXPECT_EQ(store->apps()[1].name, "Clock");
    EXPECT_EQ(store->apps()[2].name, "Terminal");
    EXPECT_EQ(store->apps()[3].name, "Weather");
    ASSERT_NE(store->find("danphe-clock"), nullptr);
    EXPECT_EQ(store->find("danphe-clock")->name, "Clock");
    EXPECT_EQ(store->find("danphe-nothing"), nullptr);
    // A catalog given by hand is never refreshed on its own.
    EXPECT_EQ(backend.timeQueries, 0);
    EXPECT_EQ(backend.created, 0);
}

TEST_F(StoreTest, AppsOfOnePackageShareItsWork)
{
    ASSERT_TRUE(base::file::writeAtomically(catalogPath, R"json({"version": 1, "apps": [
        {"package": "danphe-media", "name": "Music", "desktopId": "danphe-music.desktop"},
        {"package": "danphe-media", "name": "Videos", "desktopId": "danphe-videos.desktop"},
        {"package": "danphe-clock", "name": "Clock", "desktopId": "danphe-clock.desktop"}
    ]})json"));
    auto store = makeStore();
    ASSERT_TRUE(waitUntil([&] { return loaded(*store); }));
    ASSERT_NE(store->find("danphe-media:danphe-music"), nullptr);
    ASSERT_NE(store->find("danphe-media:danphe-videos"), nullptr);
    ASSERT_NE(store->find("danphe-clock"), nullptr);
    EXPECT_EQ(store->find("danphe-media"), nullptr);
    store->get("danphe-media:danphe-music");
    EXPECT_EQ(store->operation("danphe-media:danphe-videos"), Store::Operation::Installing);
    ASSERT_NE(backend.task(FakeTask::Kind::Install, "danphe-media"), nullptr);
    store->get("danphe-media:danphe-videos");
    EXPECT_EQ(backend.created, 1);
}

TEST_F(StoreTest, MissingAndUnreadableCatalogs)
{
    std::filesystem::remove(catalogPath);
    auto store = makeStore();
    ASSERT_TRUE(waitUntil([&] { return loaded(*store); }));
    EXPECT_EQ(store->catalogState(), Store::CatalogState::Missing);
    EXPECT_TRUE(store->apps().empty());

    ASSERT_TRUE(base::file::writeAtomically(catalogPath, "{\"version\": 7}"));
    store = makeStore();
    ASSERT_TRUE(waitUntil([&] { return loaded(*store); }));
    EXPECT_EQ(store->catalogState(), Store::CatalogState::Unreadable);
}

TEST_F(StoreTest, ActionsFollowTheInstalledVersions)
{
    auto store = makeStore();
    ASSERT_TRUE(waitUntil([&] { return loaded(*store); }));
    EXPECT_EQ(store->action(*store->find("danphe-terminal")), Store::Action::Open);
    // The catalog's version is newer.
    EXPECT_EQ(store->action(*store->find("danphe-calculator")), Store::Action::Update);
    EXPECT_TRUE(store->hasUpdate(*store->find("danphe-calculator")));
    // The installed version is newer than the catalog's: nothing to update.
    EXPECT_EQ(store->action(*store->find("danphe-clock")), Store::Action::Open);
    EXPECT_EQ(store->action(*store->find("danphe-weather")), Store::Action::Get);
    EXPECT_EQ(store->installedVersion("danphe-calculator"), kOld);
    EXPECT_EQ(store->installedVersion("danphe-weather"), "");
}

TEST_F(StoreTest, FollowsChangesMadeElsewhere)
{
    auto store = makeStore();
    ASSERT_TRUE(waitUntil([&] { return loaded(*store); }));
    int changes = 0;
    base::Subscription counting = store->appChanged.connect([&changes](const std::string&) { ++changes; });
    writeStatus({{"danphe-terminal", kOld}, {"danphe-weather", kOld}});
    ASSERT_TRUE(waitUntil([&] { return store->isInstalled("danphe-weather"); }));
    EXPECT_FALSE(store->isInstalled("danphe-calculator"));
    EXPECT_EQ(store->action(*store->find("danphe-calculator")), Store::Action::Get);
    EXPECT_GT(changes, 0);
}

TEST_F(StoreTest, GetInstallsAndThenOpens)
{
    auto store = makeStore();
    ASSERT_TRUE(waitUntil([&] { return loaded(*store); }));
    store->get("danphe-weather");
    FakeTask* task = backend.task(FakeTask::Kind::Install, "danphe-weather");
    ASSERT_NE(task, nullptr);
    EXPECT_TRUE(task->started);
    EXPECT_EQ(store->operation("danphe-weather"), Store::Operation::Installing);
    // A second click while it runs starts nothing more.
    store->get("danphe-weather");
    EXPECT_EQ(backend.created, 1);

    task->advance(Task::Phase::Downloading, 30);
    ASSERT_NE(store->task("danphe-weather"), nullptr);
    EXPECT_EQ(store->task("danphe-weather")->progress(), 30);
    EXPECT_EQ(store->task("danphe-weather")->phase(), Task::Phase::Downloading);

    writeStatus({{"danphe-terminal", kOld}, {"danphe-calculator", kOld}, {"danphe-weather", kOld}});
    task->succeed();
    EXPECT_EQ(store->operation("danphe-weather"), Store::Operation::None);
    EXPECT_EQ(store->task("danphe-weather"), nullptr);
    EXPECT_EQ(store->action(*store->find("danphe-weather")), Store::Action::Open);
    EXPECT_EQ(store->problem("danphe-weather"), "");
    settle();
    EXPECT_EQ(backend.task(FakeTask::Kind::Install, "danphe-weather"), nullptr);
    EXPECT_TRUE(notices->empty());
}

TEST_F(StoreTest, UpdateInstallsTheNewerVersion)
{
    auto store = makeStore();
    ASSERT_TRUE(waitUntil([&] { return loaded(*store); }));
    store->update("danphe-terminal");
    EXPECT_EQ(backend.created, 0) << "Terminal has no update";
    store->update("danphe-calculator");
    FakeTask* task = backend.task(FakeTask::Kind::Update, "danphe-calculator");
    ASSERT_NE(task, nullptr);
    EXPECT_EQ(backend.updatedFrom, kOld);
    EXPECT_EQ(store->operation("danphe-calculator"), Store::Operation::Updating);
    writeStatus({{"danphe-terminal", kOld}, {"danphe-calculator", kNew}});
    task->succeed();
    EXPECT_EQ(store->action(*store->find("danphe-calculator")), Store::Action::Open);
}

TEST_F(StoreTest, RemoveThatOthersNeedSaysWhy)
{
    auto store = makeStore();
    ASSERT_TRUE(waitUntil([&] { return loaded(*store); }));
    store->remove("danphe-weather");
    EXPECT_EQ(backend.created, 0) << "Weather is not installed";
    store->remove("danphe-terminal");
    FakeTask* task = backend.task(FakeTask::Kind::Remove, "danphe-terminal");
    ASSERT_NE(task, nullptr);
    EXPECT_EQ(store->operation("danphe-terminal"), Store::Operation::Removing);
    task->fail(Task::Problem::NeededByOthers, {}, {"Danphe desktop environment"});
    EXPECT_EQ(store->operation("danphe-terminal"), Store::Operation::None);
    EXPECT_TRUE(store->isInstalled("danphe-terminal"));
    const std::string problem = store->problem("danphe-terminal");
    EXPECT_NE(problem.find("Terminal can't be removed on its own"), std::string::npos) << problem;
    EXPECT_NE(problem.find("Danphe desktop environment"), std::string::npos) << problem;
    ASSERT_EQ(notices->size(), 1u);
    EXPECT_EQ(notices->front(), problem);

    // The next try starts clean.
    store->remove("danphe-terminal");
    EXPECT_EQ(store->problem("danphe-terminal"), "");
    writeStatus({{"danphe-calculator", kOld}});
    backend.task(FakeTask::Kind::Remove, "danphe-terminal")->succeed();
    EXPECT_FALSE(store->isInstalled("danphe-terminal"));
    EXPECT_EQ(store->action(*store->find("danphe-terminal")), Store::Action::Get);
}

TEST_F(StoreTest, CancelledWorkLeavesNoProblem)
{
    auto store = makeStore();
    ASSERT_TRUE(waitUntil([&] { return loaded(*store); }));
    store->get("danphe-weather");
    FakeTask* task = backend.task(FakeTask::Kind::Install, "danphe-weather");
    ASSERT_NE(task, nullptr);
    store->cancel("danphe-weather");
    EXPECT_FALSE(task->cancelRequested) << "not cancellable yet";
    task->cancellable = true;
    store->cancel("danphe-weather");
    EXPECT_TRUE(task->cancelRequested);
    EXPECT_EQ(store->operation("danphe-weather"), Store::Operation::None);
    EXPECT_EQ(store->problem("danphe-weather"), "");
    EXPECT_TRUE(notices->empty());
}

TEST_F(StoreTest, FailuresAreToldPlainly)
{
    auto store = makeStore();
    ASSERT_TRUE(waitUntil([&] { return loaded(*store); }));
    store->get("danphe-weather");
    backend.task(FakeTask::Kind::Install, "danphe-weather")->fail(Task::Problem::Offline, "Failed to fetch");
    EXPECT_EQ(store->problem("danphe-weather"),
              "Weather could not be downloaded. Check the network connection and try again.");
    store->get("danphe-weather");
    backend.task(FakeTask::Kind::Install, "danphe-weather")->fail(Task::Problem::Unavailable);
    EXPECT_EQ(store->problem("danphe-weather"), "Weather is not available from the update server right now.");
    store->get("danphe-weather");
    backend.task(FakeTask::Kind::Install, "danphe-weather")->fail(Task::Problem::Other, "E: Disk full.");
    EXPECT_EQ(store->problem("danphe-weather"), "Weather could not be installed. E: Disk full.");
    EXPECT_EQ(notices->size(), 3u);
}

TEST_F(StoreTest, OpensThroughTheBackend)
{
    auto store = makeStore();
    ASSERT_TRUE(waitUntil([&] { return loaded(*store); }));
    store->open("danphe-terminal", "token-1");
    ASSERT_EQ(backend.launched.size(), 1u);
    EXPECT_EQ(backend.launched[0].first, "danphe-terminal.desktop");
    EXPECT_EQ(backend.launched[0].second, "token-1");
    EXPECT_TRUE(notices->empty());

    store->open("danphe-weather");
    EXPECT_EQ(backend.launched.size(), 1u);
    ASSERT_EQ(notices->size(), 1u);

    backend.launchWorks = false;
    store->open("danphe-terminal");
    ASSERT_EQ(notices->size(), 2u);
    EXPECT_EQ(notices->back(), "Terminal could not be opened.");

    store->openWebsite("danphe-terminal");
    EXPECT_EQ(backend.websites, std::vector<std::string>{"https://github.com/c-bibek/chaulagain-os"});
}

TEST_F(StoreTest, StaleListsAreFetchedWhenTheStoreOpens)
{
    backend.catalogs = {catalogPath, directory.path() + "/not-there.json"};
    std::filesystem::last_write_time(catalogPath, std::filesystem::file_time_type::clock::now() - 30h);
    backend.sinceRefresh = 7h;
    auto store = makeStore(false);
    ASSERT_TRUE(waitUntil([&] { return loaded(*store); }));
    EXPECT_EQ(store->catalogState(), Store::CatalogState::Ready);
    EXPECT_EQ(backend.timeQueries, 1);
    FakeTask* refresh = backend.task(FakeTask::Kind::Refresh);
    ASSERT_NE(refresh, nullptr);
    EXPECT_FALSE(refresh->interactive);
    EXPECT_TRUE(store->isRefreshing());
    const int queries = backend.catalogQueries;
    refresh->succeed();
    EXPECT_FALSE(store->isRefreshing());
    // The catalog is read again, without another refresh.
    EXPECT_EQ(backend.catalogQueries, queries + 1);
    settle();
    EXPECT_EQ(backend.task(FakeTask::Kind::Refresh), nullptr);
    EXPECT_EQ(backend.created, 1);
}

TEST_F(StoreTest, FreshListsAreLeftAlone)
{
    backend.catalogs = {catalogPath};
    std::filesystem::last_write_time(catalogPath, std::filesystem::file_time_type::clock::now() - 30h);
    backend.sinceRefresh = 1h;
    auto store = makeStore(false);
    ASSERT_TRUE(waitUntil([&] { return loaded(*store); }));
    settle();
    EXPECT_EQ(backend.timeQueries, 1);
    EXPECT_EQ(backend.created, 0);
}

TEST_F(StoreTest, AMissingCatalogIsFetchedWhenTheStoreOpens)
{
    // The lists are new, but were fetched before the store was installed.
    backend.sinceRefresh = 1h;
    auto store = makeStore(false);
    ASSERT_TRUE(waitUntil([&] { return loaded(*store); }));
    EXPECT_EQ(store->catalogState(), Store::CatalogState::Missing);
    FakeTask* refresh = backend.task(FakeTask::Kind::Refresh);
    ASSERT_NE(refresh, nullptr);
    EXPECT_FALSE(refresh->interactive);
    EXPECT_EQ(backend.timeQueries, 0);

    backend.catalogs = {catalogPath};
    refresh->succeed();
    ASSERT_TRUE(waitUntil([&] { return store->catalogState() == Store::CatalogState::Ready; }));
    EXPECT_EQ(store->apps().size(), 4u);
    settle();
    EXPECT_EQ(backend.created, 1);
}

TEST_F(StoreTest, TryAgainFetchesAndTellsWhyNot)
{
    backend.sinceRefresh = 1h;
    auto store = makeStore(false);
    ASSERT_TRUE(waitUntil([&] { return loaded(*store); }));
    EXPECT_EQ(store->catalogState(), Store::CatalogState::Missing);
    // The fetch on opening fails without a word.
    backend.task(FakeTask::Kind::Refresh)->fail(Task::Problem::Offline, "Could not resolve host");
    EXPECT_TRUE(notices->empty());

    store->refresh();
    FakeTask* refresh = backend.task(FakeTask::Kind::Refresh);
    ASSERT_NE(refresh, nullptr);
    EXPECT_TRUE(refresh->interactive);
    store->refresh();
    EXPECT_EQ(backend.created, 2) << "one refresh at a time";
    refresh->fail(Task::Problem::Offline, "Could not resolve host");
    ASSERT_EQ(notices->size(), 1u);
    EXPECT_EQ(notices->front(), "The app list could not be fetched. Check the network connection and try again.");

    // The catalog the refresh brought is read.
    backend.catalogs = {catalogPath};
    store->refresh();
    backend.task(FakeTask::Kind::Refresh)->succeed();
    ASSERT_TRUE(waitUntil([&] { return store->catalogState() == Store::CatalogState::Ready; }));
    EXPECT_EQ(store->apps().size(), 4u);
}

TEST(StaleTest, AnyRecentAgeIsEnough)
{
    EXPECT_TRUE(isStale(6h, {}));
    EXPECT_TRUE(isStale(6h, {7h, 30h}));
    EXPECT_FALSE(isStale(6h, {7h, 1h}));
    EXPECT_FALSE(isStale(6h, {6h}));
    // A file dated in the future tells nothing.
    EXPECT_TRUE(isStale(6h, {-5s}));
}

TEST_F(StoreTest, ScreenshotsAreFoundBesideTheirCatalog)
{
    const std::string digest(64, 'c');
    ASSERT_TRUE(base::file::writeAtomically(catalogPath, R"json({"version": 1, "apps": [
        {"package": "danphe-clock", "name": "Clock", "screenshots": [
            {"url": "screenshots/danphe-clock/1.png", "sha256": ")json" + digest + R"json("},
            {"url": "http://example.org/2.png", "sha256": ")json" + digest + R"json("},
            {"url": "https://example.org/3.png", "sha256": ")json" + digest + R"json("}
        ]}]})json"));
    auto store = makeStore();
    ASSERT_TRUE(waitUntil([&] { return loaded(*store); }));
    const App* clock = store->find("danphe-clock");
    ASSERT_NE(clock, nullptr);
    ASSERT_EQ(clock->screenshots.size(), 2u);
    EXPECT_EQ(clock->screenshots[0].location, directory.path() + "/screenshots/danphe-clock/1.png");
    EXPECT_EQ(clock->screenshots[1].location, "https://example.org/3.png");
}

TEST_F(StoreTest, AptCatalogsResolveAgainstTheirAddress)
{
    const std::string digest(64, 'c');
    ASSERT_TRUE(base::file::writeAtomically(catalogPath, R"json({"version": 1, "apps": [
        {"package": "danphe-clock", "name": "Clock", "screenshots": [
            {"url": "screenshots/danphe-clock/1.png", "sha256": ")json" + digest + R"json("}]}]})json"));
    class AptBackend : public FakeBackend
    {
    public:
        void findCatalogs(std::function<void(std::vector<CatalogSource> sources)> done) override
        {
            done({{path, "https://c-bibek.github.io/chaulagain-os/debian/dists/trixie-nightly/main/store/catalog.json"}});
        }
        std::string path;
    } apt;
    apt.path = catalogPath;
    apt.sinceRefresh = std::chrono::seconds(10);
    StoreOptions options;
    options.statusPath = statusPath;
    options.aptStampPath = directory.path() + "/no-stamp";
    Store store(apt, options);
    store.start();
    ASSERT_TRUE(waitUntil([&] { return loaded(store); }));
    ASSERT_NE(store.find("danphe-clock"), nullptr);
    ASSERT_EQ(store.find("danphe-clock")->screenshots.size(), 1u);
    EXPECT_EQ(store.find("danphe-clock")->screenshots[0].location,
              "https://c-bibek.github.io/chaulagain-os/debian/dists/trixie-nightly/main/store/"
              "screenshots/danphe-clock/1.png");
}

TEST_F(StoreTest, ACatalogThatArrivesLaterIsRead)
{
    backend.sinceRefresh = 1h;
    auto store = makeStore(false);
    ASSERT_TRUE(waitUntil([&] { return loaded(*store); }));
    EXPECT_EQ(store->catalogState(), Store::CatalogState::Missing);
    // As APT names the file it downloads.
    const std::string arrived = directory.path() + "/example.org_debian_dists_x_main_store_catalog.json";
    backend.catalogs = {arrived};
    ASSERT_TRUE(base::file::writeAtomically(arrived, sampleCatalog()));
    ASSERT_TRUE(waitUntil([&] { return store->catalogState() == Store::CatalogState::Ready; }));
    EXPECT_EQ(store->apps().size(), 4u);
}
