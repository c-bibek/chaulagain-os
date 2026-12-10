// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The client, models and handler against the stand-in NetworkManager.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use danphe_base::EventLoop;
use danphe_framework::bus::Bus;
use danphe_framework::networkmanager::variants::*;
use danphe_framework::networkmanager::vpn::{self as nm_vpn};
use danphe_framework::networkmanager::vpn_schema::{Type, Values};
use danphe_framework::networkmanager::{
    Client, ConnectionSettings, ConnectionStatus, ConnectionType, EnabledConnections, Handler, HotspotConfiguration, NetworkItem,
    NetworkModel, SECRET_SYSTEM_OWNED, SecurityType, Settings, VpnValues,
};
use danphe_framework::variant::{self, VariantMap};
use zbus::zvariant::OwnedValue;

use crate::fake::{self, *};
use crate::support::{Call, StandIn, TestBus, run_for, wait_for};

const WIRED_DEVICE: &str = "/org/freedesktop/NetworkManager/Devices/1";
const WIFI_DEVICE: &str = "/org/freedesktop/NetworkManager/Devices/2";
const WIRED_PROFILE: &str = "/org/freedesktop/NetworkManager/Settings/1";
const HOME_PROFILE: &str = "/org/freedesktop/NetworkManager/Settings/2";
const WIRED_ACTIVE: &str = "/org/freedesktop/NetworkManager/ActiveConnection/1";
const IP4_CONFIG_PATH: &str = "/org/freedesktop/NetworkManager/IP4Config/1";
const HOME_STRONG: &str = "/org/freedesktop/NetworkManager/AccessPoint/1";
const HOME_WEAK: &str = "/org/freedesktop/NetworkManager/AccessPoint/2";
const CAFE: &str = "/org/freedesktop/NetworkManager/AccessPoint/3";
const HIDDEN: &str = "/org/freedesktop/NetworkManager/AccessPoint/4";
const LIBRARY: &str = "/org/freedesktop/NetworkManager/AccessPoint/5";
const OFFICE: &str = "/org/freedesktop/NetworkManager/AccessPoint/6";
const HOME_ACTIVE: &str = "/org/freedesktop/NetworkManager/ActiveConnection/2";
const OFFICE_VPN: &str = "/org/freedesktop/NetworkManager/Settings/30";
const BRANCH_VPN: &str = "/org/freedesktop/NetworkManager/Settings/31";
const HOME_VPN: &str = "/org/freedesktop/NetworkManager/Settings/32";

// NM_802_11_AP_SEC_*: CCMP pairwise and group ciphers with PSK or 802.1X
// key management.
const RSN_PSK: u32 = 0x8 | 0x80 | 0x100;
const RSN_EAP: u32 = 0x8 | 0x80 | 0x200;
// WEP40, WEP104, TKIP, CCMP, WPA, RSN and AP.
const WIFI_CAPABILITIES: u32 = 0x1 | 0x2 | 0x4 | 0x8 | 0x10 | 0x20 | 0x40;

// A scan old enough for the client to age access points out, which is past
// a minute; scan times count from boot, so a machine just started has none.
const OLD_SCAN_MS: i64 = 61 * 1000;

fn address_data(address: &str) -> OwnedValue {
    crate::ip::addresses(&[(address, 24)])
}

fn access_point(number: u32, ssid: &str, flags: u32, rsn: u32, strength: u8) -> Interfaces {
    interfaces(vec![(
        ACCESS_POINT,
        map(vec![
            ("Ssid", bytes(ssid)),
            ("Flags", u(flags)),
            ("WpaFlags", u(0)),
            ("RsnFlags", u(rsn)),
            ("Strength", OwnedValue::from(strength)),
            ("Mode", u(2)),
            ("HwAddress", s(&format!("10:00:00:00:00:{number:02}"))),
            ("Frequency", u(2412)),
        ]),
    )])
}

fn active(entries: Vec<(&str, OwnedValue)>) -> Interfaces {
    interfaces(vec![(ACTIVE, map(entries))])
}

fn connection_object() -> Interfaces {
    interfaces(vec![(CONNECTION, map(vec![("Flags", u(0))]))])
}

// One Ethernet device with its profile up, and one idle Wi-Fi device in
// range of a saved network on two access points, an open one, an
// enterprise one, a WPA2 one and a hidden one.
fn populate(nm: &StandIn) {
    nm.set_settings(
        WIRED_PROFILE,
        settings(vec![
            (
                "connection",
                map(vec![
                    ("id", s("Wired connection 1")),
                    ("uuid", s("u-wired")),
                    ("type", s("802-3-ethernet")),
                    ("timestamp", OwnedValue::from(1000u64)),
                ]),
            ),
            ("ipv4", map(vec![("method", s("auto"))])),
        ]),
    );
    nm.add(WIRED_PROFILE, connection_object(), false);
    nm.set_settings(
        HOME_PROFILE,
        settings(vec![
            (
                "connection",
                map(vec![
                    ("id", s("Home")),
                    ("uuid", s("u-home")),
                    ("type", s("802-11-wireless")),
                    ("permissions", variant::string_list(&["user:alice:".into()])),
                    ("timestamp", OwnedValue::from(2000u64)),
                ]),
            ),
            ("802-11-wireless", map(vec![("ssid", bytes("Home")), ("mode", s("infrastructure"))])),
            ("802-11-wireless-security", map(vec![("key-mgmt", s("wpa-psk")), ("psk-flags", u(1))])),
            ("ipv4", map(vec![("method", s("manual")), ("address-data", address_data("10.0.0.2"))])),
        ]),
    );
    nm.add(HOME_PROFILE, connection_object(), false);
    nm.add(
        WIRED_ACTIVE,
        active(vec![
            ("Connection", path(WIRED_PROFILE)),
            ("Devices", paths(&[WIRED_DEVICE])),
            ("State", u(2)),
            ("Type", s("802-3-ethernet")),
            ("Vpn", b(false)),
            ("Id", s("Wired connection 1")),
        ]),
        false,
    );
    nm.add(
        IP4_CONFIG_PATH,
        interfaces(vec![(
            IP4_CONFIG,
            map(vec![
                ("AddressData", address_data("192.168.1.5")),
                ("Gateway", s("192.168.1.1")),
                ("NameserverData", address_data("192.168.1.1")),
            ]),
        )]),
        false,
    );
    nm.add(
        WIRED_DEVICE,
        interfaces(vec![(
            DEVICE,
            map(vec![
                ("DeviceType", u(1)),
                ("Interface", s("eth0")),
                ("State", u(100)),
                ("Managed", b(true)),
                ("Autoconnect", b(true)),
                ("HwAddress", s("02:00:00:00:00:01")),
                ("ActiveConnection", path(WIRED_ACTIVE)),
                ("AvailableConnections", paths(&[WIRED_PROFILE])),
                ("Ip4Config", path(IP4_CONFIG_PATH)),
                ("Ip6Config", path("")),
            ]),
        )]),
        false,
    );
    nm.add(HOME_STRONG, access_point(1, "Home", 0x1, RSN_PSK, 70), false);
    nm.add(HOME_WEAK, access_point(2, "Home", 0x1, RSN_PSK, 40), false);
    nm.add(CAFE, access_point(3, "Cafe", 0x0, 0, 50), false);
    nm.add(HIDDEN, access_point(4, "", 0x1, RSN_PSK, 60), false);
    nm.add(LIBRARY, access_point(5, "Library", 0x1, RSN_EAP, 30), false);
    nm.add(OFFICE, access_point(6, "Office", 0x1, RSN_PSK, 20), false);
    nm.add(
        WIFI_DEVICE,
        interfaces(vec![
            (
                DEVICE,
                map(vec![
                    ("DeviceType", u(2)),
                    ("Interface", s("wlan0")),
                    ("State", u(30)),
                    ("Managed", b(true)),
                    ("Autoconnect", b(true)),
                    ("HwAddress", s("02:00:00:00:00:02")),
                    ("ActiveConnection", path("")),
                    ("AvailableConnections", paths(&[HOME_PROFILE])),
                    ("Ip4Config", path("")),
                    ("Ip6Config", path("")),
                ]),
            ),
            (
                WIRELESS,
                map(vec![
                    ("WirelessCapabilities", u(WIFI_CAPABILITIES)),
                    ("Mode", u(2)),
                    ("ActiveAccessPoint", path("")),
                    ("AccessPoints", paths(&[HOME_STRONG, HOME_WEAK, CAFE, HIDDEN, LIBRARY, OFFICE])),
                ]),
            ),
        ]),
        false,
    );
}

