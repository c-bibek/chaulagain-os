// Copyright 2026 Chaulagain OS
// Use of this source code is governed by a BSD-style license that can be
// found in the LICENSE file.

#include "shell/clipboard/clipboard_service.h"

#include <optional>

#include "base/logging.h"
#include "clipboard/selection.h"
#include "clipboard/stored_source.h"
#include "shell/clipboard/clipboard_monitor.h"

namespace danphe::shell {

namespace dbus = base::dbus;

static const base::LogCategory cfClipboard("danphe.shell.clipboard");

ClipboardService::ClipboardService(dbus::Connection *bus, clipboard::SelectionController &selection, uid_t user)
    : m_bus(bus)
    , m_selection(selection)
    , m_user(user)
{
}

ClipboardService::~ClipboardService()
{
    if (m_object && m_bus)
        m_bus->releaseName(kService);
}

bool ClipboardService::registerService()
{
    if (m_object)
        return true;
    if (!m_bus)
        return false;
    auto object = std::make_unique<dbus::Object>(m_bus, kPath, kInterface);
    object->addMethod("SetText", "s", "", [this](dbus::MethodCall &call) { handleSetText(call); },
                      dbus::ArgumentNames {{"text"}, {}});
    if (!object->publish() || !m_bus->requestName(kService, dbus::Connection::DoNotQueue)) {
        CF_WARNING(cfClipboard) << "Cannot own" << kService;
        return false;
    }
    m_object = std::move(object);
    return true;
}

void ClipboardService::handleSetText(dbus::MethodCall &call)
{
    std::string text;
    if (!call.read(text)) {
        call.replyError("org.freedesktop.DBus.Error.InvalidArgs", "SetText takes a string");
        return;
    }
    if (text.size() > kMaxTextSize) {
        call.replyError("org.freedesktop.DBus.Error.LimitsExceeded", "The text is over 1 MB");
        return;
    }
    // The bus tells who calls; the reply waits for it.
    dbus::Message ask = m_bus->newMethodCall("org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus",
                                             "GetConnectionUnixUser");
    ask.append(call.message().sender());
    m_calls.track([&](std::function<void()> finished) {
        return m_bus->callAsync(ask, [this, call, text = std::move(text), finished](const dbus::Reply &reply) mutable {
            const std::optional<uint32_t> user = reply.value<uint32_t>();
            if (!user || uid_t(*user) != m_user)
                call.replyError("org.freedesktop.DBus.Error.AccessDenied",
                                "Only the session's user may set the clipboard");
            else if (!setText(text))
                call.replyError("org.freedesktop.DBus.Error.Failed", "The clipboard cannot be set now");
            else
                call.reply();
            finished();
        });
    });
}

bool ClipboardService::setText(const std::string &text)
{
    auto source = std::make_shared<clipboard::StoredSource>();
    for (const std::string &type : ClipboardMonitor::textTypes()) {
        source->offer(type);
        source->payloads[type] = text;
    }
    // Kept here, so danphe-services need not take it over.
    source->offer(ClipboardMonitor::kServicesType);
    source->payloads[ClipboardMonitor::kServicesType] = "1";
    return m_selection.setSource(source);
}

} // namespace danphe::shell
