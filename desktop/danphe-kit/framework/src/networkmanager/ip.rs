// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! A profile's addressing as its form shows it, the text as typed, and the
//! profile a form writes.

use danphe_base::i18n::format;
use zbus::zvariant::{OwnedValue, Value};

use super::client::Client;
use super::types::*;
use super::variants::*;
use super::{inet, text, vpn};
use crate::i18n::tr;
use crate::variant::{self, VariantMap};

const IPV4: &str = "ipv4";
const IPV6: &str = "ipv6";

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Method {
    /// NetworkManager's.
    pub value: String,
    pub label: String,
}

/// A profile's addressing as its form shows it, the text as typed. Only
/// the first address of a family is shown.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Form {
    pub ipv4_method: String,
    pub ipv4_address: String,
    pub ipv4_netmask: String,
    pub ipv4_gateway: String,
    pub ipv6_method: String,
    pub ipv6_address: String,
    pub ipv6_prefix: String,
    pub ipv6_gateway: String,
    pub automatic_dns: bool,
    /// Comma-separated.
    pub dns: String,
    /// The choices, with a method the form doesn't offer kept when the
    /// profile has it.
    pub ipv4_methods: Vec<Method>,
    pub ipv6_methods: Vec<Method>,
}

impl Default for Form {
    fn default() -> Self {
        Form {
            ipv4_method: String::new(),
            ipv4_address: String::new(),
            ipv4_netmask: String::new(),
            ipv4_gateway: String::new(),
            ipv6_method: String::new(),
            ipv6_address: String::new(),
            ipv6_prefix: String::new(),
            ipv6_gateway: String::new(),
            automatic_dns: true,
            dns: String::new(),
            ipv4_methods: Vec::new(),
            ipv6_methods: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Check {
    pub complete: bool,
    /// What is wrong with a value that was typed; a required value left
    /// empty only makes the form incomplete.
    pub message: String,
}

fn group<'a>(settings: &'a Settings, name: &str) -> Option<&'a VariantMap> {
    settings.get(name)
}

fn group_value<'a>(settings: &'a Settings, name: &str, key: &str) -> Option<&'a Value<'static>> {
    group(settings, name).and_then(|map| value(map, key))
}

fn method_of(settings: &Settings, family: &str) -> String {
    // A profile without the setting gets "auto" from NetworkManager's
    // normalization.
    let method = to_string(group_value(settings, family, "method"));
    if method.is_empty() { "auto".into() } else { method }
}

fn method_label(method: &str, v4: bool) -> String {
    match method {
        "auto" => {
            if v4 {
                tr("Automatic (DHCP)")
            } else {
                tr("Automatic")
            }
        }
        "manual" => tr("Manual"),
        "disabled" => tr("Off"),
        "dhcp" => tr("DHCP Only"),
        "link-local" => tr("Link-Local Only"),
        "shared" => tr("Shared to Other Computers"),
        "ignore" => tr("Left to the System"),
        other => other.to_owned(),
    }
}

fn methods(current: &str, v4: bool) -> Vec<Method> {
    let mut values = vec!["auto".to_owned(), "manual".to_owned(), "disabled".to_owned()];
    if !values.iter().any(|value| value == current) {
        values.push(current.to_owned());
    }
    values.into_iter().map(|value| Method { label: method_label(&value, v4), value }).collect()
}

/// Whether the family takes name servers: it asks the network for its
/// addresses, or has its own. "shared" takes addresses, but its name
/// servers are the shared ones.
pub fn configurable(method: &str) -> bool {
    matches!(method, "auto" | "manual" | "dhcp")
}

fn host_address(value: &str, v4: bool) -> bool {
    if v4 {
        return inet::parse_ipv4(value).is_some_and(|address| address != 0 && address != 0xffffffff);
    }
    // A scope such as "%eth0" would be a link-local address on one interface.
    inet::parse_ipv6(value).is_some_and(|address| address.iter().any(|byte| *byte != 0))
}

// strtol of the whole text.
fn whole_number(text: &str) -> Option<i64> {
    let trimmed = text.trim_start_matches(text::is_space);
    let unsigned = trimmed.strip_prefix('+').unwrap_or(trimmed);
    if unsigned.is_empty() {
        return None;
    }
    unsigned.parse().ok()
}