fn boot_time_ms() -> i64 {
    let mut now = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    // SAFETY: fills the timespec.
    unsafe { libc::clock_gettime(libc::CLOCK_BOOTTIME, &mut now) };
    now.tv_sec * 1000 + now.tv_nsec / 1_000_000
}

fn row(model: &NetworkModel, name: &str) -> Option<NetworkItem> {
    model.items().into_iter().find(|item| item.name == name)
}

fn settings_of(call: &Call) -> Settings {
    call.argument::<Settings>(0).unwrap_or_default()
}

fn path_argument(call: &Call, index: usize) -> String {
    to_string(call.arguments.get(index).map(|value| &**value))
}

fn sig(map: &VariantMap, key: &str) -> String {
    value(map, key).map(variant::signature).unwrap_or_default()
}

fn client() -> Rc<Client> {
    Client::instance()
}

struct Setup {
    event_loop: EventLoop,
    nm: StandIn,
    _plugins: crate::vpn::Plugins,
    _bus: TestBus,
}

fn setup() -> Option<Setup> {
    let event_loop = EventLoop::new().unwrap();
    let bus = TestBus::start()?;
    // Only OpenVPN's plugin is installed.
    let plugins = crate::vpn::openvpn_only();
    let nm = fake::network_manager(&bus);
    populate(&nm);
    assert!(nm.serve(MANAGER));
    // Nothing reaches the session the tests run in.
    Bus::set_session(Some(bus.client()));
    Client::set_instance_bus(Some(bus.client()));
    assert!(wait_for(&event_loop, || client().ready()));
    assert_eq!(client().owner(), nm.unique_name());
    Some(Setup { event_loop, nm, _plugins: plugins, _bus: bus })
}

impl Drop for Setup {
    fn drop(&mut self) {
        self.nm.release(MANAGER);
        wait_for(&self.event_loop, || !client().ready());
        Client::set_instance_bus(None);
        Bus::set_session(None);
    }
}

impl Setup {
    fn wait(&self, condition: impl FnMut() -> bool) -> bool {
        wait_for(&self.event_loop, condition)
    }

    // Lets what is under way settle.
    fn settle(&self, time: Duration) {
        run_for(&self.event_loop, time);
    }

    fn count(&self, member: &str) -> usize {
        self.nm.count(member)
    }

    fn last(&self, member: &str) -> Call {
        self.nm.last(member).unwrap_or_else(|| panic!("no {member} call"))
    }

    fn set(&self, object: &str, interface: &str, name: &str, value: OwnedValue) {
        self.nm.set(object, interface, name, value);
    }

    // The device's last scan ended `ago` ms back and saw every access point
    // it lists.
    fn scanned_ago(&self, ago: i64, offset: i64) {
        let last_scan = boot_time_ms() - ago + offset;
        for ap in client().access_points(WIFI_DEVICE) {
            self.set(&ap, ACCESS_POINT, "LastSeen", OwnedValue::from((last_scan / 1000) as i32));
        }
        self.set(WIFI_DEVICE, WIRELESS, "LastScan", OwnedValue::from(last_scan));
        assert!(self.wait(|| to_int64(client().property(WIFI_DEVICE, WIRELESS, "LastScan").as_deref(), -1) == last_scan));
    }

    fn drop_access_point(&self, ap: &str) {
        let listed: Vec<String> = client().access_points(WIFI_DEVICE).into_iter().filter(|listed| listed != ap).collect();
        self.set(WIFI_DEVICE, WIRELESS, "AccessPoints", path_list(&listed));
        self.nm.remove(ap);
        assert!(self.wait(|| !client().has(ap, ACCESS_POINT)));
    }

    fn other_active() -> String {
        client().active_connections().into_iter().filter(|path| path != WIRED_ACTIVE).last().unwrap_or_default()
    }

    fn add_vpn(&self, object: &str, name: &str, service: &str, timestamp: u64) {
        self.nm.set_settings(
            object,
            settings(vec![
                (
                    "connection",
                    map(vec![
                        ("id", s(name)),
                        ("uuid", s(&name.to_lowercase())),
                        ("type", s("vpn")),
                        ("timestamp", OwnedValue::from(timestamp)),
                    ]),
                ),
                (
                    "vpn",
                    map(vec![
                        ("service-type", s(service)),
                        ("data", variant::string_map(&[("connection-type".to_owned(), "password".to_owned())].into())),
                    ]),
                ),
            ]),
        );
        self.nm.add(object, connection_object(), true);
    }

