// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Wi-Fi: SSIDs as people read them, the security an access point and an
//! adapter share, signal strength steps, passwords, and the 802.11
//! generation an access point advertises.

use std::collections::BTreeMap;

use zbus::zvariant::OwnedValue;

use super::types::*;
use crate::i18n::tr;
use crate::variant::{self, VariantMap};

// SSIDs set before UTF-8 took over are in the legacy charset of the router
// owner's language. The code pages most setup pages wrote in come before
// the ISO and KOI8 sets, and wider supersets before what they contain.
const LEGACY_CHARSETS: &[(&[&str], &[&str])] = &[
    (&["zh_cn", "zh_sg"], &["GB18030"]),
    (&["zh_tw", "zh_hk", "zh_mo"], &["BIG5-HKSCS", "EUC-TW"]),
    (&["ja"], &["CP932", "EUC-JP", "ISO-2022-JP"]),
    (&["ko"], &["CP949", "ISO-2022-KR", "JOHAB"]),
    (&["uk"], &["WINDOWS-1251", "KOI8-U"]),
    (&["ru", "be", "bg", "mk", "sr"], &["WINDOWS-1251", "KOI8-R", "ISO-8859-5"]),
    (&["cs", "hr", "hu", "pl", "ro", "sh", "sk", "sl"], &["WINDOWS-1250", "ISO-8859-2"]),
    (&["et", "lt", "lv"], &["WINDOWS-1257", "ISO-8859-13"]),
    (&["el"], &["WINDOWS-1253", "ISO-8859-7"]),
    (&["he", "iw"], &["WINDOWS-1255", "ISO-8859-8"]),
    (&["ar"], &["WINDOWS-1256", "ISO-8859-6"]),
    (&["th"], &["WINDOWS-874"]),
    (&["tr"], &["WINDOWS-1254", "ISO-8859-9"]),
];

// By language and country first, then by language alone.
fn charsets_for(language: &str) -> &'static [&'static str] {
    let mut name = if language.is_empty() { danphe_base::locale::Locale::system().name().to_owned() } else { language.to_owned() };
    if let Some(end) = name.find(['.', '@']) {
        name.truncate(end);
    }
    let name = name.to_ascii_lowercase();
    let short: String = name.chars().take(2).collect();
    for key in [name.as_str(), short.as_str()] {
        for (languages, charsets) in LEGACY_CHARSETS {
            if languages.contains(&key) {
                return charsets;
            }
        }
    }
    &[]
}

unsafe extern "C" {
    fn iconv_open(to: *const libc::c_char, from: *const libc::c_char) -> *mut libc::c_void;
    fn iconv(
        converter: *mut libc::c_void,
        input: *mut *mut libc::c_char,
        input_left: *mut usize,
        output: *mut *mut libc::c_char,
        output_left: *mut usize,
    ) -> usize;
    fn iconv_close(converter: *mut libc::c_void) -> libc::c_int;
}

// The bytes in `encoding`, as UTF-8; nothing when they are not all of it.
fn decode(bytes: &[u8], encoding: &str) -> Option<Vec<u8>> {
    let encoding = std::ffi::CString::new(encoding).ok()?;
    // SAFETY: iconv's calls with buffers of our own whose sizes are passed
    // along; the converter is closed before returning.
    unsafe {
        let converter = iconv_open(c"UTF-8".as_ptr(), encoding.as_ptr());
        if converter as isize == -1 {
            return None;
        }
        let mut input = bytes.to_vec();
        let mut output = vec![0u8; bytes.len() * 4 + 4];
        let mut in_pointer = input.as_mut_ptr().cast::<libc::c_char>();
        let mut in_left = input.len();
        let mut out_pointer = output.as_mut_ptr().cast::<libc::c_char>();
        let mut out_left = output.len();
        let result = iconv(converter, &mut in_pointer, &mut in_left, &mut out_pointer, &mut out_left);
        iconv_close(converter);
        if result == usize::MAX || in_left > 0 {
            return None;
        }
        output.truncate(output.len() - out_left);
        Some(output)
    }
}

