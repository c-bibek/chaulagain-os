// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

use danphe_framework::networkmanager::variants::*;
use danphe_framework::networkmanager::vpn::{self, WireGuardForm, WireGuardPeer};
use danphe_framework::networkmanager::Settings;
use danphe_framework::variant;

const OPENVPN: &str = "org.freedesktop.NetworkManager.openvpn";

/// Only OpenVPN's plugin is installed, while this lives.
pub struct Plugins {
    _directory: tempfile::TempDir,
}

impl Drop for Plugins {
    fn drop(&mut self) {
        vpn::set_plugin_directories(&["/etc/NetworkManager/VPN".into(), "/usr/lib/NetworkManager/VPN".into()]);
    }
}

/// The plugins are looked for per thread, so each test sets them.
pub fn openvpn_only() -> Plugins {
    let directory = tempfile::tempdir().unwrap();
    std::fs::write(
        directory.path().join("nm-openvpn-service.name"),
        "[VPN Connection]\nname=openvpn\nservice=org.freedesktop.NetworkManager.openvpn\n\
         program=/usr/libexec/nm-openvpn-service\n\n[libnm]\nplugin=libnm-vpn-plugin-openvpn.so\n",
    )
    .unwrap();
    vpn::set_plugin_directories(&[directory.path().display().to_string()]);
    Plugins { _directory: directory }
}

fn strings(entries: &[(&str, &str)]) -> std::collections::BTreeMap<String, String> {
    entries.iter().map(|(key, value)| (key.to_string(), value.to_string())).collect()
}

const PRIVATE_KEY: &str = "yAnz5TF+lXXJte14tji3zlMNq+hd2rYUIgJBgB3fBmk=";
const PUBLIC_KEY: &str = "xTIBA5rboUvnH4htodjb6e697QjLERt1NAB4mZqp8Dg=";

fn group<'a>(settings: &'a Settings, name: &str) -> &'a danphe_framework::variant::VariantMap {
    &settings[name]
}

#[test]
fn reads_installed_plugins() {
    let _plugins = openvpn_only();
    assert_eq!(vpn::installed_plugins(), ["openvpn"]);
    assert!(vpn::plugin_installed(OPENVPN));
    assert!(!vpn::plugin_installed("org.freedesktop.NetworkManager.l2tp"));
    assert_eq!(vpn::package("l2tp"), "network-manager-l2tp");
}

#[test]
fn user_names() {
    let _plugins = openvpn_only();
    assert_eq!(vpn::user_name_key(OPENVPN, &strings(&[("connection-type", "password")])), "username");
    assert_eq!(vpn::user_name_key(OPENVPN, &strings(&[("connection-type", "tls")])), "");
    assert_eq!(vpn::user_name_key("org.freedesktop.NetworkManager.l2tp", &strings(&[])), "user");
    assert_eq!(vpn::user_name_key("org.freedesktop.NetworkManager.vpnc", &strings(&[])), "Xauth username");
}

#[test]
fn kinds_by_hand() {
    let _plugins = openvpn_only();
    let kinds = vpn::manual_kinds();
    assert_eq!(kinds.len(), 12);
    assert_eq!(kinds[0].kind, "wireguard");
    assert!(kinds[0].installed);
    assert_eq!(kinds[1].kind, "openvpn");
    assert!(kinds[1].installed);
    assert!(kinds.iter().filter(|kind| kind.kind == "l2tp").all(|kind| !kind.installed));
}

#[test]
fn wireguard_by_hand() {
    let form = WireGuardForm {
        name: "Home".into(),
        private_key: PRIVATE_KEY.into(),
        addresses: "10.0.0.2/24, fd00::2".into(),
        dns: "10.0.0.1, corp.example".into(),
        mtu: "1420".into(),
        peer_routes: false,
        peers: vec![WireGuardPeer { public_key: PUBLIC_KEY.into(), endpoint: "2001:db8::1".into(), keepalive: "25".into(), ..Default::default() }],
        ..Default::default()
    };
    let profile = vpn::wireguard_settings(&form, &Settings::new()).unwrap();
    assert_eq!(to_string(value(group(&profile, "connection"), "id")), "Home");
    assert_eq!(to_string(value(group(&profile, "connection"), "interface-name")), "Home");
    assert_eq!(to_uint(value(group(&profile, "wireguard"), "mtu"), 0), 1420);
    assert!(!to_bool(value(group(&profile, "wireguard"), "peer-routes"), true));
    let peers = to_map_list(value(group(&profile, "wireguard"), "peers"));
    assert_eq!(peers.len(), 1);
    assert_eq!(to_string(value(&peers[0], "endpoint")), "[2001:db8::1]:51820");
    assert_eq!(to_string_list(value(&peers[0], "allowed-ips")), ["0.0.0.0/0", "::/0"]);
    assert_eq!(to_uint(value(&peers[0], "persistent-keepalive"), 0), 25);
    assert_eq!(to_string(value(group(&profile, "ipv6"), "method")), "manual");
    assert_eq!(to_string_list(value(group(&profile, "ipv4"), "dns-search")), ["corp.example"]);

    // The form reads back as it was filled, minus the secrets.
    let back = vpn::wireguard_form(&profile);
    assert_eq!(back.addresses, "10.0.0.2/24, fd00::2/128");
    assert_eq!(back.dns, "10.0.0.1, corp.example");
    assert_eq!(back.private_key, "");
    assert_eq!(back.mtu, "1420");
    assert_eq!(back.peers.len(), 1);
    assert_eq!(back.peers[0].endpoint, "[2001:db8::1]:51820");
    assert!(!back.peers[0].has_preshared_key);

    // Edited with the keys left empty, the stored ones stay; the written
    // file is one the reader takes back.
    let mut edit_form = back.clone();
    edit_form.name = "Home 2".into();
    edit_form.addresses = "10.0.0.3/24".into();
    let edited = vpn::wireguard_settings(&edit_form, &profile).unwrap();
    assert_eq!(to_string(value(group(&edited, "connection"), "uuid")), to_string(value(group(&profile, "connection"), "uuid")));
    assert_eq!(to_string(value(group(&edited, "connection"), "id")), "Home 2");
    assert_eq!(to_string(value(group(&edited, "wireguard"), "private-key")), PRIVATE_KEY);
    assert_eq!(to_string(value(group(&edited, "ipv6"), "method")), "disabled");

    let config = vpn::wireguard_config(&profile);
    assert!(config.contains("Table = off\n"));
    assert!(config.contains("PersistentKeepalive = 25\n"));
    let reread = vpn::wireguard_profile(&config, "Home").unwrap();
    assert!(variant::equal(&group(&reread, "wireguard")["peers"], &group(&profile, "wireguard")["peers"]));
    assert!(variant::maps_equal(group(&reread, "ipv4"), group(&profile, "ipv4")));

    let short = WireGuardForm { private_key: "short".into(), ..Default::default() };
    assert!(!vpn::wireguard_settings(&short, &Settings::new()).unwrap_err().is_empty());
    let no_peer = WireGuardForm { peers: vec![], ..form.clone() };
    assert!(vpn::wireguard_settings(&no_peer, &Settings::new()).is_err());
    let bad_address = WireGuardForm { addresses: "10.0.0.2/40".into(), ..form.clone() };
    assert!(vpn::wireguard_settings(&bad_address, &Settings::new()).is_err());
}