// "255.255.255.0", or a prefix length, with or without its slash.
fn parse_prefix(value: &str, v4: bool) -> i32 {
    let prefix = value.strip_prefix('/').unwrap_or(value);
    if !prefix.is_empty() {
        if let Some(length) = whole_number(prefix) {
            return if length >= 1 && length <= if v4 { 32 } else { 128 } { length as i32 } else { -1 };
        }
    }
    let mask = if v4 { inet::parse_ipv4(value) } else { None };
    let Some(mask) = mask.filter(|mask| *mask != 0) else { return -1 };
    // The ones must come first: 255.0.255.0 is no netmask.
    let host_bits = !mask;
    if host_bits & host_bits.wrapping_add(1) != 0 {
        return -1;
    }
    mask.count_ones() as i32
}

fn netmask(prefix: u32) -> String {
    if prefix == 0 || prefix > 32 {
        return String::new();
    }
    inet::format_ipv4(0xffffffffu32 << (32 - prefix))
}

fn dns_words(value: &str) -> Vec<String> {
    value.split(|c: char| c == ',' || text::is_space(c)).filter(|word| !word.is_empty()).map(str::to_owned).collect()
}

// A name server with the server name DNS over TLS checks, as dns-data
// writes it.
fn dns_address(word: &str) -> &str {
    word.split('#').next().unwrap_or("")
}

fn dns_servers(settings: &Settings) -> Vec<String> {
    let mut servers = Vec::new();
    for family in [IPV4, IPV6] {
        let ip = group(settings, family);
        // NetworkManager 1.56 sends both; its daemon takes "dns" when a
        // client sends both.
        if ip.is_some_and(|ip| contains(ip, "dns-data")) {
            servers.extend(to_string_list(group_value(settings, family, "dns-data")));
        } else if family == IPV4 {
            // Network byte order.
            for server in to_uint_list(group_value(settings, family, "dns")) {
                servers.push(inet::format_ipv4(u32::from_be(server)));
            }
        } else {
            for server in to_bytes_list(group_value(settings, family, "dns")) {
                let address = inet::format_ipv6_bytes(&server);
                if !address.is_empty() {
                    servers.push(address);
                }
            }
        }
    }
    servers
}

/// The profile's addressing as its form shows it.
pub fn form(settings: &Settings) -> Form {
    let mut form = Form::default();
    for v4 in [true, false] {
        let family = if v4 { IPV4 } else { IPV6 };
        let method = method_of(settings, family);
        let addresses = to_map_list(group_value(settings, family, "address-data"));
        let first = addresses.first().cloned().unwrap_or_default();
        let length = to_uint(value(&first, "prefix"), 0);
        if v4 {
            form.ipv4_methods = methods(&method, true);
            form.ipv4_method = method;
            form.ipv4_address = to_string(value(&first, "address"));
            form.ipv4_netmask = netmask(length);
            form.ipv4_gateway = to_string(group_value(settings, family, "gateway"));
        } else {
            form.ipv6_methods = methods(&method, false);
            form.ipv6_method = method;
            form.ipv6_address = to_string(value(&first, "address"));
            form.ipv6_prefix = if length != 0 { length.to_string() } else { String::new() };
            form.ipv6_gateway = to_string(group_value(settings, family, "gateway"));
        }
    }
    // The switch stands for both families; IPv4's decides when they differ,
    // unless IPv4 takes no name servers and so keeps a value nothing writes.
    let dns_family = if configurable(&form.ipv4_method) || !configurable(&form.ipv6_method) { IPV4 } else { IPV6 };
    form.automatic_dns = !to_bool(group_value(settings, dns_family, "ignore-auto-dns"), false);
    form.dns = dns_servers(settings).join(", ");
    form
}