// A control character in a label would break the line it sits in.
fn printable(text: &str) -> String {
    text.chars().map(|c| if (c as u32) < 0x20 || (0x7f..=0x9f).contains(&(c as u32)) { '\u{fffd}' } else { c }).collect()
}

/// SSIDs are bytes: a label is for display only and never goes back to
/// NetworkManager. Bytes that aren't UTF-8 are read in the charsets of the
/// language, by default the session's.
pub fn ssid_label(ssid: &[u8], language: &str) -> String {
    let bytes = ssid_key(ssid);
    if let Ok(text) = std::str::from_utf8(&bytes) {
        return printable(text);
    }
    for encoding in charsets_for(language) {
        if let Some(decoded) = decode(&bytes, encoding) {
            if let Ok(text) = String::from_utf8(decoded) {
                return printable(&text);
            }
        }
    }
    let latin1: String = bytes.iter().map(|&b| char::from(b)).collect();
    printable(&latin1)
}

/// Empty, all NUL bytes, or the single space some routers broadcast.
pub fn ssid_hidden(ssid: &[u8]) -> bool {
    ssid == b" " || ssid.iter().all(|&b| b == 0)
}

/// What two SSIDs are compared by: old kernels appended a NUL byte.
pub fn ssid_key(ssid: &[u8]) -> Vec<u8> {
    match ssid.last() {
        Some(0) => ssid[..ssid.len() - 1].to_vec(),
        _ => ssid.to_vec(),
    }
}

/// At most 32 bytes, cut on a character boundary.
pub fn ssid_bytes(name: &str) -> Vec<u8> {
    let bytes = name.as_bytes();
    if bytes.len() <= 32 {
        return bytes.to_vec();
    }
    let mut size = 32;
    while size > 0 && bytes[size] & 0xc0 == 0x80 {
        size -= 1;
    }
    bytes[..size].to_vec()
}

// A cipher an access point lists, and the adapter capability it needs.
const PAIRWISE_CIPHERS: [(u32, u32); 4] = [(PAIR_WEP40, CAP_WEP40), (PAIR_WEP104, CAP_WEP104), (PAIR_TKIP, CAP_TKIP), (PAIR_CCMP, CAP_CCMP)];
const GROUP_CIPHERS: [(u32, u32); 4] =
    [(GROUP_WEP40, CAP_WEP40), (GROUP_WEP104, CAP_WEP104), (GROUP_TKIP, CAP_TKIP), (GROUP_CCMP, CAP_CCMP)];

fn any_usable(caps: u32, flags: u32, ciphers: &[(u32, u32)]) -> bool {
    ciphers.iter().any(|(flag, capability)| flags & flag != 0 && caps & capability != 0)
}

// The adapter can take part in what a WPA or RSN element lists. With static
// WEP the keys are fixed, so only a WEP group cipher has to match.
fn ciphers_usable(caps: u32, flags: u32, static_wep: bool) -> bool {
    if static_wep {
        return any_usable(caps, flags, &GROUP_CIPHERS[..2]);
    }
    any_usable(caps, flags, &PAIRWISE_CIPHERS) && any_usable(caps, flags, &GROUP_CIPHERS)
}

// A pre-shared key needs TKIP or CCMP as the pairwise cipher.
fn psk_usable(caps: u32, flags: u32) -> bool {
    any_usable(caps, flags, &PAIRWISE_CIPHERS[2..])
}

