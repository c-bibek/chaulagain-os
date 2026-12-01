// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

#pragma once

#include <memory>
#include <string>
#include <vector>

#include "backend.h"

namespace danphe::base {
class Process;
}

namespace danphe::base::dbus {
class Connection;
}

namespace store {

// The store's backend on this system: packages through PackageKit on the
// system bus (which asks for the user's password itself, through polkit),
// apps started through the session's org.danphe.AppRuntime as the dock
// starts them, and the catalogs found through apt-get indextargets.
class SystemBackend : public Backend
{
public:
    SystemBackend(danphe::base::dbus::Connection* systemBus, danphe::base::dbus::Connection* sessionBus);
    ~SystemBackend() override;

    std::unique_ptr<Task> install(const App& app) override;
    std::unique_ptr<Task> update(const App& app, const std::string& installedVersion) override;
    std::unique_ptr<Task> remove(const App& app) override;
    std::unique_ptr<Task> refresh(bool interactive) override;
    void timeSinceRefresh(std::function<void(std::optional<std::chrono::seconds>)> done) override;
    void findCatalogs(std::function<void(std::vector<CatalogSource> catalogs)> done) override;
    void launch(const std::string& desktopId, const std::string& activationToken,
                std::function<void(bool started)> done) override;
    void openWebsite(const std::string& address, const std::string& activationToken) override;

private:
    struct Calls;

    danphe::base::dbus::Connection* m_system;
    danphe::base::dbus::Connection* m_session;
    std::unique_ptr<Calls> m_calls;
    std::vector<std::unique_ptr<danphe::base::Process>> m_processes;
};

// "danphe-calculator.desktop" as the session's registry names it:
// "danphe-calculator".
std::string entryId(const std::string& desktopId);

} // namespace store