    fn add_wireguard(&self, object: &str, name: &str, timestamp: u64) {
        self.nm.set_settings(
            object,
            settings(vec![
                (
                    "connection",
                    map(vec![("id", s(name)), ("uuid", s("home wg")), ("type", s("wireguard")), ("timestamp", OwnedValue::from(timestamp))]),
                ),
                ("wireguard", map(vec![("listen-port", u(0))])),
            ]),
        );
        self.nm.add(object, connection_object(), true);
    }

    fn state_changed(&self, active: &str, state: u32, reason: u32) {
        self.nm.emit(active, ACTIVE, "StateChanged", vec![u(state), u(reason)]);
    }
}

fn collect<T: Clone + 'static>(signal: &danphe_base::Signal<T>) -> (Rc<RefCell<Vec<T>>>, danphe_base::Subscription) {
    let list = Rc::new(RefCell::new(Vec::new()));
    let sink = list.clone();
    let subscription = signal.connect(move |value: &T| sink.borrow_mut().push(value.clone()));
    (list, subscription)
}

#[test]
fn lists_networks_by_name() {
    let Some(t) = setup() else { return };
    let model = NetworkModel::new();
    assert!(t.wait(|| model.items().len() == 5));

    // Both of its access points make one network, shown by the stronger one.
    let home = row(&model, "Home").unwrap();
    assert_eq!(home.connection_path, HOME_PROFILE);
    assert_eq!(home.specific_path, HOME_STRONG);
    assert_eq!(home.signal, 70);
    assert_eq!(home.security_type, SecurityType::Wpa2Psk);

    let cafe = row(&model, "Cafe").unwrap();
    assert!(cafe.connection_path.is_empty());
    assert_eq!(cafe.security_type, SecurityType::None);
    assert_eq!(row(&model, "Library").unwrap().security_type, SecurityType::Wpa2Eap);

    let wired = row(&model, "Wired connection 1").unwrap();
    assert_eq!(wired.kind, ConnectionType::Wired);
    assert_eq!(wired.connection_state, ConnectionStatus::Activated);
    assert_eq!(wired.ip_v4_address, "192.168.1.5");
    assert_eq!(wired.gateway, "192.168.1.1");
    assert_eq!(wired.name_server, "192.168.1.1");
    assert_eq!(wired.mac_address, "02:00:00:00:00:01");
}

#[test]
fn hidden_access_point_joins_once_named() {
    let Some(t) = setup() else { return };
    let model = NetworkModel::new();
    assert!(t.wait(|| model.items().len() == 5));
    t.set(HIDDEN, ACCESS_POINT, "Ssid", bytes("Garden"));
    assert!(t.wait(|| row(&model, "Garden").is_some()));
    assert_eq!(model.items().len(), 6);
}

#[test]
fn row_stays_while_its_access_points_change() {
    let Some(t) = setup() else { return };
    let model = NetworkModel::new();
    assert!(t.wait(|| model.items().len() == 5));
    let key = row(&model, "Home").unwrap().key;
    t.set(WIFI_DEVICE, WIRELESS, "AccessPoints", paths(&[HOME_WEAK, CAFE, HIDDEN, LIBRARY, OFFICE]));
    assert!(t.wait(|| row(&model, "Home").unwrap().specific_path == HOME_WEAK));
    assert_eq!(row(&model, "Home").unwrap().key, key);
    assert_eq!(row(&model, "Home").unwrap().signal, 40);
}

#[test]
fn aged_out_network_stays_until_scans_miss_it() {
    if boot_time_ms() < OLD_SCAN_MS {
        eprintln!("skipped: booted less than a minute ago");
        return;
    }
    let Some(t) = setup() else { return };
    let model = NetworkModel::new();
    assert!(t.wait(|| model.items().len() == 5));
    t.scanned_ago(OLD_SCAN_MS, 0);

    t.drop_access_point(CAFE);
    assert!(t.wait(|| client().remembers(CAFE)));
    t.settle(Duration::from_millis(100));
    let cafe = row(&model, "Cafe").unwrap();
    assert_eq!(cafe.specific_path, CAFE);
    assert_eq!(cafe.signal, 50);

    // NetworkManager drops an access point that two scans missed; so does
    // the list.
    t.scanned_ago(0, 0);
    t.settle(Duration::from_millis(100));
    assert!(row(&model, "Cafe").is_some());
    t.scanned_ago(0, 1);
    assert!(t.wait(|| row(&model, "Cafe").is_none()));
    assert!(!client().remembers(CAFE));
}

#[test]
fn remembered_network_is_joined_once_scanned() {
    if boot_time_ms() < OLD_SCAN_MS {
        eprintln!("skipped: booted less than a minute ago");
        return;
    }
    let Some(t) = setup() else { return };
    let handler = Handler::new();
    t.scanned_ago(OLD_SCAN_MS, 0);
    let cafe_again = interfaces(vec![(ACCESS_POINT, t.nm.with(|state| state.property_map(CAFE, ACCESS_POINT)))]);
    t.drop_access_point(CAFE);
    assert!(t.wait(|| client().remembers(CAFE)));

    handler.add_and_activate_connection(WIFI_DEVICE, CAFE, "");
    assert!(t.wait(|| t.count("RequestScan") == 1));
    t.settle(Duration::from_millis(100));
    assert_eq!(t.count("AddAndActivateConnection"), 0);

    let found = "/org/freedesktop/NetworkManager/AccessPoint/7";
    t.nm.add(found, cafe_again, true);
    t.set(WIFI_DEVICE, WIRELESS, "AccessPoints", paths(&[HOME_STRONG, HOME_WEAK, HIDDEN, LIBRARY, OFFICE, found]));
    t.scanned_ago(0, 0);
    assert!(t.wait(|| t.count("AddAndActivateConnection") == 1));
    assert_eq!(path_argument(&t.last("AddAndActivateConnection"), 2), found);
    assert!(!client().remembers(CAFE));
}

