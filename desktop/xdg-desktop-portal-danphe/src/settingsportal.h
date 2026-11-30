#pragma once

#include "base/dbus.h"

#include <cstdint>
#include <string>

class SettingsPortal
{
public:
    // `servicesConfig` is danphe-services' settings file, read once for
    // the dark mode until the live value arrives.
    SettingsPortal(danphe::base::dbus::Connection *bus, const std::string &servicesConfig);

    bool publish();

    uint32_t version() const { return 1; }

private:
    void readAll(danphe::base::dbus::MethodCall &call) const;
    void read(danphe::base::dbus::MethodCall &call) const;
    void setDarkMode(bool darkMode);
    void refreshAppearance();

    danphe::base::dbus::Connection *m_bus;
    danphe::base::dbus::Object m_object;
    danphe::base::dbus::Proxy m_appearance;
    danphe::base::dbus::Match m_darkModeChanged;
    danphe::base::dbus::NameWatch m_appearanceOwner;
    danphe::base::dbus::PendingCall m_refresh;
    uint32_t m_colorScheme = 2;
};
