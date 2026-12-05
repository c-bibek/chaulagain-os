// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

// The system's side of the Applications folder's packages: dpkg tells which
// package installed what and what Danphe ships, PackageKit removes and
// installs, asking for an administrator's password, and AppRuntime knows
// what is open. Each call blocks, on a loop of its own, as the operations'
// threads run them.

#include <algorithm>
#include <chrono>
#include <optional>

#include "base/dbus.h"
#include "base/event_loop.h"
#include "base/logging.h"
#include "base/process.h"
#include "base/signal.h"
#include "base/strings.h"
#include "base/timer.h"
#include "danphe/packagekit/installer.h"
#include "danphe/packagekit/transaction.h"
#include "packaged_applications_p.h"
#include "path_utils_p.h"

namespace danphe::files::internal::packaged_applications {

namespace pk = danphe::packagekit;
using base::dbus::Variant;
using namespace std::chrono_literals;

static const base::LogCategory kLog("danphe.files.applications");

namespace {

// PackageKit's enumerations, as libpackagekit-glib2 1.3 numbers them. Its
// bitfields hold 1 << the enumeration's value.
constexpr uint64_t kFilterInstalled = uint64_t(1) << 2;
constexpr uint64_t kNoFlags = 0;
constexpr uint64_t kSimulate = uint64_t(1) << 2;
constexpr uint32_t kInfoInstalled = 1;
constexpr uint32_t kStatusWaitingForAuth = 31;
constexpr uint32_t kErrorDependencies = 13;
constexpr uint32_t kErrorCannotRemoveSystemPackage = 20;

// The package Danphe is installed by; what it depends on or recommends comes
// with Danphe.
constexpr char kDesktopPackage[] = "danphe-desktop";
constexpr char kRuntime[] = "org.danphe.AppRuntime";
constexpr char kRuntimePath[] = "/AppRuntime";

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
    const std::string_view architecture =
            id.substr(second + 1, third == std::string_view::npos ? third : third - second - 1);
    return architecture == kNativeArchitecture || architecture == "all";
}

bool isCancelled(const OperationContext& ctx)
{
    return ctx.canceled.load() || (ctx.cancelFlag && ctx.cancelFlag->load());
}

// What dpkg-query printed; nothing when it failed, as for a package it does
// not know.
std::optional<std::string> dpkgQuery(const std::vector<std::string>& arguments)
{
    base::EventLoop loop;
    base::Process process(&loop);
    int exitCode = -1;
    process.onFinished = [&exitCode](int code, bool crashed) { exitCode = crashed ? -1 : code; };
    if (!process.start("dpkg-query", arguments))
        return std::nullopt;
    if (!process.waitForFinished(30s)) {
        process.kill();
        return std::nullopt;
    }
    if (exitCode != 0)
        return std::nullopt;
    return process.standardOutput();
}

class SystemBackend : public Backend
{
public:
    std::string owner(const std::string& path) override
    {
        // dpkg knows the entry by the path it installed it at, which a
        // link in an entry directory is not.
        for (const std::string& candidate : {path, canonicalPath(path)}) {
            if (candidate.empty())
                continue;
            if (const std::optional<std::string> output = dpkgQuery({"-S", candidate})) {
                std::string package = ownerFromSearch(*output, candidate);
                if (!package.empty())
                    return package;
            }
        }
        return {};
    }

    bool isBuiltIn(const std::string& package) override
    {
        // Removing it would take Danphe with it.
        if (package == kDesktopPackage)
            return true;
        if (const auto own = dpkgQuery({"-W", "-f=${Essential}\\n${Priority}\\n", package})) {
            const std::vector<std::string_view> fields = base::strings::splitViews(*own, '\n');
            if (fields.size() >= 2
                && (fields[0] == "yes" || fields[1] == "required" || fields[1] == "important"))
                return true;
        }
        const auto shipped =
                dpkgQuery({"-W", "-f=${Depends}\\n${Pre-Depends}\\n${Recommends}\\n", kDesktopPackage});
        // Without Danphe's own list, nothing counts as removable.
        if (!shipped)
            return true;
        const std::vector<std::string> names = packageNames(*shipped);
        return std::find(names.begin(), names.end(), package) != names.end();
    }

    bool isRunning(const std::string& id) override
    {
        // Without the session's runtime nothing is known to be open, and
        // nothing stops the removal.
        base::EventLoop loop;
        const std::unique_ptr<base::dbus::Connection> bus =
                base::dbus::Connection::open(base::dbus::Connection::Bus::Session, &loop);
        if (!bus)
            return false;
        base::dbus::Message message = bus->newMethodCall(kRuntime, kRuntimePath, kRuntime, "isRunning");
        message.append(id);
        return bus->call(message, 5s).value<bool>().value_or(false);
    }

    PackageDetails details(const std::string& package) override
    {
        PackageDetails details;
        const auto output = dpkgQuery({"-W", "-f=${Version}\\t${Installed-Size}\\n", package});
        if (!output)
            return details;
        const std::string_view line = base::strings::splitViews(*output, '\n').front();
        const std::vector<std::string_view> fields = base::strings::splitViews(line, '\t');
        details.version = std::string(base::strings::trimmed(fields.front()));
        if (fields.size() > 1)
            details.installedSize = base::strings::toNumber<uint64_t>(fields[1]).value_or(0);
        return details;
    }

