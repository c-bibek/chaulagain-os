// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! VPN profiles: NetworkManager's plugins and WireGuard, their kinds, the
//! state a row shows, and WireGuard's configuration files and form.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use danphe_base::i18n::format;
use zbus::zvariant::OwnedValue;

use super::client::Client;
use super::types::*;
use super::variants::{self, *};
use super::{inet, text, vpn_schema};
use crate::i18n::tr;
use crate::variant::{self, VariantMap};

const SERVICE_PREFIX: &str = "org.freedesktop.NetworkManager.";

#[derive(Clone, Debug, Default)]
struct Plugin {
    name: String,
    services: Vec<String>,
}

struct PluginCache {
    directories: Vec<String>,
    stamps: Vec<Option<SystemTime>>,
    read: bool,
    plugins: Vec<Plugin>,
}

impl Default for PluginCache {
    fn default() -> Self {
        PluginCache {
            directories: vec!["/etc/NetworkManager/VPN".into(), "/usr/lib/NetworkManager/VPN".into()],
            stamps: Vec::new(),
            read: false,
            plugins: Vec::new(),
        }
    }
}

thread_local! {
    static CACHE: RefCell<PluginCache> = RefCell::new(PluginCache::default());
}

fn group<'a>(settings: &'a Settings, name: &str) -> Option<&'a VariantMap> {
    settings.get(name)
}

fn group_value<'a>(settings: &'a Settings, name: &str, key: &str) -> Option<&'a zbus::zvariant::Value<'static>> {
    group(settings, name).and_then(|map| variants::value(map, key))
}

// The [VPN Connection] group of a plugin's .name file.
fn read_name_file(path: &Path) -> Plugin {
    let mut plugin = Plugin::default();
    let Ok(content) = std::fs::read(path) else { return plugin };
    let content = String::from_utf8_lossy(&content);
    let mut in_group = false;
    for line in content.split('\n') {
        let line = text::trimmed(line);
        if line.starts_with('[') {
            in_group = line == "[VPN Connection]";
            continue;
        }
        let Some((key, value)) = line.split_once('=') else { continue };
        if !in_group {
            continue;
        }
        let (key, value) = (text::trimmed(key), text::trimmed(value));
        match key.as_str() {
            "name" => plugin.name = value,
            "service" => plugin.services.insert(0, value),
            "aliases" => plugin.services.extend(text::split(&value, ';')),
            _ => {}
        }
    }
    plugin
}

// Read again only when a directory changed: plugins come and go with
// packages.
fn plugins() -> Vec<Plugin> {
    CACHE.with(|cache| {
        let mut cache = cache.borrow_mut();
        let stamps: Vec<Option<SystemTime>> =
            cache.directories.iter().map(|directory| std::fs::metadata(directory).and_then(|m| m.modified()).ok()).collect();
        if cache.read && stamps == cache.stamps {
            return cache.plugins.clone();
        }
        cache.read = true;
        cache.stamps = stamps;
        let mut plugins = Vec::new();
        for directory in &cache.directories {
            let mut files: Vec<PathBuf> = match std::fs::read_dir(directory) {
                Ok(entries) => entries
                    .flatten()
                    .map(|entry| Path::new(directory).join(entry.file_name()))
                    .filter(|path| path.is_file() && path.extension().is_some_and(|e| e == "name"))
                    .collect(),
                Err(_) => Vec::new(),
            };
            files.sort();
            for file in files {
                let plugin = read_name_file(&file);
                if !plugin.name.is_empty() && !plugin.services.is_empty() {
                    plugins.push(plugin);
                }
            }
        }
        cache.plugins = plugins.clone();
        plugins
    })
}

fn short_name(service_type: &str) -> String {
    if let Some(plugin) = plugins().into_iter().find(|plugin| plugin.services.iter().any(|s| s == service_type)) {
        return plugin.name;
    }
    if let Some(rest) = service_type.strip_prefix(SERVICE_PREFIX) {
        return rest.to_owned();
    }
    service_type.rsplit('.').next().unwrap_or(service_type).to_owned()
}

fn decode_base64(text: &str) -> Option<Vec<u8>> {
    const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let data = text.trim_end_matches('=');
    if text.len() - data.len() > 2 || data.len() % 4 == 1 {
        return None;
    }
    let mut decoded = Vec::new();
    let (mut buffer, mut bits) = (0u32, 0);
    for c in data.bytes() {
        let index = ALPHABET.iter().position(|a| *a == c)? as u32;
        buffer = (buffer << 6) | index;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            decoded.push(((buffer >> bits) & 0xff) as u8);
        }
    }
    Some(decoded)
}