#[test]
fn unreadable_profile_still_shows_its_network_in_use() {
    let Some(t) = setup() else { return };
    let model = NetworkModel::new();
    assert!(t.wait(|| model.items().len() == 5));

    let theirs = "/org/freedesktop/NetworkManager/Settings/50";
    let active_path = "/org/freedesktop/NetworkManager/ActiveConnection/50";
    t.nm.set_private(theirs);
    t.nm.add(theirs, connection_object(), true);
    t.nm.add(
        active_path,
        active(vec![
            ("Connection", path(theirs)),
            ("SpecificObject", path(CAFE)),
            ("Devices", paths(&[WIFI_DEVICE])),
            ("State", u(2)),
            ("Type", s("802-11-wireless")),
            ("Vpn", b(false)),
        ]),
        true,
    );
    t.set(WIFI_DEVICE, WIRELESS, "ActiveAccessPoint", path(CAFE));
    t.set(WIFI_DEVICE, DEVICE, "ActiveConnection", path(active_path));

    assert!(t.wait(|| row(&model, "Cafe").unwrap().connection_state == ConnectionStatus::Activated));
    assert!(row(&model, "Cafe").unwrap().connection_path.is_empty());
    assert!(!client().readable(theirs));
}

#[test]
fn joining_sends_a_typed_partial_profile() {
    let Some(t) = setup() else { return };
    let handler = Handler::new();
    handler.add_and_activate_connection(WIFI_DEVICE, OFFICE, "secret pass");
    assert!(t.wait(|| t.count("AddAndActivateConnection") == 1));

    let call = t.last("AddAndActivateConnection");
    assert_eq!(call.signature, "a{sa{sv}}oo");
    assert_eq!(path_argument(&call, 2), OFFICE);
    let settings = settings_of(&call);
    // NetworkManager fills in the SSID's bytes and the key management from
    // the access point.
    assert!(!settings.contains_key("802-11-wireless"));
    let security = &settings["802-11-wireless-security"];
    assert!(!contains(security, "key-mgmt"));
    assert_eq!(to_string(value(security, "psk")), "secret pass");
    assert_eq!(sig(security, "psk-flags"), "u");
    assert_eq!(to_uint(value(security, "psk-flags"), 0), 1);
    assert_eq!(to_string(value(&settings["connection"], "id")), "Office");
    assert_eq!(to_string_list(value(&settings["connection"], "permissions")), [Client::user_permission()]);
}

#[test]
fn failed_join_is_forgotten() {
    let Some(t) = setup() else { return };
    let handler = Handler::new();
    handler.add_and_activate_connection(WIFI_DEVICE, OFFICE, "wrong pass");
    assert!(t.wait(|| t.count("AddAndActivateConnection") == 1));
    assert!(t.wait(|| client().active_connections().len() == 2));
    let active_path = Setup::other_active();
    assert!(!active_path.is_empty());
    t.settle(Duration::from_millis(50));

    // NM_ACTIVE_CONNECTION_STATE_DEACTIVATED for NO_SECRETS.
    t.state_changed(&active_path, 4, 9);
    assert!(t.wait(|| t.count("Delete") == 1));
    assert!(t.last("Delete").path.starts_with("/org/freedesktop/NetworkManager/Settings/"));
}

#[test]
fn enterprise_join_sends_only_the_sign_in() {
    let Some(t) = setup() else { return };
    let handler = Handler::new();
    let network = handler.wireless_network(LIBRARY).unwrap();
    assert_eq!(network.device, WIFI_DEVICE);
    assert_eq!(network.name, "Library");
    assert_eq!(network.security, SecurityType::Wpa2Eap);
    assert!(handler.wireless_network("/org/freedesktop/NetworkManager/AccessPoint/99").is_none());

    handler.add_and_activate_enterprise(WIFI_DEVICE, LIBRARY, "alice", "secret");
    assert!(t.wait(|| t.count("AddAndActivateConnection") == 1));
    let call = t.last("AddAndActivateConnection");
    assert_eq!(path_argument(&call, 2), LIBRARY);
    let settings = settings_of(&call);
    // Not a hidden network: NetworkManager fills in the SSID and key
    // management.
    assert!(!settings.contains_key("802-11-wireless"));
    assert!(!settings.contains_key("802-11-wireless-security"));
    let eap = &settings["802-1x"];
    assert_eq!(to_string_list(value(eap, "eap")), ["peap", "ttls"]);
    assert_eq!(to_string(value(eap, "phase2-auth")), "mschapv2");
    assert_eq!(to_string(value(eap, "identity")), "alice");
    assert_eq!(to_string(value(eap, "password")), "secret");
    assert_eq!(sig(eap, "password-flags"), "u");
    assert_eq!(to_uint(value(eap, "password-flags"), 0), 1);

    // NetworkManager's completion took it, and made it a WPA-EAP profile
    // for that network.
    assert!(t.wait(|| client().active_connections().len() == 2));
    let profile = object_path(t.nm.property(&Setup::other_active(), ACTIVE, "Connection").as_deref());
    let stored = t.nm.settings_of(&profile);
    assert_eq!(to_bytes(value(&stored["802-11-wireless"], "ssid")), b"Library");
    assert_eq!(to_string(value(&stored["802-11-wireless-security"], "key-mgmt")), "wpa-eap");

    // A personal network is not joined this way, nor an enterprise one
    // without a user name.
    handler.add_and_activate_enterprise(WIFI_DEVICE, OFFICE, "alice", "secret");
    handler.add_and_activate_connection(WIFI_DEVICE, LIBRARY, "");
    t.settle(Duration::from_millis(100));
    assert_eq!(t.count("AddAndActivateConnection"), 1);
}

#[test]
fn hidden_network_is_spelt_out() {
    let Some(t) = setup() else { return };
    let handler = Handler::new();
    assert!(handler.add_other_connection("Garden", "", "garden pass", "wpa2-wpa3"));
    assert!(t.wait(|| t.count("AddAndActivateConnection") == 1));
    // A hidden network answers only probes that name it.
    assert_eq!(t.count("RequestScan"), 1);
    let scan = t.last("RequestScan");
    assert_eq!(scan.signature, "a{sv}");
    let options = scan.argument::<VariantMap>(0).unwrap_or_default();
    assert_eq!(to_bytes_list(value(&options, "ssids")), [b"Garden".to_vec()]);

    let settings = settings_of(&t.last("AddAndActivateConnection"));
    assert_eq!(to_bytes(value(&settings["802-11-wireless"], "ssid")), b"Garden");
    assert!(to_bool(value(&settings["802-11-wireless"], "hidden"), false));
    assert_eq!(to_string(value(&settings["802-11-wireless-security"], "key-mgmt")), "wpa-psk");
    assert_eq!(to_string_list(value(&settings["802-11-wireless-security"], "proto")), ["rsn"]);
    assert!(!handler.add_other_connection(&"x".repeat(33), "", "", "none"));
}

