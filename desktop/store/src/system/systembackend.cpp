// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

#include "systembackend.h"

#include <algorithm>
#include <climits>
#include <cstdint>
#include <list>
#include <utility>

#include "base/application_registry.h"
#include "base/dbus.h"
#include "base/desktop_entry.h"
#include "base/event_loop.h"
#include "base/file.h"
#include "base/logging.h"
#include "base/mime_apps.h"
#include "base/process.h"
#include "catalog.h"
#include "danphe/packagekit/installer.h"
#include "danphe/packagekit/transaction.h"
#include "debversion.h"

namespace base = danphe::base;
namespace pk = danphe::packagekit;
using danphe::base::dbus::Variant;

namespace store {

static const base::LogCategory kLog("danphe.store");

namespace {

// PackageKit's enumerations, as libpackagekit-glib2 1.3 numbers them. Its
// bitfields hold 1 << the enumeration's value.
constexpr uint64_t kFilterNone = uint64_t(1) << 1;
constexpr uint64_t kFilterInstalled = uint64_t(1) << 2;
constexpr uint64_t kNoFlags = 0;
constexpr uint64_t kOnlyTrusted = uint64_t(1) << 1;
constexpr uint64_t kSimulate = uint64_t(1) << 2;
constexpr uint32_t kInfoInstalled = 1;
constexpr uint32_t kStatusRemove = 6;
constexpr uint32_t kStatusDownload = 8;
constexpr uint32_t kStatusWaitingForAuth = 31;
constexpr uint32_t kRoleRefreshCache = 13;
constexpr uint32_t kErrorNoNetwork = 2;
constexpr uint32_t kErrorPackageDownloadFailed = 10;
constexpr uint32_t kErrorDependencies = 13;
constexpr uint32_t kErrorCannotRemoveSystemPackage = 20;
constexpr uint32_t kErrorRepoNotAvailable = 37;
constexpr uint32_t kErrorNoMoreMirrors = 43;
constexpr uint32_t kErrorCannotFetchSources = 64;

constexpr const char* kPackageKit = "org.freedesktop.PackageKit";
constexpr const char* kPackageKitPath = "/org/freedesktop/PackageKit";
constexpr const char* kRuntime = "org.danphe.AppRuntime";
constexpr const char* kRuntimePath = "/AppRuntime";

// A runtime that stops answering must not hold a launch for the bus's
// default timeout.
constexpr std::chrono::seconds kRuntimeTimeout(5);
constexpr std::chrono::seconds kPackageKitTimeout(15);

#if defined(__x86_64__)
constexpr const char* kNativeArchitecture = "amd64";
#elif defined(__aarch64__)
constexpr const char* kNativeArchitecture = "arm64";
#else
constexpr const char* kNativeArchitecture = "";
#endif

// "name;version;arch;repository": a package of this system's architecture
// or of none. An unknown host architecture takes any.
bool isNative(const pk::Package& package)
{
    const std::string_view id = package.id;
    const size_t first = id.find(';');
    const size_t second = first == std::string_view::npos ? first : id.find(';', first + 1);
    if (!*kNativeArchitecture || second == std::string_view::npos)
        return true;
    const size_t third = id.find(';', second + 1);
    const std::string_view architecture = id.substr(second + 1, third == std::string_view::npos ? third : third - second - 1);
    return architecture == kNativeArchitecture || architecture == "all";
}

bool isInstalledInfo(const pk::Package& package)
{
    return (package.info & 0xffff) == kInfoInstalled;
}

bool isOffline(uint32_t errorCode)
{
    switch (errorCode) {
    case kErrorNoNetwork:
    case kErrorPackageDownloadFailed:
    case kErrorRepoNotAvailable:
    case kErrorNoMoreMirrors:
    case kErrorCannotFetchSources:
        return true;
    default:
        return false;
    }
}

// What a transaction that did not go through means for the task.
Task::Result failure(const pk::Transaction::Result& result)
{
    if (result.cancelled || result.errorCode == pk::Transaction::kErrorNotAuthorized)
        return {Task::Outcome::Cancelled, Task::Problem::None, {}, {}};
    return {Task::Outcome::Failed, isOffline(result.errorCode) ? Task::Problem::Offline : Task::Problem::Other,
            result.error, {}};
}

// A task made of PackageKit transactions run one after the other.
class TransactionTask : public Task
{
public:
    explicit TransactionTask(base::dbus::Connection* bus)
        : m_bus(bus)
    {
    }

