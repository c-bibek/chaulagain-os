// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

#pragma once

#include "sharestate.h"

#include <functional>
#include <memory>
#include <string>
#include <vector>

namespace share {

// The background service that talks to the phones (org.danphe.Share1), or a stand-in for tests.
class ShareService
{
public:
    virtual ~ShareService() = default;

    // The latest state; empty until the service first answers.
    virtual const State& state() const = 0;
    // Whether the service answered at all.
    virtual bool isAvailable() const = 0;

    virtual void setMode(const std::string& mode) = 0;
    virtual void showForTenMinutes() = 0;
    virtual void setDeviceName(const std::string& name) = 0;
    virtual void setSaveFolder(const std::string& folder) = 0;
    virtual void setOpenLinks(bool on) = 0;
    virtual void setCopyText(bool on) = 0;
    virtual void accept(const std::string& id) = 0;
    virtual void decline(const std::string& id) = 0;
    virtual void cancel(const std::string& id) = 0;
    virtual void open(const std::string& id) = 0;
    virtual void showInFolder(const std::string& id) = 0;
    virtual void copyText(const std::string& id) = 0;
    // "in", "out" or "all".
    virtual void clearHistory(const std::string& direction) = 0;
    virtual void startDiscovery() = 0;
    virtual void stopDiscovery() = 0;
    virtual void sendFiles(const std::string& device, const std::vector<std::string>& paths) = 0;
    // The QR page: started (or kept going), stopped, files offered on it.
    virtual void startWebShare() = 0;
    virtual void stopWebShare() = 0;
    virtual void offerFiles(const std::vector<std::string>& paths) = 0;
    virtual void removeOffered(const std::string& id) = 0;

    // The state changed, or the service came or went.
    std::function<void()> onChanged;
};

// The real service on the session bus, started on demand.
std::unique_ptr<ShareService> systemShareService();

} // namespace share