#[test]
fn update_keeps_what_it_does_not_change() {
    let Some(t) = setup() else { return };
    let item = ConnectionSettings::new(HOME_PROFILE);
    assert!(item.auto_connect());
    assert!(!item.available_to_other_users());

    item.set_auto_connect(false);
    // An unrelated change arriving before the profile is re-read must not
    // put the switch back to what the stale cache says.
    client().changed.fire();
    assert!(!item.auto_connect());
    assert!(t.wait(|| t.count("Update") == 1));

    let settings = settings_of(&t.last("Update"));
    assert!(!to_bool(value(&settings["connection"], "autoconnect"), true));
    assert_eq!(to_bytes(value(&settings["802-11-wireless"], "ssid")), b"Home");
    assert_eq!(sig(&settings["802-11-wireless-security"], "psk-flags"), "u");
    // A value NetworkManager sent in a container type goes back in that type.
    assert_eq!(sig(&settings["ipv4"], "address-data"), "aa{sv}");

    // The profile NetworkManager reports after the update is what the
    // switch shows.
    t.settle(Duration::from_millis(100));
    assert!(!item.auto_connect());
}

#[test]
fn ip_settings_are_saved_and_reapplied() {
    let Some(t) = setup() else { return };
    let handler = Handler::new();
    let (saved, _subscription) = collect(&handler.ip_saved);

    let home = handler.ip_form(HOME_PROFILE);
    assert_eq!(home.ipv4_method, "manual");
    assert_eq!(home.ipv4_address, "10.0.0.2");
    assert_eq!(home.ipv4_netmask, "255.255.255.0");
    assert!(handler.current_addresses(HOME_PROFILE).ipv4_address.is_empty());

    // The wired profile is up; its form offers the addresses it has now.
    let mut form = handler.ip_form(WIRED_PROFILE);
    let current = handler.current_addresses(WIRED_PROFILE);
    assert_eq!(current.ipv4_address, "192.168.1.5");
    assert_eq!(current.ipv4_netmask, "255.255.255.0");
    assert_eq!(current.ipv4_gateway, "192.168.1.1");

    form.ipv4_method = "manual".into();
    form.ipv4_address = current.ipv4_address.clone();
    form.ipv4_netmask = current.ipv4_netmask.clone();
    form.ipv4_gateway = current.ipv4_gateway.clone();
    form.automatic_dns = false;
    form.dns = "1.1.1.1".into();
    handler.save_ip(WIRED_PROFILE, &form);

    assert!(t.wait(|| saved.borrow().len() == 1));
    assert_eq!(saved.borrow()[0], WIRED_PROFILE);
    assert_eq!(t.last("Update").path, WIRED_PROFILE);
    let ipv4 = settings_of(&t.last("Update"))["ipv4"].clone();
    assert_eq!(to_string(value(&ipv4, "method")), "manual");
    assert_eq!(to_string(value(&ipv4, "gateway")), "192.168.1.1");
    assert_eq!(sig(&ipv4, "address-data"), "aa{sv}");
    assert_eq!(sig(&ipv4, "dns"), "au");
    assert!(to_bool(value(&ipv4, "ignore-auto-dns"), false));

    // The device it is up on takes the change without disconnecting.
    assert!(t.wait(|| t.count("Reapply") == 1));
    assert_eq!(t.last("Reapply").path, WIRED_DEVICE);
    assert_eq!(t.last("Reapply").signature, "a{sa{sv}}tu");
    assert_eq!(t.count("ActivateConnection"), 0);

    // A profile that isn't up is only saved.
    let mut form = handler.ip_form(HOME_PROFILE);
    form.ipv4_address = "10.0.0.3".into();
    handler.save_ip(HOME_PROFILE, &form);
    assert!(t.wait(|| saved.borrow().len() == 2));
    assert_eq!(t.count("Update"), 2);
    t.settle(Duration::from_millis(50));
    assert_eq!(t.count("Reapply"), 1);

    // Saving what is there changes nothing.
    assert!(t.wait(|| handler.ip_form(HOME_PROFILE).ipv4_address == "10.0.0.3"));
    handler.save_ip(HOME_PROFILE, &handler.ip_form(HOME_PROFILE));
    assert_eq!(saved.borrow().len(), 3);
    assert_eq!(t.count("Update"), 2);
}

#[test]
fn scans_only_devices_that_can() {
    let Some(t) = setup() else { return };
    let handler = Handler::new();
    handler.request_scan("");
    assert!(t.wait(|| t.count("RequestScan") == 1));
    assert_eq!(t.last("RequestScan").path, WIFI_DEVICE);

    t.set(WIFI_DEVICE, DEVICE, "State", u(20));
    assert!(t.wait(|| client().device_state(WIFI_DEVICE) == 20));
    handler.request_scan("");
    t.settle(Duration::from_millis(200));
    assert_eq!(t.count("RequestScan"), 1);
}

#[test]
fn switches_go_to_network_manager() {
    let Some(t) = setup() else { return };
    let enabled = EnabledConnections::new();
    assert!(enabled.is_ready());
    assert!(enabled.is_wireless_enabled());
    assert!(enabled.is_wired_available());
    assert!(enabled.is_wired_enabled());

    let handler = Handler::new();
    handler.enable_wireless(false, None);
    assert!(t.wait(|| !enabled.is_wireless_enabled()));
    // The wired device is up: turning Ethernet off disconnects it.
    handler.enable_wired(false);
    assert!(t.wait(|| t.count("Disconnect") == 1));
    assert_eq!(t.last("Disconnect").path, WIRED_DEVICE);
}

#[test]
fn disconnecting_a_wired_profile_leaves_ethernet_on() {
    let Some(t) = setup() else { return };
    let handler = Handler::new();
    handler.deactivate_connection(WIRED_PROFILE, WIRED_DEVICE);
    assert!(t.wait(|| t.count("DeactivateConnection") == 1));
    assert_eq!(path_argument(&t.last("DeactivateConnection"), 0), WIRED_ACTIVE);
    assert_eq!(t.count("Disconnect"), 0);
}

