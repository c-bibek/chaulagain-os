// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! NetworkManager's names and numbers, as nm-dbus-interface.h and
//! nm-setting.h have them, and the kinds the lists show.

use std::collections::BTreeMap;

use crate::variant::VariantMap;

/// A profile as GetSettings sends it: a{sa{sv}}, by setting name.
pub type Settings = BTreeMap<String, VariantMap>;

pub const SERVICE: &str = "org.freedesktop.NetworkManager";
pub const ROOT_PATH: &str = "/org/freedesktop";
pub const MANAGER_PATH: &str = "/org/freedesktop/NetworkManager";
pub const SETTINGS_PATH: &str = "/org/freedesktop/NetworkManager/Settings";

pub const MANAGER_INTERFACE: &str = "org.freedesktop.NetworkManager";
pub const SETTINGS_INTERFACE: &str = "org.freedesktop.NetworkManager.Settings";
pub const CONNECTION_INTERFACE: &str = "org.freedesktop.NetworkManager.Settings.Connection";
pub const ACTIVE_INTERFACE: &str = "org.freedesktop.NetworkManager.Connection.Active";
pub const VPN_CONNECTION_INTERFACE: &str = "org.freedesktop.NetworkManager.VPN.Connection";
pub const DEVICE_INTERFACE: &str = "org.freedesktop.NetworkManager.Device";
pub const WIRELESS_INTERFACE: &str = "org.freedesktop.NetworkManager.Device.Wireless";
pub const STATISTICS_INTERFACE: &str = "org.freedesktop.NetworkManager.Device.Statistics";
pub const ACCESS_POINT_INTERFACE: &str = "org.freedesktop.NetworkManager.AccessPoint";
pub const IP4_CONFIG_INTERFACE: &str = "org.freedesktop.NetworkManager.IP4Config";
pub const IP6_CONFIG_INTERFACE: &str = "org.freedesktop.NetworkManager.IP6Config";
pub const PROPERTIES_INTERFACE: &str = "org.freedesktop.DBus.Properties";
pub const OBJECT_MANAGER_INTERFACE: &str = "org.freedesktop.DBus.ObjectManager";

// NMDeviceType.
pub const DEVICE_ETHERNET: u32 = 1;
pub const DEVICE_WIFI: u32 = 2;

// NMDeviceState.
pub const DEVICE_UNKNOWN: u32 = 0;
pub const DEVICE_UNMANAGED: u32 = 10;
pub const DEVICE_UNAVAILABLE: u32 = 20;
pub const DEVICE_DISCONNECTED: u32 = 30;
pub const DEVICE_PREPARE: u32 = 40;
pub const DEVICE_ACTIVATED: u32 = 100;
pub const DEVICE_DEACTIVATING: u32 = 110;
pub const DEVICE_FAILED: u32 = 120;

// NMActiveConnectionState.
pub const ACTIVE_UNKNOWN: u32 = 0;
pub const ACTIVE_ACTIVATING: u32 = 1;
pub const ACTIVE_ACTIVATED: u32 = 2;
pub const ACTIVE_DEACTIVATING: u32 = 3;
pub const ACTIVE_DEACTIVATED: u32 = 4;

// NM80211Mode.
pub const MODE_ADHOC: u32 = 1;
pub const MODE_INFRASTRUCTURE: u32 = 2;
pub const MODE_AP: u32 = 3;
pub const MODE_MESH: u32 = 4;

// NM80211ApFlags.
pub const AP_PRIVACY: u32 = 0x1;

// NM80211ApSecurityFlags.
pub const PAIR_WEP40: u32 = 0x1;
pub const PAIR_WEP104: u32 = 0x2;
pub const PAIR_TKIP: u32 = 0x4;
pub const PAIR_CCMP: u32 = 0x8;
pub const GROUP_WEP40: u32 = 0x10;
pub const GROUP_WEP104: u32 = 0x20;
pub const GROUP_TKIP: u32 = 0x40;
pub const GROUP_CCMP: u32 = 0x80;
pub const KEY_MGMT_PSK: u32 = 0x100;
pub const KEY_MGMT_8021X: u32 = 0x200;
pub const KEY_MGMT_SAE: u32 = 0x400;
pub const KEY_MGMT_OWE: u32 = 0x800;
pub const KEY_MGMT_OWE_TM: u32 = 0x1000;
pub const KEY_MGMT_EAP_SUITE_B192: u32 = 0x2000;

// NMDeviceWifiCapabilities.
pub const CAP_WEP40: u32 = 0x1;
pub const CAP_WEP104: u32 = 0x2;
pub const CAP_TKIP: u32 = 0x4;
pub const CAP_CCMP: u32 = 0x8;
pub const CAP_WPA: u32 = 0x10;
pub const CAP_RSN: u32 = 0x20;
pub const CAP_AP: u32 = 0x40;
pub const CAP_ADHOC: u32 = 0x80;
pub const CAP_IBSS_RSN: u32 = 0x2000;

// NMSettingSecretFlags.
pub const SECRET_SYSTEM_OWNED: u32 = 0x0;
pub const SECRET_AGENT_OWNED: u32 = 0x1;
pub const SECRET_NOT_SAVED: u32 = 0x2;
pub const SECRET_NOT_REQUIRED: u32 = 0x4;

/// How a row shows a connection; ActiveState's values.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum ConnectionStatus {
    Unknown = 0,
    Activating,
    Activated,
    Deactivating,
    #[default]
    Deactivated,
}

impl ConnectionStatus {
    pub fn from_u32(value: u32) -> ConnectionStatus {
        match value {
            1 => ConnectionStatus::Activating,
            2 => ConnectionStatus::Activated,
            3 => ConnectionStatus::Deactivating,
            4 => ConnectionStatus::Deactivated,
            _ => ConnectionStatus::Unknown,
        }
    }
}

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum ConnectionType {
    #[default]
    Unknown = 0,
    Wired,
    Wireless,
    Vpn,
}

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum SecurityType {
    #[default]
    Unknown = -1,
    None = 0,
    StaticWep,
    DynamicWep,
    Leap,
    WpaPsk,
    WpaEap,
    Wpa2Psk,
    Wpa2Eap,
    Sae,
    Wpa3SuiteB192,
    Owe,
}

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum WifiStandard {
    #[default]
    Unknown = 0,
    Ieee80211b,
    Ieee80211a,
    Ieee80211g,
    Wifi4,
    Wifi5,
    Wifi6,
    Wifi6E,
    Wifi7,
}