// Whether the adapter and an access point in range can use `kind` together.
fn usable(kind: SecurityType, caps: u32, adhoc: bool, ap_flags: u32, wpa: u32, rsn: u32) -> bool {
    let privacy = ap_flags & AP_PRIVACY != 0;
    let wpa_capable = caps & CAP_WPA != 0;
    let rsn_capable = caps & CAP_RSN != 0;
    let rsn_ccmp = rsn & PAIR_CCMP != 0 && caps & CAP_CCMP != 0;
    match kind {
        SecurityType::None => !privacy && wpa == 0 && rsn == 0,
        SecurityType::StaticWep | SecurityType::Leap => {
            // LEAP works on infrastructure networks only.
            if !privacy || (adhoc && kind == SecurityType::Leap) {
                return false;
            }
            (wpa == 0 && rsn == 0) || ciphers_usable(caps, wpa, true) || ciphers_usable(caps, rsn, true)
        }
        SecurityType::DynamicWep => {
            if adhoc || rsn != 0 || !privacy {
                return false;
            }
            // Some access points also send a WPA element that offers 802.1X.
            wpa == 0 || (wpa & KEY_MGMT_8021X != 0 && ciphers_usable(caps, wpa, false))
        }
        SecurityType::WpaPsk => !adhoc && wpa_capable && wpa & KEY_MGMT_PSK != 0 && psk_usable(caps, wpa),
        SecurityType::Wpa2Psk => {
            // An ad-hoc RSN network has no key management to advertise.
            if adhoc {
                return rsn_capable && caps & CAP_IBSS_RSN != 0 && rsn_ccmp;
            }
            rsn_capable && rsn & KEY_MGMT_PSK != 0 && psk_usable(caps, rsn)
        }
        SecurityType::WpaEap => !adhoc && wpa_capable && wpa & KEY_MGMT_8021X != 0 && ciphers_usable(caps, wpa, false),
        SecurityType::Wpa2Eap => !adhoc && rsn_capable && rsn & KEY_MGMT_8021X != 0 && ciphers_usable(caps, rsn, false),
        SecurityType::Sae => !adhoc && rsn_capable && rsn & KEY_MGMT_SAE != 0 && rsn_ccmp,
        SecurityType::Owe => !adhoc && rsn_capable && rsn & (KEY_MGMT_OWE | KEY_MGMT_OWE_TM) != 0,
        SecurityType::Wpa3SuiteB192 => !adhoc && rsn_capable && rsn & KEY_MGMT_EAP_SUITE_B192 != 0,
        SecurityType::Unknown => false,
    }
}

// What the access point advertises, for devices that report no
// capabilities.
fn advertised(ap_flags: u32, wpa: u32, rsn: u32) -> SecurityType {
    if rsn & KEY_MGMT_EAP_SUITE_B192 != 0 {
        SecurityType::Wpa3SuiteB192
    } else if rsn & KEY_MGMT_SAE != 0 {
        SecurityType::Sae
    } else if rsn & KEY_MGMT_8021X != 0 {
        SecurityType::Wpa2Eap
    } else if rsn & KEY_MGMT_PSK != 0 {
        SecurityType::Wpa2Psk
    } else if wpa & KEY_MGMT_8021X != 0 {
        SecurityType::WpaEap
    } else if wpa & KEY_MGMT_PSK != 0 {
        SecurityType::WpaPsk
    } else if rsn & (KEY_MGMT_OWE | KEY_MGMT_OWE_TM) != 0 {
        SecurityType::Owe
    } else if ap_flags & AP_PRIVACY != 0 {
        SecurityType::StaticWep
    } else {
        SecurityType::None
    }
}