#[test]
fn hotspot_keeps_one_profile() {
    let Some(t) = setup() else { return };
    let handler = Handler::new();
    assert!(t.wait(|| handler.hotspot_capable()));
    assert!(handler.hotspot_supported());
    assert!(handler.hotspot_replaces().is_empty());
    assert!(!handler.hotspot_active());

    let configuration = HotspotConfiguration::instance();
    configuration.set_name("Desk");
    configuration.set_password("good password");
    handler.create_hotspot();
    assert!(t.wait(|| t.count("AddAndActivateConnection") == 1));

    let call = t.last("AddAndActivateConnection");
    assert_eq!(path_argument(&call, 1), WIFI_DEVICE);
    let settings = settings_of(&call);
    assert_eq!(to_string(value(&settings["802-11-wireless"], "mode")), "ap");
    assert_eq!(to_bytes(value(&settings["802-11-wireless"], "ssid")), b"Desk");
    assert_eq!(to_string(value(&settings["802-11-wireless-security"], "psk")), "good password");
    assert_eq!(to_string(value(&settings["ipv4"], "method")), "shared");
    assert!(t.wait(|| handler.hotspot_active()));

    // The next start updates that profile rather than adding another.
    t.nm.remove(&Setup::other_active());
    assert!(t.wait(|| !handler.hotspot_active()));
    configuration.set_name("Desk 2");
    handler.create_hotspot();
    assert!(t.wait(|| t.count("ActivateConnection") == 1));
    assert_eq!(t.count("AddAndActivateConnection"), 1);
    assert_eq!(to_bytes(value(&settings_of(&t.last("Update"))["802-11-wireless"], "ssid")), b"Desk 2");
    assert_eq!(path_argument(&t.last("ActivateConnection"), 0), t.last("Update").path);
    assert!(t.wait(|| handler.hotspot_active()));
}

#[test]
fn hotspot_that_never_comes_up_is_reported() {
    let Some(t) = setup() else { return };
    let handler = Handler::new();
    let failures = Rc::new(Cell::new(0));
    let count = failures.clone();
    let _subscription = handler.hotspot_failed.connect(move |_| count.set(count.get() + 1));
    handler.create_hotspot();
    assert!(t.wait(|| client().active_connections().len() == 2));
    let active_path = Setup::other_active();

    // NM_ACTIVE_CONNECTION_STATE_DEACTIVATED for DEVICE_DISCONNECTED.
    t.settle(Duration::from_millis(100));
    t.state_changed(&active_path, 4, 3);
    assert!(t.wait(|| failures.get() == 1));
}

#[test]
fn hotspot_gone_before_reply_is_reported() {
    let Some(t) = setup() else { return };
    let handler = Handler::new();
    assert!(t.wait(|| handler.hotspot_capable()));
    let failures = Rc::new(Cell::new(0));
    let count = failures.clone();
    let _subscription = handler.hotspot_failed.connect(move |_| count.set(count.get() + 1));
    t.nm.with(|state| state.flags.insert("drop activations".into(), true));
    handler.create_hotspot();
    assert!(t.wait(|| failures.get() == 1));
    assert!(!handler.hotspot_active());
}

#[test]
fn hotspot_names_the_network_it_would_end() {
    let Some(t) = setup() else { return };
    let handler = Handler::new();
    assert!(t.wait(|| handler.hotspot_capable()));

    t.nm.add(
        HOME_ACTIVE,
        active(vec![
            ("Connection", path(HOME_PROFILE)),
            ("Id", s("Home")),
            ("Devices", paths(&[WIFI_DEVICE])),
            ("State", u(2)),
            ("Type", s("802-11-wireless")),
            ("Vpn", b(false)),
        ]),
        true,
    );
    t.set(WIFI_DEVICE, DEVICE, "ActiveConnection", path(HOME_ACTIVE));
    assert!(t.wait(|| handler.hotspot_replaces() == "Home"));
    assert!(handler.hotspot_supported());

    t.nm.set_permission("org.freedesktop.NetworkManager.wifi.share.protected", "no");
    t.nm.emit(MANAGER_PATH, MANAGER, "CheckPermissions", vec![]);
    assert!(t.wait(|| !handler.hotspot_allowed()));
    assert!(!handler.hotspot_supported());
    assert!(handler.hotspot_capable());
}

#[test]
fn vpn_rows_follow_their_state() {
    let Some(t) = setup() else { return };
    let model = NetworkModel::new();
    assert!(t.wait(|| model.items().len() == 5));
    t.add_vpn(OFFICE_VPN, "Office VPN", "org.freedesktop.NetworkManager.openvpn", 3000);
    t.add_vpn(BRANCH_VPN, "Branch", "org.freedesktop.NetworkManager.l2tp", 2000);
    t.add_wireguard(HOME_VPN, "Home WG", 1000);
    assert!(t.wait(|| model.items().len() == 8));

    let office = row(&model, "Office VPN").unwrap();
    assert_eq!(office.kind, ConnectionType::Vpn);
    assert_eq!(office.vpn_type, "OpenVPN");
    assert!(office.can_activate);
    assert_eq!(office.connection_state, ConnectionStatus::Deactivated);

    // No l2tp plugin is installed in this test.
    let branch = row(&model, "Branch").unwrap();
    assert!(!branch.can_activate);
    assert!(branch.status_message.contains("network-manager-l2tp"));
    assert_eq!(row(&model, "Home WG").unwrap().vpn_type, "WireGuard");

    // The tunnel is up when the plugin says so, not when the active
    // connection exists.
    let active_path = "/org/freedesktop/NetworkManager/ActiveConnection/60";
    let mut added = active(vec![
        ("Connection", path(OFFICE_VPN)),
        ("Devices", paths(&[])),
        ("State", u(2)),
        ("Type", s("vpn")),
        ("Vpn", b(true)),
    ]);
    added.insert(VPN_CONNECTION.into(), map(vec![("VpnState", u(3))]));
    t.nm.add(active_path, added, true);
    assert!(t.wait(|| row(&model, "Office VPN").unwrap().connection_state == ConnectionStatus::Activating));
    t.set(active_path, VPN_CONNECTION, "VpnState", u(5));
    assert!(t.wait(|| row(&model, "Office VPN").unwrap().connection_state == ConnectionStatus::Activated));

    // NM_ACTIVE_CONNECTION_STATE_REASON_LOGIN_FAILED stays on the row until
    // the next try.
    t.state_changed(active_path, 4, 10);
    t.nm.remove(active_path);
    // The two signals may be shown one at a time: until the active
    // connection goes, its VpnState still says up.
    assert!(t.wait(|| {
        let office = row(&model, "Office VPN").unwrap();
        !office.status_message.is_empty() && office.connection_state == ConnectionStatus::Deactivated
    }));
}

