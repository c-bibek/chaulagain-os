// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! NetworkManager on a connection of its own: its objects, profiles and
//! the calls made to it, with the signals NetworkManager sends when they
//! change, all of the real types.

#![allow(dead_code)]

use std::collections::BTreeMap;

use danphe_framework::networkmanager::Settings;
use danphe_framework::networkmanager::variants::*;
use danphe_framework::variant::{self, VariantMap};
use zbus::zvariant::OwnedValue;

use crate::support::{Answer, Call, Context, Refusal, StandIn, TestBus};

pub type Interfaces = BTreeMap<String, VariantMap>;

pub const MANAGER_PATH: &str = "/org/freedesktop/NetworkManager";
pub const SETTINGS_PATH: &str = "/org/freedesktop/NetworkManager/Settings";
pub const MANAGER: &str = "org.freedesktop.NetworkManager";
pub const DEVICE: &str = "org.freedesktop.NetworkManager.Device";
pub const WIRELESS: &str = "org.freedesktop.NetworkManager.Device.Wireless";
pub const ACCESS_POINT: &str = "org.freedesktop.NetworkManager.AccessPoint";
pub const ACTIVE: &str = "org.freedesktop.NetworkManager.Connection.Active";
pub const CONNECTION: &str = "org.freedesktop.NetworkManager.Settings.Connection";
pub const SETTINGS: &str = "org.freedesktop.NetworkManager.Settings";
pub const VPN_CONNECTION: &str = "org.freedesktop.NetworkManager.VPN.Connection";
pub const IP4_CONFIG: &str = "org.freedesktop.NetworkManager.IP4Config";
pub const OBJECT_MANAGER: &str = "org.freedesktop.DBus.ObjectManager";

pub fn s(text: &str) -> OwnedValue {
    variant::string(text)
}

pub fn u(value: u32) -> OwnedValue {
    OwnedValue::from(value)
}

pub fn b(value: bool) -> OwnedValue {
    OwnedValue::from(value)
}

pub fn path(path: &str) -> OwnedValue {
    variant::object_path(if path.is_empty() { "/" } else { path })
}

pub fn paths(list: &[&str]) -> OwnedValue {
    variant::object_path_list(&list.iter().map(|p| p.to_string()).collect::<Vec<_>>())
}

pub fn path_list(list: &[String]) -> OwnedValue {
    variant::object_path_list(list)
}

pub fn bytes(text: &str) -> OwnedValue {
    variant::bytes(text.as_bytes())
}

pub fn map(entries: Vec<(&str, OwnedValue)>) -> VariantMap {
    entries.into_iter().map(|(key, value)| (key.to_owned(), value)).collect()
}

pub fn interfaces(entries: Vec<(&str, VariantMap)>) -> Interfaces {
    entries.into_iter().map(|(key, value)| (key.to_owned(), value)).collect()
}

pub fn settings(entries: Vec<(&str, VariantMap)>) -> Settings {
    interfaces(entries)
}

// What the stand-in keeps beside its objects, in its state's values.
fn settings_key(path: &str) -> String {
    format!("settings {path}")
}

fn secrets_key(path: &str) -> String {
    format!("secrets {path}")
}

fn private_key(path: &str) -> String {
    format!("private {path}")
}

pub fn stored_settings(state: &crate::support::State, path: &str) -> Settings {
    state.values.get(&settings_key(path)).and_then(|value| variant::get::<Settings>(value)).unwrap_or_default()
}

pub fn store_settings(state: &mut crate::support::State, path: &str, profile: &Settings) {
    state.values.insert(settings_key(path), variant::map_map(profile));
}

fn next(state: &mut crate::support::State) -> u32 {
    let next = state.values.get("next").and_then(|value| variant::get::<u32>(value)).unwrap_or(100) + 1;
    state.values.insert("next".into(), u(next));
    next
}

