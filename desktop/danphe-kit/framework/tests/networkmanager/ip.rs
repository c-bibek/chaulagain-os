// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

use danphe_framework::networkmanager::Settings;
use danphe_framework::networkmanager::ip;
use danphe_framework::networkmanager::variants::*;
use danphe_framework::variant::{self, VariantMap};
use zbus::zvariant::OwnedValue;

pub fn addresses(entries: &[(&str, u32)]) -> OwnedValue {
    let list: Vec<VariantMap> = entries
        .iter()
        .map(|(address, prefix)| VariantMap::from([("address".into(), variant::string(address)), ("prefix".into(), OwnedValue::from(*prefix))]))
        .collect();
    variant::map_list(&list)
}

pub fn group(entries: Vec<(&str, OwnedValue)>) -> VariantMap {
    entries.into_iter().map(|(key, value)| (key.to_owned(), value)).collect()
}

fn s(text: &str) -> OwnedValue {
    variant::string(text)
}

fn automatic_profile() -> Settings {
    Settings::from([
        ("connection".into(), group(vec![("id", s("Home"))])),
        (
            "ipv4".into(),
            group(vec![("method", s("auto")), ("address-data", addresses(&[])), ("addresses", zbus::zvariant::Value::from(Vec::<Vec<u32>>::new()).try_to_owned().unwrap())]),
        ),
        ("ipv6".into(), group(vec![("method", s("auto"))])),
    ])
}

fn method_values(methods: &[ip::Method]) -> Vec<String> {
    methods.iter().map(|method| method.value.clone()).collect()
}

fn sig(map: &VariantMap, key: &str) -> String {
    value(map, key).map(variant::signature).unwrap_or_default()
}

#[test]
fn reads_an_automatic_profile() {
    let form = ip::form(&automatic_profile());
    assert_eq!(form.ipv4_method, "auto");
    assert_eq!(form.ipv4_address, "");
    assert!(form.automatic_dns);
    assert_eq!(form.dns, "");
    assert_eq!(method_values(&form.ipv4_methods), ["auto", "manual", "disabled"]);
    assert_eq!(form.ipv4_methods[0].label, "Automatic (DHCP)");
    assert_eq!(form.ipv6_methods[0].label, "Automatic");

    // A profile without an ipv6 setting is "auto" once NetworkManager normalizes it.
    let mut profile = automatic_profile();
    profile.remove("ipv6");
    assert_eq!(ip::form(&profile).ipv6_method, "auto");
}

#[test]
fn reads_a_manual_profile() {
    let mut profile = automatic_profile();
    profile.insert(
        "ipv4".into(),
        group(vec![
            ("method", s("manual")),
            ("address-data", addresses(&[("192.168.1.20", 24), ("10.0.0.2", 8)])),
            ("gateway", s("192.168.1.1")),
            ("dns", variant::uint_list(&[0x01010101u32.to_be()])),
            ("ignore-auto-dns", OwnedValue::from(true)),
        ]),
    );
    let mut server = vec![0u8; 16];
    server[0] = 0x26;
    server[1] = 0x06;
    server[15] = 1;
    profile.insert("ipv6".into(), group(vec![("method", s("ignore")), ("dns", variant::bytes_list(&[server]))]));

    let form = ip::form(&profile);
    assert_eq!(form.ipv4_address, "192.168.1.20");
    assert_eq!(form.ipv4_netmask, "255.255.255.0");
    assert_eq!(form.ipv4_gateway, "192.168.1.1");
    assert!(!form.automatic_dns);
    assert_eq!(form.dns, "1.1.1.1, 2606::1");
    // A method the form doesn't offer stays a choice while the profile has it.
    assert_eq!(method_values(&form.ipv6_methods), ["auto", "manual", "disabled", "ignore"]);
    assert_eq!(form.ipv6_methods.last().unwrap().label, "Left to the System");
}

#[test]
fn prefers_dns_data() {
    let mut profile = automatic_profile();
    let ipv4 = profile.get_mut("ipv4").unwrap();
    ipv4.insert("dns".into(), variant::uint_list(&[0x01010101u32.to_be()]));
    ipv4.insert("dns-data".into(), variant::string_list(&["1.1.1.1#one.one.one.one".into()]));
    assert_eq!(ip::form(&profile).dns, "1.1.1.1#one.one.one.one");
}

