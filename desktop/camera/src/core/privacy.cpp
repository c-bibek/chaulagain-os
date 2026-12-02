// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

#include "privacy.h"

#include <chrono>
#include <utility>

namespace camera {

namespace dbus = danphe::base::dbus;

static constexpr char kService[] = "org.danphe.Privacy";
static constexpr char kPath[] = "/org/danphe/Privacy";

SystemPrivacySwitches::SystemPrivacySwitches()
    : m_service(dbus::Connection::system(), kService, kPath, kService)
{
    if (!m_service.isValid())
        return;
    // Long enough for the user to type a password.
    m_service.setTimeout(std::chrono::minutes(5));
    m_cameraChanged = m_service.onSignal("cameraEnabledChanged", [this](const dbus::Message& message) {
        if (const std::optional<bool> on = message.argument<bool>())
            set(&m_camera, *on);
    });
    m_microphoneChanged = m_service.onSignal("microphoneEnabledChanged", [this](const dbus::Message& message) {
        if (const std::optional<bool> on = message.argument<bool>())
            set(&m_microphone, *on);
    });
    read();
}

void SystemPrivacySwitches::read()
{
    const auto valueOf = [](const dbus::Reply& reply) -> std::optional<bool> {
        const std::optional<dbus::Variant> value = reply.value<dbus::Variant>();
        return value ? value->get<bool>() : std::nullopt;
    };
    m_readCamera = m_service.getPropertyAsync("cameraEnabled", [this, valueOf](const dbus::Reply& reply) {
        if (const std::optional<bool> on = valueOf(reply))
            set(&m_camera, *on);
    });
    m_readMicrophone = m_service.getPropertyAsync("microphoneEnabled", [this, valueOf](const dbus::Reply& reply) {
        if (const std::optional<bool> on = valueOf(reply))
            set(&m_microphone, *on);
    });
}

void SystemPrivacySwitches::set(bool* value, bool on)
{
    if (*value == on)
        return;
    *value = on;
    changed.emit();
}

void SystemPrivacySwitches::turnOnCamera(std::function<void(bool on)> done)
{
    if (!m_service.isValid()) {
        if (done)
            done(false);
        return;
    }
    dbus::Proxy service = m_service;
    service.setInteractiveAuthorizationAllowed(true);
    m_turnOn = service.callAsync(
            "setCameraEnabled",
            [this, done = std::move(done)](const dbus::Reply& reply) {
                if (!reply.isError())
                    set(&m_camera, true);
                if (done)
                    done(!reply.isError());
            },
            true);
}

void SystemPrivacySwitches::setMicrophoneEnabled(bool on, std::function<void(bool done)> done)
{
    if (!m_service.isValid()) {
        if (done)
            done(false);
        return;
    }
    dbus::Proxy service = m_service;
    service.setInteractiveAuthorizationAllowed(on);
    m_setMicrophone = service.callAsync(
            "setMicrophoneEnabled",
            [this, on, done = std::move(done)](const dbus::Reply& reply) {
                if (!reply.isError())
                    set(&m_microphone, on);
                if (done)
                    done(!reply.isError());
            },
            on);
}

} // namespace camera
