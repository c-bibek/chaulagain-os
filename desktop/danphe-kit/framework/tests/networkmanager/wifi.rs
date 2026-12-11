// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

use danphe_framework::networkmanager::wifi;
use danphe_framework::networkmanager::{SecurityType, WifiStandard};

#[test]
fn ssid_labels() {
    assert_eq!(wifi::ssid_label("Caf\u{e9}".as_bytes(), ""), "Caf\u{e9}");
    // GB18030 bytes of two Han characters, which a zh_CN system tries after UTF-8.
    assert_eq!(wifi::ssid_label(b"\xd6\xd0\xce\xc4", "zh_CN"), "\u{4e2d}\u{6587}");
    assert_eq!(wifi::ssid_label(b"Lab\0", ""), "Lab");
    assert_eq!(wifi::ssid_label(b"a\nb", ""), "a\u{fffd}b");
    // Without a matching charset the bytes read as Latin-1.
    assert_eq!(wifi::ssid_label(b"\xe9t\xe9", "en_US"), "\u{e9}t\u{e9}");
}

#[test]
fn hidden_ssids() {
    assert!(wifi::ssid_hidden(b""));
    assert!(wifi::ssid_hidden(b"\0\0\0"));
    assert!(wifi::ssid_hidden(b" "));
    assert!(!wifi::ssid_hidden(b"  "));
    assert!(!wifi::ssid_hidden(b"Home"));
}

#[test]
fn security() {
    // WEP40, WEP104, TKIP, CCMP, WPA and RSN.
    let caps = 0x1 | 0x2 | 0x4 | 0x8 | 0x10 | 0x20;
    let ccmp = 0x8 | 0x80;
    assert_eq!(wifi::security(caps, 0, 0, 0, 2), SecurityType::None);
    assert_eq!(wifi::security(caps, 1, 0, 0, 2), SecurityType::StaticWep);
    assert_eq!(wifi::security(caps, 1, 0, ccmp | 0x100, 2), SecurityType::Wpa2Psk);
    assert_eq!(wifi::security(caps, 1, 0, ccmp | 0x100 | 0x400, 2), SecurityType::Sae);
    assert_eq!(wifi::security(caps, 1, 0, ccmp | 0x200, 2), SecurityType::Wpa2Eap);
    assert_eq!(wifi::security(caps, 0, 0, 0x1000, 2), SecurityType::Owe);
    assert_eq!(wifi::security(caps, 1, 0x4 | 0x40 | 0x100, 0, 2), SecurityType::WpaPsk);
    // A device that reports no capabilities still gets a lock for a secured network.
    assert_eq!(wifi::security(0, 1, 0, ccmp | 0x100, 2), SecurityType::Wpa2Psk);
}

#[test]
fn secrets() {
    assert!(wifi::psk_valid("12345678"));
    assert!(!wifi::psk_valid("1234567"));
    assert!(wifi::psk_valid(&"a".repeat(64)));
    assert!(!wifi::psk_valid(&"g".repeat(64)));
    assert_eq!(wifi::generated_password().len(), 12);
    assert!(wifi::psk_valid(&wifi::generated_password()));
    assert_ne!(wifi::generated_password(), wifi::generated_password());
}

#[test]
fn strength() {
    assert_eq!(wifi::strength_icon(0), "network-wireless-connected-00");
    assert_eq!(wifi::strength_icon(33), "network-wireless-connected-33");
    assert_eq!(wifi::strength_icon(34), "network-wireless-connected-66");
    assert_eq!(wifi::strength_icon(90), "network-wireless-connected-100");
}

#[test]
fn ssid_bytes_cut_on_a_character() {
    let name = format!("{}\u{4e2d}", "a".repeat(31));
    assert_eq!(wifi::ssid_bytes(&name), "a".repeat(31).into_bytes());
    assert_eq!(wifi::ssid_bytes("Home"), b"Home".to_vec());
}

#[test]
fn standard_from_information_elements() {
    // Wi-Fi 7 (802.11be): HT + VHT + HE + EHT capabilities.
    let eht = [45, 2, 0, 0, 191, 2, 0, 0, 255, 2, 35, 0, 255, 2, 108, 0];
    assert_eq!(wifi::standard_from_information_elements(&eht, 5180), WifiStandard::Wifi7);
    assert_eq!(wifi::standard_label(WifiStandard::Wifi7), "Wi-Fi 7 (802.11be)");

    // Wi-Fi 6 (802.11ax) on 5 GHz and Wi-Fi 6E on 6 GHz.
    let he = [45, 2, 0, 0, 191, 2, 0, 0, 255, 2, 35, 0];
    assert_eq!(wifi::standard_from_information_elements(&he, 5180), WifiStandard::Wifi6);
    assert_eq!(wifi::standard_label(WifiStandard::Wifi6), "Wi-Fi 6 (802.11ax)");
    assert_eq!(wifi::standard_from_information_elements(&he, 5955), WifiStandard::Wifi6E);
    assert_eq!(wifi::standard_label(WifiStandard::Wifi6E), "Wi-Fi 6E (802.11ax)");

    // Wi-Fi 5 (802.11ac) and Wi-Fi 4 (802.11n).
    let vht = [45, 2, 0, 0, 191, 2, 0, 0];
    assert_eq!(wifi::standard_from_information_elements(&vht, 5180), WifiStandard::Wifi5);
    assert_eq!(wifi::standard_label(WifiStandard::Wifi5), "Wi-Fi 5 (802.11ac)");
    let ht = [45, 2, 0, 0];
    assert_eq!(wifi::standard_from_information_elements(&ht, 2412), WifiStandard::Wifi4);
    assert_eq!(wifi::standard_label(WifiStandard::Wifi4), "Wi-Fi 4 (802.11n)");

    // Legacy 802.11a/g/b.
    let rates_g = [1, 4, 0x82, 0x84, 0x8b, 0x96, 50, 2, 12, 108];
    assert_eq!(wifi::standard_from_information_elements(&rates_g, 2412), WifiStandard::Ieee80211g);
    assert_eq!(wifi::standard_label(WifiStandard::Ieee80211g), "802.11g");
    assert_eq!(wifi::standard_from_information_elements(&rates_g, 5180), WifiStandard::Ieee80211a);
    assert_eq!(wifi::standard_label(WifiStandard::Ieee80211a), "802.11a");
    let rates_b = [1, 4, 0x82, 0x84, 0x8b, 0x96];
    assert_eq!(wifi::standard_from_information_elements(&rates_b, 2412), WifiStandard::Ieee80211b);
    assert_eq!(wifi::standard_label(WifiStandard::Ieee80211b), "802.11b");

    assert_eq!(wifi::standard_from_information_elements(&[], 2412), WifiStandard::Unknown);
    assert_eq!(wifi::standard_label(WifiStandard::Unknown), "");
}