/// The strongest scheme both the device and the access point support; the
/// AP's flags alone when the device reports no capabilities.
pub fn security(device_capabilities: u32, ap_flags: u32, wpa_flags: u32, rsn_flags: u32, mode: u32) -> SecurityType {
    // Security level first, then how common each is.
    const ORDER: [SecurityType; 11] = [
        SecurityType::Wpa3SuiteB192,
        SecurityType::Sae,
        SecurityType::Wpa2Eap,
        SecurityType::Wpa2Psk,
        SecurityType::WpaEap,
        SecurityType::WpaPsk,
        SecurityType::StaticWep,
        SecurityType::DynamicWep,
        SecurityType::Leap,
        SecurityType::Owe,
        SecurityType::None,
    ];
    let adhoc = mode == MODE_ADHOC;
    ORDER
        .into_iter()
        .find(|kind| usable(*kind, device_capabilities, adhoc, ap_flags, wpa_flags, rsn_flags))
        .unwrap_or_else(|| advertised(ap_flags, wpa_flags, rsn_flags))
}

pub fn enterprise(kind: SecurityType) -> bool {
    matches!(kind, SecurityType::DynamicWep | SecurityType::Leap | SecurityType::WpaEap | SecurityType::Wpa2Eap | SecurityType::Wpa3SuiteB192)
}

/// Networks whose one secret the session's prompt asks for: a PSK, SAE
/// password or WEP key.
pub fn needs_password(kind: SecurityType) -> bool {
    matches!(kind, SecurityType::StaticWep | SecurityType::WpaPsk | SecurityType::Wpa2Psk | SecurityType::Sae)
}

pub fn security_label(kind: SecurityType) -> String {
    match kind {
        // TRANSLATORS: a Wi-Fi network's security type.
        SecurityType::None => tr("Insecure"),
        SecurityType::StaticWep => "WEP".into(),
        SecurityType::Leap => "LEAP".into(),
        SecurityType::DynamicWep => tr("Dynamic WEP"),
        SecurityType::WpaPsk => "WPA-PSK".into(),
        SecurityType::WpaEap => "WPA-EAP".into(),
        SecurityType::Wpa2Psk => "WPA2-PSK".into(),
        SecurityType::Wpa2Eap => "WPA2-EAP".into(),
        SecurityType::Sae => "WPA3-SAE".into(),
        SecurityType::Wpa3SuiteB192 => "WPA3-EAP-Suite-B-192".into(),
        SecurityType::Owe => "OWE".into(),
        // TRANSLATORS: a Wi-Fi network's security type.
        SecurityType::Unknown => tr("Unknown"),
    }
}

/// The 802-1x setting for signing in with a user name and password: PEAP
/// or TTLS with MSCHAPv2 inside, whichever the server offers.
pub fn password_eap(identity: &str, password: &str, password_flags: u32) -> VariantMap {
    let mut eap = VariantMap::new();
    eap.insert("eap".into(), variant::string_list(&["peap".into(), "ttls".into()]));
    eap.insert("phase2-auth".into(), variant::string("mschapv2"));
    eap.insert("identity".into(), variant::string(identity));
    eap.insert("password".into(), variant::string(password));
    eap.insert("password-flags".into(), OwnedValue::from(password_flags));
    eap
}

/// 0, 33, 66 or 100: the step of the signal icon, which the lists sort by.
pub fn strength_step(strength: i32) -> i32 {
    match strength {
        i32::MIN..=0 => 0,
        1..=33 => 33,
        34..=66 => 66,
        _ => 100,
    }
}

pub fn strength_icon(strength: i32) -> String {
    let step = strength_step(strength);
    format!("network-wireless-connected-{}{}", if step < 10 { "0" } else { "" }, step)
}

pub fn psk_valid(psk: &str) -> bool {
    if psk.len() == 64 {
        return psk.bytes().all(|c| c.is_ascii_hexdigit());
    }
    (8..=63).contains(&psk.len())
}

pub fn generated_password() -> String {
    // nmcli's alphabet, without the characters that read like others.
    const ALPHABET: &[u8] = b"234679ACDEFGHJKLMNPRTUVWXYZabcdefghijkmnopqrstuvwxyz";
    let mut password = String::new();
    while password.len() < 12 {
        let mut random = [0u8; 16];
        // SAFETY: fills the buffer of its length.
        if unsafe { libc::getrandom(random.as_mut_ptr().cast(), random.len(), 0) } != random.len() as isize {
            continue;
        }
        for byte in random {
            // Rejection sampling keeps every character equally likely.
            let limit = 256 - 256 % ALPHABET.len();
            if usize::from(byte) < limit && password.len() < 12 {
                password.push(char::from(ALPHABET[usize::from(byte) % ALPHABET.len()]));
            }
        }
    }
    password
}