    // PackageKit 1.3.1 aborts on a cancel while polkit asks for the
    // password; the prompt's own Cancel stops the task then.
    bool canCancel() const override
    {
        return m_transaction && m_transaction->status() != kStatusWaitingForAuth && m_transaction->canCancel();
    }

    void cancel() override
    {
        if (canCancel())
            m_transaction->cancel();
    }

protected:
    // Runs one method; `done` gets the packages it listed.
    void run(const std::string& method, base::dbus::Variant::Items arguments,
             std::function<void(const pk::Transaction::Result&, std::vector<pk::Package>)> done)
    {
        auto found = std::make_shared<std::vector<pk::Package>>();
        m_transaction = std::make_unique<pk::Transaction>(m_bus, true);
        m_transaction->onPackages = [found](const std::vector<pk::Package>& packages) {
            found->insert(found->end(), packages.begin(), packages.end());
        };
        m_transaction->onChanged = [this] { transactionChanged(*m_transaction); };
        m_transaction->onFinished = [this, found, done = std::move(done)](const pk::Transaction::Result& result) {
            const std::unique_ptr<pk::Transaction> finished = std::move(m_transaction);
            done(result, std::move(*found));
        };
        m_transaction->run(method, std::move(arguments));
    }

    virtual void transactionChanged(const pk::Transaction&) { changed(); }

    base::dbus::Connection* m_bus;
    std::unique_ptr<pk::Transaction> m_transaction;
};

// Get: the framework's installer, by the package's name.
class InstallTask : public Task
{
public:
    InstallTask(base::dbus::Connection* bus, std::string package)
        : m_installer(bus)
        , m_package(std::move(package))
    {
    }

    void start() override
    {
        m_subscription = m_installer.changed.connect([this] { update(); });
        m_installer.install(m_package);
    }

    // Only while downloading: looking the package up also covers the
    // password prompt, which must not be cancelled from here.
    bool canCancel() const override
    {
        return m_installer.state() == pk::Installer::State::Downloading && m_installer.canCancel();
    }

    void cancel() override
    {
        if (canCancel())
            m_installer.cancel();
    }

private:
    void update()
    {
        using State = pk::Installer::State;
        switch (m_installer.state()) {
        case State::Idle:
            finish({Outcome::Cancelled, Problem::None, {}, {}});
            break;
        case State::Looking:
            setProgress(Phase::Waiting, -1);
            break;
        case State::Downloading:
            setProgress(Phase::Downloading, m_installer.progress());
            break;
        case State::Installing:
            setProgress(Phase::Installing, m_installer.progress());
            break;
        case State::Installed:
            finish({Outcome::Done, Problem::None, {}, {}});
            break;
        case State::Unavailable:
            finish({Outcome::Failed, Problem::Unavailable, {}, {}});
            break;
        case State::Error:
            finish({Outcome::Failed, Problem::Other, m_installer.error(), {}});
            break;
        }
    }

    pk::Installer m_installer;
    std::string m_package;
    base::Subscription m_subscription;
};

// Update: the newest version the package lists have, installed by its id.
// Lists that do not know it yet are fetched once.
class UpdateTask : public TransactionTask
{
public:
    UpdateTask(base::dbus::Connection* bus, std::string package, std::string installedVersion)
        : TransactionTask(bus)
        , m_package(std::move(package))
        , m_installed(std::move(installedVersion))
    {
    }

