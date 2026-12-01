// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

#include "store.h"

#include <algorithm>
#include <filesystem>
#include <utility>

#include "base/collator.h"
#include "base/event_loop.h"
#include "base/file.h"
#include "base/i18n.h"
#include "base/logging.h"
#include "base/strings.h"
#include "catalog.h"
#include "debversion.h"
#include "screenshots.h"

using danphe::i18n::format;
using danphe::i18n::tr;
namespace base = danphe::base;
namespace fs = std::filesystem;

namespace store {

static const base::LogCategory kLog("danphe.store");

// dpkg writes its status several times in one transaction.
static constexpr std::chrono::milliseconds kStatusSettle(250);
static constexpr std::chrono::milliseconds kCatalogSettle(500);

bool isStale(std::chrono::seconds maximumAge, const std::vector<std::chrono::seconds>& ages)
{
    return std::none_of(ages.begin(), ages.end(), [maximumAge](std::chrono::seconds age) {
        return age >= std::chrono::seconds(0) && age <= maximumAge;
    });
}

// How long ago a file was written; nothing when it is not there.
static std::optional<std::chrono::seconds> fileAge(const std::string& path)
{
    std::error_code error;
    const fs::file_time_type written = fs::last_write_time(path, error);
    if (error)
        return std::nullopt;
    return std::chrono::duration_cast<std::chrono::seconds>(fs::file_time_type::clock::now() - written);
}

struct Store::CatalogRead
{
    std::vector<App> apps;
    std::vector<std::string> files;
    // Of the files there, how many were catalogs.
    size_t read = 0;
    std::vector<std::chrono::seconds> ages;
};

Store::Store(Backend& backend, StoreOptions options)
    : m_backend(backend)
    , m_options(std::move(options))
{
    m_statusTimer.setSingleShot(true);
    m_statusTimer.setInterval(kStatusSettle);
    m_statusTimer.onTimeout = [this] { readStatus(false); };
    m_catalogTimer.setSingleShot(true);
    m_catalogTimer.setInterval(kCatalogSettle);
    m_catalogTimer.onTimeout = [this] { loadCatalog(false); };
}

Store::~Store()
{
    *m_alive = false;
    for (auto& [package, running] : m_running)
        running.task->onFinished = nullptr;
    if (m_refresh)
        m_refresh->onFinished = nullptr;
}

void Store::start()
{
    readStatus(true);
    m_statusWatch = base::FileWatch::file(m_options.statusPath, [this] { m_statusTimer.start(); });
    loadCatalog(true);
}

const App* Store::find(const std::string& id) const
{
    const auto it = m_index.find(id);
    return it == m_index.end() ? nullptr : &m_apps[it->second];
}

std::string Store::packageOf(const std::string& id) const
{
    const App* app = find(id);
    return app ? app->package : id;
}

bool Store::isInstalled(const std::string& package) const
{
    return m_installed.contains(package);
}

std::string Store::installedVersion(const std::string& package) const
{
    const auto it = m_installed.find(package);
    return it == m_installed.end() ? std::string() : it->second;
}

bool Store::hasUpdate(const App& app) const
{
    const auto it = m_installed.find(app.package);
    return it != m_installed.end() && !app.version.empty() && debversion::isNewer(app.version, it->second);
}

Store::Action Store::action(const App& app) const
{
    if (!isInstalled(app.package))
        return Action::Get;
    return hasUpdate(app) ? Action::Update : Action::Open;
}

Store::Operation Store::operation(const std::string& id) const
{
    const auto it = m_running.find(packageOf(id));
    return it == m_running.end() ? Operation::None : it->second.operation;
}

const Task* Store::task(const std::string& id) const
{
    const auto it = m_running.find(packageOf(id));
    return it == m_running.end() ? nullptr : it->second.task.get();
}

std::string Store::problem(const std::string& id) const
{
    const auto it = m_problems.find(packageOf(id));
    return it == m_problems.end() ? std::string() : it->second;
}

void Store::readStatus(bool now)
{
    const std::string path = m_options.statusPath;
    const auto read = [path] {
        const std::optional<std::string> text = base::file::read(path);
        return text ? dpkg::installedVersions(*text) : std::map<std::string, std::string>();
    };
    const auto apply = [this](std::map<std::string, std::string> installed) {
        if (installed == m_installed)
            return;
        m_installed = std::move(installed);
        appChanged.emit(std::string());
    };
    if (now) {
        m_statusJob.cancel();
        apply(read());
        return;
    }
    m_statusJob = base::ThreadPool::global().run(read, apply);
}

void Store::loadCatalog(bool checkAge)
{
    if (!m_options.catalogPath.empty()) {
        // Its screenshots are files beside it.
        std::error_code error;
        const std::string path = fs::absolute(m_options.catalogPath, error).lexically_normal().string();
        readCatalogs({{m_options.catalogPath, error ? m_options.catalogPath : path}}, false);
        return;
    }
    std::weak_ptr<bool> alive = m_alive;
    m_backend.findCatalogs([this, alive, checkAge](std::vector<CatalogSource> catalogs) {
        if (alive.lock())
            readCatalogs(std::move(catalogs), checkAge);
    });
}

void Store::readCatalogs(std::vector<CatalogSource> sources, bool checkAge)
{
    const std::string stamp = m_options.aptStampPath;
    const auto read = [sources, stamp] {
        CatalogRead result;
        std::vector<std::vector<App>> catalogs;
        for (const CatalogSource& source : sources) {
            const std::string& path = source.path;
            const std::optional<std::string> text = base::file::read(path);
            if (!text)
                continue;
            result.files.push_back(path);
            if (const auto age = fileAge(path))
                result.ages.push_back(*age);
            std::string error;
            if (std::optional<std::vector<App>> apps = catalog::parse(*text, &error)) {
                // Screenshots are found from the catalog's own address; those
                // that may not be fetched are left out.
                for (App& app : *apps) {
                    for (Screenshot& shot : app.screenshots)
                        shot.location = screenshots::resolve(shot.url, source.location);
                    std::erase_if(app.screenshots, [](const Screenshot& shot) { return shot.location.empty(); });
                }
                catalogs.push_back(std::move(*apps));
                ++result.read;
            } else {
                CF_WARNING(kLog) << "The catalog" << path << "cannot be read:" << error;
            }
        }
        if (const auto age = fileAge(stamp))
            result.ages.push_back(*age);
        result.apps = catalog::merge(std::move(catalogs));
        base::Collator collator;
        collator.setCaseSensitive(false);
        collator.setNumericMode(true);
        std::stable_sort(result.apps.begin(), result.apps.end(), [&collator](const App& a, const App& b) {
            return collator.compare(a.name, b.name) < 0;
        });
        return result;
    };
    m_catalogJob = base::ThreadPool::global().run(read, [this, checkAge](CatalogRead result) {
        applyCatalogs(std::move(result), checkAge);
    });
}

void Store::applyCatalogs(CatalogRead read, bool checkAge)
{
    if (read.files.empty())
        m_catalogState = CatalogState::Missing;
    else if (read.read == 0)
        m_catalogState = CatalogState::Unreadable;
    else
        m_catalogState = CatalogState::Ready;

    m_apps = std::move(read.apps);
    // An app goes by its package's name, unless the package brings others.
    std::map<std::string, int> perPackage;
    for (const App& app : m_apps)
        ++perPackage[app.package];
    m_index.clear();
    for (size_t i = 0; i < m_apps.size(); ++i) {
        App& app = m_apps[i];
        app.id = app.package;
        if (perPackage[app.package] > 1) {
            std::string entry = app.desktopId;
            if (entry.ends_with(".desktop"))
                entry.resize(entry.size() - 8);
            app.id += ":" + (entry.empty() ? std::to_string(i) : entry);
        }
        m_index.emplace(app.id, i);
    }

    // Changes made by APT elsewhere, such as its daily fetch, come in too,
    // a catalog that arrives for the first time included.
    m_catalogWatches.clear();
    for (const std::string& path : read.files)
        m_catalogWatches.push_back(base::FileWatch::file(path, [this] { m_catalogTimer.start(); }));
    if (m_options.catalogPath.empty() && !m_options.aptListsPath.empty()) {
        m_catalogWatches.push_back(base::FileWatch::directory(m_options.aptListsPath, [this](const std::string& name) {
            if (name.ends_with("catalog.json"))
                m_catalogTimer.start();
        }));
    }

    catalogChanged.emit();
    appChanged.emit(std::string());

    if (!checkAge || !m_options.catalogPath.empty())
        return;
    // No catalog at all, as right after the store is installed: lists fetched
    // before APT knew to fetch one never bring it, however new they are.
    if (m_catalogState == CatalogState::Missing) {
        startRefresh(false);
        return;
    }
    std::weak_ptr<bool> alive = m_alive;
    std::vector<std::chrono::seconds> ages = std::move(read.ages);
    m_backend.timeSinceRefresh([this, alive, ages](std::optional<std::chrono::seconds> sinceRefresh) mutable {
        if (!alive.lock())
            return;
        if (sinceRefresh)
            ages.push_back(*sinceRefresh);
        this->checkAge(std::move(ages));
    });
}

void Store::checkAge(std::vector<std::chrono::seconds> ages)
{
    if (isStale(m_options.maximumAge, ages))
        startRefresh(false);
}

void Store::refresh()
{
    startRefresh(true);
}

void Store::startRefresh(bool interactive)
{
    if (m_refresh)
        return;
    m_refresh = m_backend.refresh(interactive);
    if (!m_refresh)
        return;
    m_refresh->onFinished = [this, interactive](const Task::Result& result) {
        release(std::move(m_refresh));
        if (result.outcome == Task::Outcome::Failed) {
            CF_WARNING(kLog) << "The package lists could not be fetched:" << result.message;
            if (interactive) {
                notice.emit(result.problem == Task::Problem::Offline
                                    ? std::string(tr("The app list could not be fetched. Check the network "
                                                     "connection and try again."))
                                    : format(tr("The app list could not be fetched: {error}"),
                                             {{"error", result.message.empty() ? tr("unknown error")
                                                                               : result.message.c_str()}}));
            }
        }
        catalogChanged.emit();
        // Read again whatever came, or did not: a catalog may have arrived
        // before the failure.
        loadCatalog(false);
    };
    catalogChanged.emit();
    m_refresh->start();
}

void Store::get(const std::string& id)
{
    const App* app = find(id);
    if (!app || operation(id) != Operation::None)
        return;
    begin(*app, Operation::Installing, m_backend.install(*app));
}

void Store::update(const std::string& id)
{
    const App* app = find(id);
    if (!app || operation(id) != Operation::None || !hasUpdate(*app))
        return;
    begin(*app, Operation::Updating, m_backend.update(*app, installedVersion(app->package)));
}

void Store::remove(const std::string& id)
{
    const App* app = find(id);
    if (!app || operation(id) != Operation::None || !isInstalled(app->package))
        return;
    begin(*app, Operation::Removing, m_backend.remove(*app));
}

void Store::cancel(const std::string& id)
{
    const auto it = m_running.find(packageOf(id));
    if (it != m_running.end() && it->second.task->canCancel())
        it->second.task->cancel();
}

void Store::open(const std::string& id, const std::string& activationToken)
{
    const App* app = find(id);
    if (!app)
        return;
    const std::string name = app->name;
    if (!isInstalled(app->package) || app->desktopId.empty()) {
        notice.emit(format(tr("{name} cannot be opened from here."), {{"name", name}}));
        return;
    }
    std::weak_ptr<bool> alive = m_alive;
    m_backend.launch(app->desktopId, activationToken, [this, alive, name](bool started) {
        if (!started && alive.lock())
            notice.emit(format(tr("{name} could not be opened."), {{"name", name}}));
    });
}

void Store::openWebsite(const std::string& id, const std::string& activationToken)
{
    const App* app = find(id);
    if (app && !app->website.empty())
        m_backend.openWebsite(app->website, activationToken);
}

void Store::begin(const App& app, Operation operation, std::unique_ptr<Task> task)
{
    if (!task)
        return;
    const std::string package = app.package;
    m_problems.erase(package);
    Task* started = task.get();
    started->onChanged = [this, package] { appChanged.emit(package); };
    started->onFinished = [this, app, operation](const Task::Result& result) { finished(app, operation, result); };
    m_running[package] = {operation, std::move(task)};
    appChanged.emit(package);
    started->start();
}

void Store::finished(const App& app, Operation operation, const Task::Result& result)
{
    const std::string& package = app.package;
    const auto it = m_running.find(package);
    if (it != m_running.end()) {
        release(std::move(it->second.task));
        m_running.erase(it);
    }
    if (result.outcome == Task::Outcome::Failed) {
        const std::string text = describe(app, operation, result);
        CF_WARNING(kLog) << package << ":" << result.message;
        m_problems[package] = text;
        notice.emit(text);
    }
    // dpkg's status shows the change at once; its watch may come later.
    readStatus(true);
    appChanged.emit(package);
}

std::string Store::describe(const App& app, Operation operation, const Task::Result& result) const
{
    const auto named = [&app](const char* text) { return format(text, {{"name", app.name}}); };
    std::string text;
    switch (result.problem) {
    case Task::Problem::Unavailable:
        text = operation == Operation::Updating ? named(tr("No newer version of {name} is available yet."))
                                                : named(tr("{name} is not available from the update server "
                                                           "right now."));
        return text;
    case Task::Problem::NeededByOthers: {
        const std::string list = base::strings::join(result.dependents, ", ");
        // TRANSLATORS: {others} lists what depends on the app, such as
        // "Danphe desktop environment".
        return format(tr("{name} can't be removed on its own, because other software needs it: {others}."),
                      {{"name", app.name}, {"others", list.empty() ? tr("other packages") : list.c_str()}});
    }
    case Task::Problem::Offline:
        return operation == Operation::Removing
                ? named(tr("{name} could not be removed."))
                : named(tr("{name} could not be downloaded. Check the network connection and try again."));
    case Task::Problem::None:
    case Task::Problem::Other:
        break;
    }
    switch (operation) {
    case Operation::Updating:
        text = named(tr("{name} could not be updated."));
        break;
    case Operation::Removing:
        text = named(tr("{name} could not be removed."));
        break;
    case Operation::Installing:
    case Operation::None:
        text = named(tr("{name} could not be installed."));
        break;
    }
    if (!result.message.empty())
        text += " " + result.message;
    return text;
}

void Store::release(std::unique_ptr<Task> task)
{
    if (!task)
        return;
    std::shared_ptr<Task> held(std::move(task));
    if (base::EventLoop* loop = base::EventLoop::current())
        loop->post([held] {});
}

} // namespace store