/// The highest 802.11 generation advertised in a BSS's Information
/// Elements.
pub fn standard_from_information_elements(ies: &[u8], frequency_mhz: u32) -> WifiStandard {
    let (mut eht, mut he, mut vht, mut ht, mut erp, mut ofdm_rate, mut any_rate) = (false, false, false, false, false, false, false);
    let mut i = 0;
    while i + 2 <= ies.len() {
        let id = ies[i];
        let len = usize::from(ies[i + 1]);
        if i + 2 + len > ies.len() {
            break;
        }
        let data = &ies[i + 2..i + 2 + len];
        i += 2 + len;
        match id {
            // Extension element.
            255 => {
                if let Some(&extension) = data.first() {
                    if extension == 106 || extension == 108 {
                        eht = true;
                    } else if extension == 35 || extension == 36 {
                        he = true;
                    }
                }
            }
            // VHT Capabilities and Operation.
            191 | 192 => vht = true,
            // HT Capabilities and Operation.
            45 | 61 => ht = true,
            // ERP Information.
            42 => erp = true,
            // Supported and Extended Supported Rates.
            1 | 50 => {
                for entry in data {
                    let rate = entry & 0x7f;
                    // Values above 54 Mbps (108 * 500 kbps) are BSS
                    // membership selectors.
                    if rate == 0 || rate > 108 {
                        continue;
                    }
                    any_rate = true;
                    if matches!(rate, 12 | 18 | 24 | 36 | 48 | 72 | 96 | 108) {
                        ofdm_rate = true;
                    }
                }
            }
            _ => {}
        }
    }
    if eht {
        return WifiStandard::Wifi7;
    }
    if he {
        return if (5925..=7125).contains(&frequency_mhz) { WifiStandard::Wifi6E } else { WifiStandard::Wifi6 };
    }
    if vht {
        return WifiStandard::Wifi5;
    }
    if ht {
        return WifiStandard::Wifi4;
    }
    if (4900..5925).contains(&frequency_mhz) {
        return if any_rate { WifiStandard::Ieee80211a } else { WifiStandard::Unknown };
    }
    if (2400..2500).contains(&frequency_mhz) {
        if erp || ofdm_rate {
            return WifiStandard::Ieee80211g;
        }
        if any_rate {
            return WifiStandard::Ieee80211b;
        }
    }
    WifiStandard::Unknown
}

pub fn standard_label(standard: WifiStandard) -> String {
    match standard {
        WifiStandard::Wifi7 => "Wi-Fi 7 (802.11be)",
        WifiStandard::Wifi6E => "Wi-Fi 6E (802.11ax)",
        WifiStandard::Wifi6 => "Wi-Fi 6 (802.11ax)",
        WifiStandard::Wifi5 => "Wi-Fi 5 (802.11ac)",
        WifiStandard::Wifi4 => "Wi-Fi 4 (802.11n)",
        WifiStandard::Ieee80211g => "802.11g",
        WifiStandard::Ieee80211a => "802.11a",
        WifiStandard::Ieee80211b => "802.11b",
        WifiStandard::Unknown => "",
    }
    .to_owned()
}