    void start() override { resolve(false); }

private:
    void resolve(bool refreshed)
    {
        run("Resolve", {Variant(kFilterNone), Variant(std::vector<std::string>{m_package})},
            [this, refreshed](const pk::Transaction::Result& result, std::vector<pk::Package> packages) {
                if (!result.success) {
                    finish(failure(result));
                    return;
                }
                const pk::Package* newest = nullptr;
                for (const pk::Package& package : packages) {
                    if (!isNative(package) || isInstalledInfo(package) || package.name() != m_package)
                        continue;
                    if (!m_installed.empty() && !debversion::isNewer(package.version(), m_installed))
                        continue;
                    if (!newest || debversion::isNewer(package.version(), newest->version()))
                        newest = &package;
                }
                if (newest)
                    install(newest->id);
                else if (!refreshed)
                    refresh();
                else
                    finish({Outcome::Failed, Problem::Unavailable, {}, {}});
            });
    }

    void refresh()
    {
        run("RefreshCache", {Variant(false)}, [this](const pk::Transaction::Result& result, std::vector<pk::Package>) {
            if (result.success)
                resolve(true);
            else
                finish(failure(result));
        });
    }

    void install(const std::string& id)
    {
        m_installing = true;
        run("InstallPackages", {Variant(kOnlyTrusted), Variant(std::vector<std::string>{id})},
            [this](const pk::Transaction::Result& result, std::vector<pk::Package>) {
                if (result.success)
                    finish({Outcome::Done, Problem::None, {}, {}});
                else
                    finish(failure(result));
            });
    }

    // The status and percentage go back and forth between the steps, so the
    // phase only moves on, and each half of the progress counts its own step.
    void transactionChanged(const pk::Transaction& transaction) override
    {
        if (!m_installing) {
            changed();
            return;
        }
        Phase phase = this->phase();
        const bool downloading = transaction.status() == kStatusDownload;
        if (transaction.changesTheSystem())
            phase = Phase::Installing;
        else if (downloading && phase == Phase::Waiting)
            phase = Phase::Downloading;
        int progress = this->progress();
        const int percentage = transaction.percentage();
        if (percentage >= 0 && phase == Phase::Installing)
            progress = std::max(progress, 50 + percentage / 2);
        else if (percentage >= 0 && downloading && phase == Phase::Downloading)
            progress = std::max(progress, percentage / 2);
        setProgress(phase, progress);
    }

    std::string m_package;
    std::string m_installed;
    bool m_installing = false;
};

// Remove: the installed package alone. PackageKit's APT backend takes what
// depends on a package along whatever allow_deps says, so a simulation
// first finds out, and the removal only runs when nothing else would go.
class RemoveTask : public TransactionTask
{
public:
    RemoveTask(base::dbus::Connection* bus, std::string package)
        : TransactionTask(bus)
        , m_package(std::move(package))
    {
    }

    void start() override
    {
        run("Resolve", {Variant(kFilterInstalled), Variant(std::vector<std::string>{m_package})},
            [this](const pk::Transaction::Result& result, std::vector<pk::Package> packages) {
                if (!result.success) {
                    finish(failure(result));
                    return;
                }
                const auto installed = std::find_if(packages.begin(), packages.end(), [this](const pk::Package& p) {
                    return isNative(p) && p.name() == m_package;
                });
                if (installed == packages.end())
                    finish({Outcome::Done, Problem::None, {}, {}});
                else
                    simulate(installed->id);
            });
    }

private:
    void simulate(const std::string& id)
    {
        run("RemovePackages",
            {Variant(kSimulate), Variant(std::vector<std::string>{id}), Variant(false), Variant(false)},
            [this, id](const pk::Transaction::Result& result, std::vector<pk::Package> packages) {
                if (!result.success) {
                    finish(failure(result));
                    return;
                }
                std::vector<std::string> others;
                for (const pk::Package& package : packages) {
                    if (package.name() == m_package)
                        continue;
                    std::string shown = package.summary.empty() ? package.name() : package.summary;
                    if (std::find(others.begin(), others.end(), shown) == others.end())
                        others.push_back(std::move(shown));
                }
                if (!others.empty()) {
                    CF_INFO(kLog) << "Not removing" << m_package << "as other packages would go with it";
                    finish({Outcome::Failed, Problem::NeededByOthers, {}, std::move(others)});
                    return;
                }
                removeNow(id);
            });
    }

