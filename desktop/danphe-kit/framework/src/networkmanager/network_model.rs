// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The wired profiles and Wi-Fi networks of every managed device, and the
//! VPNs. Rows are worked out again from the client's cache after each
//! change; a row keeps its place while it lasts and new ones come last.

use std::cell::RefCell;
use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::rc::Rc;

use danphe_base::i18n::format;
use danphe_base::locale::Locale;
use danphe_base::{Signal, Subscription};
use zbus::zvariant::OwnedValue;

use super::client::Client;
use super::types::*;
use super::variants::*;
use super::{inet, text, vpn, wifi};
use crate::i18n::tr;
use crate::variant::VariantMap;

const CONNECTION_SETTING: &str = "connection";
const WIRELESS_SETTING: &str = "802-11-wireless";
const WIRELESS_SECURITY: &str = "802-11-wireless-security";

/// One row of the network lists.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NetworkItem {
    /// Stays the same while the row's access points come and go.
    pub key: String,
    pub kind: ConnectionType,
    pub name: String,
    /// The name with its device added when two rows share it.
    pub unique_name: String,
    pub ssid: String,
    pub uuid: String,
    /// The saved profile; empty for a Wi-Fi network never joined.
    pub connection_path: String,
    pub device_path: String,
    pub device_name: String,
    pub device_state: u32,
    /// The access point to join.
    pub specific_path: String,
    pub connection_state: ConnectionStatus,
    pub security_type: SecurityType,
    pub signal: i32,
    /// When the profile was last used, in seconds since the epoch; 0 for never.
    pub timestamp: i64,
    pub icon: String,
    pub ip_v4_address: String,
    pub ip_v6_address: String,
    pub gateway: String,
    pub name_server: String,
    pub mac_address: String,
    pub vpn_type: String,
    /// Why the VPN can't be used, or why its last attempt failed.
    pub status_message: String,
    pub can_activate: bool,
    pub vpn_uses_user_name: bool,
    pub vpn_user_name: String,
    /// How the list names the security.
    pub security_type_string: String,
    pub wifi_standard: WifiStandard,
    pub wifi_type: String,
}

impl Default for NetworkItem {
    fn default() -> Self {
        NetworkItem {
            key: String::new(),
            kind: ConnectionType::Unknown,
            name: String::new(),
            unique_name: String::new(),
            ssid: String::new(),
            uuid: String::new(),
            connection_path: String::new(),
            device_path: String::new(),
            device_name: String::new(),
            device_state: 0,
            specific_path: String::new(),
            connection_state: ConnectionStatus::Deactivated,
            security_type: SecurityType::Unknown,
            signal: 0,
            timestamp: 0,
            icon: String::new(),
            ip_v4_address: String::new(),
            ip_v6_address: String::new(),
            gateway: String::new(),
            name_server: String::new(),
            mac_address: String::new(),
            vpn_type: String::new(),
            status_message: String::new(),
            can_activate: true,
            vpn_uses_user_name: false,
            vpn_user_name: String::new(),
            security_type_string: String::new(),
            wifi_standard: WifiStandard::Unknown,
            wifi_type: String::new(),
        }
    }
}

// How networks are told apart: by what joining one asks for, not by the
// exact scheme, so a router whose bands differ only in WPA2 and WPA3 is
// still one network.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum SecurityClass {
    Open,
    Wep,
    Personal,
    Enterprise,
}

fn class_of(kind: SecurityType) -> SecurityClass {
    match kind {
        SecurityType::StaticWep | SecurityType::DynamicWep | SecurityType::Leap => SecurityClass::Wep,
        SecurityType::WpaPsk | SecurityType::Wpa2Psk | SecurityType::Sae => SecurityClass::Personal,
        SecurityType::WpaEap | SecurityType::Wpa2Eap | SecurityType::Wpa3SuiteB192 => SecurityClass::Enterprise,
        _ => SecurityClass::Open,
    }
}

fn profile_class(client: &Client, profile: &str) -> SecurityClass {
    if !client.settings(profile).contains_key(WIRELESS_SECURITY) {
        return SecurityClass::Open;
    }
    match to_string(client.setting(profile, WIRELESS_SECURITY, "key-mgmt").as_deref()).as_str() {
        "none" | "ieee8021x" => SecurityClass::Wep,
        "wpa-eap" | "wpa-eap-suite-b-192" => SecurityClass::Enterprise,
        "owe" => SecurityClass::Open,
        _ => SecurityClass::Personal,
    }
}