/// Netlink's and nl80211's numbers, from <linux/netlink.h>,
/// <linux/genetlink.h> and <linux/nl80211.h>; checked against the headers
/// in a test.
pub(crate) mod netlink {
    pub const NLMSG_HDRLEN: usize = 16;
    pub const GENL_HDRLEN: usize = 4;
    pub const NLA_HDRLEN: usize = 4;
    pub const NLA_TYPE_MASK: u16 = !((1 << 15) | (1 << 14));
    pub const NLM_F_REQUEST: u16 = 1;
    pub const NLM_F_DUMP: u16 = 0x300;
    pub const NLMSG_ERROR: u16 = 2;
    pub const NLMSG_DONE: u16 = 3;
    pub const GENL_ID_CTRL: u16 = 0x10;
    pub const CTRL_CMD_GETFAMILY: u8 = 3;
    pub const CTRL_ATTR_FAMILY_ID: u16 = 1;
    pub const CTRL_ATTR_FAMILY_NAME: u16 = 2;
    pub const NL80211_CMD_GET_SCAN: u8 = 32;
    pub const NL80211_ATTR_IFINDEX: u16 = 3;
    pub const NL80211_ATTR_BSS: u16 = 47;
    pub const NL80211_BSS_BSSID: u16 = 1;
    pub const NL80211_BSS_FREQUENCY: u16 = 2;
    pub const NL80211_BSS_INFORMATION_ELEMENTS: u16 = 6;
    pub const NL80211_BSS_BEACON_IES: u16 = 11;

    pub fn align(length: usize) -> usize {
        (length + 3) & !3
    }
}

use netlink::*;

// Calls `f` with each attribute's type and payload.
fn for_each_attr<'a>(mut data: &'a [u8], mut f: impl FnMut(u16, &'a [u8])) {
    while data.len() >= NLA_HDRLEN {
        let length = usize::from(u16::from_ne_bytes([data[0], data[1]]));
        let kind = u16::from_ne_bytes([data[2], data[3]]);
        if length < NLA_HDRLEN || length > data.len() {
            break;
        }
        f(kind & NLA_TYPE_MASK, &data[NLA_HDRLEN..length]);
        let step = align(length);
        if step > data.len() {
            break;
        }
        data = &data[step..];
    }
}

// A generic netlink request: the headers, then one attribute.
fn request(kind: u16, flags: u16, sequence: u32, command: u8, version: u8, attribute: u16, payload: &[u8]) -> Vec<u8> {
    let attribute_length = NLA_HDRLEN + payload.len();
    let length = NLMSG_HDRLEN + GENL_HDRLEN + align(attribute_length);
    let mut message = vec![0u8; length];
    message[0..4].copy_from_slice(&(length as u32).to_ne_bytes());
    message[4..6].copy_from_slice(&kind.to_ne_bytes());
    message[6..8].copy_from_slice(&flags.to_ne_bytes());
    message[8..12].copy_from_slice(&sequence.to_ne_bytes());
    message[NLMSG_HDRLEN] = command;
    message[NLMSG_HDRLEN + 1] = version;
    let at = NLMSG_HDRLEN + GENL_HDRLEN;
    message[at..at + 2].copy_from_slice(&(attribute_length as u16).to_ne_bytes());
    message[at + 2..at + 4].copy_from_slice(&attribute.to_ne_bytes());
    message[at + NLA_HDRLEN..at + NLA_HDRLEN + payload.len()].copy_from_slice(payload);
    message
}

// Each message of a reply: its type and the attributes after the headers.
fn for_each_message(buffer: &[u8], mut f: impl FnMut(u16, &[u8]) -> bool) -> bool {
    let mut data = buffer;
    while data.len() >= NLMSG_HDRLEN {
        let length = u32::from_ne_bytes([data[0], data[1], data[2], data[3]]) as usize;
        let kind = u16::from_ne_bytes([data[4], data[5]]);
        if length < NLMSG_HDRLEN || length > data.len() {
            break;
        }
        if kind == NLMSG_ERROR || kind == NLMSG_DONE {
            return true;
        }
        if length > NLMSG_HDRLEN + GENL_HDRLEN && !f(kind, &data[NLMSG_HDRLEN + GENL_HDRLEN..length]) {
            return true;
        }
        let step = align(length);
        if step > data.len() {
            break;
        }
        data = &data[step..];
    }
    false
}