// Sends now or once the call at hand is answered.
fn send(context: &mut Context<'_>, after: bool, path: &str, interface: &str, member: &str, arguments: Vec<OwnedValue>) {
    if after {
        context.emit_after_reply(path, interface, member, arguments);
    } else {
        context.emit(path, interface, member, arguments);
    }
}

fn set_property(context: &mut Context<'_>, after: bool, path: &str, interface: &str, name: &str, value: OwnedValue) {
    if after {
        context.set_after_reply(path, interface, name, value);
    } else {
        context.set(path, interface, name, value);
    }
}

fn append_path(context: &mut Context<'_>, owner: &str, interface: &str, name: &str, object: &str, announce: bool) {
    let mut list = to_string_list(context.state.property(owner, interface, name).as_deref());
    list.push(object.to_owned());
    if announce {
        context.set(owner, interface, name, path_list(&list));
    } else {
        context.state.objects.entry(owner.into()).or_default().entry(interface.into()).or_default().insert(name.into(), path_list(&list));
    }
}

fn remove_path(context: &mut Context<'_>, after: bool, owner: &str, interface: &str, name: &str, object: &str) {
    let mut list = to_string_list(context.state.property(owner, interface, name).as_deref());
    let before = list.len();
    list.retain(|item| item != object);
    if list.len() != before {
        set_property(context, after, owner, interface, name, path_list(&list));
    }
}

/// A new object, announced the way NetworkManager announces one.
pub fn add(context: &mut Context<'_>, object: &str, added: &Interfaces, announce: bool) {
    context.state.objects.insert(object.into(), added.clone());
    if added.contains_key(CONNECTION) {
        append_path(context, SETTINGS_PATH, SETTINGS, "Connections", object, announce);
    }
    if added.contains_key(ACTIVE) {
        append_path(context, MANAGER_PATH, MANAGER, "ActiveConnections", object, announce);
    }
    if added.contains_key(DEVICE) {
        append_path(context, MANAGER_PATH, MANAGER, "Devices", object, announce);
    }
    if announce {
        context.emit("/org/freedesktop", OBJECT_MANAGER, "InterfacesAdded", vec![path(object), variant::map_map(added)]);
    }
}

/// The object goes, with the signals NetworkManager sends for it; `after`
/// sends them once the call at hand is answered.
pub fn remove(context: &mut Context<'_>, object: &str, after: bool) {
    let gone: Vec<String> = context.state.objects.remove(object).map(|interfaces| interfaces.into_keys().collect()).unwrap_or_default();
    context.state.values.remove(&settings_key(object));
    remove_path(context, after, SETTINGS_PATH, SETTINGS, "Connections", object);
    remove_path(context, after, MANAGER_PATH, MANAGER, "ActiveConnections", object);
    remove_path(context, after, MANAGER_PATH, MANAGER, "Devices", object);
    send(context, after, "/org/freedesktop", OBJECT_MANAGER, "InterfacesRemoved", vec![path(object), variant::string_list(&gone)]);
}

pub fn add_connection(context: &mut Context<'_>, profile: &Settings) -> String {
    let object = format!("{SETTINGS_PATH}/{}", next(context.state));
    store_settings(context.state, &object, profile);
    add(context, &object, &interfaces(vec![(CONNECTION, map(vec![("Unsaved", b(false)), ("Flags", u(0))]))]), true);
    object
}

pub fn activate(context: &mut Context<'_>, profile: &str, device: &str, specific_object: &str) -> String {
    let object = format!("{MANAGER_PATH}/ActiveConnection/{}", next(context.state));
    let active = map(vec![
        ("Connection", path(profile)),
        ("SpecificObject", path(specific_object)),
        ("Devices", paths(&[device])),
        ("State", u(1)),
        ("Type", s("802-11-wireless")),
        ("Vpn", b(false)),
    ]);
    add(context, &object, &interfaces(vec![(ACTIVE, active)]), true);
    object
}