fn is_port(client: &Client, profile: &str) -> bool {
    !to_string(client.setting(profile, CONNECTION_SETTING, "controller").as_deref()).is_empty()
        || !to_string(client.setting(profile, CONNECTION_SETTING, "master").as_deref()).is_empty()
}

fn last_used(client: &Client, profile: &str) -> i64 {
    to_uint64(client.setting(profile, CONNECTION_SETTING, "timestamp").as_deref(), 0) as i64
}

fn profile_of(client: &Client, active: &str) -> String {
    object_path(client.property(active, ACTIVE_INTERFACE, "Connection").as_deref())
}

fn state_of(client: &Client, active: &str) -> ConnectionStatus {
    ConnectionStatus::from_u32(to_int(client.property(active, ACTIVE_INTERFACE, "State").as_deref(), 0) as u32)
}

// The profiles NetworkManager would activate on the device, and the one it
// has active.
fn profiles_for(client: &Client, device: &str, kind: &str) -> Vec<String> {
    let mut candidates = to_string_list(client.property(device, DEVICE_INTERFACE, "AvailableConnections").as_deref());
    let active = client.active_connection(device);
    if !active.is_empty() {
        candidates.push(profile_of(client, &active));
    }
    let mut profiles: Vec<String> = Vec::new();
    for profile in candidates {
        if profiles.contains(&profile)
            || !client.readable(&profile)
            || is_port(client, &profile)
            || to_string(client.setting(&profile, CONNECTION_SETTING, "type").as_deref()) != kind
        {
            continue;
        }
        profiles.push(profile);
    }
    profiles
}

fn hex_address(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect::<Vec<_>>().join(":")
}

// A Wi-Fi profile NetworkManager would use on the device once it lists the
// network.
fn later_profiles_for(client: &Client, device: &str, offered: &[String]) -> Vec<String> {
    let interface = to_string(client.property(device, DEVICE_INTERFACE, "Interface").as_deref());
    let hw_address = to_string(client.property(device, DEVICE_INTERFACE, "HwAddress").as_deref());
    let mut profiles = Vec::new();
    for profile in client.connections() {
        if offered.contains(&profile)
            || is_port(client, &profile)
            || to_string(client.setting(&profile, CONNECTION_SETTING, "type").as_deref()) != WIRELESS_SETTING
        {
            continue;
        }
        let bound_interface = to_string(client.setting(&profile, CONNECTION_SETTING, "interface-name").as_deref());
        let bound_address = to_bytes(client.setting(&profile, WIRELESS_SETTING, "mac-address").as_deref());
        if (!bound_interface.is_empty() && bound_interface != interface)
            || (!bound_address.is_empty() && !text::equals_ignoring_case(&hex_address(&bound_address), &hw_address))
        {
            continue;
        }
        profiles.push(profile);
    }
    profiles
}

fn first_address(address_data: &[VariantMap], skip_link_local: bool) -> String {
    let mut fallback = String::new();
    for entry in address_data {
        let address = to_string(value(entry, "address"));
        if !skip_link_local || !inet::is_link_local(&address) {
            return address;
        }
        if fallback.is_empty() {
            fallback = address;
        }
    }
    fallback
}