    void removeNow(const std::string& id)
    {
        m_removing = true;
        run("RemovePackages", {Variant(kNoFlags), Variant(std::vector<std::string>{id}), Variant(false), Variant(false)},
            [this](const pk::Transaction::Result& result, std::vector<pk::Package>) {
                if (result.success) {
                    finish({Outcome::Done, Problem::None, {}, {}});
                    return;
                }
                Result failed = failure(result);
                if (result.errorCode == kErrorDependencies || result.errorCode == kErrorCannotRemoveSystemPackage)
                    failed.problem = Problem::NeededByOthers;
                finish(std::move(failed));
            });
    }

    void transactionChanged(const pk::Transaction& transaction) override
    {
        if (!m_removing) {
            changed();
            return;
        }
        Phase phase = this->phase();
        if (transaction.status() == kStatusRemove || transaction.changesTheSystem())
            phase = Phase::Removing;
        int progress = this->progress();
        if (phase == Phase::Removing && transaction.percentage() >= 0)
            progress = std::max(progress, transaction.percentage());
        setProgress(phase, progress);
    }

    std::string m_package;
    bool m_removing = false;
};

class RefreshTask : public TransactionTask
{
public:
    RefreshTask(base::dbus::Connection* bus, bool interactive)
        : TransactionTask(bus)
        , m_interactive(interactive)
    {
    }