/// NetworkManager's completion of a profile for the access point it is
/// added and activated with (nm_wifi_utils_complete_connection() for an
/// infrastructure AP), then its 802-1x verify(): Err with the error
/// NetworkManager would refuse it with.
pub fn complete_for_access_point(profile: &mut Settings, ap: &VariantMap) -> Result<(), String> {
    const PRIVACY: u32 = 0x1;
    const KEY_PSK: u32 = 0x100;
    const KEY_8021X: u32 = 0x200;
    const KEY_SAE: u32 = 0x400;
    const KEY_OWE: u32 = 0x800 | 0x1000;
    const KEY_SUITE_B: u32 = 0x2000;
    let fail = |text: &str| Err(text.to_owned());

    let ssid = to_bytes(value(ap, "Ssid"));
    {
        let wifi = profile.entry("802-11-wireless".into()).or_default();
        if !contains(wifi, "ssid") {
            wifi.insert("ssid".into(), variant::bytes(&ssid));
        } else if to_bytes(value(wifi, "ssid")) != ssid {
            return fail("802-11-wireless.ssid: connection does not match access point");
        }
        let mode = if contains(wifi, "mode") { to_string(value(wifi, "mode")) } else { "infrastructure".into() };
        if mode != "infrastructure" && mode != "ap" {
            return fail("802-11-wireless.mode: connection does not match access point");
        }
        wifi.insert("mode".into(), s(&mode));
    }
    let flags = to_uint(value(ap, "Flags"), 0);
    let wpa = to_uint(value(ap, "WpaFlags"), 0);
    let rsn = to_uint(value(ap, "RsnFlags"), 0);
    let has_8021x = profile.contains_key("802-1x");

    if flags & PRIVACY == 0 && wpa == 0 && rsn == 0 {
        if profile.contains_key("802-11-wireless-security") || has_8021x {
            return fail("Access point is unencrypted but setting specifies security");
        }
        return Ok(());
    }
    {
        let wsec = profile.entry("802-11-wireless-security".into()).or_default();
        let key_mgmt = to_string(value(wsec, "key-mgmt"));
        if wpa == 0 && rsn == 0 {
            if key_mgmt.starts_with("wpa") || key_mgmt == "sae" {
                return fail("WEP access point but setting requires WPA");
            }
            wsec.insert("key-mgmt".into(), s(if has_8021x || key_mgmt == "ieee8021x" { "ieee8021x" } else { "none" }));
        } else {
            if key_mgmt == "ieee8021x" {
                return fail("WPA authentication is incompatible with non-EAP (original) LEAP or Dynamic WEP");
            }
            if contains(wsec, "wep-key0") {
                return fail("WPA access point but setting requires WEP");
            }
            if key_mgmt == "wpa-psk" {
                if has_8021x {
                    return fail("WPA-PSK authentication is incompatible with 802.1x");
                }
                if (wpa | rsn) & KEY_PSK == 0 {
                    return fail("Access point does not support PSK but setting requires it");
                }
            }
            let wpa_eap = key_mgmt == "wpa-eap" || key_mgmt == "wpa-eap-suite-b-192";
            if wpa_eap && !has_8021x {
                return fail("WPA-EAP authentication requires an 802.1x setting");
            }
            if !key_mgmt.is_empty() && !wpa_eap && has_8021x {
                return fail("802.1x setting requires 'wpa-eap' key management");
            }
            if (wpa_eap || has_8021x) && (wpa | rsn) & KEY_8021X == 0 && rsn & KEY_SUITE_B == 0 {
                return fail("Access point does not support 802.1x but setting requires it");
            }
            let completed = if has_8021x {
                "wpa-eap".to_owned()
            } else if rsn & KEY_SAE != 0 && (wpa | rsn) & KEY_PSK != 0 {
                if key_mgmt == "sae" { key_mgmt.clone() } else { "wpa-psk".into() }
            } else if key_mgmt == "sae" || rsn & KEY_SAE != 0 {
                "sae".into()
            } else if key_mgmt == "owe" || rsn & KEY_OWE != 0 {
                "owe".into()
            } else if key_mgmt == "wpa-psk" || (wpa | rsn) & KEY_PSK != 0 {
                "wpa-psk".into()
            } else if key_mgmt == "wpa-eap-suite-b-192" || rsn & KEY_SUITE_B != 0 {
                "wpa-eap-suite-b-192".into()
            } else {
                return fail("Failed to determine AP security information");
            };
            wsec.insert("key-mgmt".into(), s(&completed));
        }
    }
    if !has_8021x {
        return Ok(());
    }
    let eap = &profile["802-1x"];
    let methods = to_string_list(value(eap, "eap"));
    if methods.is_empty() {
        return fail("802-1x.eap: property is missing");
    }
    for method in methods {
        if method == "tls" {
            if !contains(eap, "client-cert") || !contains(eap, "private-key") {
                return fail("802-1x.client-cert: property is missing");
            }
            continue;
        }
        if method == "sim" || method == "otp" || method == "external" {
            continue;
        }
        if to_string(value(eap, "identity")).is_empty() {
            return fail("802-1x.identity: property is missing");
        }
        if (method == "peap" || method == "ttls") && contains(eap, "phase2-auth") == contains(eap, "phase2-autheap") {
            return fail("802-1x.phase2-auth, 802-1x.phase2-autheap: exactly one property must be set");
        }
    }
    Ok(())
}