struct Socket(i32);

impl Drop for Socket {
    fn drop(&mut self) {
        // SAFETY: our own descriptor, closed once.
        unsafe { libc::close(self.0) };
    }
}

fn send(socket: &Socket, message: &[u8]) -> bool {
    // SAFETY: sends the message's bytes.
    unsafe { libc::send(socket.0, message.as_ptr().cast(), message.len(), 0) >= 0 }
}

fn receive(socket: &Socket, buffer: &mut [u8]) -> isize {
    // SAFETY: receives into the buffer, at most its length.
    unsafe { libc::recv(socket.0, buffer.as_mut_ptr().cast(), buffer.len(), 0) }
}

fn resolve_nl80211_family(socket: &Socket) -> u16 {
    let message = request(GENL_ID_CTRL, NLM_F_REQUEST, 1, CTRL_CMD_GETFAMILY, 1, CTRL_ATTR_FAMILY_NAME, b"nl80211\0");
    if !send(socket, &message) {
        return 0;
    }
    let mut reply = vec![0u8; 8192];
    let received = receive(socket, &mut reply);
    if received < (NLMSG_HDRLEN + GENL_HDRLEN) as isize {
        return 0;
    }
    let mut family = 0;
    for_each_message(&reply[..received as usize], |_, attributes| {
        for_each_attr(attributes, |kind, payload| {
            if kind == CTRL_ATTR_FAMILY_ID && payload.len() >= 2 {
                family = u16::from_ne_bytes([payload[0], payload[1]]);
            }
        });
        true
    });
    family
}