    void start() override
    {
        // A refresh nobody asked for runs in the background, and fails
        // rather than ask for a password.
        m_transaction = std::make_unique<pk::Transaction>(m_bus, m_interactive);
        m_transaction->onChanged = [this] { setProgress(Phase::Downloading, m_transaction->percentage()); };
        m_transaction->onFinished = [this](const pk::Transaction::Result& result) {
            const std::unique_ptr<pk::Transaction> finished = std::move(m_transaction);
            if (result.success)
                finish({Outcome::Done, Problem::None, {}, {}});
            else
                finish(failure(result));
        };
        m_transaction->run("RefreshCache", {Variant(false)});
    }

private:
    bool m_interactive;
};

} // namespace

std::string entryId(const std::string& desktopId)
{
    std::string id = desktopId;
    if (id.ends_with(".desktop"))
        id.resize(id.size() - 8);
    return id;
}

struct SystemBackend::Calls
{
    std::list<base::dbus::PendingCall> pending;
};

SystemBackend::SystemBackend(base::dbus::Connection* systemBus, base::dbus::Connection* sessionBus)
    : m_system(systemBus)
    , m_session(sessionBus)
    , m_calls(std::make_unique<Calls>())
{
}

SystemBackend::~SystemBackend() = default;

std::unique_ptr<Task> SystemBackend::install(const App& app)
{
    return std::make_unique<InstallTask>(m_system, app.package);
}

std::unique_ptr<Task> SystemBackend::update(const App& app, const std::string& installedVersion)
{
    return std::make_unique<UpdateTask>(m_system, app.package, installedVersion);
}

std::unique_ptr<Task> SystemBackend::remove(const App& app)
{
    return std::make_unique<RemoveTask>(m_system, app.package);
}

std::unique_ptr<Task> SystemBackend::refresh(bool interactive)
{
    return std::make_unique<RefreshTask>(m_system, interactive);
}

void SystemBackend::timeSinceRefresh(std::function<void(std::optional<std::chrono::seconds>)> done)
{
    base::dbus::Proxy packageKit(m_system, kPackageKit, kPackageKitPath, kPackageKit);
    packageKit.setTimeout(kPackageKitTimeout);
    m_calls->pending.push_back(packageKit.callAsync(
            "GetTimeSinceAction",
            [done = std::move(done)](const base::dbus::Reply& reply) {
                // PackageKit says UINT_MAX for never.
                const std::optional<uint32_t> seconds = reply.value<uint32_t>();
                if (seconds && *seconds != UINT32_MAX)
                    done(std::chrono::seconds(*seconds));
                else
                    done(std::nullopt);
            },
            kRoleRefreshCache));
}

void SystemBackend::findCatalogs(std::function<void(std::vector<CatalogSource> catalogs)> done)
{
    const std::vector<std::string> command = catalog::indexTargetCommand();
    auto process = std::make_unique<base::Process>();
    base::Process* started = process.get();
    started->onFinished = [this, started, done = std::move(done)](int exitCode, bool crashed) {
        if (crashed || exitCode != 0) {
            CF_WARNING(kLog) << "apt-get indextargets failed:" << started->standardError();
        }
        done(catalog::parseIndexTargets(started->standardOutput()));
        // Gone once the call that finished it is over.
        const auto it = std::find_if(m_processes.begin(), m_processes.end(),
                                     [started](const auto& process) { return process.get() == started; });
        if (it != m_processes.end()) {
            std::shared_ptr<base::Process> held(std::move(*it));
            m_processes.erase(it);
            base::EventLoop::current()->post([held] {});
        }
    };
    if (!started->start(command.front(), std::vector<std::string>(command.begin() + 1, command.end()))) {
        CF_WARNING(kLog) << "apt-get cannot be started";
        started->onFinished(1, false);
        return;
    }
    m_processes.push_back(std::move(process));
}

// Without the runtime, the entry's own command, as the launcher does then.
static bool startEntry(const std::string& id, const std::string& activationToken)
{
    for (const std::string& directory : base::ApplicationRegistry::desktopPaths()) {
        const std::string path = directory + "/" + id + ".desktop";
        const std::optional<std::string> contents = base::file::read(path);
        if (!contents)
            continue;
        const std::optional<base::DesktopEntry> entry = base::DesktopEntry::parse(id, path, *contents);
        if (!entry || entry->hidden)
            return false;
        const std::vector<std::string> command = entry->command();
        if (command.empty())
            return false;
        std::vector<std::string> environment;
        if (!activationToken.empty())
            environment.push_back("XDG_ACTIVATION_TOKEN=" + activationToken);
        return base::Process::startDetached(command.front(), std::vector<std::string>(command.begin() + 1, command.end()),
                                            entry->workingDirectory, environment)
                > 0;
    }
    return false;
}

void SystemBackend::launch(const std::string& desktopId, const std::string& activationToken,
                           std::function<void(bool started)> done)
{
    const std::string id = entryId(desktopId);
    if (!m_session) {
        done(startEntry(id, activationToken));
        return;
    }
    base::dbus::Proxy runtime(m_session, kRuntime, kRuntimePath, kRuntime);
    runtime.setTimeout(kRuntimeTimeout);
    m_calls->pending.push_back(runtime.callAsync(
            "launchApplication",
            [id, activationToken, done = std::move(done)](const base::dbus::Reply& reply) {
                if (reply.value<uint32_t>().value_or(0) != 0)
                    done(true);
                else
                    done(startEntry(id, activationToken));
            },
            id, std::vector<std::string>(), activationToken));
}

void SystemBackend::openWebsite(const std::string& address, const std::string& activationToken)
{
    if (address.starts_with("https://") || address.starts_with("http://"))
        base::mimeapps::openUri(address, activationToken);
}

} // namespace store