fn hex_bytes(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[derive(Clone)]
struct Network {
    ssid: Vec<u8>,
    security_class: SecurityClass,
    security: SecurityType,
    access_point: String,
    strength: i32,
    profile: String,
    timestamp: i64,
    // NetworkManager lists one of its access points, rather than only
    // remembering one.
    listed: bool,
}

impl Network {
    fn new(ssid: Vec<u8>, security_class: SecurityClass) -> Network {
        Network {
            ssid,
            security_class,
            security: SecurityType::Unknown,
            access_point: String::new(),
            strength: -1,
            profile: String::new(),
            timestamp: 0,
            listed: false,
        }
    }
}

pub struct NetworkModel {
    client: Rc<Client>,
    items: RefCell<Vec<NetworkItem>>,
    // The last failure of each VPN, until it is tried again.
    vpn_failures: RefCell<BTreeMap<String, String>>,
    subscriptions: RefCell<Vec<Subscription>>,

    /// After the rows changed.
    pub changed: Signal<()>,
}

impl NetworkModel {
    pub fn new() -> Rc<NetworkModel> {
        let model = Rc::new(NetworkModel {
            client: Client::instance(),
            items: RefCell::new(Vec::new()),
            vpn_failures: RefCell::new(BTreeMap::new()),
            subscriptions: RefCell::new(Vec::new()),
            changed: Signal::new(),
        });
        let weak = Rc::downgrade(&model);
        let changed = model.client.changed.connect(move |_| {
            if let Some(model) = weak.upgrade() {
                model.rebuild();
            }
        });
        let weak = Rc::downgrade(&model);
        let active = model.client.active_state_changed.connect(move |(active, state, reason)| {
            let Some(model) = weak.upgrade() else { return };
            let profile = profile_of(&model.client, active);
            if !vpn::is_vpn(&model.client, &profile) {
                return;
            }
            if *state == ACTIVE_ACTIVATING {
                model.vpn_failures.borrow_mut().remove(&profile);
            } else if *state == ACTIVE_DEACTIVATED {
                let message = vpn::failure_message(*reason);
                if !message.is_empty() {
                    model.vpn_failures.borrow_mut().insert(profile, message);
                }
            }
        });
        model.subscriptions.borrow_mut().extend([changed, active]);
        model.rebuild();
        model
    }

    pub fn items(&self) -> Vec<NetworkItem> {
        self.items.borrow().clone()
    }

    fn rebuild(&self) {
        let client = &self.client;
        let mut items = Vec::new();
        if client.ready() {
            for device in client.devices() {
                if !to_bool(client.property(&device, DEVICE_INTERFACE, "Managed").as_deref(), false) {
                    continue;
                }
                match client.device_type(&device) {
                    DEVICE_ETHERNET => self.add_wired(&device, &mut items),
                    DEVICE_WIFI => self.add_wireless(&device, &mut items),
                    _ => {}
                }
            }
            self.add_vpns(&mut items);
        }

        // A name shown twice, say on two adapters, gets its device added.
        let mut names: BTreeMap<String, i32> = BTreeMap::new();
        for item in &items {
            *names.entry(item.name.clone()).or_insert(0) += 1;
        }
        for item in &mut items {
            item.unique_name = if names[&item.name] > 1 && !item.device_name.is_empty() {
                // TRANSLATORS: a network and the adapter it is on, such as "Home (wlan0)".
                format(&tr("{name} ({device})"), &[("name", &item.name), ("device", &item.device_name)])
            } else {
                item.name.clone()
            };
            item.security_type_string = wifi::security_label(item.security_type);
            item.wifi_type = wifi::standard_label(item.wifi_standard);
            self.fill_details(item);
        }

        // Rows that stay keep their place; new ones come last.
        let mut next: Vec<NetworkItem> = Vec::with_capacity(items.len());
        for old in self.items.borrow().iter() {
            if let Some(found) = items.iter().find(|item| item.key == old.key) {
                next.push(found.clone());
            }
        }
        for item in &items {
            if !next.iter().any(|kept| kept.key == item.key) {
                next.push(item.clone());
            }
        }
        if next == *self.items.borrow() {
            return;
        }
        *self.items.borrow_mut() = next;
        self.changed.fire();
    }

    fn add_wired(&self, device: &str, items: &mut Vec<NetworkItem>) {
        let client = &self.client;
        let active = client.active_connection(device);
        let active_profile = profile_of(client, &active);
        for profile in profiles_for(client, device, "802-3-ethernet") {
            let mut item = NetworkItem { kind: ConnectionType::Wired, ..NetworkItem::default() };
            item.uuid = to_string(client.setting(&profile, CONNECTION_SETTING, "uuid").as_deref());
            item.key = format!("{device}|{}", item.uuid);
            item.name = to_string(client.setting(&profile, CONNECTION_SETTING, "id").as_deref());
            item.device_path = device.to_owned();
            item.device_name = to_string(client.property(device, DEVICE_INTERFACE, "Interface").as_deref());
            item.device_state = client.device_state(device);
            item.security_type = SecurityType::None;
            item.timestamp = last_used(client, &profile);
            if profile == active_profile {
                item.connection_state = state_of(client, &active);
            }
            item.connection_path = profile;
            item.icon = if item.connection_state == ConnectionStatus::Activated { "network-wired-activated" } else { "network-wired" }.into();
            items.push(item);
        }
    }

    fn add_wireless(&self, device: &str, items: &mut Vec<NetworkItem>) {
        let client = &self.client;
        let ap = |path: &str, name: &str| -> Option<OwnedValue> { client.property(path, ACCESS_POINT_INTERFACE, name) };
        let device_name = to_string(client.property(device, DEVICE_INTERFACE, "Interface").as_deref());
        let standards = wifi::scan_standards(&device_name);
        let hw_address = to_string(client.property(device, DEVICE_INTERFACE, "HwAddress").as_deref());
        let capabilities = to_uint(client.property(device, WIRELESS_INTERFACE, "WirelessCapabilities").as_deref(), 0);
        let active_ap = object_path(client.property(device, WIRELESS_INTERFACE, "ActiveAccessPoint").as_deref());
        let active = client.active_connection(device);
        let active_profile = profile_of(client, &active);
        let active_state = if active.is_empty() { ConnectionStatus::Deactivated } else { state_of(client, &active) };

        let mut networks: Vec<Network> = Vec::new();
        let mut active_network: i32 = -1;
        let listed = client.access_points(device);
        let mut access_points = listed.clone();
        access_points.extend(client.remembered_access_points(device));
        for (i, path) in access_points.iter().enumerate() {
            let remembered = i >= listed.len();
            let ssid = wifi::ssid_key(&to_bytes(ap(path, "Ssid").as_deref()));
            let rsn = to_uint(ap(path, "RsnFlags").as_deref(), 0);
            // Hidden networks have no name to show; our own hotspot shows up
            // as an access point with this adapter's address; and an OWE
            // transition network's encrypted half is joined through its
            // open one.
            if wifi::ssid_hidden(&ssid)
                || to_uint(ap(path, "Mode").as_deref(), 0) != MODE_INFRASTRUCTURE
                || (!hw_address.is_empty() && text::equals_ignoring_case(&to_string(ap(path, "HwAddress").as_deref()), &hw_address))
                || (rsn & KEY_MGMT_OWE != 0 && rsn & KEY_MGMT_OWE_TM != 0)
            {
                continue;
            }
            let security = wifi::security(
                capabilities,
                to_uint(ap(path, "Flags").as_deref(), 0),
                to_uint(ap(path, "WpaFlags").as_deref(), 0),
                rsn,
                MODE_INFRASTRUCTURE,
            );
            let security_class = class_of(security);
            let strength = to_int(ap(path, "Strength").as_deref(), 0);
            let index = match networks.iter().position(|n| n.ssid == ssid && n.security_class == security_class) {
                Some(index) => index,
                None => {
                    networks.push(Network::new(ssid, security_class));
                    networks.len() - 1
                }
            };
            // The access point in use stands for its network; otherwise the
            // strongest listed one does, and a remembered one only while
            // none is listed.
            let network = &mut networks[index];
            if *path == active_ap {
                active_network = index as i32;
            } else if active_network == index as i32 || (remembered && network.listed) || strength <= network.strength {
                continue;
            }
            network.access_point = path.clone();
            network.strength = strength;
            network.security = security;
            network.listed = !remembered;
        }

        let mut active_unlisted = false;
        let offered = profiles_for(client, device, WIRELESS_SETTING);
        // NetworkManager offers no profile for a network it no longer lists.
        let mut profiles = offered.clone();
        profiles.extend(later_profiles_for(client, device, &offered));
        for profile in &profiles {
            let mode = to_string(client.setting(profile, WIRELESS_SETTING, "mode").as_deref());
            if !mode.is_empty() && mode != "infrastructure" {
                continue;
            }
            let ssid = wifi::ssid_key(&to_bytes(client.setting(profile, WIRELESS_SETTING, "ssid").as_deref()));
            let security_class = profile_class(client, profile);
            let is_active = *profile == active_profile;
            let is_offered = offered.contains(profile);
            let mut index: i32 = if is_active { active_network } else { -1 };
            let mut same_name: i32 = -1;
            let mut n = 0;
            while index < 0 && n < networks.len() {
                let network = &networks[n];
                if network.ssid == ssid && (is_offered || !network.listed) {
                    if network.security_class == security_class {
                        index = n as i32;
                    } else {
                        same_name = if same_name == -1 { n as i32 } else { -2 };
                    }
                }
                n += 1;
            }
            // A lone network of that name is the profile's, whatever its
            // scheme says now.
            if index < 0 && same_name >= 0 {
                index = same_name;
            }
            if index < 0 {
                if is_active {
                    active_unlisted = true;
                }
                continue;
            }
            // Several profiles for one network: the active one, else the one
            // used last.
            let network = &mut networks[index as usize];
            let timestamp = last_used(client, profile);
            if !network.profile.is_empty() && !is_active && (network.profile == active_profile || network.timestamp >= timestamp) {
                continue;
            }
            network.profile = profile.clone();
            network.timestamp = timestamp;
        }

        let add_item = |network: &Network, key: String, items: &mut Vec<NetworkItem>| {
            let mut item = NetworkItem { kind: ConnectionType::Wireless, key, ..NetworkItem::default() };
            item.ssid = wifi::ssid_label(&network.ssid, "");
            item.device_path = device.to_owned();
            item.device_name = device_name.clone();
            item.device_state = client.device_state(device);
            item.specific_path = network.access_point.clone();
            item.security_type = network.security;
            if !network.access_point.is_empty() && !standards.is_empty() {
                let bssid = text::lower(&to_string(ap(&network.access_point, "HwAddress").as_deref()));
                if let Some(standard) = standards.get(&bssid) {
                    item.wifi_standard = *standard;
                }
            }
            item.signal = network.strength.max(0);
            item.icon = wifi::strength_icon(item.signal);
            if network.profile.is_empty() {
                item.name = item.ssid.clone();
            } else {
                item.connection_path = network.profile.clone();
                item.uuid = to_string(client.setting(&network.profile, CONNECTION_SETTING, "uuid").as_deref());
                item.name = to_string(client.setting(&network.profile, CONNECTION_SETTING, "id").as_deref());
                item.timestamp = network.timestamp;
            }
            // Another user's private profile is still in use here, just not
            // ours to change.
            let in_use = !active.is_empty()
                && if network.profile.is_empty() {
                    !network.access_point.is_empty() && network.access_point == active_ap
                } else {
                    network.profile == active_profile
                };
            if in_use {
                item.connection_state = active_state;
            }
            items.push(item);
        };

        for network in &networks {
            let class = (b'0' + network.security_class as u8) as char;
            add_item(network, format!("{device}|{}|{class}", hex_bytes(&network.ssid)), items);
        }

        // Connected to a network no scan has listed, a hidden one for instance.
        if active_unlisted {
            let mut network = Network::new(
                wifi::ssid_key(&to_bytes(client.setting(&active_profile, WIRELESS_SETTING, "ssid").as_deref())),
                SecurityClass::Open,
            );
            network.profile = active_profile.clone();
            network.timestamp = last_used(client, &active_profile);
            network.access_point = active_ap.clone();
            network.security = match profile_class(client, &active_profile) {
                SecurityClass::Open => SecurityType::None,
                SecurityClass::Wep => SecurityType::StaticWep,
                SecurityClass::Personal => SecurityType::Wpa2Psk,
                SecurityClass::Enterprise => SecurityType::Wpa2Eap,
            };
            if !active_ap.is_empty() {
                network.strength = to_int(ap(&active_ap, "Strength").as_deref(), 0);
            }
            add_item(&network, format!("{device}|{active_profile}"), items);
        }
    }

    fn add_vpns(&self, items: &mut Vec<NetworkItem>) {
        let client = &self.client;
        for profile in client.connections() {
            if !vpn::is_vpn(client, &profile) {
                continue;
            }
            let mut item = NetworkItem { kind: ConnectionType::Vpn, ..NetworkItem::default() };
            item.uuid = to_string(client.setting(&profile, CONNECTION_SETTING, "uuid").as_deref());
            item.key = format!("vpn|{}", item.uuid);
            item.name = to_string(client.setting(&profile, CONNECTION_SETTING, "id").as_deref());
            item.security_type = SecurityType::None;
            item.timestamp = last_used(client, &profile);
            item.connection_state = vpn::state(client, &vpn::active_connection(client, &profile));
            item.icon = "network-vpn".into();
            let kind = vpn::kind(client, &profile);
            item.vpn_type = vpn::kind_label(&kind);
            let service = to_string(client.setting(&profile, "vpn", "service-type").as_deref());
            let installed = kind == "wireguard" || vpn::plugin_installed(&service);
            let data = to_string_map(client.setting(&profile, "vpn", "data").as_deref());
            let user_name_key = vpn::user_name_key(&service, &data);
            item.vpn_uses_user_name = !user_name_key.is_empty();
            item.vpn_user_name = data.get(&user_name_key).cloned().unwrap_or_default();
            if !installed {
                item.can_activate = false;
                item.status_message = format(&tr("Install {package} to use this VPN."), &[("package", &vpn::package(&kind))]);
            } else if kind == "openconnect" {
                item.can_activate = false;
                item.status_message = tr("Signing in to OpenConnect VPNs isn't supported yet.");
            } else {
                item.status_message = self.vpn_failures.borrow().get(&profile).cloned().unwrap_or_default();
            }
            item.connection_path = profile;
            items.push(item);
        }
    }

    fn fill_details(&self, item: &mut NetworkItem) {
        // Addresses are those of the device the network is up on; a VPN's
        // come from its active connection, as its row has no device.
        if item.connection_state != ConnectionStatus::Activated {
            return;
        }
        let client = &self.client;
        let device = item.device_path.clone();
        let vpn_active = if item.kind == ConnectionType::Vpn { vpn::active_connection(client, &item.connection_path) } else { String::new() };
        let config = |name: &str| {
            object_path(
                if vpn_active.is_empty() {
                    client.property(&device, DEVICE_INTERFACE, name)
                } else {
                    client.property(&vpn_active, ACTIVE_INTERFACE, name)
                }
                .as_deref(),
            )
        };
        let ip4 = config("Ip4Config");
        let ip6 = config("Ip6Config");
        item.ip_v4_address = first_address(&to_map_list(client.property(&ip4, IP4_CONFIG_INTERFACE, "AddressData").as_deref()), false);
        item.ip_v6_address = first_address(&to_map_list(client.property(&ip6, IP6_CONFIG_INTERFACE, "AddressData").as_deref()), true);
        item.gateway = to_string(client.property(&ip4, IP4_CONFIG_INTERFACE, "Gateway").as_deref());
        if item.gateway.is_empty() {
            item.gateway = to_string(client.property(&ip6, IP6_CONFIG_INTERFACE, "Gateway").as_deref());
        }
        item.name_server = first_address(&to_map_list(client.property(&ip4, IP4_CONFIG_INTERFACE, "NameserverData").as_deref()), false);
        if item.name_server.is_empty() {
            // Network byte order, as NetworkManager before 1.14 only offered it.
            if let Some(first) = to_uint_list(client.property(&ip4, IP4_CONFIG_INTERFACE, "Nameservers").as_deref()).first() {
                item.name_server = inet::format_ipv4(u32::from_be(*first));
            }
        }
        if item.name_server.is_empty() {
            if let Some(first) = to_bytes_list(client.property(&ip6, IP6_CONFIG_INTERFACE, "Nameservers").as_deref()).first() {
                item.name_server = inet::format_ipv6_bytes(first);
            }
        }
        item.mac_address = to_string(client.property(&device, DEVICE_INTERFACE, "HwAddress").as_deref());
    }
}

/// Locale-aware, as names are listed.
pub fn compare_names(a: &str, b: &str) -> Ordering {
    Locale::system().compare(a, b)
}

// Greater ranks are listed first. The signal counts by the icon's step, so
// rows move only when what they show changes; a lower state is further
// along.
fn rank(item: &NetworkItem) -> (bool, i32, bool, i64, i32) {
    (
        item.connection_state == ConnectionStatus::Activated,
        -(item.connection_state as i32),
        !item.uuid.is_empty(),
        item.timestamp,
        wifi::strength_step(item.signal),
    )
}

/// One type of row, sorted for a list: the connected network first, then by
/// state, saved before others, the last used first, the strongest signal
/// first, then by name. VPNs keep their place by name.
pub fn list_items(items: &[NetworkItem], kind: ConnectionType) -> Vec<NetworkItem> {
    if kind == ConnectionType::Unknown {
        return Vec::new();
    }
    let mut list: Vec<NetworkItem> = items.iter().filter(|item| item.kind == kind).cloned().collect();
    // A VPN keeps its place by name, whether it is up or not.
    let by_name_only = kind == ConnectionType::Vpn;
    let locale = Locale::system();
    list.sort_by(|a, b| {
        if !by_name_only && rank(a) != rank(b) {
            return rank(b).cmp(&rank(a));
        }
        locale.compare(&a.name, &b.name)
    });
    list
}
