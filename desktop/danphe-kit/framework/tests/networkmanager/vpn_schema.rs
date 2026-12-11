// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

use std::collections::BTreeMap;

use danphe_framework::networkmanager::vpn_schema::{self as schema, FormField, Type, Values};
use danphe_framework::networkmanager::{SECRET_AGENT_OWNED, SECRET_NOT_REQUIRED, SECRET_NOT_SAVED};

type Strings = BTreeMap<String, String>;

fn strings(entries: &[(&str, &str)]) -> Strings {
    entries.iter().map(|(key, value)| (key.to_string(), value.to_string())).collect()
}

fn flags(entries: &[(&str, u32)]) -> BTreeMap<String, u32> {
    entries.iter().map(|(key, value)| (key.to_string(), *value)).collect()
}

fn form_item(kind: &str, data: &Strings, key: &str) -> FormField {
    schema::form_fields(kind, data).into_iter().find(|item| item.field.key == key).unwrap_or_default()
}

fn get(map: &Strings, key: &str) -> String {
    map.get(key).cloned().unwrap_or_default()
}

fn apply(kind: &str, values: &[(&str, &str)], storage: &[(&str, u32)], secrets: &[(&str, &str)], shared: bool, data: &mut Strings, vpn_secrets: &mut Strings) -> Result<(), String> {
    let values: Values = strings(values);
    schema::apply(kind, &values, &flags(storage), &strings(secrets), shared, data, vpn_secrets)
}

#[test]
fn every_kind_has_a_server_field() {
    assert_eq!(schema::kinds().len(), 11);
    for kind in schema::kinds() {
        let fields = schema::fields(&kind);
        assert!(!fields.is_empty(), "{kind}");
        let mut required = false;
        for field in &fields {
            required |= field.required;
            assert!(!field.key.is_empty() && !field.label.is_empty(), "{kind}");
            if field.kind == Type::Choice {
                assert!(field.choices.len() >= 2, "{kind}/{}", field.key);
            }
        }
        assert!(required, "{kind}");
    }
    assert!(schema::fields("wireguard").is_empty());
    assert!(schema::exportable("openvpn"));
    assert!(!schema::exportable("pptp"));
}

#[test]
fn required_fields_are_checked() {
    let (mut data, mut secrets) = (Strings::new(), Strings::new());
    let error = apply("openvpn", &[], &[], &[], false, &mut data, &mut secrets).unwrap_err();
    assert!(error.contains("server"));
    assert!(apply("wireguard", &[], &[], &[], false, &mut data, &mut secrets).is_err());
    let error = apply("openvpn", &[("remote", "vpn.example.com"), ("port", "70000")], &[], &[], false, &mut data, &mut secrets).unwrap_err();
    assert!(error.contains("Port"));
}

#[test]
fn open_vpn_round_trip() {
    let (mut data, mut secrets) = (Strings::new(), Strings::new());
    let values = [
        ("remote", " vpn.example.com:1194 "),
        ("connection-type", "password-tls"),
        ("username", "alice"),
        ("ca", "/etc/ca.pem"),
        ("cert", "/home/a/cert.pem"),
        ("key", "/home/a/key.pem"),
        ("proto-tcp", "true"),
        ("port", "443"),
        ("compress", "lz4"),
        ("dev-type", ""),
        // Hidden while the proxy is off: must not be written.
        ("proxy-server", "proxy.example.com"),
    ];
    apply("openvpn", &values, &[("cert-pass", SECRET_NOT_REQUIRED)], &[("password", "s3cret"), ("cert-pass", "ignored")], false, &mut data, &mut secrets)
        .unwrap();
    assert_eq!(get(&data, "remote"), "vpn.example.com:1194");
    assert_eq!(get(&data, "connection-type"), "password-tls");
    assert_eq!(get(&data, "proto-tcp"), "yes");
    assert_eq!(get(&data, "port"), "443");
    assert_eq!(get(&data, "compress"), "lz4");
    assert!(!data.contains_key("dev-type"));
    assert!(!data.contains_key("proxy-server"));
    assert_eq!(get(&data, "password-flags"), "1");
    assert_eq!(get(&data, "cert-pass-flags"), "4");
    assert_eq!(get(&secrets, "password"), "s3cret");
    assert!(!secrets.contains_key("cert-pass"));

    // Reading it back shows the same form.
    assert!(form_item("openvpn", &data, "proto-tcp").checked);
    assert_eq!(form_item("openvpn", &data, "compress").value, "lz4");
    assert_eq!(form_item("openvpn", &data, "cert-pass").storage, SECRET_NOT_REQUIRED);
    assert_eq!(form_item("openvpn", &data, "password").storage, SECRET_AGENT_OWNED);
    assert_eq!(form_item("openvpn", &data, "password").value, "");

    // A shared profile's passwords belong to the system; "ask every time" keeps none.
    let (mut shared_data, mut shared_secrets) = (Strings::new(), Strings::new());
    apply("openvpn", &values, &[("password", SECRET_NOT_SAVED)], &[("password", "typed")], true, &mut shared_data, &mut shared_secrets).unwrap();
    assert_eq!(get(&shared_data, "password-flags"), "2");
    assert_eq!(get(&shared_data, "cert-pass-flags"), "0");
    assert!(shared_secrets.is_empty());
}

#[test]
fn keys_the_form_does_not_know_stay() {
    let mut data = strings(&[("remote", "old.example.com"), ("tls-remote", "legacy"), ("cipher", "AES-256-GCM")]);
    let mut secrets = Strings::new();
    apply("openvpn", &[("remote", "new.example.com"), ("cipher", "")], &[], &[], false, &mut data, &mut secrets).unwrap();
    assert_eq!(get(&data, "remote"), "new.example.com");
    assert_eq!(get(&data, "tls-remote"), "legacy");
    assert!(!data.contains_key("cipher"));
    // A choice value from another editor is offered as itself.
    let choices = form_item("openvpn", &strings(&[("auth", "whirlpool")]), "auth").field.choices;
    assert_eq!(choices.last().unwrap().value, "whirlpool");
}

