// Copyright 2026 Chaulagain OS
// Use of this source code is governed by a BSD-style license that can be
// found in the LICENSE file.

#include "shell/controlcenter/share_client.h"

#include <algorithm>
#include <cmath>
#include <vector>

#include "base/json.h"
#include "base/logging.h"

namespace danphe::shell {

namespace dbus = base::dbus;
namespace json = base::json;

static const base::LogCategory cfShare("danphe.shell.controlcenter");

// Past the turn of the minute, so the minutes shown have changed.
static constexpr std::chrono::milliseconds kTickMargin {50};

ShareClient::ShareClient(dbus::Connection *bus)
    : m_proxy(bus, kService, kPath, kInterface)
{
    m_tick.setSingleShot(true);
    m_tick.onTimeout = [this] {
        scheduleTick();
        changed();
    };
    if (!bus)
        return;
    m_stateChanged = m_proxy.onSignal("StateChanged", [this](const dbus::Message &) { read(); });
    m_owner = bus->watchName(kService, [this](const std::string &owner) { ownerChanged(owner); });
    const dbus::Proxy daemon(bus, "org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus");
    m_activatable = daemon.callAsync("ListActivatableNames", [this](const dbus::Reply &reply) {
        const std::vector<std::string> names = reply.value<std::vector<std::string>>().value_or(
                std::vector<std::string>());
        m_installed = std::find(names.begin(), names.end(), kService) != names.end();
        // Reading starts it.
        if (m_installed && !m_running && !m_read)
            read();
        changed();
    });
}

ShareClient::~ShareClient() = default;

// Starts the service when it is installed but not running.
template <typename... Args>
void ShareClient::call(const std::string &method, const Args &...args)
{
    if (!m_running && !m_installed)
        return;
    m_calls.track([&](std::function<void()> finished) {
        return m_proxy.callAsync(
                method,
                [method, finished](const dbus::Reply &reply) {
                    if (reply.isError())
                        CF_WARNING(cfShare) << "Danphe Share" << method << "failed:" << reply.error().message;
                    finished();
                },
                args...);
    });
}

ShareStatus ShareClient::status() const
{
    ShareStatus status = m_status;
    status.available = m_running ? m_read && !m_failed : m_installed && !m_failed;
    if (status.secondsLeft > 0) {
        const std::chrono::milliseconds left = timeLeft();
        // Rounded up, as the minutes shown are.
        status.secondsLeft = uint64_t((left.count() + 999) / 1000);
        // Hidden once the ten minutes are over; the service says so soon.
        if (left.count() <= 0)
            status.visible = false;
    }
    return status;
}

void ShareClient::setMode(const std::string &mode)
{
    call("SetMode", mode);
}

void ShareClient::showForTenMinutes()
{
    call("ShowForTenMinutes");
}

void ShareClient::startDiscovery()
{
    call("StartDiscovery");
}

void ShareClient::stopDiscovery()
{
    if (m_running)
        call("StopDiscovery");
}

void ShareClient::ownerChanged(const std::string &owner)
{
    if (!owner.empty()) {
        m_running = true;
        read();
        return;
    }
    if (!m_running)
        return;
    m_running = false;
    m_state.reset();
    m_status = {};
    m_read = false;
    m_failed = false;
    m_tick.stop();
    changed();
}

void ShareClient::read()
{
    m_state = m_proxy.callAsync("GetState", [this](const dbus::Reply &reply) {
        const std::optional<std::string> text = reply.value<std::string>();
        std::optional<ShareStatus> status = text ? parseState(*text) : std::nullopt;
        if (status) {
            m_status = std::move(*status);
            m_readAt = std::chrono::steady_clock::now();
            m_read = true;
            m_failed = false;
        } else {
            if (reply.isError())
                CF_WARNING(cfShare) << "Danphe Share's state cannot be read:" << reply.error().message;
            else
                CF_WARNING(cfShare) << "Danphe Share's state is not the JSON expected";
            m_status = {};
            m_failed = true;
        }
        scheduleTick();
        changed();
    });
}

std::chrono::milliseconds ShareClient::timeLeft() const
{
    const auto elapsed = std::chrono::duration_cast<std::chrono::milliseconds>(std::chrono::steady_clock::now()
                                                                               - m_readAt);
    const std::chrono::milliseconds total = std::chrono::seconds(m_status.secondsLeft);
    return std::max(std::chrono::milliseconds(0), total - elapsed);
}

void ShareClient::scheduleTick()
{
    const std::chrono::milliseconds left = m_status.visible && m_status.secondsLeft > 0
                                                   ? timeLeft()
                                                   : std::chrono::milliseconds(0);
    if (left.count() <= 0) {
        m_tick.stop();
        return;
    }
    // To the next whole minute left, or to the end.
    const std::chrono::milliseconds next((left.count() - 1) % 60000 + 1);
    m_tick.start(next + kTickMargin);
}

std::optional<ShareStatus> ShareClient::parseState(std::string_view text)
{
    const std::optional<json::Value> state = json::Value::parse(text);
    if (!state || !state->isObject())
        return std::nullopt;

    ShareStatus status;
    status.visible = (*state)["visible"].toBool();
    status.mode = (*state)["mode"].toString();
    const int64_t until = (*state)["visibleUntil"].toInt();
    const int64_t now = (*state)["now"].toInt();
    if (status.visible && until > 0 && until > now)
        status.secondsLeft = uint64_t(until - now);

    for (const json::Value &device : (*state)["devices"].toArray()) {
        if (device.isObject())
            status.devices.push_back(
                    {device["id"].toString(), device["name"].toString(), device["kind"].toString("unknown")});
    }

    // Newest first: one asking for the user goes before any other.
    const json::Value *chosen = nullptr;
    for (const json::Value &transfer : (*state)["transfers"].toArray()) {
        const std::string phase = transfer["state"].toString();
        if (phase == "asking") {
            chosen = &transfer;
            break;
        }
        if (!chosen && (phase == "waiting" || phase == "transferring"))
            chosen = &transfer;
    }
    if (chosen) {
        const json::Value &transfer = *chosen;
        const std::string phase = transfer["state"].toString();
        status.peer = transfer["peer"].toString();
        if (phase == "asking") {
            status.activity = ShareStatus::Activity::Asking;
        } else if (phase == "waiting") {
            status.activity = ShareStatus::Activity::Waiting;
        } else {
            status.activity = transfer["direction"].toString() == "in" ? ShareStatus::Activity::Receiving
                                                                        : ShareStatus::Activity::Sending;
            const double total = transfer["totalBytes"].toDouble();
            const double done = transfer["doneBytes"].toDouble();
            if (total > 0)
                status.percent = int(std::clamp(std::lround(done / total * 100), 0L, 100L));
        }
    }
    return status;
}

} // namespace danphe::shell