    // As the App Store removes one: PackageKit's APT backend takes what
    // depends on a package along whatever allow_deps says, so a simulation
    // finds that out first, and the removal only runs when nothing else
    // would go.
    Outcome remove(const std::string& package, OperationContext& ctx) override
    {
        base::EventLoop loop;
        const std::unique_ptr<base::dbus::Connection> bus =
                base::dbus::Connection::open(base::dbus::Connection::Bus::System, &loop);
        if (!bus)
            return Outcome::Failed;

        std::vector<pk::Package> found;
        pk::Transaction::Result result =
                run(loop, bus.get(), ctx, "Resolve", {Variant(kFilterInstalled), Variant(std::vector{package})}, &found);
        if (!result.success)
            return failure(result);
        const auto installed = std::find_if(found.begin(), found.end(), [&package](const pk::Package& p) {
            return isNative(p) && p.name() == package && (p.info & 0xffff) == kInfoInstalled;
        });
        if (installed == found.end())
            return Outcome::Failed;
        const std::string id = installed->id;

        std::vector<pk::Package> going;
        result = run(loop, bus.get(), ctx, "RemovePackages",
                     {Variant(kSimulate), Variant(std::vector{id}), Variant(false), Variant(false)}, &going);
        if (!result.success)
            return failure(result);
        if (std::any_of(going.begin(), going.end(), [&package](const pk::Package& p) { return p.name() != package; })) {
            CF_INFO(kLog) << "Not removing" << package << "as other packages would go with it";
            return Outcome::NeededByOthers;
        }

        if (isCancelled(ctx))
            return Outcome::Cancelled;
        result = run(loop, bus.get(), ctx, "RemovePackages",
                     {Variant(kNoFlags), Variant(std::vector{id}), Variant(false), Variant(false)}, nullptr);
        if (result.success)
            return Outcome::Done;
        if (result.errorCode == kErrorDependencies || result.errorCode == kErrorCannotRemoveSystemPackage)
            return Outcome::NeededByOthers;
        return failure(result);
    }

    // As the App Store installs one: from a trusted source only, the
    // package lists fetched once when they do not know it.
    Outcome install(const std::string& package, OperationContext& ctx) override
    {
        base::EventLoop loop;
        const std::unique_ptr<base::dbus::Connection> bus =
                base::dbus::Connection::open(base::dbus::Connection::Bus::System, &loop);
        if (!bus)
            return Outcome::Failed;

        using State = pk::Installer::State;
        pk::Installer installer(bus.get());
        bool started = false;
        std::optional<Outcome> outcome;
        const base::Subscription changed = installer.changed.connect([&] {
            switch (installer.state()) {
            case State::Installed:
                outcome = Outcome::Done;
                break;
            // As the user turning the password down leaves it.
            case State::Idle:
                if (started)
                    outcome = Outcome::Cancelled;
                break;
            case State::Unavailable:
            case State::Error:
                CF_WARNING(kLog) << "Cannot install" << package << installer.error();
                outcome = Outcome::Failed;
                break;
            default:
                break;
            }
            if (outcome)
                loop.quit();
        });

        // Only the download can be stopped from here: looking the package up
        // covers the password prompt, and PackageKit does not take a cancel
        // while it is open.
        base::Timer poll(&loop);
        poll.onTimeout = [&] {
            if (isCancelled(ctx) && installer.state() == State::Downloading && installer.canCancel())
                installer.cancel();
        };
        poll.start(200ms);

        started = true;
        installer.install(package);
        if (!outcome)
            loop.run();
        return outcome.value_or(Outcome::Failed);
    }

private:
    static Outcome failure(const pk::Transaction::Result& result)
    {
        if (result.cancelled || result.errorCode == pk::Transaction::kErrorNotAuthorized)
            return Outcome::Cancelled;
        CF_WARNING(kLog) << "PackageKit:" << result.error;
        return Outcome::Failed;
    }

    // Runs one method of a transaction to its end, collecting the packages
    // it lists. A cancelled operation stops it, but not while PackageKit
    // waits for the password or has started changing the system.
    static pk::Transaction::Result run(base::EventLoop& loop, base::dbus::Connection* bus, OperationContext& ctx,
                                       const std::string& method, base::dbus::Variant::Items arguments,
                                       std::vector<pk::Package>* packages)
    {
        pk::Transaction transaction(bus, true);
        std::optional<pk::Transaction::Result> result;
        transaction.onPackages = [packages](const std::vector<pk::Package>& listed) {
            if (packages)
                packages->insert(packages->end(), listed.begin(), listed.end());
        };
        transaction.onFinished = [&result, &loop](const pk::Transaction::Result& finished) {
            result = finished;
            loop.quit();
        };

        base::Timer poll(&loop);
        poll.onTimeout = [&] {
            if (isCancelled(ctx) && transaction.canCancel() && transaction.status() != kStatusWaitingForAuth
                && !transaction.changesTheSystem())
                transaction.cancel();
        };
        poll.start(200ms);

        transaction.run(method, std::move(arguments));
        if (!result)
            loop.run();
        return result.value_or(pk::Transaction::Result{});
    }
};

} // namespace

std::unique_ptr<Backend> systemBackend()
{
    return std::make_unique<SystemBackend>();
}

} // namespace danphe::files::internal::packaged_applications
