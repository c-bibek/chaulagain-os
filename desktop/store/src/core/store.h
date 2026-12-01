// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

#pragma once

#include <chrono>
#include <map>
#include <memory>
#include <optional>
#include <string>
#include <vector>

#include "app.h"
#include "backend.h"
#include "base/file_watcher.h"
#include "base/signal.h"
#include "base/thread_pool.h"
#include "base/timer.h"
#include "dpkgstatus.h"

namespace store {

struct StoreOptions
{
    // Read instead of the catalogs APT downloaded, for development and
    // tests; the package lists are then never fetched on their own.
    std::string catalogPath;
    std::string statusPath = dpkg::kStatusPath;
    // APT's stamp of its last daily fetch of the package lists.
    std::string aptStampPath = "/var/lib/apt/periodic/update-success-stamp";
    // Where APT keeps the package lists and catalogs it downloads.
    std::string aptListsPath = "/var/lib/apt/lists";
    // Package lists fetched longer ago are fetched again as the store opens.
    std::chrono::seconds maximumAge = std::chrono::hours(6);
};

// Whether the package lists need fetching: none of the ages that tell when
// they were last fetched is within the maximum. APT dates a downloaded file
// by the server's Last-Modified, so a catalog that has not changed looks old
// although it was just checked; PackageKit's and APT's own times tell the
// rest. No ages at all is stale.
bool isStale(std::chrono::seconds maximumAge, const std::vector<std::chrono::seconds>& ages);

// The store's model: the apps of the catalog, which of them are installed
// and at what version (dpkg's status, followed as it changes), and the
// installs, updates and removals under way.
class Store
{
public:
    enum class CatalogState {
        Loading,
        Ready,
        // Nothing downloaded yet, or the file given is not there.
        Missing,
        // Files that are no catalogs of the version this store reads.
        Unreadable,
    };

    // What an app's main button does.
    enum class Action {
        Get,
        Open,
        Update,
    };

    enum class Operation {
        None,
        Installing,
        Updating,
        Removing,
    };

    explicit Store(Backend& backend, StoreOptions options = {});
    ~Store();

    Store(const Store&) = delete;
    Store& operator=(const Store&) = delete;

    // Reads what is installed and the catalog, then fetches the package
    // lists when they are stale.
    void start();

    CatalogState catalogState() const { return m_catalogState; }
    // While the package lists are being fetched.
    bool isRefreshing() const { return m_refresh != nullptr; }
    // Sorted by name. Apps are named by their App::id, which is their
    // package's name unless a package brings several.
    const std::vector<App>& apps() const { return m_apps; }
    const App* find(const std::string& id) const;

    // By the package's name.
    bool isInstalled(const std::string& package) const;
    // Empty when the package is not installed.
    std::string installedVersion(const std::string& package) const;
    // Installed, and the catalog has a newer version.
    bool hasUpdate(const App& app) const;
    Action action(const App& app) const;

    // The work under way on the app's package.
    Operation operation(const std::string& id) const;
    // The task of the operation under way; null when there is none.
    const Task* task(const std::string& id) const;
    // Why the last operation on the app's package failed, as its page says
    // it; empty after one that went through.
    std::string problem(const std::string& id) const;

    void get(const std::string& id);
    void update(const std::string& id);
    void remove(const std::string& id);
    void cancel(const std::string& id);
    void open(const std::string& id, const std::string& activationToken = {});
    void openWebsite(const std::string& id, const std::string& activationToken = {});
    // Fetches the package lists, asking for authorization if it must, then
    // reads the catalog again: Try Again.
    void refresh();

    // The apps, the catalog's state or isRefreshing() changed.
    danphe::base::Signal<> catalogChanged;
    // A package's installed version or operation changed, and with it the
    // state of its apps; an empty name stands for every package.
    danphe::base::Signal<const std::string&> appChanged;
    // A message to show once, as a toast.
    danphe::base::Signal<const std::string&> notice;

private:
    struct Running
    {
        Operation operation = Operation::None;
        std::unique_ptr<Task> task;
    };

    struct CatalogRead;

    void readStatus(bool now);
    void loadCatalog(bool checkAge);
    void readCatalogs(std::vector<CatalogSource> catalogs, bool checkAge);
    void applyCatalogs(CatalogRead read, bool checkAge);
    void checkAge(std::vector<std::chrono::seconds> ages);
    void startRefresh(bool interactive);
    std::string packageOf(const std::string& id) const;
    void begin(const App& app, Operation operation, std::unique_ptr<Task> task);
    void finished(const App& app, Operation operation, const Task::Result& result);
    std::string describe(const App& app, Operation operation, const Task::Result& result) const;
    // Lets a task go once the call that finished it is over.
    static void release(std::unique_ptr<Task> task);

    Backend& m_backend;
    StoreOptions m_options;
    std::shared_ptr<bool> m_alive = std::make_shared<bool>(true);

    CatalogState m_catalogState = CatalogState::Loading;
    std::vector<App> m_apps;
    std::map<std::string, size_t> m_index;
    danphe::base::Job m_catalogJob;
    std::vector<danphe::base::FileWatch> m_catalogWatches;
    danphe::base::Timer m_catalogTimer;
    std::unique_ptr<Task> m_refresh;

    std::map<std::string, std::string> m_installed;
    danphe::base::Job m_statusJob;
    danphe::base::FileWatch m_statusWatch;
    danphe::base::Timer m_statusTimer;

    std::map<std::string, Running> m_running;
    std::map<std::string, std::string> m_problems;
};

} // namespace store