fn settings_argument(call: &Call) -> Settings {
    call.argument::<Settings>(0).unwrap_or_default()
}

fn path_argument(call: &Call, index: usize) -> String {
    object_path(call.arguments.get(index).map(|value| &**value))
}

/// The stand-in, serving nothing until populated and served.
pub fn network_manager(bus: &TestBus) -> StandIn {
    let service = StandIn::new(bus);
    service.declare_real(&[
        MANAGER,
        SETTINGS,
        CONNECTION,
        DEVICE,
        WIRELESS,
        ACCESS_POINT,
        ACTIVE,
        VPN_CONNECTION,
        IP4_CONFIG,
        "org.freedesktop.NetworkManager.IP6Config",
    ]);
    service.declare_properties();
    service.declare_object_manager();
    service.manage_objects("/org/freedesktop");
    service.with(|state| {
        // Any object below /org/freedesktop answers, as the real one does
        // with errors of its own.
        state.flags.insert("any path".into(), true);
        state.objects.entry(MANAGER_PATH.into()).or_default().insert(
            MANAGER.into(),
            map(vec![
                ("Version", s("1.52.1")),
                ("State", u(70)),
                ("NetworkingEnabled", b(true)),
                ("WirelessEnabled", b(true)),
                ("WirelessHardwareEnabled", b(true)),
                ("WwanEnabled", b(false)),
                ("WwanHardwareEnabled", b(false)),
                ("Devices", paths(&[])),
                ("ActiveConnections", paths(&[])),
            ]),
        );
        state.objects.entry(SETTINGS_PATH.into()).or_default().insert(SETTINGS.into(), map(vec![("Connections", paths(&[]))]));
    });

    service.method(MANAGER, "GetPermissions", |context, _| {
        let permissions = context.state.values.get("permissions").cloned().unwrap_or_else(|| variant::string_map(&BTreeMap::new()));
        Answer::Reply(vec![permissions])
    });
    service.method(CONNECTION, "GetSettings", |context, call| {
        if context.state.flag(&private_key(&call.path)) {
            return Answer::Error(Refusal::new("org.freedesktop.NetworkManager.Settings.PermissionDenied", "Not yours"));
        }
        Answer::Reply(vec![variant::map_map(&stored_settings(context.state, &call.path))])
    });
    service.method(CONNECTION, "GetSecrets", |context, call| {
        let secrets = context.state.values.get(&secrets_key(&call.path)).cloned().unwrap_or_else(|| variant::map_map(&Settings::new()));
        Answer::Reply(vec![secrets])
    });
    service.method(CONNECTION, "Update", |context, call| {
        store_settings(context.state, &call.path, &settings_argument(call));
        context.emit_after_reply(&call.path, CONNECTION, "Updated", vec![]);
        Answer::Reply(vec![])
    });
    service.method(CONNECTION, "Delete", |context, call| {
        let object = call.path.clone();
        remove(context, &object, true);
        Answer::Reply(vec![])
    });
    service.method(SETTINGS, "AddConnection", |context, call| {
        let object = add_connection(context, &settings_argument(call));
        Answer::Reply(vec![path(&object)])
    });
    service.method(MANAGER, "AddAndActivateConnection", |context, call| {
        let mut partial = settings_argument(call);
        let specific_object = path_argument(call, 2);
        if let Some(ap) = context.state.objects.get(&specific_object).and_then(|object| object.get(ACCESS_POINT)).cloned() {
            if let Err(error) = complete_for_access_point(&mut partial, &ap) {
                return Answer::Error(Refusal::new("org.freedesktop.NetworkManager.Settings.Connection.InvalidProperty", &error));
            }
        }
        let profile = add_connection(context, &partial);
        let active = activate(context, &profile, &path_argument(call, 1), &specific_object);
        // Activations fail and vanish before their reply is sent.
        if context.state.flag("drop activations") {
            remove(context, &active, false);
        }
        Answer::Reply(vec![path(&profile), path(&active)])
    });
    service.method(MANAGER, "ActivateConnection", |context, call| {
        let active = activate(context, &path_argument(call, 0), &path_argument(call, 1), &path_argument(call, 2));
        Answer::Reply(vec![path(&active)])
    });
    // Recorded; the tests drive the outcome.
    for (interface, member) in [(MANAGER, "DeactivateConnection"), (DEVICE, "Disconnect"), (WIRELESS, "RequestScan"), (MANAGER, "Enable"), (DEVICE, "Reapply")] {
        service.method(interface, member, |_, _| Answer::Reply(vec![]));
    }
    service
}