fn is_wireguard_key(value: &str) -> bool {
    decode_base64(value).is_some_and(|decoded| decoded.len() == 32)
}

// strtoull of the whole text in `base` (0: by its prefix), without a sign
// or leading space.
fn parse_uint(text: &str, base: u32) -> Option<u32> {
    let first = text.chars().next()?;
    if first == '-' || first == '+' || text::is_space(first) {
        return None;
    }
    let (digits, radix) = if base == 0 {
        if let Some(hex) = text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
            (hex, 16)
        } else if text.len() > 1 && text.starts_with('0') {
            (&text[1..], 8)
        } else {
            (text, 10)
        }
    } else {
        (text, base)
    };
    if digits.is_empty() {
        return if base == 0 && (text == "0x" || text == "0X") { None } else { (text == "0").then_some(0) };
    }
    let number = u64::from_str_radix(digits, radix).ok()?;
    (number <= 0xffffffff).then_some(number as u32)
}

// "address" or "address/prefix" into NetworkManager's address-data entry,
// and whether it is IPv4.
fn parse_wireguard_address(word: &str) -> Option<(VariantMap, bool)> {
    let (host, length) = match word.split_once('/') {
        Some((host, length)) => (host, Some(length)),
        None => (word, None),
    };
    let address = inet::normalized(host);
    if address.is_empty() {
        return None;
    }
    let v4 = inet::family(&address) == 4;
    let mut prefix: i64 = if v4 { 32 } else { 128 };
    if let Some(length) = length {
        let trimmed = length.trim_start_matches(text::is_space);
        let parsed: i64 = trimmed.strip_prefix('+').unwrap_or(trimmed).parse().ok().filter(|_| !length.is_empty())?;
        if parsed < 0 || parsed > if v4 { 32 } else { 128 } {
            return None;
        }
        prefix = parsed;
    }
    let mut out = VariantMap::new();
    out.insert("address".into(), variant::string(&address));
    out.insert("prefix".into(), OwnedValue::from(prefix as u32));
    Some((out, v4))
}

// Servers go by family, anything else is a search domain.
fn parse_wireguard_dns(words: &[String], dns4: &mut Vec<u32>, dns6: &mut Vec<Vec<u8>>, search: &mut Vec<String>) {
    for word in words {
        if let Some(v4) = inet::parse_ipv4(word) {
            dns4.push(v4.to_be());
        } else if let Some(v6) = inet::parse_ipv6(word) {
            dns6.push(v6.to_vec());
        } else {
            search.push(word.clone());
        }
    }
}

// host[:port] as the setting wants it: a bare IPv6 address gets brackets,
// as NetworkManager would take its last group for the port, and the port
// defaults to 51820.
fn wireguard_endpoint(server: &str) -> String {
    if server.is_empty() {
        return String::new();
    }
    let mut endpoint = server.to_owned();
    let last_colon = server.rfind(':');
    if inet::family(server) == 6 && last_colon.is_none_or(|colon| inet::family(&server[..colon]) == 0) {
        endpoint = format!("[{server}]");
    }
    if !endpoint.contains(':') || endpoint.ends_with(']') {
        endpoint.push_str(":51820");
    }
    endpoint
}

// Interface names are at most 15 characters of a few kinds.
fn wireguard_interface_name(name: &str) -> String {
    let interface: String =
        name.bytes().filter(|c| c.is_ascii_alphanumeric() || *c == b'_' || *c == b'-').take(15).map(char::from).collect();
    if interface.is_empty() { "wg0".into() } else { interface }
}

fn trimmed_words(value: &str) -> Vec<String> {
    text::split(value, ',').iter().map(|word| text::trimmed(word)).filter(|word| !word.is_empty()).collect()
}

/// A VPN profile this user may read: a NetworkManager VPN plugin's or
/// WireGuard.
pub fn is_vpn(client: &Client, connection: &str) -> bool {
    if !client.readable(connection) {
        return false;
    }
    let kind = to_string(client.setting(connection, "connection", "type").as_deref());
    if kind != "vpn" && kind != "wireguard" {
        return false;
    }
    // A port belongs to the profile it is a port of.
    to_string(client.setting(connection, "connection", "controller").as_deref()).is_empty()
        && to_string(client.setting(connection, "connection", "master").as_deref()).is_empty()
}

