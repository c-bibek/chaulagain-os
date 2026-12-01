// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

#pragma once

#include <algorithm>
#include <chrono>
#include <functional>
#include <memory>
#include <optional>
#include <string>
#include <utility>
#include <vector>

#include "backend.h"
#include "base/event_loop.h"
#include "base/file.h"
#include "base/timer.h"

class FakeBackend;

// A task the test moves on by hand.
class FakeTask : public store::Task
{
public:
    enum class Kind {
        Install,
        Update,
        Remove,
        Refresh,
    };

    FakeTask(FakeBackend& backend, Kind kind, std::string package, bool interactive);
    ~FakeTask() override;

    void start() override { started = true; }
    bool canCancel() const override { return cancellable; }
    void cancel() override
    {
        cancelRequested = true;
        finish({Outcome::Cancelled, Problem::None, {}, {}});
    }

    void advance(Phase phase, int progress) { setProgress(phase, progress); }
    void succeed() { finish({Outcome::Done, Problem::None, {}, {}}); }
    void fail(Problem problem, std::string message = {}, std::vector<std::string> dependents = {})
    {
        finish({Outcome::Failed, problem, std::move(message), std::move(dependents)});
    }

    FakeBackend& backend;
    const Kind kind;
    const std::string package;
    const bool interactive;
    bool started = false;
    bool cancellable = false;
    bool cancelRequested = false;
};

class FakeBackend : public store::Backend
{
public:
    std::unique_ptr<store::Task> install(const store::App& app) override
    {
        return make(FakeTask::Kind::Install, app.package);
    }
    std::unique_ptr<store::Task> update(const store::App& app, const std::string& installedVersion) override
    {
        updatedFrom = installedVersion;
        return make(FakeTask::Kind::Update, app.package);
    }
    std::unique_ptr<store::Task> remove(const store::App& app) override
    {
        return make(FakeTask::Kind::Remove, app.package);
    }
    std::unique_ptr<store::Task> refresh(bool interactive) override
    {
        return make(FakeTask::Kind::Refresh, {}, interactive);
    }

    void timeSinceRefresh(std::function<void(std::optional<std::chrono::seconds>)> done) override
    {
        ++timeQueries;
        done(sinceRefresh);
    }

    // Each catalog file is its own location, as one given by hand is.
    void findCatalogs(std::function<void(std::vector<store::CatalogSource> sources)> done) override
    {
        ++catalogQueries;
        std::vector<store::CatalogSource> sources;
        for (const std::string& path : catalogs)
            sources.push_back({path, path});
        done(std::move(sources));
    }

    void launch(const std::string& desktopId, const std::string& activationToken,
                std::function<void(bool started)> done) override
    {
        launched.emplace_back(desktopId, activationToken);
        done(launchWorks);
    }

    void openWebsite(const std::string& address, const std::string&) override { websites.push_back(address); }

    // The newest task of the kind for the package, still running; null when
    // there is none.
    FakeTask* task(FakeTask::Kind kind, const std::string& package = {}) const
    {
        for (auto it = tasks.rbegin(); it != tasks.rend(); ++it) {
            if ((*it)->kind == kind && (*it)->package == package)
                return *it;
        }
        return nullptr;
    }

    std::vector<FakeTask*> tasks;
    int created = 0;
    std::optional<std::chrono::seconds> sinceRefresh;
    int timeQueries = 0;
    std::vector<std::string> catalogs;
    int catalogQueries = 0;
    std::vector<std::pair<std::string, std::string>> launched;
    bool launchWorks = true;
    std::vector<std::string> websites;
    std::string updatedFrom;

private:
    std::unique_ptr<store::Task> make(FakeTask::Kind kind, const std::string& package, bool interactive = true)
    {
        ++created;
        return std::make_unique<FakeTask>(*this, kind, package, interactive);
    }
};

inline FakeTask::FakeTask(FakeBackend& backend, Kind kind, std::string package, bool interactive)
    : backend(backend)
    , kind(kind)
    , package(std::move(package))
    , interactive(interactive)
{
    backend.tasks.push_back(this);
}

inline FakeTask::~FakeTask()
{
    std::erase(backend.tasks, this);
}

// Runs the thread's loop until the condition holds or the time is up.
inline bool waitUntil(const std::function<bool()>& condition,
                      std::chrono::milliseconds timeout = std::chrono::milliseconds(3000))
{
    if (condition())
        return true;
    danphe::base::EventLoop* loop = danphe::base::EventLoop::current();
    const auto deadline = std::chrono::steady_clock::now() + timeout;
    danphe::base::Timer timer(loop);
    timer.onTimeout = [&] {
        if (condition() || std::chrono::steady_clock::now() >= deadline)
            loop->quit();
    };
    timer.start(std::chrono::milliseconds(5));
    loop->run();
    return condition();
}

// Lets the loop run what is posted, such as tasks let go.
inline void settle()
{
    const auto until = std::chrono::steady_clock::now() + std::chrono::milliseconds(20);
    waitUntil([until] { return std::chrono::steady_clock::now() >= until; });
}

// A dpkg status file of the packages and versions given as installed.
inline std::string dpkgStatus(const std::vector<std::pair<std::string, std::string>>& installed)
{
    std::string text;
    for (const auto& [package, version] : installed) {
        text += "Package: " + package + "\nStatus: install ok installed\nPriority: optional\nArchitecture: amd64\n"
                "Version: " + version + "\nDescription: " + package + "\n a package\n\n";
    }
    return text;
}

// A catalog of version 1 with one app per package and version given.
inline std::string catalogJson(const std::vector<std::vector<std::string>>& apps)
{
    // package, version, name, summary, category, description
    std::string text = "{\"version\":1,\"apps\":[";
    bool first = true;
    for (const std::vector<std::string>& app : apps) {
        if (!first)
            text += ",";
        first = false;
        const auto field = [&app](size_t index) { return index < app.size() ? app[index] : std::string(); };
        text += "{\"package\":\"" + field(0) + "\",\"version\":\"" + field(1) + "\",\"name\":\"" + field(2)
                + "\",\"summary\":\"" + field(3) + "\",\"category\":\"" + field(4) + "\",\"description\":\""
                + field(5) + "\",\"desktopId\":\"" + field(0) + ".desktop\",\"developer\":\"Chaulagain OS\","
                + "\"website\":\"https://github.com/c-bibek/chaulagain-os\",\"downloadSize\":123456,"
                + "\"installedSize\":456789}";
    }
    return text + "]}";
}