/// The stand-in's side, from the test.
pub trait NetworkManagerExt {
    fn add(&self, object: &str, added: Interfaces, announce: bool);
    fn remove(&self, object: &str);
    fn set_settings(&self, object: &str, profile: Settings);
    fn settings_of(&self, object: &str) -> Settings;
    fn set_private(&self, object: &str);
    fn set_permission(&self, name: &str, value: &str);
    fn property(&self, object: &str, interface: &str, name: &str) -> Option<OwnedValue>;
}

impl NetworkManagerExt for StandIn {
    fn add(&self, object: &str, added: Interfaces, announce: bool) {
        self.act(|context| add(context, object, &added, announce));
    }

    fn remove(&self, object: &str) {
        self.act(|context| remove(context, object, false));
    }

    fn set_settings(&self, object: &str, profile: Settings) {
        self.with(|state| store_settings(state, object, &profile));
    }

    fn settings_of(&self, object: &str) -> Settings {
        self.with(|state| stored_settings(state, object))
    }

    fn set_private(&self, object: &str) {
        self.with(|state| state.flags.insert(private_key(object), true));
    }

    fn set_permission(&self, name: &str, value: &str) {
        self.with(|state| {
            let mut permissions =
                state.values.get("permissions").and_then(|v| variant::get::<BTreeMap<String, String>>(v)).unwrap_or_default();
            permissions.insert(name.into(), value.into());
            state.values.insert("permissions".into(), variant::string_map(&permissions));
        });
    }

    fn property(&self, object: &str, interface: &str, name: &str) -> Option<OwnedValue> {
        self.with(|state| state.property(object, interface, name))
    }
}