#[test]
fn checks_the_form() {
    // Name, method, address, netmask, gateway, servers, complete, message.
    let cases = [
        ("automatic", "auto", "", "", "", "", true, false),
        ("manual, empty", "manual", "", "", "", "", false, false),
        ("manual, no netmask", "manual", "192.168.1.20", "", "", "", false, false),
        ("manual", "manual", "192.168.1.20", "255.255.255.0", "192.168.1.1", "", true, false),
        ("prefix length", "manual", "192.168.1.20", "24", "", "", true, false),
        ("prefix with slash", "manual", "192.168.1.20", "/24", "", "", true, false),
        ("short address", "manual", "192.168.1", "24", "", "", false, true),
        ("octet too big", "manual", "192.168.1.256", "24", "", "", false, true),
        ("no host", "manual", "0.0.0.0", "24", "", "", false, true),
        ("holes in the netmask", "manual", "192.168.1.20", "255.0.255.0", "", "", false, true),
        ("prefix too long", "manual", "192.168.1.20", "33", "", "", false, true),
        ("IPv6 router", "manual", "192.168.1.20", "24", "fe80::1", "", false, true),
        ("servers", "auto", "", "", "", "1.1.1.1, 8.8.8.8 2606:4700::1111", true, false),
        ("server name", "auto", "", "", "", "1.1.1.1#one.one.one.one", true, false),
        ("not a server", "auto", "", "", "", "dns.example", false, true),
        ("IPv4 server, IPv4 off", "disabled", "", "", "", "1.1.1.1", false, true),
        ("IPv6 server, IPv4 off", "disabled", "", "", "", "2606:4700::1111", true, false),
    ];
    for (name, method, address, netmask, gateway, dns, complete, message) in cases {
        let mut form = ip::form(&automatic_profile());
        form.ipv4_method = method.into();
        form.ipv4_address = address.into();
        form.ipv4_netmask = netmask.into();
        form.ipv4_gateway = gateway.into();
        form.dns = dns.into();
        let result = ip::check(&form);
        assert_eq!(result.complete, complete, "{name}");
        assert_eq!(!result.message.is_empty(), message, "{name}");
    }
}

#[test]
fn checks_ipv6() {
    let mut form = ip::form(&automatic_profile());
    form.ipv6_method = "manual".into();
    form.ipv6_address = "2001:db8::20".into();
    // The usual prefix length when none is given.
    assert!(ip::check(&form).complete);
    form.ipv6_prefix = "129".into();
    assert!(!ip::check(&form).complete);
    form.ipv6_prefix = "64".into();
    form.ipv6_address = "fe80::1%eth0".into();
    assert!(!ip::check(&form).message.is_empty());
    form.ipv6_address = "192.168.1.20".into();
    assert!(!ip::check(&form).message.is_empty());
}

#[test]
fn writes_a_manual_setup() {
    let existing = automatic_profile();
    let mut form = ip::form(&existing);
    form.ipv4_method = "manual".into();
    form.ipv4_address = " 192.168.1.20 ".into();
    form.ipv4_netmask = "255.255.255.0".into();
    form.ipv4_gateway = "192.168.1.1".into();

    let (profile, changed) = ip::settings(&form, &existing).unwrap();
    assert!(changed);
    let ipv4 = &profile["ipv4"];
    assert_eq!(to_string(value(ipv4, "method")), "manual");
    assert_eq!(to_string(value(ipv4, "gateway")), "192.168.1.1");
    // The daemon would take the deprecated key over the new one.
    assert!(!contains(ipv4, "addresses"));
    assert_eq!(sig(ipv4, "address-data"), "aa{sv}");
    let data = to_map_list(value(ipv4, "address-data"));
    assert_eq!(data.len(), 1);
    assert_eq!(to_string(value(&data[0], "address")), "192.168.1.20");
    assert_eq!(sig(&data[0], "prefix"), "u");
    assert_eq!(to_uint(value(&data[0], "prefix"), 0), 24);
    // Only what changed is written.
    assert!(variant::maps_equal(&profile["ipv6"], &existing["ipv6"]));
    assert!(!contains(ipv4, "ignore-auto-dns"));

    // The form read back from what was written is the same, so saving it
    // again changes nothing.
    let (_, changed) = ip::settings(&ip::form(&profile), &profile).unwrap();
    assert!(!changed);
}

#[test]
fn keeps_further_addresses() {
    let mut existing = automatic_profile();
    existing.insert(
        "ipv4".into(),
        group(vec![("method", s("manual")), ("address-data", addresses(&[("192.168.1.20", 24), ("10.0.0.2", 8)]))]),
    );
    let mut form = ip::form(&existing);
    form.ipv4_address = "192.168.1.30".into();
    let (profile, _) = ip::settings(&form, &existing).unwrap();
    let data = to_map_list(value(&profile["ipv4"], "address-data"));
    assert_eq!(data.len(), 2);
    assert_eq!(to_string(value(&data[0], "address")), "192.168.1.30");
    assert_eq!(to_string(value(&data[1], "address")), "10.0.0.2");

    // Back to automatic: no addresses of its own.
    form.ipv4_method = "auto".into();
    let (automatic, _) = ip::settings(&form, &existing).unwrap();
    assert!(!contains(&automatic["ipv4"], "address-data"));
    assert!(!contains(&automatic["ipv4"], "gateway"));
}

