// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

#pragma once

#include "base/dbus.h"
#include "base/signal.h"

#include <functional>

namespace camera {

// The system's camera and microphone switches, which Control Center turns.
class PrivacySwitches
{
public:
    virtual ~PrivacySwitches() = default;

    // On until the system says otherwise.
    virtual bool cameraEnabled() const = 0;
    virtual bool microphoneEnabled() const = 0;
    // Asks the system to turn the camera on, which asks for the user's password; done(true) once
    // it is on.
    virtual void turnOnCamera(std::function<void(bool on)> done) = 0;
    // Turns the microphone on, which asks for the password unless the system still remembers it
    // from turning the camera on a moment ago, or off, which asks nothing; done(true) once it is so.
    virtual void setMicrophoneEnabled(bool on, std::function<void(bool done)> done) = 0;

    // A switch changed.
    danphe::base::Signal<> changed;
};

// The switches of the privacy service, org.danphe.Privacy on the system bus.
class SystemPrivacySwitches : public PrivacySwitches
{
public:
    SystemPrivacySwitches();

    bool cameraEnabled() const override { return m_camera; }
    bool microphoneEnabled() const override { return m_microphone; }
    void turnOnCamera(std::function<void(bool on)> done) override;
    void setMicrophoneEnabled(bool on, std::function<void(bool done)> done) override;

private:
    void read();
    void set(bool* value, bool on);

    danphe::base::dbus::Proxy m_service;
    danphe::base::dbus::Match m_cameraChanged;
    danphe::base::dbus::Match m_microphoneChanged;
    danphe::base::dbus::PendingCall m_readCamera;
    danphe::base::dbus::PendingCall m_readMicrophone;
    danphe::base::dbus::PendingCall m_turnOn;
    danphe::base::dbus::PendingCall m_setMicrophone;
    bool m_camera = true;
    bool m_microphone = true;
};

} // namespace camera
