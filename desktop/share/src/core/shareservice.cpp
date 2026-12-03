// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

#include "shareservice.h"

#include "base/dbus.h"

#include <cstdio>

namespace share {

namespace dbus = danphe::base::dbus;

namespace {

constexpr const char* kService = "org.danphe.Share";
constexpr const char* kPath = "/org/danphe/Share";
constexpr const char* kInterface = "org.danphe.Share1";

class DbusShareService : public ShareService
{
public:
    DbusShareService()
        : m_proxy(dbus::Connection::session(), kService, kPath, kInterface)
    {
        m_changed = m_proxy.onSignal("StateChanged", [this](const dbus::Message&) { refresh(); });
        if (dbus::Connection* bus = m_proxy.connection()) {
            // Started, restarted after a new name, or gone.
            m_owner = bus->watchName(kService, [this](const std::string& owner) {
                if (owner.empty()) {
                    m_available = false;
                    if (onChanged)
                        onChanged();
                } else {
                    refresh();
                }
            });
        }
        // Starts the service if it isn't running yet.
        refresh();
    }

    const State& state() const override { return m_state; }
    bool isAvailable() const override { return m_available; }

    void setMode(const std::string& mode) override { call("SetMode", mode); }
    void showForTenMinutes() override { call("ShowForTenMinutes"); }
    void setDeviceName(const std::string& name) override { call("SetDeviceName", name); }
    void setSaveFolder(const std::string& folder) override { call("SetSaveFolder", folder); }
    void setOpenLinks(bool on) override { call("SetOpenLinks", on); }
    void setCopyText(bool on) override { call("SetCopyText", on); }
    void accept(const std::string& id) override { call("Accept", id); }
    void decline(const std::string& id) override { call("Decline", id); }
    void cancel(const std::string& id) override { call("Cancel", id); }
    void open(const std::string& id) override { call("Open", id); }
    void showInFolder(const std::string& id) override { call("ShowInFolder", id); }
    void copyText(const std::string& id) override { call("CopyText", id); }
    void clearHistory(const std::string& direction) override { call("ClearHistory", direction); }
    void startDiscovery() override { call("StartDiscovery"); }
    void stopDiscovery() override { call("StopDiscovery"); }
    void sendFiles(const std::string& device, const std::vector<std::string>& paths) override
    {
        call("SendFiles", device, paths);
    }
    void startWebShare() override { call("StartWebShare"); }
    void stopWebShare() override { call("StopWebShare"); }
    void offerFiles(const std::vector<std::string>& paths) override { call("OfferFiles", paths); }
    void removeOffered(const std::string& id) override { call("RemoveOffered", id); }

private:
    template<typename... Args>
    void call(const std::string& method, const Args&... args)
    {
        m_calls.push_back(m_proxy.callAsync(
                method,
                [method](const dbus::Reply& reply) {
                    if (reply.isError())
                        std::fprintf(stderr, "danphe-share: %s failed: %s\n", method.c_str(),
                                     reply.error().message.c_str());
                },
                args...));
        // Answered calls only hold an empty slot.
        if (m_calls.size() > 64)
            m_calls.erase(m_calls.begin(), m_calls.begin() + 32);
    }

    void refresh()
    {
        m_refresh = m_proxy.callAsync("GetState", [this](const dbus::Reply& reply) {
            const std::optional<std::string> text = reply.value<std::string>();
            std::optional<State> parsed = text ? parseState(*text) : std::nullopt;
            m_available = parsed.has_value();
            if (parsed)
                m_state = std::move(*parsed);
            if (onChanged)
                onChanged();
        });
    }

    dbus::Proxy m_proxy;
    dbus::Match m_changed;
    dbus::NameWatch m_owner;
    dbus::PendingCall m_refresh;
    std::vector<dbus::PendingCall> m_calls;
    State m_state;
    bool m_available = false;
};

} // namespace

std::unique_ptr<ShareService> systemShareService()
{
    return std::make_unique<DbusShareService>();
}

} // namespace share