#[test]
fn writes_name_servers() {
    let existing = automatic_profile();
    let mut form = ip::form(&existing);
    form.automatic_dns = false;
    form.dns = "1.1.1.1,8.8.8.8  2606:4700::1111".into();
    let (profile, changed) = ip::settings(&form, &existing).unwrap();
    assert!(changed);

    let ipv4 = &profile["ipv4"];
    assert_eq!(sig(ipv4, "dns"), "au");
    assert_eq!(to_uint_list(value(ipv4, "dns")), [0x01010101u32.to_be(), 0x08080808u32.to_be()]);
    assert_eq!(sig(ipv4, "ignore-auto-dns"), "b");
    assert!(to_bool(value(ipv4, "ignore-auto-dns"), false));

    let ipv6 = &profile["ipv6"];
    assert_eq!(sig(ipv6, "dns"), "aay");
    let servers = to_bytes_list(value(ipv6, "dns"));
    assert_eq!(servers, [b"\x26\x06\x47\x00\0\0\0\0\0\0\0\0\0\0\x11\x11".to_vec()]);
    assert!(to_bool(value(ipv6, "ignore-auto-dns"), false));

    // The same servers written differently are no change.
    let mut form = ip::form(&profile);
    assert_eq!(form.dns, "1.1.1.1, 8.8.8.8, 2606:4700::1111");
    form.dns = "1.1.1.1 8.8.8.8, 2606:4700::1111".into();
    let (_, changed) = ip::settings(&form, &profile).unwrap();
    assert!(!changed);

    // Emptied, the keys go.
    form.dns = String::new();
    form.automatic_dns = true;
    let (cleared, changed) = ip::settings(&form, &profile).unwrap();
    assert!(changed);
    assert!(!contains(&cleared["ipv4"], "dns"));
    assert!(!contains(&cleared["ipv6"], "dns"));
    assert!(!to_bool(value(&cleared["ipv4"], "ignore-auto-dns"), true));
}

#[test]
fn automatic_dns_of_an_ipv6_only_profile() {
    let mut existing = automatic_profile();
    existing.insert("ipv4".into(), group(vec![("method", s("disabled"))]));
    let mut form = ip::form(&existing);
    assert!(form.automatic_dns);
    form.automatic_dns = false;
    form.dns = "2606:4700::1111".into();
    let (profile, _) = ip::settings(&form, &existing).unwrap();
    assert!(to_bool(value(&profile["ipv6"], "ignore-auto-dns"), false));

    // Read back, the switch is off as saved, and another server keeps it off.
    let mut form = ip::form(&profile);
    assert!(!form.automatic_dns);
    form.dns = "2001:4860:4860::8888".into();
    let (edited, _) = ip::settings(&form, &profile).unwrap();
    assert!(to_bool(value(&edited["ipv6"], "ignore-auto-dns"), false));
}

#[test]
fn writes_dns_data_where_it_came_from() {
    let mut existing = automatic_profile();
    let ipv4 = existing.get_mut("ipv4").unwrap();
    ipv4.insert("dns".into(), variant::uint_list(&[0x01010101u32.to_be()]));
    ipv4.insert("dns-data".into(), variant::string_list(&["1.1.1.1".into()]));
    let mut form = ip::form(&existing);
    form.dns = "9.9.9.9#dns.quad9.net".into();
    let (profile, _) = ip::settings(&form, &existing).unwrap();
    let ipv4 = &profile["ipv4"];
    // Sending both, the daemon would take the old "dns".
    assert!(!contains(ipv4, "dns"));
    assert_eq!(to_string_list(value(ipv4, "dns-data")), ["9.9.9.9#dns.quad9.net"]);
}

#[test]
fn turns_a_family_off() {
    let mut existing = automatic_profile();
    existing.get_mut("ipv6").unwrap().insert("dns-search".into(), variant::string_list(&["example.com".into()]));
    let mut form = ip::form(&existing);
    form.ipv6_method = "disabled".into();
    let (profile, _) = ip::settings(&form, &existing).unwrap();
    let ipv6 = &profile["ipv6"];
    assert_eq!(to_string(value(ipv6, "method")), "disabled");
    // NetworkManager refuses search domains for a family that is off.
    assert!(!contains(ipv6, "dns-search"));
}

#[test]
fn refuses_an_incomplete_form() {
    let mut form = ip::form(&automatic_profile());
    form.ipv4_method = "manual".into();
    let error = ip::settings(&form, &automatic_profile()).unwrap_err();
    assert!(!error.is_empty());
}