/// Cached nl80211 scan results for an interface, keyed by lowercase BSSID.
pub fn scan_standards(interface_name: &str) -> BTreeMap<String, WifiStandard> {
    let mut result = BTreeMap::new();
    if interface_name.is_empty() {
        return result;
    }
    let Ok(name) = std::ffi::CString::new(interface_name) else { return result };
    // SAFETY: plain system calls on a socket of our own; the structures are
    // locals of their own size.
    let socket = unsafe {
        let index = libc::if_nametoindex(name.as_ptr());
        if index == 0 {
            return result;
        }
        let fd = libc::socket(libc::AF_NETLINK, libc::SOCK_RAW | libc::SOCK_CLOEXEC, libc::NETLINK_GENERIC);
        if fd < 0 {
            return result;
        }
        let socket = Socket(fd);
        let timeout = libc::timeval { tv_sec: 0, tv_usec: 200000 };
        libc::setsockopt(fd, libc::SOL_SOCKET, libc::SO_RCVTIMEO, (&timeout as *const libc::timeval).cast(), std::mem::size_of::<libc::timeval>() as u32);
        let mut local: libc::sockaddr_nl = std::mem::zeroed();
        local.nl_family = libc::AF_NETLINK as u16;
        if libc::bind(fd, (&local as *const libc::sockaddr_nl).cast(), std::mem::size_of::<libc::sockaddr_nl>() as u32) < 0 {
            return result;
        }
        (socket, index)
    };
    let (socket, index) = socket;
    let family = resolve_nl80211_family(&socket);
    if family == 0 {
        return result;
    }
    let message = request(family, NLM_F_REQUEST | NLM_F_DUMP, 2, NL80211_CMD_GET_SCAN, 0, NL80211_ATTR_IFINDEX, &index.to_ne_bytes());
    if !send(&socket, &message) {
        return result;
    }
    let mut buffer = vec![0u8; 65536];
    loop {
        let received = receive(&socket, &mut buffer);
        if received <= 0 {
            break;
        }
        let done = for_each_message(&buffer[..received as usize], |kind, attributes| {
            if kind != family {
                return true;
            }
            for_each_attr(attributes, |kind, payload| {
                if kind != NL80211_ATTR_BSS {
                    return;
                }
                let (mut bssid, mut frequency) = (String::new(), 0u32);
                let (mut elements, mut beacon): (&[u8], &[u8]) = (&[], &[]);
                for_each_attr(payload, |kind, data| match kind {
                    NL80211_BSS_BSSID if data.len() == 6 => {
                        bssid = data.iter().map(|b| format!("{b:02x}")).collect::<Vec<_>>().join(":");
                    }
                    NL80211_BSS_FREQUENCY if data.len() >= 4 => frequency = u32::from_ne_bytes([data[0], data[1], data[2], data[3]]),
                    NL80211_BSS_INFORMATION_ELEMENTS => elements = data,
                    NL80211_BSS_BEACON_IES => beacon = data,
                    _ => {}
                });
                if bssid.is_empty() {
                    return;
                }
                let standard =
                    standard_from_information_elements(elements, frequency).max(standard_from_information_elements(beacon, frequency));
                if standard != WifiStandard::Unknown {
                    let entry = result.entry(bssid).or_default();
                    *entry = (*entry).max(standard);
                }
            });
            true
        });
        if done {
            break;
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use std::fmt::Write;

    use super::netlink::*;

    #[test]
    fn declarations_match_the_headers() {
        let mut text = String::new();
        writeln!(text, "sizeof.nlmsghdr {NLMSG_HDRLEN}").unwrap();
        writeln!(text, "const.NLMSG_HDRLEN {NLMSG_HDRLEN}").unwrap();
        writeln!(text, "const.GENL_HDRLEN {GENL_HDRLEN}").unwrap();
        writeln!(text, "const.NLA_HDRLEN {NLA_HDRLEN}").unwrap();
        writeln!(text, "const.NLA_TYPE_MASK {NLA_TYPE_MASK}").unwrap();
        writeln!(text, "const.NLM_F_REQUEST {NLM_F_REQUEST}").unwrap();
        writeln!(text, "const.NLM_F_DUMP {NLM_F_DUMP}").unwrap();
        writeln!(text, "const.NLMSG_ERROR {NLMSG_ERROR}").unwrap();
        writeln!(text, "const.NLMSG_DONE {NLMSG_DONE}").unwrap();
        writeln!(text, "const.GENL_ID_CTRL {GENL_ID_CTRL}").unwrap();
        writeln!(text, "const.CTRL_CMD_GETFAMILY {CTRL_CMD_GETFAMILY}").unwrap();
        writeln!(text, "const.CTRL_ATTR_FAMILY_ID {CTRL_ATTR_FAMILY_ID}").unwrap();
        writeln!(text, "const.CTRL_ATTR_FAMILY_NAME {CTRL_ATTR_FAMILY_NAME}").unwrap();
        writeln!(text, "const.NL80211_CMD_GET_SCAN {NL80211_CMD_GET_SCAN}").unwrap();
        writeln!(text, "const.NL80211_ATTR_IFINDEX {NL80211_ATTR_IFINDEX}").unwrap();
        writeln!(text, "const.NL80211_ATTR_BSS {NL80211_ATTR_BSS}").unwrap();
        writeln!(text, "const.NL80211_BSS_BSSID {NL80211_BSS_BSSID}").unwrap();
        writeln!(text, "const.NL80211_BSS_FREQUENCY {NL80211_BSS_FREQUENCY}").unwrap();
        writeln!(text, "const.NL80211_BSS_INFORMATION_ELEMENTS {NL80211_BSS_INFORMATION_ELEMENTS}").unwrap();
        writeln!(text, "const.NL80211_BSS_BEACON_IES {NL80211_BSS_BEACON_IES}").unwrap();
        writeln!(text, "const.INET6_ADDRSTRLEN {}", super::super::inet::INET6_ADDRSTRLEN).unwrap();
        crate::headers::check("netlink", &text, &[]);
    }
}