/// "wireguard", or the plugin's short name, e.g. "openvpn" for
/// org.freedesktop.NetworkManager.openvpn.
pub fn kind(client: &Client, connection: &str) -> String {
    if to_string(client.setting(connection, "connection", "type").as_deref()) == "wireguard" {
        return "wireguard".into();
    }
    short_name(&to_string(client.setting(connection, "vpn", "service-type").as_deref()))
}

pub fn kind_label(kind: &str) -> String {
    match kind {
        "wireguard" => "WireGuard",
        "openvpn" => "OpenVPN",
        "l2tp" => "L2TP",
        "pptp" => "PPTP",
        "sstp" => "SSTP",
        "vpnc" => "Cisco VPN",
        "openconnect" => "OpenConnect",
        "strongswan" | "libreswan" => "IPsec",
        "fortisslvpn" => "Fortinet SSL VPN",
        "" => "VPN",
        other => other,
    }
    .to_owned()
}

/// The Debian package that brings the plugin.
pub fn package(kind: &str) -> String {
    format!("network-manager-{kind}")
}

/// Whether NetworkManager has a plugin for the service, as its .name files say.
pub fn plugin_installed(service_type: &str) -> bool {
    plugins().iter().any(|plugin| plugin.services.iter().any(|s| s == service_type))
}

/// Short names of the installed plugins, for importing a file.
pub fn installed_plugins() -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for plugin in plugins() {
        if !names.contains(&plugin.name) {
            names.push(plugin.name);
        }
    }
    names
}

/// Where the .name files are looked for; tests point it elsewhere.
pub fn set_plugin_directories(directories: &[String]) {
    CACHE.with(|cache| *cache.borrow_mut() = PluginCache { directories: directories.to_vec(), ..PluginCache::default() });
}

/// The active connection of the profile, if it is up or on its way.
pub fn active_connection(client: &Client, connection: &str) -> String {
    client
        .active_connections()
        .into_iter()
        .find(|active| object_path(client.property(active, ACTIVE_INTERFACE, "Connection").as_deref()) == connection)
        .unwrap_or_default()
}

/// The status a row shows for the active connection, which for a plugin
/// VPN follows the VPN's own state.
pub fn state(client: &Client, active: &str) -> ConnectionStatus {
    if active.is_empty() || !client.has(active, ACTIVE_INTERFACE) {
        return ConnectionStatus::Deactivated;
    }
    // NM_VPN_CONNECTION_STATE_*: the tunnel is up only once the plugin says so.
    if client.has(active, VPN_CONNECTION_INTERFACE) {
        let vpn_state = to_uint(client.property(active, VPN_CONNECTION_INTERFACE, "VpnState").as_deref(), 0);
        match vpn_state {
            1..=4 => return ConnectionStatus::Activating,
            5 => return ConnectionStatus::Activated,
            6.. => return ConnectionStatus::Deactivated,
            _ => {}
        }
    }
    ConnectionStatus::from_u32(to_int(client.property(active, ACTIVE_INTERFACE, "State").as_deref(), 0) as u32)
}

/// What to tell the user about an active connection that ended for this
/// reason; empty when they ended it themselves or cancelled its password.
pub fn failure_message(reason: u32) -> String {
    // NM_ACTIVE_CONNECTION_STATE_REASON_*.
    match reason {
        1 | 2 | 9 | 11 => String::new(),
        3 => tr("The network connection was interrupted."),
        4 => tr("The VPN service stopped unexpectedly."),
        5 => tr("The VPN service returned invalid configuration."),
        6 => tr("The connection attempt timed out."),
        7 => tr("The VPN service did not start in time."),
        8 => tr("The VPN service failed to start."),
        10 => tr("Sign-in failed. Check the user name and password."),
        _ => tr("The VPN service reported an error."),
    }
}

