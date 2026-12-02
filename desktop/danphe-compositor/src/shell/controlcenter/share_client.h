// Copyright 2026 Chaulagain OS
// Use of this source code is governed by a BSD-style license that can be
// found in the LICENSE file.

#ifndef DANPHE_SHELL_CONTROLCENTER_SHARE_CLIENT_H_
#define DANPHE_SHELL_CONTROLCENTER_SHARE_CLIENT_H_

#include <chrono>
#include <optional>
#include <string>
#include <string_view>

#include "base/dbus.h"
#include "base/signal.h"
#include "base/timer.h"
#include "shell/common/pending_calls.h"
#include "shell/controlcenter/control_center_services.h"

namespace danphe::shell {

// Danphe Share's background service, org.danphe.Share, for the Control
// Center. Its state is read while it runs, and once at the start when it is
// installed but not running, which starts it. It is not started again when it
// quits, until a change asks for it.
class ShareClient
{
public:
    static constexpr const char *kService = "org.danphe.Share";
    static constexpr const char *kPath = "/org/danphe/Share";
    static constexpr const char *kInterface = "org.danphe.Share1";

    // Never available without a bus.
    explicit ShareClient(base::dbus::Connection *bus);
    ~ShareClient();

    ShareClient(const ShareClient &) = delete;
    ShareClient &operator=(const ShareClient &) = delete;

    // The ten minutes count down from the last read.
    ShareStatus status() const;

    void setMode(const std::string &mode);
    void showForTenMinutes();
    void startDiscovery();
    // Only when running: it would start the service to stop nothing.
    void stopDiscovery();

    // Also when the minutes left change.
    base::Signal<> changed;

    // GetState's JSON, without `available`; nothing when it is not an object.
    static std::optional<ShareStatus> parseState(std::string_view json);

private:
    void ownerChanged(const std::string &owner);
    void read();
    template <typename... Args>
    void call(const std::string &method, const Args &...args);
    std::chrono::milliseconds timeLeft() const;
    void scheduleTick();

    base::dbus::Proxy m_proxy;
    base::dbus::Match m_stateChanged;
    base::dbus::NameWatch m_owner;
    base::dbus::PendingCall m_activatable;
    base::dbus::PendingCall m_state;
    PendingCalls m_calls;
    ShareStatus m_status;
    std::chrono::steady_clock::time_point m_readAt;
    base::Timer m_tick;
    bool m_running = false;
    bool m_installed = false;
    bool m_read = false;
    bool m_failed = false;
};

} // namespace danphe::shell

#endif // DANPHE_SHELL_CONTROLCENTER_SHARE_CLIENT_H_