/// The addresses an active profile has now, in the form's address fields,
/// for filling in a manual form.
pub fn current_addresses(client: &Client, connection: &str) -> Form {
    // Read off the device, as the details rows are.
    let mut current = Form::default();
    let active = vpn::active_connection(client, connection);
    let devices = to_string_list(client.property(&active, ACTIVE_INTERFACE, "Devices").as_deref());
    let Some(device) = devices.first() else { return current };

    let ip4 = object_path(client.property(device, DEVICE_INTERFACE, "Ip4Config").as_deref());
    let addresses4 = to_map_list(client.property(&ip4, IP4_CONFIG_INTERFACE, "AddressData").as_deref());
    if let Some(first) = addresses4.first() {
        current.ipv4_address = to_string(value(first, "address"));
        current.ipv4_netmask = netmask(to_uint(value(first, "prefix"), 0));
        current.ipv4_gateway = to_string(client.property(&ip4, IP4_CONFIG_INTERFACE, "Gateway").as_deref());
    }

    // The global address, not the link-local one every interface has.
    let ip6 = object_path(client.property(device, DEVICE_INTERFACE, "Ip6Config").as_deref());
    for address in to_map_list(client.property(&ip6, IP6_CONFIG_INTERFACE, "AddressData").as_deref()) {
        let host = to_string(value(&address, "address"));
        if inet::is_link_local(&host) {
            continue;
        }
        current.ipv6_address = inet::normalized(&host);
        current.ipv6_prefix = to_uint(value(&address, "prefix"), 0).to_string();
        current.ipv6_gateway = to_string(client.property(&ip6, IP6_CONFIG_INTERFACE, "Gateway").as_deref());
        break;
    }
    current
}

pub fn check(form: &Form) -> Check {
    let mut complete = true;
    let mut message = String::new();
    let mut fail = |text: String| {
        if message.is_empty() {
            message = text;
        }
    };

    for v4 in [true, false] {
        if text::trimmed(if v4 { &form.ipv4_method } else { &form.ipv6_method }) != "manual" {
            continue;
        }
        let address = text::trimmed(if v4 { &form.ipv4_address } else { &form.ipv6_address });
        let length = text::trimmed(if v4 { &form.ipv4_netmask } else { &form.ipv6_prefix });
        let gateway = text::trimmed(if v4 { &form.ipv4_gateway } else { &form.ipv6_gateway });
        if address.is_empty() {
            complete = false;
        } else if !host_address(&address, v4) {
            let pattern = if v4 { tr("{address} isn't an IPv4 address.") } else { tr("{address} isn't an IPv6 address.") };
            fail(format(&pattern, &[("address", &address)]));
        }
        // IPv6 has a usual prefix length; an IPv4 network has none to assume.
        if length.is_empty() && v4 {
            complete = false;
        } else if !length.is_empty() && parse_prefix(&length, v4) < 0 {
            fail(if v4 {
                format(&tr("{mask} isn't a subnet mask."), &[("mask", &length)])
            } else {
                tr("The prefix length must be a number from 1 to 128.")
            });
        }
        if !gateway.is_empty() && !host_address(&gateway, v4) {
            fail(format(&tr("{address} isn't a router address."), &[("address", &gateway)]));
        }
    }

    let ipv4_dns = configurable(&text::trimmed(&form.ipv4_method));
    let ipv6_dns = configurable(&text::trimmed(&form.ipv6_method));
    for word in dns_words(&form.dns) {
        let address = dns_address(&word);
        if host_address(address, true) {
            if !ipv4_dns {
                fail(tr("IPv4 name servers need IPv4 set to automatic or manual."));
            }
        } else if host_address(address, false) {
            if !ipv6_dns {
                fail(tr("IPv6 name servers need IPv6 set to automatic or manual."));
            }
        } else {
            fail(format(&tr("{address} isn't a name server address."), &[("address", &word)]));
        }
    }
    Check { complete: complete && message.is_empty(), message }
}