#[test]
fn vpn_failure_is_reported() {
    let Some(t) = setup() else { return };
    let handler = Handler::new();
    let (failures, _subscription) = collect(&handler.vpn_failed);
    t.add_vpn(OFFICE_VPN, "Office VPN", "org.freedesktop.NetworkManager.openvpn", 1000);
    let active_path = "/org/freedesktop/NetworkManager/ActiveConnection/61";
    let mut added = active(vec![
        ("Connection", path(OFFICE_VPN)),
        ("Devices", paths(&[])),
        ("Id", s("Office VPN")),
        ("State", u(1)),
        ("Type", s("vpn")),
        ("Vpn", b(true)),
    ]);
    added.insert(VPN_CONNECTION.into(), map(vec![("VpnState", u(3))]));
    t.nm.add(active_path, added, true);
    assert!(t.wait(|| client().active_connections().iter().any(|path| path == active_path)));

    // NO_SECRETS (the prompt was cancelled) and USER_DISCONNECTED are not
    // failures.
    for reason in [9, 2, 10] {
        t.state_changed(active_path, 4, reason);
    }
    assert!(t.wait(|| failures.borrow().len() == 1));
    assert_eq!(failures.borrow()[0], ("Office VPN".to_owned(), nm_vpn::failure_message(10)));
}

#[test]
fn vpn_form_is_saved_in_the_profile() {
    let Some(t) = setup() else { return };
    let model = NetworkModel::new();
    t.add_vpn(OFFICE_VPN, "Office VPN", "org.freedesktop.NetworkManager.openvpn", 1000);
    assert!(t.wait(|| row(&model, "Office VPN").is_some()));
    assert!(row(&model, "Office VPN").unwrap().vpn_uses_user_name);
    assert!(row(&model, "Office VPN").unwrap().vpn_user_name.is_empty());

    let handler = Handler::new();
    let form = handler.vpn_form("", OFFICE_VPN);
    assert_eq!(form.kind, "openvpn");
    assert_eq!(form.name, "Office VPN");
    assert!(form.shared);
    assert!(!form.own_network_only);
    assert!(form.exportable);
    let mut values = Values::new();
    for item in &form.fields {
        let value = if item.field.kind == Type::Bool { if item.checked { "true".into() } else { "false".into() } } else { item.value.clone() };
        values.insert(item.field.key.clone(), value);
    }
    assert_eq!(values["connection-type"], "password");

    let (saved, _subscription) = collect(&handler.vpn_saved);
    values.insert("remote".into(), "vpn.example.com".into());
    values.insert("username".into(), "alice".into());
    let edit = VpnValues {
        name: "Office HQ".into(),
        shared: false,
        own_network_only: true,
        values: values.clone(),
        storage: [("password".to_owned(), SECRET_SYSTEM_OWNED)].into(),
        secrets: [("password".to_owned(), "s3cret".to_owned())].into(),
        ..VpnValues::default()
    };
    handler.save_vpn(OFFICE_VPN, &edit);
    assert!(t.wait(|| saved.borrow().len() == 1));
    assert_eq!(t.count("Update"), 1);
    let settings = settings_of(&t.last("Update"));
    let connection = &settings["connection"];
    assert_eq!(to_string(value(connection, "id")), "Office HQ");
    assert_eq!(to_string(value(connection, "uuid")), "office vpn");
    assert_eq!(to_string_list(value(connection, "permissions")), [Client::user_permission()]);
    assert!(to_bool(value(&settings["ipv4"], "never-default"), false));
    assert_eq!(sig(&settings["vpn"], "data"), "a{ss}");
    let data = to_string_map(value(&settings["vpn"], "data"));
    assert_eq!(data["username"], "alice");
    // Private now, so the password is the agent's rather than the system's.
    assert_eq!(data["password-flags"], "1");
    assert_eq!(to_string_map(value(&settings["vpn"], "secrets"))["password"], "s3cret");
    assert!(t.wait(|| row(&model, "Office HQ").is_some_and(|row| row.vpn_user_name == "alice")));

    let (failed, _failure) = collect(&handler.vpn_save_failed);
    values.insert("remote".into(), String::new());
    let broken = VpnValues { values, ..VpnValues::default() };
    handler.save_vpn(OFFICE_VPN, &broken);
    assert_eq!(failed.borrow().len(), 1);
    assert_eq!(t.count("Update"), 1);
}

#[test]
fn wireguard_reads_back_from_dbus() {
    let Some(t) = setup() else { return };
    let object = "/org/freedesktop/NetworkManager/Settings/33";
    let peer = map(vec![
        ("public-key", s("xTIBA5rboUvnH4htodjb6e697QjLERt1NAB4mZqp8Dg=")),
        ("preshared-key-flags", u(SECRET_SYSTEM_OWNED)),
        ("endpoint", s("vpn.example:51820")),
        ("allowed-ips", variant::string_list(&["0.0.0.0/0".into()])),
        ("persistent-keepalive", u(25)),
    ]);
    let mut v6 = vec![0u8; 16];
    v6[0] = 0xfd;
    v6[15] = 1;
    t.nm.set_settings(
        object,
        settings(vec![
            (
                "connection",
                map(vec![("id", s("Work WG")), ("uuid", s("work wg")), ("type", s("wireguard")), ("interface-name", s("wg0"))]),
            ),
            ("wireguard", map(vec![("private-key-flags", u(SECRET_SYSTEM_OWNED)), ("mtu", u(1280)), ("peers", variant::map_list(&[peer]))])),
            (
                "ipv4",
                map(vec![
                    ("method", s("manual")),
                    ("address-data", address_data("10.0.0.2")),
                    ("dns", variant::uint_list(&[0x0a000001u32.to_be()])),
                    ("dns-search", variant::string_list(&["corp.example".into()])),
                ]),
            ),
            (
                "ipv6",
                map(vec![
                    ("method", s("manual")),
                    ("address-data", crate::ip::addresses(&[("fd00::2", 64)])),
                    ("dns", variant::bytes_list(&[v6])),
                ]),
            ),
        ]),
    );
    t.nm.add(object, connection_object(), true);
    assert!(t.wait(|| !client().settings(object).is_empty()));
    let settings = client().settings(object);

    let form = nm_vpn::wireguard_form(&settings);
    assert_eq!(form.addresses, "10.0.0.2/24, fd00::2/64");
    assert_eq!(form.dns, "10.0.0.1, corp.example, fd00::1");
    assert_eq!(form.mtu, "1280");
    assert_eq!(form.peers.len(), 1);
    assert_eq!(form.peers[0].public_key, "xTIBA5rboUvnH4htodjb6e697QjLERt1NAB4mZqp8Dg=");
    assert_eq!(form.peers[0].endpoint, "vpn.example:51820");
    assert_eq!(form.peers[0].allowed_ips, "0.0.0.0/0");
    assert_eq!(form.peers[0].keepalive, "25");
    assert!(form.peers[0].has_preshared_key);

    // Saved again with the keys left empty, the retained preshared key stays.
    let edited = nm_vpn::wireguard_settings(&form, &settings).unwrap();
    let peers = to_map_list(value(&edited["wireguard"], "peers"));
    assert_eq!(peers.len(), 1);
    assert_eq!(to_uint(value(&peers[0], "preshared-key-flags"), 99), SECRET_SYSTEM_OWNED);

    let config = nm_vpn::wireguard_config(&settings);
    assert!(config.contains("Address = 10.0.0.2/24, fd00::2/64"));
    assert!(config.contains("[Peer]\nPublicKey = xTIBA5rboUvnH4htodjb6e697QjLERt1NAB4mZqp8Dg="));
    assert!(config.contains("AllowedIPs = 0.0.0.0/0"));
}