#[test]
fn ppp_options_are_inverted_and_exclusive() {
    let (mut data, mut secrets) = (Strings::new(), Strings::new());
    apply(
        "pptp",
        &[
            ("gateway", "pptp.example.com"),
            ("refuse-pap", "false"),
            ("refuse-chap", "true"),
            ("nobsdcomp", "false"),
            ("require-mppe", "require-mppe-128"),
            ("lcp-echo-interval", "true"),
        ],
        &[],
        &[],
        false,
        &mut data,
        &mut secrets,
    )
    .unwrap();
    assert_eq!(get(&data, "refuse-pap"), "yes");
    assert!(!data.contains_key("refuse-chap"));
    assert_eq!(get(&data, "nobsdcomp"), "yes");
    assert_eq!(get(&data, "require-mppe-128"), "yes");
    assert!(!data.contains_key("require-mppe"));
    assert_eq!(get(&data, "lcp-echo-interval"), "30");
    assert_eq!(get(&data, "lcp-echo-failure"), "5");

    assert!(!form_item("pptp", &data, "refuse-pap").checked);
    assert!(form_item("pptp", &data, "refuse-chap").checked);
    assert_eq!(form_item("pptp", &data, "require-mppe").value, "require-mppe-128");
    assert!(form_item("pptp", &data, "lcp-echo-interval").checked);

    // Switching encryption to "any" replaces the 128-bit key, and the echo
    // off removes both keys.
    apply(
        "pptp",
        &[("gateway", "pptp.example.com"), ("require-mppe", "require-mppe"), ("lcp-echo-interval", "false")],
        &[],
        &[],
        false,
        &mut data,
        &mut secrets,
    )
    .unwrap();
    assert_eq!(get(&data, "require-mppe"), "yes");
    assert!(!data.contains_key("require-mppe-128"));
    assert!(!data.contains_key("lcp-echo-interval"));
    assert!(!data.contains_key("lcp-echo-failure"));
}

#[test]
fn sstp_defaults_are_yes() {
    // tls-ext and refuse-pap default to yes: only turning them off writes a key.
    assert!(form_item("sstp", &Strings::new(), "tls-ext").checked);
    assert!(!form_item("sstp", &Strings::new(), "refuse-pap").checked);
    let (mut data, mut secrets) = (Strings::new(), Strings::new());
    apply(
        "sstp",
        &[("gateway", "sstp.example.com"), ("tls-ext", "false"), ("refuse-pap", "true"), ("refuse-chap", "false")],
        &[],
        &[],
        false,
        &mut data,
        &mut secrets,
    )
    .unwrap();
    assert_eq!(get(&data, "tls-ext"), "no");
    assert!(!data.contains_key("refuse-pap"));
    assert_eq!(get(&data, "refuse-chap"), "yes");
    assert!(!form_item("sstp", &data, "tls-ext").checked);
}

#[test]
fn legacy_type_keys_follow_the_flags() {
    let (mut data, mut secrets) = (Strings::new(), Strings::new());
    apply(
        "vpnc",
        &[("IPSec gateway", "vpn.example.com"), ("IPSec ID", "group"), ("IKE Authmode", "true")],
        &[("Xauth password", SECRET_NOT_SAVED), ("IPSec secret", SECRET_NOT_REQUIRED)],
        &[("Xauth password", "x")],
        false,
        &mut data,
        &mut secrets,
    )
    .unwrap();
    assert_eq!(get(&data, "xauth-password-type"), "ask");
    assert_eq!(get(&data, "ipsec-secret-type"), "unused");
    assert_eq!(get(&data, "IKE Authmode"), "hybrid");
    assert!(secrets.is_empty());
    apply(
        "libreswan",
        &[("right", "vpn.example.com"), ("rekey", "true")],
        &[("pskvalue", SECRET_AGENT_OWNED)],
        &[("pskvalue", "group")],
        false,
        &mut data,
        &mut secrets,
    )
    .unwrap();
    assert_eq!(get(&data, "pskinputmodes"), "save");
    assert_eq!(get(&data, "rekey"), "no");
    assert_eq!(get(&secrets, "pskvalue"), "group");
}

#[test]
fn forti_otp_flags_are_numbers() {
    let (mut data, mut secrets) = (Strings::new(), Strings::new());
    apply("fortisslvpn", &[("gateway", "f.example.com"), ("otp-flags", "true"), ("2fa-flags", "true")], &[], &[], false, &mut data, &mut secrets)
        .unwrap();
    assert_eq!(get(&data, "otp-flags"), "2");
    assert_eq!(get(&data, "2fa-flags"), "1");
    assert!(form_item("fortisslvpn", &data, "otp-flags").checked);
    apply("fortisslvpn", &[("gateway", "f.example.com"), ("otp-flags", "false")], &[], &[], false, &mut data, &mut secrets).unwrap();
    // Off is the absent key, which the plugin reads as flags 0.
    assert!(!data.contains_key("otp-flags"));
    assert!(!data.contains_key("2fa-flags"));
}

#[test]
fn conditions_accept_the_empty_value() {
    let fields = schema::fields("l2tp");
    let user = fields.iter().find(|field| field.key == "user").unwrap();
    assert!(schema::shown(user, &fields, &strings(&[("user-auth-type", "")])));
    assert!(!schema::shown(user, &fields, &strings(&[("user-auth-type", "tls")])));
}