#[test]
fn wireguard_search_domains_survive_saves() {
    let form = WireGuardForm {
        private_key: PRIVATE_KEY.into(),
        addresses: "10.0.0.2/24, fd00::2/64".into(),
        dns: "10.0.0.1, fd00::1, corp.example".into(),
        peers: vec![WireGuardPeer { public_key: PUBLIC_KEY.into(), ..Default::default() }],
        ..Default::default()
    };
    let mut profile = vpn::wireguard_settings(&form, &Settings::new()).unwrap();
    assert_eq!(to_string_list(value(group(&profile, "ipv6"), "dns-search")), ["corp.example"]);
    for _ in 0..2 {
        let back = vpn::wireguard_form(&profile);
        assert_eq!(back.dns, "10.0.0.1, corp.example, fd00::1");
        profile = vpn::wireguard_settings(&back, &profile).unwrap();
        assert_eq!(to_string_list(value(group(&profile, "ipv4"), "dns-search")), ["corp.example"]);
        assert_eq!(to_string_list(value(group(&profile, "ipv6"), "dns-search")), ["corp.example"]);
    }
}

#[test]
fn failures() {
    // NM_ACTIVE_CONNECTION_STATE_REASON_USER_DISCONNECTED and _NO_SECRETS say nothing.
    assert_eq!(vpn::failure_message(2), "");
    assert_eq!(vpn::failure_message(9), "");
    assert_ne!(vpn::failure_message(10), "");
}

#[test]
fn reads_wireguard() {
    let config = "[Interface]\n\
                  PrivateKey = yAnz5TF+lXXJte14tji3zlMNq+hd2rYUIgJBgB3fBmk=  # mine\n\
                  Address = 10.99.0.2/24, fd00::2\n\
                  DNS = 10.99.0.1, corp.example\n\
                  \n\
                  [Peer]\n\
                  PublicKey = xTIBA5rboUvnH4htodjb6e697QjLERt1NAB4mZqp8Dg=\n\
                  AllowedIPs = 10.99.0.0/24, 10.98.0.0/24\n\
                  Endpoint = vpn.example.com:51820\n\
                  PersistentKeepalive = 25\n";
    assert!(vpn::is_wireguard_config(config));
    let profile = vpn::wireguard_profile(config, "Cafe (Tokyo)").unwrap();
    assert_eq!(to_string(value(group(&profile, "connection"), "id")), "Cafe (Tokyo)");
    assert_eq!(to_string(value(group(&profile, "connection"), "interface-name")), "CafeTokyo");
    let peers = to_map_list(value(group(&profile, "wireguard"), "peers"));
    assert_eq!(peers.len(), 1);
    assert_eq!(to_string_list(value(&peers[0], "allowed-ips")), ["10.99.0.0/24", "10.98.0.0/24"]);
    assert_eq!(variant::signature(value(&peers[0], "persistent-keepalive").unwrap()), "u");
    let ipv4 = group(&profile, "ipv4");
    assert_eq!(to_string(value(ipv4, "method")), "manual");
    assert_eq!(to_uint(value(&to_map_list(value(ipv4, "address-data"))[0], "prefix"), 0), 24);
    assert_eq!(to_string_list(value(ipv4, "dns-search")), ["corp.example"]);
    assert_eq!(to_uint(value(&to_map_list(value(group(&profile, "ipv6"), "address-data"))[0], "prefix"), 0), 128);
}

#[test]
fn rejects_what_is_not_wireguard() {
    assert!(!vpn::wireguard_profile("[Interface]\nPrivateKey = short\n", "x").unwrap_err().is_empty());
    assert!(vpn::wireguard_profile(&format!("[Interface]\nPrivateKey = {PRIVATE_KEY}\nFoo = 1\n"), "x").is_err());
    assert!(!vpn::is_wireguard_config("client\nremote vpn.example.com 1194\n"));
}