#[test]
fn vpn_added_by_hand_is_private() {
    let Some(t) = setup() else { return };
    let handler = Handler::new();
    let (added, _subscription) = collect(&handler.vpn_added);
    let branch = VpnValues {
        kind: "l2tp".into(),
        name: "Branch".into(),
        values: [("gateway", "vpn.example.com"), ("user", "alice"), ("ipsec-enabled", "true")]
            .into_iter()
            .map(|(k, v)| (k.to_owned(), v.to_owned()))
            .collect(),
        secrets: [("password", "s3cret"), ("ipsec-psk", "shared")].into_iter().map(|(k, v)| (k.to_owned(), v.to_owned())).collect(),
        ..VpnValues::default()
    };
    handler.save_vpn("", &branch);
    assert!(t.wait(|| added.borrow().len() == 1));

    let settings = settings_of(&t.last("AddConnection"));
    let connection = &settings["connection"];
    assert_eq!(to_string(value(connection, "id")), "Branch");
    assert_eq!(to_string(value(connection, "type")), "vpn");
    assert!(!to_bool(value(connection, "autoconnect"), true));
    assert_eq!(to_string_list(value(connection, "permissions")), [Client::user_permission()]);
    let vpn_setting = &settings["vpn"];
    assert_eq!(to_string(value(vpn_setting, "service-type")), "org.freedesktop.NetworkManager.l2tp");
    assert_eq!(sig(vpn_setting, "data"), "a{ss}");
    assert_eq!(sig(vpn_setting, "secrets"), "a{ss}");
    let data = to_string_map(value(vpn_setting, "data"));
    let secrets = to_string_map(value(vpn_setting, "secrets"));
    assert_eq!(data["user"], "alice");
    assert_eq!(data["password-flags"], "1");
    assert_eq!(data["ipsec-enabled"], "yes");
    assert_eq!(secrets["ipsec-psk"], "shared");
    assert_eq!(to_string(value(&settings["ipv4"], "method")), "auto");

    // Unnamed, it goes by its server; shared, it belongs to everyone.
    let pptp = VpnValues {
        kind: "pptp".into(),
        shared: true,
        values: [("gateway".to_owned(), "pptp.example.com".to_owned())].into(),
        ..VpnValues::default()
    };
    handler.save_vpn("", &pptp);
    assert!(t.wait(|| added.borrow().len() == 2));
    let second = settings_of(&t.last("AddConnection"));
    assert_eq!(to_string(value(&second["connection"], "id")), "pptp.example.com");
    assert!(to_string_list(value(&second["connection"], "permissions")).is_empty());
    assert_eq!(to_string_map(value(&second["vpn"], "data"))["password-flags"], "0");

    let (failed, _failure) = collect(&handler.vpn_add_failed);
    handler.save_vpn("", &VpnValues { kind: "openvpn".into(), ..VpnValues::default() });
    assert_eq!(failed.borrow().len(), 1);
}

#[test]
fn wireguard_imports_as_private_and_manual() {
    let Some(t) = setup() else { return };
    let directory = tempfile::tempdir().unwrap();
    let file = directory.path().join("Home Office.conf");
    std::fs::write(
        &file,
        "[Interface]\nPrivateKey = yAnz5TF+lXXJte14tji3zlMNq+hd2rYUIgJBgB3fBmk=\n\
         Address = 10.99.0.2/24\nDNS = 10.99.0.1\n\n\
         [Peer]\nPublicKey = xTIBA5rboUvnH4htodjb6e697QjLERt1NAB4mZqp8Dg=\n\
         AllowedIPs = 10.99.0.0/24\nEndpoint = 192.0.2.1:51820\n",
    )
    .unwrap();

    let handler = Handler::new();
    let (imported, _subscription) = collect(&handler.vpn_added);
    handler.import_vpn(&file.display().to_string());
    assert!(t.wait(|| imported.borrow().len() == 1));
    assert_eq!(t.count("AddConnection"), 1);

    let call = t.last("AddConnection");
    assert_eq!(call.signature, "a{sa{sv}}");
    let settings = settings_of(&call);
    let connection = &settings["connection"];
    assert_eq!(to_string(value(connection, "id")), "Home Office");
    assert!(!to_bool(value(connection, "autoconnect"), true));
    assert_eq!(to_string_list(value(connection, "permissions")), [Client::user_permission()]);
    assert_eq!(to_string(value(connection, "uuid")), imported.borrow()[0]);
    assert_eq!(sig(&settings["wireguard"], "peers"), "aa{sv}");
    assert_eq!(sig(&settings["ipv4"], "address-data"), "aa{sv}");
    assert_eq!(sig(&settings["ipv4"], "dns"), "au");
}

#[test]
fn reloads_after_restart() {
    let Some(t) = setup() else { return };
    let model = NetworkModel::new();
    assert!(t.wait(|| model.items().len() == 5));

    t.nm.release(MANAGER);
    assert!(t.wait(|| !client().ready()));
    assert!(t.wait(|| model.items().is_empty()));

    assert!(t.nm.serve(MANAGER));
    assert!(t.wait(|| client().ready()));
    assert!(t.wait(|| model.items().len() == 5));
    assert_eq!(t.count("GetManagedObjects"), 2);
}