/// The profile with the form's addressing. Only the parts of the form that
/// differ from the profile are written, so whatever the form doesn't show
/// stays as it is. Err with the message when the form is invalid; the bool
/// says whether anything differs.
pub fn settings(form: &Form, existing: &Settings) -> Result<(Settings, bool), String> {
    let result = check(form);
    if !result.complete {
        return Err(if result.message.is_empty() { tr("Fill in the address and subnet mask.") } else { result.message });
    }

    // Compared as the form shows them; the address fields count only for a
    // manual setup, as they are hidden otherwise.
    let stored = self::form(existing);
    let differs = |v4: bool| {
        let method = text::trimmed(if v4 { &form.ipv4_method } else { &form.ipv6_method });
        if method != text::trimmed(if v4 { &stored.ipv4_method } else { &stored.ipv6_method }) {
            return true;
        }
        if method != "manual" {
            return false;
        }
        if v4 {
            return text::trimmed(&form.ipv4_address) != text::trimmed(&stored.ipv4_address)
                || text::trimmed(&form.ipv4_netmask) != text::trimmed(&stored.ipv4_netmask)
                || text::trimmed(&form.ipv4_gateway) != text::trimmed(&stored.ipv4_gateway);
        }
        text::trimmed(&form.ipv6_address) != text::trimmed(&stored.ipv6_address)
            || text::trimmed(&form.ipv6_prefix) != text::trimmed(&stored.ipv6_prefix)
            || text::trimmed(&form.ipv6_gateway) != text::trimmed(&stored.ipv6_gateway)
    };
    let ipv4_changed = differs(true);
    let ipv6_changed = differs(false);
    // The servers as a list, so "1.1.1.1,8.8.8.8" is the same as the stored
    // "1.1.1.1, 8.8.8.8".
    let dns_changed = form.automatic_dns != stored.automatic_dns || dns_words(&form.dns) != dns_words(&stored.dns);
    let changed = ipv4_changed || ipv6_changed || dns_changed;

    let mut profile = existing.clone();
    for v4 in [true, false] {
        let family = if v4 { IPV4 } else { IPV6 };
        if !(if v4 { ipv4_changed } else { ipv6_changed }) {
            continue;
        }
        let mut ip = profile.get(family).cloned().unwrap_or_default();
        let method = text::trimmed(if v4 { &form.ipv4_method } else { &form.ipv6_method });
        ip.insert("method".into(), variant::string(&method));
        // NetworkManager's daemon prefers the deprecated "addresses" to
        // "address-data" when both are sent, so it goes.
        ip.remove("addresses");
        ip.remove("gateway");

        if method == "manual" {
            let length = text::trimmed(if v4 { &form.ipv4_netmask } else { &form.ipv6_prefix });
            let mut addresses = to_map_list(value(&ip, "address-data"));
            let mut address = VariantMap::new();
            address.insert(
                "address".into(),
                variant::string(&inet::normalized(&text::trimmed(if v4 { &form.ipv4_address } else { &form.ipv6_address }))),
            );
            let prefix = if length.is_empty() { 64 } else { parse_prefix(&length, v4) as u32 };
            address.insert("prefix".into(), OwnedValue::from(prefix));
            // Only the first address is in the form; any further ones stay.
            if addresses.is_empty() {
                addresses.push(address);
            } else {
                addresses[0] = address;
            }
            ip.insert("address-data".into(), variant::map_list(&addresses));
            let gateway = text::trimmed(if v4 { &form.ipv4_gateway } else { &form.ipv6_gateway });
            if !gateway.is_empty() {
                ip.insert("gateway".into(), variant::string(&inet::normalized(&gateway)));
            }
        } else if method != "shared" {
            // Addresses of their own only for a manual setup.
            ip.remove("address-data");
        }
        if !configurable(&method) {
            for key in ["dns", "dns-data", "dns-search"] {
                ip.remove(key);
            }
        }
        profile.insert(family.into(), ip);
    }

    if dns_changed {
        let (mut dns4, mut dns6, mut data4, mut data6) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
        for word in dns_words(&form.dns) {
            let address = dns_address(&word);
            if let Some(v4) = inet::parse_ipv4(address) {
                dns4.push(v4.to_be());
                data4.push(word.clone());
            } else if let Some(v6) = inet::parse_ipv6(address) {
                dns6.push(v6.to_vec());
                data6.push(word.clone());
            }
        }
        for v4 in [true, false] {
            let family = if v4 { IPV4 } else { IPV6 };
            let mut ip = profile.get(family).cloned().unwrap_or_default();
            // dns-data only goes to a NetworkManager that sent it: an older
            // one rejects a key it doesn't know.
            let data = contains(&ip, "dns-data");
            ip.remove("dns");
            ip.remove("dns-data");
            let data_list = if v4 { &data4 } else { &data6 };
            if data && !data_list.is_empty() {
                ip.insert("dns-data".into(), variant::string_list(data_list));
            } else if v4 && !dns4.is_empty() {
                ip.insert("dns".into(), variant::uint_list(&dns4));
            } else if !v4 && !dns6.is_empty() {
                ip.insert("dns".into(), variant::bytes_list(&dns6));
            }
            profile.insert(family.into(), ip);
            // Off, only the servers above are used; on, they come before
            // the network's own.
            if configurable(&method_of(&profile, family)) {
                profile.get_mut(family).unwrap().insert("ignore-auto-dns".into(), OwnedValue::from(!form.automatic_dns));
            }
        }
    }
    Ok((profile, changed))
}