/// The vpn.data key of the user name the plugin signs in with, if this
/// kind of VPN has one; NetworkManager's auth dialogs never ask for it, the
/// profile has to hold it.
pub fn user_name_key(service_type: &str, data: &BTreeMap<String, String>) -> String {
    let value_of = |key: &str| data.get(key).cloned().unwrap_or_default();
    let kind = short_name(service_type);
    let key = match kind.as_str() {
        "openvpn" => {
            let kind = value_of("connection-type");
            if kind == "password" || kind == "password-tls" { "username" } else { "" }
        }
        "l2tp" => {
            let kind = value_of("user-auth-type");
            if kind.is_empty() || kind == "password" { "user" } else { "" }
        }
        "pptp" | "sstp" | "fortisslvpn" => "user",
        "vpnc" => "Xauth username",
        "strongswan" if value_of("method") == "eap" => "user",
        _ => "",
    };
    key.to_owned()
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Kind {
    pub kind: String,
    pub label: String,
    pub installed: bool,
    pub package: String,
}

/// The kinds of VPN a form exists for, WireGuard first.
pub fn manual_kinds() -> Vec<Kind> {
    let mut kinds = vec![Kind { kind: "wireguard".into(), label: "WireGuard".into(), installed: true, package: package("wireguard") }];
    for kind in vpn_schema::kinds() {
        // The two IPsec plugins share a label on the list of VPNs, but not here.
        let label = match kind.as_str() {
            "strongswan" => "IPsec (strongSwan)".to_owned(),
            "libreswan" => "IPsec (Libreswan)".to_owned(),
            "ssh" => "SSH".to_owned(),
            "iodine" => tr("DNS tunnel (iodine)"),
            other => kind_label(other),
        };
        kinds.push(Kind { installed: plugin_installed(&format!("{SERVICE_PREFIX}{kind}")), package: package(&kind), kind, label });
    }
    kinds
}

/// Whether a file's start reads as a wg-quick configuration.
pub fn is_wireguard_config(content: &str) -> bool {
    content.contains("[Interface]") && content.contains("PrivateKey")
}

#[derive(Copy, Clone, PartialEq, Eq)]
enum Section {
    None,
    Interface,
    Peer,
}

/// A WireGuard profile from a wg-quick configuration, read as
/// NetworkManager's nm_conn_wireguard_import() reads it; Err with the
/// message when it isn't one. The id is `name`, and the interface is named
/// after it.
pub fn wireguard_profile(content: &str, name: &str) -> Result<Settings, String> {
    let mut section = Section::None;
    let mut private_key = String::new();
    let (mut listen_port, mut fwmark, mut mtu) = (0u32, 0u32, 0u32);
    let mut peer_routes = true;
    let mut addresses: [Vec<VariantMap>; 2] = [Vec::new(), Vec::new()];
    let (mut dns4, mut dns6, mut search) = (Vec::new(), Vec::new(), Vec::new());
    let mut peers: Vec<VariantMap> = Vec::new();

    // Like `wg setconf`: whitespace anywhere is dropped and '#' starts a
    // comment.
    for (index, raw) in content.split('\n').enumerate() {
        let number = index + 1;
        let line: String = raw.split('#').next().unwrap_or("").chars().filter(|c| !text::is_space(*c)).collect();
        if line.is_empty() {
            continue;
        }
        if text::equals_ignoring_case(&line, "[Interface]") {
            section = Section::Interface;
            continue;
        }
        if text::equals_ignoring_case(&line, "[Peer]") {
            section = Section::Peer;
            peers.push(VariantMap::new());
            continue;
        }
        let (field, value) = match line.split_once('=') {
            Some((field, value)) => (field.to_owned(), value.to_owned()),
            None => (line.clone(), String::new()),
        };
        let words = text::split(&value, ',');
        // TRANSLATORS: {key} is a WireGuard setting as written in the file, such as "PrivateKey".
        let invalid = format(&tr("Line {line} has an invalid {key}."), &[("line", &number.to_string()), ("key", &field)]);
        let is = |name: &str| text::equals_ignoring_case(&field, name);
        let mut ok = true;

        if section == Section::Interface && is("PrivateKey") {
            if !is_wireguard_key(&value) {
                return Err(invalid);
            }
            private_key = value;
        } else if section == Section::Interface && is("Address") {
            for word in &words {
                let Some((address, v4)) = parse_wireguard_address(word) else { return Err(invalid) };
                addresses[if v4 { 0 } else { 1 }].push(address);
            }
        } else if section == Section::Interface && is("DNS") {
            parse_wireguard_dns(&words, &mut dns4, &mut dns6, &mut search);
        } else if section == Section::Interface && is("MTU") {
            match parse_uint(&value, 10) {
                Some(parsed) => mtu = parsed,
                None => ok = false,
            }
        } else if section == Section::Interface && is("ListenPort") {
            match parse_uint(&value, 10) {
                Some(parsed) => {
                    listen_port = parsed;
                    ok = parsed <= 0xffff;
                }
                None => ok = false,
            }
        } else if section == Section::Interface && is("FwMark") {
            fwmark = 0;
            if value != "off" {
                match parse_uint(&value, 0) {
                    Some(parsed) => fwmark = parsed,
                    None => ok = false,
                }
            }
        } else if section == Section::Interface && is("Table") {
            // Route tables by number or name aren't carried over; "off"
            // means no routes.
            peer_routes = value != "off";
        } else if section == Section::Interface
            && (is("PreUp") || is("PreDown") || is("PostUp") || is("PostDown") || is("SaveConfig"))
        {
            // No scripts are run.
        } else if section == Section::Peer && is("PublicKey") {
            ok = is_wireguard_key(&value);
            peers.last_mut().unwrap().insert("public-key".into(), variant::string(&value));
        } else if section == Section::Peer && is("PresharedKey") {
            ok = is_wireguard_key(&value);
            let peer = peers.last_mut().unwrap();
            peer.insert("preshared-key".into(), variant::string(&value));
            peer.insert("preshared-key-flags".into(), OwnedValue::from(SECRET_SYSTEM_OWNED));
        } else if section == Section::Peer && is("Endpoint") {
            ok = value.contains(':');
            peers.last_mut().unwrap().insert("endpoint".into(), variant::string(&value));
        } else if section == Section::Peer && is("AllowedIPs") {
            let peer = peers.last_mut().unwrap();
            let mut allowed = to_string_list(variants::value(peer, "allowed-ips"));
            allowed.extend(words.iter().cloned());
            peer.insert("allowed-ips".into(), variant::string_list(&allowed));
        } else if section == Section::Peer && is("PersistentKeepalive") {
            let mut seconds = 0;
            if value != "off" {
                match parse_uint(&value, 10) {
                    Some(parsed) => seconds = parsed,
                    None => ok = false,
                }
            }
            ok = ok && seconds <= 0xffff;
            peers.last_mut().unwrap().insert("persistent-keepalive".into(), OwnedValue::from(seconds));
        } else {
            return Err(format(&tr("Line {line} isn't part of a WireGuard configuration."), &[("line", &number.to_string())]));
        }
        if !ok {
            return Err(invalid);
        }
    }

    if private_key.is_empty() {
        return Err(tr("The configuration has no private key."));
    }
    if peers.iter().any(|peer| !variants::contains(peer, "public-key")) {
        return Err(tr("A peer has no public key."));
    }

    let mut profile = Settings::new();
    let mut connection = VariantMap::new();
    connection.insert("id".into(), variant::string(name));
    connection.insert("uuid".into(), variant::string(&text::new_uuid()));
    connection.insert("type".into(), variant::string("wireguard"));
    connection.insert("interface-name".into(), variant::string(&wireguard_interface_name(name)));
    profile.insert("connection".into(), connection);
    let mut wireguard = VariantMap::new();
    wireguard.insert("private-key".into(), variant::string(&private_key));
    wireguard.insert("private-key-flags".into(), OwnedValue::from(SECRET_SYSTEM_OWNED));
    wireguard.insert("listen-port".into(), OwnedValue::from(listen_port));
    wireguard.insert("fwmark".into(), OwnedValue::from(fwmark));
    wireguard.insert("mtu".into(), OwnedValue::from(mtu));
    wireguard.insert("peer-routes".into(), OwnedValue::from(peer_routes));
    wireguard.insert("peers".into(), variant::map_list(&peers));
    profile.insert("wireguard".into(), wireguard);
    for family in 0..2 {
        profile.insert(if family == 0 { "ipv4" } else { "ipv6" }.into(), ip_group(&addresses[family], family, &dns4, &dns6, &search));
    }
    Ok(profile)
}

// A family's ip setting for WireGuard: its addresses, and the name servers
// of its family. DNS needs an address of its family; without search
// domains, the server answers for every name, as wg-quick has it.
fn ip_group(addresses: &[VariantMap], family: usize, dns4: &[u32], dns6: &[Vec<u8>], search: &[String]) -> VariantMap {
    let mut ip = VariantMap::new();
    ip.insert("method".into(), variant::string(if addresses.is_empty() { "disabled" } else { "manual" }));
    if !addresses.is_empty() {
        ip.insert("address-data".into(), variant::map_list(addresses));
        let has_dns = if family == 0 { !dns4.is_empty() } else { !dns6.is_empty() };
        if has_dns {
            ip.insert("dns".into(), if family == 0 { variant::uint_list(dns4) } else { variant::bytes_list(dns6) });
            let domains = if search.is_empty() { vec!["~".to_owned()] } else { search.to_vec() };
            ip.insert("dns-search".into(), variant::string_list(&domains));
        }
    }
    ip
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WireGuardPeer {
    pub public_key: String,
    /// Empty: the stored one, if any, is kept while has_preshared_key says so.
    pub preshared_key: String,
    pub has_preshared_key: bool,
    pub endpoint: String,
    /// Comma-separated.
    pub allowed_ips: String,
    /// Seconds; empty for off.
    pub keepalive: String,
}

impl Default for WireGuardPeer {
    fn default() -> Self {
        WireGuardPeer {
            public_key: String::new(),
            preshared_key: String::new(),
            has_preshared_key: false,
            endpoint: String::new(),
            allowed_ips: String::new(),
            keepalive: String::new(),
        }
    }
}

/// A WireGuard profile as its form shows it, the text as typed: numbers
/// empty for automatic or off, addresses and DNS comma-separated.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WireGuardForm {
    /// The profile's name, applied when not empty.
    pub name: String,
    pub interface_name: String,
    /// A secret: empty keeps the stored one.
    pub private_key: String,
    pub addresses: String,
    pub dns: String,
    pub listen_port: String,
    pub fwmark: String,
    pub mtu: String,
    pub peer_routes: bool,
    pub peers: Vec<WireGuardPeer>,
}

impl Default for WireGuardForm {
    fn default() -> Self {
        WireGuardForm {
            name: String::new(),
            interface_name: String::new(),
            private_key: String::new(),
            addresses: String::new(),
            dns: String::new(),
            listen_port: String::new(),
            fwmark: String::new(),
            mtu: String::new(),
            peer_routes: true,
            peers: Vec::new(),
        }
    }
}

pub fn wireguard_form(settings: &Settings) -> WireGuardForm {
    let empty = VariantMap::new();
    let wireguard = group(settings, "wireguard").unwrap_or(&empty);
    let mut addresses = Vec::new();
    let mut dns: Vec<String> = Vec::new();
    for family in ["ipv4", "ipv6"] {
        for address in to_map_list(group_value(settings, family, "address-data")) {
            addresses.push(format!("{}/{}", to_string(variants::value(&address, "address")), to_uint(variants::value(&address, "prefix"), 0)));
        }
        if family == "ipv4" {
            for server in to_uint_list(group_value(settings, family, "dns")) {
                dns.push(inet::format_ipv4(u32::from_be(server)));
            }
        } else {
            for server in to_bytes_list(group_value(settings, family, "dns")) {
                let mut bytes = server[..server.len().min(16)].to_vec();
                bytes.resize(16, 0);
                dns.push(inet::format_ipv6_bytes(&bytes));
            }
        }
        // Both families carry the same search domains.
        for domain in to_string_list(group_value(settings, family, "dns-search")) {
            if domain != "~" && !dns.contains(&domain) {
                dns.push(domain);
            }
        }
    }

    let mut form = WireGuardForm::default();
    for peer in to_map_list(variants::value(wireguard, "peers")) {
        let keepalive = to_uint(variants::value(&peer, "persistent-keepalive"), 0);
        form.peers.push(WireGuardPeer {
            public_key: to_string(variants::value(&peer, "public-key")),
            has_preshared_key: variants::contains(&peer, "preshared-key")
                || (variants::contains(&peer, "preshared-key-flags")
                    && to_uint(variants::value(&peer, "preshared-key-flags"), 0) & SECRET_NOT_REQUIRED == 0),
            endpoint: to_string(variants::value(&peer, "endpoint")),
            allowed_ips: to_string_list(variants::value(&peer, "allowed-ips")).join(", "),
            keepalive: if keepalive > 0 { keepalive.to_string() } else { String::new() },
            ..WireGuardPeer::default()
        });
    }
    let number = |key: &str| {
        let number = to_uint(variants::value(wireguard, key), 0);
        if number > 0 { number.to_string() } else { String::new() }
    };
    form.interface_name = to_string(group_value(settings, "connection", "interface-name"));
    form.addresses = addresses.join(", ");
    form.dns = dns.join(", ");
    form.listen_port = number("listen-port");
    form.fwmark = number("fwmark");
    form.mtu = number("mtu");
    form.peer_routes = !variants::contains(wireguard, "peer-routes") || to_bool(variants::value(wireguard, "peer-routes"), false);
    form
}

/// The profile the form describes, over `existing` when a profile is
/// edited. Err with the message when a value is invalid.
pub fn wireguard_settings(form: &WireGuardForm, existing: &Settings) -> Result<Settings, String> {
    let empty = VariantMap::new();
    let stored = group(existing, "wireguard").unwrap_or(&empty);
    let private_key = text::trimmed(&form.private_key);
    if private_key.is_empty() && !variants::contains(stored, "private-key-flags") {
        return Err(tr("Enter the private key."));
    }
    if !private_key.is_empty() && !is_wireguard_key(&private_key) {
        return Err(tr("The private key isn't a WireGuard key."));
    }

    let mut addresses: [Vec<VariantMap>; 2] = [Vec::new(), Vec::new()];
    for word in trimmed_words(&form.addresses) {
        let Some((address, v4)) = parse_wireguard_address(&word) else {
            return Err(format(&tr("{address} isn't an address with a prefix, like 10.0.0.2/24."), &[("address", &word)]));
        };
        addresses[if v4 { 0 } else { 1 }].push(address);
    }
    if addresses[0].is_empty() && addresses[1].is_empty() {
        return Err(tr("Enter the address."));
    }

    let (mut dns4, mut dns6, mut search) = (Vec::new(), Vec::new(), Vec::new());
    parse_wireguard_dns(&trimmed_words(&form.dns), &mut dns4, &mut dns6, &mut search);

    let mut listen_port = 0;
    if !form.listen_port.is_empty() {
        match parse_uint(&form.listen_port, 10).filter(|port| *port <= 0xffff) {
            Some(port) => listen_port = port,
            None => return Err(tr("The listen port must be a number up to 65535.")),
        }
    }
    let mut fwmark = 0;
    if !form.fwmark.is_empty() {
        match parse_uint(&form.fwmark, 0) {
            Some(mark) => fwmark = mark,
            None => return Err(tr("The firewall mark must be a number.")),
        }
    }
    let mut mtu = 0;
    if !form.mtu.is_empty() {
        match parse_uint(&form.mtu, 10) {
            Some(value) => mtu = value,
            None => return Err(tr("The MTU must be a number.")),
        }
    }

    let stored_peers = to_map_list(variants::value(stored, "peers"));
    if form.peers.is_empty() {
        return Err(tr("Add the server as a peer."));
    }
    let mut peers = Vec::new();
    for form_peer in &form.peers {
        let public_key = text::trimmed(&form_peer.public_key);
        if !is_wireguard_key(&public_key) {
            return Err(tr("A peer's public key isn't a WireGuard key."));
        }
        let mut peer = VariantMap::new();
        peer.insert("public-key".into(), variant::string(&public_key));
        let preshared_key = text::trimmed(&form_peer.preshared_key);
        let keep_preshared_key = stored_peers.iter().any(|stored_peer| {
            to_string(variants::value(stored_peer, "public-key")) == public_key && variants::contains(stored_peer, "preshared-key-flags")
        });
        if !preshared_key.is_empty() {
            if !is_wireguard_key(&preshared_key) {
                return Err(tr("A peer's preshared key isn't a WireGuard key."));
            }
            peer.insert("preshared-key".into(), variant::string(&preshared_key));
            peer.insert("preshared-key-flags".into(), OwnedValue::from(SECRET_SYSTEM_OWNED));
        } else if keep_preshared_key && form_peer.has_preshared_key {
            peer.insert("preshared-key-flags".into(), OwnedValue::from(SECRET_SYSTEM_OWNED));
        }
        let endpoint = wireguard_endpoint(&text::trimmed(&form_peer.endpoint));
        if !endpoint.is_empty() {
            peer.insert("endpoint".into(), variant::string(&endpoint));
        }
        let allowed = trimmed_words(&form_peer.allowed_ips);
        for word in &allowed {
            if parse_wireguard_address(word).is_none() {
                return Err(format(&tr("{address} isn't a network, like 10.0.0.0/24."), &[("address", word)]));
            }
        }
        let allowed = if allowed.is_empty() { vec!["0.0.0.0/0".to_owned(), "::/0".to_owned()] } else { allowed };
        peer.insert("allowed-ips".into(), variant::string_list(&allowed));
        let mut seconds = 0;
        if !form_peer.keepalive.is_empty() {
            match parse_uint(&form_peer.keepalive, 10).filter(|seconds| *seconds <= 0xffff) {
                Some(value) => seconds = value,
                None => return Err(tr("The keepalive must be a number of seconds up to 65535.")),
            }
        }
        peer.insert("persistent-keepalive".into(), OwnedValue::from(seconds));
        peers.push(peer);
    }

    let mut profile = existing.clone();
    let mut connection = profile.get("connection").cloned().unwrap_or_default();
    if !variants::contains(&connection, "uuid") {
        connection.insert("uuid".into(), variant::string(&text::new_uuid()));
        connection.insert("type".into(), variant::string("wireguard"));
    }
    let name = text::trimmed(&form.name);
    if !name.is_empty() {
        connection.insert("id".into(), variant::string(&name));
    }
    let interface_name = text::trimmed(&form.interface_name);
    let interface_source = if interface_name.is_empty() { to_string(variants::value(&connection, "id")) } else { interface_name };
    connection.insert("interface-name".into(), variant::string(&wireguard_interface_name(&interface_source)));
    profile.insert("connection".into(), connection);

    let mut wireguard = stored.clone();
    if !private_key.is_empty() {
        wireguard.insert("private-key".into(), variant::string(&private_key));
    }
    wireguard.insert("private-key-flags".into(), OwnedValue::from(SECRET_SYSTEM_OWNED));
    wireguard.insert("listen-port".into(), OwnedValue::from(listen_port));
    wireguard.insert("fwmark".into(), OwnedValue::from(fwmark));
    wireguard.insert("mtu".into(), OwnedValue::from(mtu));
    wireguard.insert("peer-routes".into(), OwnedValue::from(form.peer_routes));
    wireguard.insert("peers".into(), variant::map_list(&peers));
    profile.insert("wireguard".into(), wireguard);

    for family in 0..2 {
        let key = if family == 0 { "ipv4" } else { "ipv6" };
        let mut ip = profile.get(key).cloned().unwrap_or_default();
        for remove in ["address-data", "addresses", "dns", "dns-search", "gateway"] {
            ip.remove(remove);
        }
        let fresh = ip_group(&addresses[family], family, &dns4, &dns6, &search);
        ip.extend(fresh);
        profile.insert(key.into(), ip);
    }
    Ok(profile)
}

/// The profile as a wg-quick file, with its secrets when `settings` holds
/// them.
pub fn wireguard_config(settings: &Settings) -> String {
    let form = wireguard_form(settings);
    let empty = VariantMap::new();
    let wireguard = group(settings, "wireguard").unwrap_or(&empty);
    let mut out = String::from("[Interface]\n");
    out += &format!("PrivateKey = {}\n", to_string(variants::value(wireguard, "private-key")));
    out += &format!("Address = {}\n", form.addresses);
    if !form.dns.is_empty() {
        out += &format!("DNS = {}\n", form.dns);
    }
    if !form.listen_port.is_empty() {
        out += &format!("ListenPort = {}\n", form.listen_port);
    }
    if !form.fwmark.is_empty() {
        out += &format!("FwMark = {}\n", form.fwmark);
    }
    if !form.mtu.is_empty() {
        out += &format!("MTU = {}\n", form.mtu);
    }
    if !form.peer_routes {
        out += "Table = off\n";
    }
    for peer in to_map_list(variants::value(wireguard, "peers")) {
        out += &format!("\n[Peer]\nPublicKey = {}\n", to_string(variants::value(&peer, "public-key")));
        if variants::contains(&peer, "preshared-key") {
            out += &format!("PresharedKey = {}\n", to_string(variants::value(&peer, "preshared-key")));
        }
        if variants::contains(&peer, "endpoint") {
            out += &format!("Endpoint = {}\n", to_string(variants::value(&peer, "endpoint")));
        }
        let allowed = to_string_list(variants::value(&peer, "allowed-ips"));
        if !allowed.is_empty() {
            out += &format!("AllowedIPs = {}\n", allowed.join(", "));
        }
        let keepalive = to_uint(variants::value(&peer, "persistent-keepalive"), 0);
        if keepalive != 0 {
            out += &format!("PersistentKeepalive = {keepalive}\n");
        }
    }
    out
}
