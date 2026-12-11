// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Actions on NetworkManager. Each returns at once; the result shows up in
//! the models as NetworkManager reports it.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::rc::{Rc, Weak};
use std::time::Duration;

use danphe_base::process::Process;
use danphe_base::{Signal, Subscription};
use zbus::zvariant::{OwnedObjectPath, OwnedValue};

use super::client::{AUTHORIZED_TIMEOUT, CallContext, Client, Completion};
use super::hotspot::HotspotConfiguration;
use super::secret_reader::SecretReader;
use super::types::*;
use super::variants::{self, *};
use super::{ip, text, vpn, vpn_schema, wifi};
use crate::bus::{self, Bus, CallOptions, PendingCall, Reply, Target};
use crate::i18n::tr;
use crate::timer::Timer;
use crate::variant::{self, Arguments, VariantMap};

// The shell's secret agent, which asks for a new network's password up
// front.
const PROMPT_SERVICE: &str = "org.danphe.SecretAgent";
const PROMPT_PATH: &str = "/SecretAgent";
const PROMPT_INTERFACE: &str = "org.danphe.SecretAgent";

const WIRELESS_SECURITY: &str = "802-11-wireless-security";

const FORGET_WATCH_TIMEOUT: Duration = Duration::from_secs(2 * 60);

/// A Wi-Fi network in range: its adapter, name and security.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WirelessNetwork {
    pub device: String,
    pub name: String,
    pub security: SecurityType,
}

/// A VPN's form, filled from its profile when one is edited.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct VpnForm {
    pub kind: String,
    pub label: String,
    pub installed: bool,
    pub package: String,
    pub name: String,
    pub shared: bool,
    pub own_network_only: bool,
    pub exportable: bool,
    pub export_patterns: Vec<String>,
    /// A plugin VPN's fields.
    pub fields: Vec<vpn_schema::FormField>,
    /// WireGuard's.
    pub wireguard: vpn::WireGuardForm,
}

/// What save_vpn() is given back from a form.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct VpnValues {
    pub kind: String,
    pub name: String,
    pub shared: bool,
    pub own_network_only: bool,
    pub values: vpn_schema::Values,
    pub storage: BTreeMap<String, u32>,
    pub secrets: BTreeMap<String, String>,
    pub wireguard: vpn::WireGuardForm,
}

/// The secrets a VPN profile keeps, for its form.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct VpnSecrets {
    /// A plugin VPN's, by key.
    pub values: BTreeMap<String, String>,
    /// WireGuard's.
    pub private_key: String,
    /// By peer public key.
    pub preshared_keys: BTreeMap<String, String>,
}

fn path(object_path: &str) -> OwnedValue {
    object_path_value(object_path)
}

// An object path of the reply, empty for NetworkManager's "/".
fn reply_path(reply: &Reply, index: usize) -> String {
    match bus::value::<OwnedObjectPath>(reply, index) {
        Some(path) if path.as_str() != "/" => path.as_str().to_owned(),
        _ => String::new(),
    }
}

fn string_list(strings: &[&str]) -> OwnedValue {
    variant::string_list(&strings.iter().map(|s| s.to_string()).collect::<Vec<_>>())
}

// The profile for running a hotspot as an access point, or as an ad-hoc
// network on an adapter that cannot.
fn hotspot_settings(name: &str, uuid: &str, password: &str, capabilities: u32) -> Settings {
    let access_point = capabilities & CAP_AP != 0;
    let mut settings = Settings::new();
    settings.insert(
        "connection".into(),
        VariantMap::from([
            ("id".into(), variant::string(name)),
            ("uuid".into(), variant::string(uuid)),
            ("type".into(), variant::string("802-11-wireless")),
            ("autoconnect".into(), OwnedValue::from(false)),
        ]),
    );
    // NetworkManager picks a channel that is valid where the machine is.
    settings.insert(
        "802-11-wireless".into(),
        VariantMap::from([
            ("ssid".into(), bytes_value(&wifi::ssid_bytes(name))),
            ("mode".into(), variant::string(if access_point { "ap" } else { "adhoc" })),
        ]),
    );
    settings.insert("ipv4".into(), VariantMap::from([("method".into(), variant::string("shared"))]));
    settings.insert("ipv6".into(), VariantMap::from([("method".into(), variant::string("ignore"))]));
    if password.is_empty() {
        return settings;
    }
    let mut security = VariantMap::new();
    if !access_point {
        // Ad-hoc networks only know WEP; type 2 hashes the password into the key.
        security.insert("key-mgmt".into(), variant::string("none"));
        security.insert("wep-key-type".into(), OwnedValue::from(2u32));
        security.insert("wep-key0".into(), variant::string(password));
    } else {
        security.insert("key-mgmt".into(), variant::string("wpa-psk"));
        security.insert("psk".into(), variant::string(password));
        // WPA2 with AES alone when the adapter has it.
        if capabilities & CAP_RSN != 0 {
            security.insert("proto".into(), string_list(&["rsn"]));
            security.insert("pairwise".into(), string_list(&["ccmp"]));
            security.insert("group".into(), string_list(&["ccmp"]));
        }
    }
    settings.insert(WIRELESS_SECURITY.into(), security);
    settings
}

// The first UUID in nmcli's output, as "[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12}".
fn find_uuid(output: &str) -> String {
    let bytes = output.as_bytes();
    let hex = |c: u8| c.is_ascii_digit() || (b'a'..=b'f').contains(&c);
    'start: for start in 0..bytes.len() {
        if bytes.len() - start < 36 {
            break;
        }
        for (i, &c) in bytes[start..start + 36].iter().enumerate() {
            let ok = if matches!(i, 8 | 13 | 18 | 23) { c == b'-' } else { hex(c) };
            if !ok {
                continue 'start;
            }
        }
        return output[start..start + 36].to_owned();
    }
    String::new()
}

type Join = Box<dyn FnOnce(&str)>;

struct PendingJoin {
    access_point: String,
    device: String,
    properties: VariantMap,
    join: Join,
}

/// What nmcli did: whether it started, whether it succeeded, and its
/// output and error output.
type NmcliDone = Box<dyn FnOnce(bool, bool, &str, &str)>;

pub struct Handler {
    this: Weak<Handler>,
    client: Rc<Client>,
    context: CallContext,
    subscriptions: RefCell<Vec<Subscription>>,
    processes: RefCell<Vec<Rc<Process>>>,
    session_calls: RefCell<BTreeMap<u64, PendingCall>>,
    next_session_call: Cell<u64>,
    secrets: RefCell<Option<SecretReader>>,
    scan_requested: Cell<bool>,
    scan_interface: RefCell<String>,
    hotspot_capable: Cell<bool>,
    hotspot_allowed: Cell<bool>,
    hotspot_replaces: RefCell<String>,
    hotspot_active: Cell<bool>,
    // The hotspot activation started here, until it is up or failed.
    hotspot_activation: RefCell<String>,
    // Active connections of new profiles that go again unless they come up.
    forget: RefCell<BTreeMap<String, String>>,
    forget_timers: RefCell<Vec<Rc<Timer>>>,
    pending_joins: RefCell<Vec<PendingJoin>>,

    pub vpn_added: Signal<String>,
    pub vpn_add_failed: Signal<String>,
    pub vpn_saved: Signal<String>,
    pub vpn_save_failed: Signal<String>,
    pub vpn_secrets_loaded: Signal<(String, VpnSecrets)>,
    pub vpn_exported: Signal<String>,
    pub vpn_export_failed: Signal<String>,
    pub ip_saved: Signal<String>,
    /// The profile and the message.
    pub ip_save_failed: Signal<(String, String)>,
    /// A plugin VPN went down on its own: the profile's name and why.
    pub vpn_failed: Signal<(String, String)>,
    pub hotspot_supported_changed: Signal<()>,
    pub hotspot_active_changed: Signal<()>,
    /// A hotspot this handler started failed to come up.
    pub hotspot_failed: Signal<String>,
}

impl Handler {
    pub fn new() -> Rc<Handler> {
        let handler = Rc::new_cyclic(|this| Handler {
            this: this.clone(),
            client: Client::instance(),
            context: CallContext::new(),
            subscriptions: RefCell::new(Vec::new()),
            processes: RefCell::new(Vec::new()),
            session_calls: RefCell::new(BTreeMap::new()),
            next_session_call: Cell::new(0),
            secrets: RefCell::new(None),
            scan_requested: Cell::new(false),
            scan_interface: RefCell::new(String::new()),
            hotspot_capable: Cell::new(false),
            hotspot_allowed: Cell::new(false),
            hotspot_replaces: RefCell::new(String::new()),
            hotspot_active: Cell::new(false),
            hotspot_activation: RefCell::new(String::new()),
            forget: RefCell::new(BTreeMap::new()),
            forget_timers: RefCell::new(Vec::new()),
            pending_joins: RefCell::new(Vec::new()),
            vpn_added: Signal::new(),
            vpn_add_failed: Signal::new(),
            vpn_saved: Signal::new(),
            vpn_save_failed: Signal::new(),
            vpn_secrets_loaded: Signal::new(),
            vpn_exported: Signal::new(),
            vpn_export_failed: Signal::new(),
            ip_saved: Signal::new(),
            ip_save_failed: Signal::new(),
            vpn_failed: Signal::new(),
            hotspot_supported_changed: Signal::new(),
            hotspot_active_changed: Signal::new(),
            hotspot_failed: Signal::new(),
        });
        let client = &handler.client;
        let mut subscriptions = Vec::new();
        let weak = handler.this.clone();
        subscriptions.push(client.changed.connect(move |_| {
            if let Some(handler) = weak.upgrade() {
                handler.update();
            }
        }));
        let weak = handler.this.clone();
        subscriptions.push(client.active_state_changed.connect(move |(active, state, reason)| {
            let Some(handler) = weak.upgrade() else { return };
            handler.active_state_changed(active, *state);
            if *state == ACTIVE_DEACTIVATED {
                handler.report_vpn_failure(active, *reason);
            }
        }));
        let weak = handler.this.clone();
        subscriptions.push(client.object_removed.connect(move |path| {
            let Some(handler) = weak.upgrade() else { return };
            // Gone without a final state: the activation never made it.
            let watched = handler.forget.borrow().contains_key(path) || *path == *handler.hotspot_activation.borrow();
            if watched {
                handler.active_state_changed(path, ACTIVE_DEACTIVATED);
            }
        }));
        let weak = handler.this.clone();
        subscriptions.push(client.ready_changed.connect(move |_| {
            let Some(handler) = weak.upgrade() else { return };
            if !handler.client.ready() {
                handler.forget.borrow_mut().clear();
                return;
            }
            if handler.scan_requested.replace(false) {
                let interface = handler.scan_interface.borrow().clone();
                handler.request_scan(&interface);
            }
        }));
        *handler.subscriptions.borrow_mut() = subscriptions;
        handler.update();
        handler
    }

    /// A Wi-Fi adapter can run an access point, or at least an ad-hoc network.
    pub fn hotspot_capable(&self) -> bool {
        self.hotspot_capable.get()
    }

    /// Wi-Fi is on and system policy lets this user share a connection.
    pub fn hotspot_allowed(&self) -> bool {
        self.hotspot_allowed.get()
    }

    /// create_hotspot() can start one now.
    pub fn hotspot_supported(&self) -> bool {
        self.hotspot_capable.get() && self.hotspot_allowed.get()
    }

    /// The Wi-Fi network that starting the hotspot would disconnect from, if any.
    pub fn hotspot_replaces(&self) -> String {
        self.hotspot_replaces.borrow().clone()
    }

    pub fn hotspot_active(&self) -> bool {
        self.hotspot_active.get()
    }

    fn call(&self, path: &str, interface: &str, method: &str, arguments: Arguments, completion: Option<Completion>, timeout: Option<Duration>) {
        self.client.call(path, interface, method, arguments, Some(&self.context), completion, timeout);
    }

    pub fn activate_connection(&self, connection: &str, device: &str, specific_object: &str) {
        // Without an access point NetworkManager waits for a scan to find the
        // profile's network.
        let access_point =
            if self.client.remembers(specific_object) { self.client.scanned_access_point(specific_object) } else { specific_object.to_owned() };
        self.call(
            MANAGER_PATH,
            MANAGER_INTERFACE,
            "ActivateConnection",
            vec![path(connection), path(device), path(&access_point)],
            None,
            Some(AUTHORIZED_TIMEOUT),
        );
    }

    /// Joins the access point `specific_object` with a new profile. Without
    /// a password, a network that needs one has it asked for by the
    /// session's secret agent before anything is added, and a new profile
    /// that never gets to connect is removed again.
    pub fn add_and_activate_connection(&self, device: &str, specific_object: &str, password: &str) {
        self.add_and_activate_wireless(device, specific_object, password, true);
    }

    fn add_and_activate_wireless(&self, device: &str, specific_object: &str, password: &str, ask_for_password: bool) {
        // A profile added without an access point is saved as a hidden network.
        if self.client.remembers(specific_object) {
            let weak = self.this.clone();
            let (device, password) = (device.to_owned(), password.to_owned());
            self.with_scanned_access_point(
                specific_object,
                Box::new(move |access_point: &str| {
                    if let Some(handler) = weak.upgrade() {
                        handler.add_and_activate_wireless(&device, access_point, &password, ask_for_password);
                    }
                }),
            );
            return;
        }
        if !self.client.has(specific_object, ACCESS_POINT_INTERFACE) {
            return;
        }
        let name = wifi::ssid_label(&to_bytes(self.client.property(specific_object, ACCESS_POINT_INTERFACE, "Ssid").as_deref()), "");
        let security = self.access_point_security(device, specific_object);
        // Enterprise networks need a user name; see add_and_activate_enterprise().
        if wifi::enterprise(security) {
            return;
        }

        // Asked for before anything is added: activating first would save
        // the network and show it connecting while the user is still
        // typing, or has cancelled.
        if ask_for_password && password.is_empty() && wifi::needs_password(security) {
            let weak = self.this.clone();
            let (retry_device, retry_object) = (device.to_owned(), specific_object.to_owned());
            // Without the shell there is no one to ask first; NetworkManager
            // asks whichever agent there is once activation needs the secret.
            let retry = move || {
                if let Some(handler) = weak.upgrade() {
                    handler.add_and_activate_wireless(&retry_device, &retry_object, "", false);
                }
            };
            let Some(session) = Bus::session() else {
                retry();
                return;
            };
            let id = self.next_session_call.get() + 1;
            self.next_session_call.set(id);
            let weak = self.this.clone();
            let target = Target::new(PROMPT_SERVICE, PROMPT_PATH, PROMPT_INTERFACE);
            let body = (device, specific_object, name.as_str(), security == SecurityType::StaticWep);
            let call = session.call_async(&target, "ConnectWireless", &body, CallOptions::default(), move |reply| {
                if let Some(handler) = weak.upgrade() {
                    handler.session_calls.borrow_mut().remove(&id);
                }
                if reply.is_err() {
                    retry();
                }
            });
            if call.is_pending() {
                self.session_calls.borrow_mut().insert(id, call);
            } else {
                call.detach();
            }
            return;
        }

        // NetworkManager completes the rest from the access point: the
        // SSID's own bytes, the mode, and the key management, which for a
        // WPA2/WPA3 network is wpa-psk so drivers without SAE still connect.
        let mut connection = VariantMap::from([("id".into(), variant::string(&name))]);
        // A shared profile keeps its password in NetworkManager for every
        // user; a private one keeps it in the user's keyring through the
        // secret agent.
        let shared = self.client.shares_new_connections();
        if !shared {
            connection.insert("permissions".into(), variant::string_list(&[Client::user_permission()]));
        }
        let mut settings = Settings::from([("connection".into(), connection)]);
        if wifi::needs_password(security) {
            let secret_flags = if shared { SECRET_SYSTEM_OWNED } else { SECRET_AGENT_OWNED };
            let mut secrets = VariantMap::new();
            if security == SecurityType::StaticWep {
                secrets.insert("wep-key-flags".into(), OwnedValue::from(secret_flags));
                if !password.is_empty() {
                    secrets.insert("wep-key0".into(), variant::string(password));
                    // A 5 or 13 character, or 10 or 26 digit key; not a passphrase.
                    secrets.insert("wep-key-type".into(), OwnedValue::from(1u32));
                }
            } else {
                secrets.insert("psk-flags".into(), OwnedValue::from(secret_flags));
                if !password.is_empty() {
                    secrets.insert("psk".into(), variant::string(password));
                }
            }
            settings.insert(WIRELESS_SECURITY.into(), secrets);
        }
        self.add_and_activate(&settings, device, specific_object);
    }

    /// Joins the WPA or WPA2 Enterprise network `specific_object` with a
    /// user name and password.
    pub fn add_and_activate_enterprise(&self, device: &str, specific_object: &str, user_name: &str, password: &str) {
        if self.client.remembers(specific_object) {
            let weak = self.this.clone();
            let (device, user_name, password) = (device.to_owned(), user_name.to_owned(), password.to_owned());
            self.with_scanned_access_point(
                specific_object,
                Box::new(move |access_point: &str| {
                    if let Some(handler) = weak.upgrade() {
                        handler.add_and_activate_enterprise(&device, access_point, &user_name, &password);
                    }
                }),
            );
            return;
        }
        if !self.client.has(specific_object, ACCESS_POINT_INTERFACE) {
            return;
        }
        // A 192-bit network signs in with EAP-TLS, which needs certificates.
        let security = self.access_point_security(device, specific_object);
        if security != SecurityType::WpaEap && security != SecurityType::Wpa2Eap {
            return;
        }
        let name = wifi::ssid_label(&to_bytes(self.client.property(specific_object, ACCESS_POINT_INTERFACE, "Ssid").as_deref()), "");
        let mut connection = VariantMap::from([("id".into(), variant::string(&name))]);
        let shared = self.client.shares_new_connections();
        if !shared {
            connection.insert("permissions".into(), variant::string_list(&[Client::user_permission()]));
        }
        // NetworkManager completes the SSID and wpa-eap key management from
        // the access point; only the 802.1X sign-in has to be spelt out.
        let settings = Settings::from([
            ("connection".into(), connection),
            ("802-1x".into(), wifi::password_eap(user_name, password, if shared { SECRET_SYSTEM_OWNED } else { SECRET_AGENT_OWNED })),
        ]);
        self.add_and_activate(&settings, device, specific_object);
    }

    /// Joins a network that doesn't broadcast its name. `kind` is one of
    /// "none", "wep", "wpa", "wpa2-wpa3", "wpa3", "wpa-eap", "wpa2-eap" and
    /// "wpa3-eap".
    pub fn add_other_connection(&self, ssid: &str, user_name: &str, password: &str, kind: &str) -> bool {
        if ssid.is_empty() || ssid.len() > 32 {
            return false;
        }
        // Shared like a network joined from the list; see
        // add_and_activate_wireless().
        let shared = self.client.shares_new_connections();
        let secret_flags = if shared { SECRET_SYSTEM_OWNED } else { SECRET_AGENT_OWNED };
        let mut connection = VariantMap::from([
            ("id".into(), variant::string(ssid)),
            ("uuid".into(), variant::string(&text::new_uuid())),
            ("type".into(), variant::string("802-11-wireless")),
        ]);
        if !shared {
            connection.insert("permissions".into(), variant::string_list(&[Client::user_permission()]));
        }
        let mut settings = Settings::from([("connection".into(), connection)]);
        // Nothing can be learnt from an access point that hides its name, so
        // everything is spelt out.
        settings.insert(
            "802-11-wireless".into(),
            VariantMap::from([
                ("ssid".into(), bytes_value(ssid.as_bytes())),
                ("mode".into(), variant::string("infrastructure")),
                ("hidden".into(), OwnedValue::from(true)),
            ]),
        );
        settings.insert("ipv4".into(), VariantMap::from([("method".into(), variant::string("auto"))]));

        let mut security = VariantMap::new();
        if kind == "wep" {
            // The "key" type takes both 5/13-character ASCII and 10/26-digit
            // hex keys.
            security = VariantMap::from([
                ("key-mgmt".into(), variant::string("none")),
                ("auth-alg".into(), variant::string("open")),
                ("wep-key-type".into(), OwnedValue::from(1u32)),
                ("wep-tx-keyidx".into(), OwnedValue::from(0u32)),
                ("wep-key0".into(), variant::string(password)),
                ("wep-key-flags".into(), OwnedValue::from(secret_flags)),
            ]);
        } else if kind == "wpa" || kind == "wpa2-wpa3" {
            // wpa-psk also joins WPA2/WPA3 transition networks.
            security = VariantMap::from([
                ("key-mgmt".into(), variant::string("wpa-psk")),
                ("proto".into(), string_list(&[if kind == "wpa" { "wpa" } else { "rsn" }])),
                ("psk".into(), variant::string(password)),
                ("psk-flags".into(), OwnedValue::from(secret_flags)),
            ]);
        } else if kind == "wpa3" {
            security = VariantMap::from([
                ("key-mgmt".into(), variant::string("sae")),
                ("psk".into(), variant::string(password)),
                ("psk-flags".into(), OwnedValue::from(secret_flags)),
            ]);
        } else if kind.ends_with("-eap") {
            security = VariantMap::from([
                ("key-mgmt".into(), variant::string("wpa-eap")),
                ("proto".into(), string_list(&[if kind == "wpa-eap" { "wpa" } else { "rsn" }])),
            ]);
            // NM_SETTING_WIRELESS_SECURITY_PMF_REQUIRED, an int32 property.
            if kind == "wpa3-eap" {
                security.insert("pmf".into(), OwnedValue::from(3i32));
            }
            settings.insert("802-1x".into(), wifi::password_eap(user_name, password, secret_flags));
        }
        if !security.is_empty() {
            settings.insert(WIRELESS_SECURITY.into(), security);
        }

        let device = self
            .client
            .devices()
            .into_iter()
            .find(|candidate| {
                self.client.device_type(candidate) == DEVICE_WIFI
                    && self.client.device_state(candidate) >= DEVICE_DISCONNECTED
                    && to_uint(self.client.property(candidate, WIRELESS_INTERFACE, "Mode").as_deref(), 0) != MODE_AP
            })
            .unwrap_or_default();
        let report = || -> Option<Completion> {
            Some(Box::new(|reply: &Reply| {
                if let Err(error) = reply {
                    eprintln!("Cannot add the network: {}", error.message);
                }
            }))
        };
        // With no adapter to join it on now, the profile waits for one.
        if device.is_empty() {
            self.call(SETTINGS_PATH, SETTINGS_INTERFACE, "AddConnection", vec![variant::map_map(&settings)], report(), Some(AUTHORIZED_TIMEOUT));
            return true;
        }
        // A hidden network answers only probes that name it.
        let options = VariantMap::from([("ssids".into(), variant::bytes_list(&[ssid.as_bytes().to_vec()]))]);
        self.call(&device, WIRELESS_INTERFACE, "RequestScan", vec![variant::map(&options)], None, None);
        self.call(
            MANAGER_PATH,
            MANAGER_INTERFACE,
            "AddAndActivateConnection",
            vec![variant::map_map(&settings), path(&device), path("")],
            report(),
            Some(AUTHORIZED_TIMEOUT),
        );
        true
    }

    /// Nothing once the access point is gone.
    pub fn wireless_network(&self, access_point: &str) -> Option<WirelessNetwork> {
        let device = self.client.access_point_device(access_point);
        if device.is_empty() {
            return None;
        }
        Some(WirelessNetwork {
            name: wifi::ssid_label(&to_bytes(self.client.property(access_point, ACCESS_POINT_INTERFACE, "Ssid").as_deref()), ""),
            security: self.access_point_security(&device, access_point),
            device,
        })
    }

    fn with_scanned_access_point(&self, access_point: &str, join: Join) {
        let scanned = self.client.scanned_access_point(access_point);
        if !scanned.is_empty() {
            join(&scanned);
            return;
        }
        if !self.client.remembers(access_point) {
            return;
        }
        // The device and properties outlive the remembered access point,
        // which goes as soon as a scan lists its network again.
        let device = self.client.access_point_device(access_point);
        self.pending_joins.borrow_mut().push(PendingJoin {
            access_point: access_point.to_owned(),
            device: device.clone(),
            properties: self.client.properties(access_point, ACCESS_POINT_INTERFACE),
            join,
        });
        self.request_scan(&to_string(self.client.property(&device, DEVICE_INTERFACE, "Interface").as_deref()));
    }

    fn join_scanned(&self) {
        let mut i = 0;
        loop {
            let joined = {
                let mut joins = self.pending_joins.borrow_mut();
                if i >= joins.len() {
                    break;
                }
                let pending = &joins[i];
                let scanned = self.client.listed_access_point(&pending.device, &pending.properties);
                if scanned.is_empty() && self.client.remembers(&pending.access_point) {
                    i += 1;
                    continue;
                }
                (joins.remove(i), scanned)
            };
            let (pending, scanned) = joined;
            if !scanned.is_empty() {
                (pending.join)(&scanned);
            }
        }
    }

    fn access_point_security(&self, device: &str, access_point: &str) -> SecurityType {
        let ap = |name: &str| to_uint(self.client.property(access_point, ACCESS_POINT_INTERFACE, name).as_deref(), 0);
        wifi::security(
            to_uint(self.client.property(device, WIRELESS_INTERFACE, "WirelessCapabilities").as_deref(), 0),
            ap("Flags"),
            ap("WpaFlags"),
            ap("RsnFlags"),
            ap("Mode"),
        )
    }

    fn add_and_activate(&self, settings: &Settings, device: &str, specific_object: &str) {
        let weak = self.this.clone();
        self.call(
            MANAGER_PATH,
            MANAGER_INTERFACE,
            "AddAndActivateConnection",
            vec![variant::map_map(settings), path(device), path(specific_object)],
            Some(Box::new(move |reply: &Reply| {
                if let Err(error) = reply {
                    eprintln!("Cannot join the network: {}", error.message);
                    return;
                }
                if let Some(handler) = weak.upgrade() {
                    handler.forget_unless_activated(&reply_path(reply, 0), &reply_path(reply, 1));
                }
            })),
            Some(AUTHORIZED_TIMEOUT),
        );
    }

    fn forget_unless_activated(&self, connection: &str, active: &str) {
        // A wrong password the user then gave up on would otherwise stay
        // behind as a known network. The active connection arrived before
        // this reply did.
        if connection.is_empty() {
            return;
        }
        if active.is_empty() || !self.client.has(active, ACTIVE_INTERFACE) {
            self.remove_connection(connection);
            return;
        }
        self.forget.borrow_mut().insert(active.to_owned(), connection.to_owned());
        self.active_state_changed(active, to_uint(self.client.property(active, ACTIVE_INTERFACE, "State").as_deref(), 0));
        // An activation NetworkManager drops without a final state is let go of.
        let timer = Rc::new(Timer::new());
        timer.set_single_shot(true);
        let weak = self.this.clone();
        let raw = Rc::downgrade(&timer);
        let active = active.to_owned();
        timer.set_on_timeout(move || {
            let Some(handler) = weak.upgrade() else { return };
            handler.forget.borrow_mut().remove(&active);
            let gone = raw.clone();
            handler.forget_timers.borrow_mut().retain(|timer| !Weak::ptr_eq(&Rc::downgrade(timer), &gone));
        });
        timer.start_with(FORGET_WATCH_TIMEOUT);
        self.forget_timers.borrow_mut().push(timer);
    }

    fn active_state_changed(&self, active: &str, state: u32) {
        let hotspot = self.hotspot_activation.borrow().clone();
        if !hotspot.is_empty() && active == hotspot {
            if state == ACTIVE_DEACTIVATED {
                self.hotspot_activation.borrow_mut().clear();
                self.hotspot_failed.emit(&tr(
                    "The hotspot could not be started. The Wi-Fi adapter may not support it on this channel or with this password.",
                ));
            } else if state == ACTIVE_ACTIVATED {
                self.hotspot_activation.borrow_mut().clear();
            }
        }
        let Some(connection) = self.forget.borrow().get(active).cloned() else { return };
        if state == ACTIVE_DEACTIVATED {
            self.forget.borrow_mut().remove(active);
            self.remove_connection(&connection);
        } else if state == ACTIVE_ACTIVATED {
            self.forget.borrow_mut().remove(active);
        }
    }

    fn report_vpn_failure(&self, active: &str, reason: u32) {
        if !to_bool(self.client.property(active, ACTIVE_INTERFACE, "Vpn").as_deref(), false) {
            return;
        }
        // A lost uplink (DEVICE_DISCONNECTED) takes the VPN down without a
        // failure of its own.
        if reason == 3 {
            return;
        }
        let message = vpn::failure_message(reason);
        if message.is_empty() {
            return;
        }
        self.vpn_failed.emit(&(to_string(self.client.property(active, ACTIVE_INTERFACE, "Id").as_deref()), message));
    }

    pub fn deactivate_connection(&self, connection: &str, device: &str) {
        for active in self.client.active_connections() {
            let devices = to_string_list(self.client.property(&active, ACTIVE_INTERFACE, "Devices").as_deref());
            let on_device = devices.iter().any(|d| d == device);
            let profile = object_path(self.client.property(&active, ACTIVE_INTERFACE, "Connection").as_deref());
            if if connection.is_empty() { !on_device } else { profile != connection } {
                continue;
            }
            // A VPN rides on another device's connection, and a profile named
            // without a device (WireGuard's) has an interface of its own. A
            // wired device keeps its autoconnect flag, which is the Ethernet
            // switch.
            if device.is_empty()
                || to_bool(self.client.property(&active, ACTIVE_INTERFACE, "Vpn").as_deref(), false)
                || self.client.device_type(device) != DEVICE_WIFI
            {
                self.call(MANAGER_PATH, MANAGER_INTERFACE, "DeactivateConnection", vec![path(&active)], None, Some(AUTHORIZED_TIMEOUT));
            } else if on_device {
                // Unlike taking the connection down, this keeps the device
                // from connecting again by itself, so another Wi-Fi network
                // is not joined in its place.
                self.call(device, DEVICE_INTERFACE, "Disconnect", vec![], None, Some(AUTHORIZED_TIMEOUT));
            }
        }
    }

    pub fn remove_connection(&self, connection: &str) {
        let remove = |profile: &str| self.call(profile, CONNECTION_INTERFACE, "Delete", vec![], None, Some(AUTHORIZED_TIMEOUT));
        // A bond's or bridge's ports name it as their controller ("master"
        // in older NetworkManager) and would be left without it.
        let uuid = to_string(self.client.setting(connection, "connection", "uuid").as_deref());
        if !uuid.is_empty() {
            for profile in self.client.connections() {
                if to_string(self.client.setting(&profile, "connection", "controller").as_deref()) == uuid
                    || to_string(self.client.setting(&profile, "connection", "master").as_deref()) == uuid
                {
                    remove(&profile);
                }
            }
        }
        remove(connection);
    }

    pub fn request_scan(&self, interface: &str) {
        if !self.client.ready() {
            self.scan_requested.set(true);
            *self.scan_interface.borrow_mut() = interface.to_owned();
            return;
        }
        if !to_bool(self.client.manager("WirelessEnabled").as_deref(), false) {
            return;
        }
        // NetworkManager rate-limits and defers scans itself. It refuses
        // only devices that cannot scan, and a scan on one running a hotspot
        // would drop the hotspot's clients.
        for device in self.client.devices() {
            if !interface.is_empty() && to_string(self.client.property(&device, DEVICE_INTERFACE, "Interface").as_deref()) != interface {
                continue;
            }
            if self.client.device_type(&device) == DEVICE_WIFI
                && self.client.device_state(&device) >= DEVICE_DISCONNECTED
                && to_uint(self.client.property(&device, WIRELESS_INTERFACE, "Mode").as_deref(), 0) != MODE_AP
            {
                self.call(&device, WIRELESS_INTERFACE, "RequestScan", vec![variant::map(&VariantMap::new())], None, None);
            }
        }
    }

    pub fn enable_wireless(&self, enable: bool, completion: Option<Completion>) {
        self.client.set_property(MANAGER_PATH, MANAGER_INTERFACE, "WirelessEnabled", &OwnedValue::from(enable), Some(&self.context), completion);
    }

    /// Connects or disconnects every managed Ethernet device and keeps it
    /// that way, as NetworkManager has no global switch for wired
    /// networking.
    pub fn enable_wired(&self, enable: bool) {
        for device in self.client.devices() {
            if self.client.device_type(&device) != DEVICE_ETHERNET
                || !to_bool(self.client.property(&device, DEVICE_INTERFACE, "Managed").as_deref(), false)
            {
                continue;
            }
            // Disconnecting clears the device's autoconnect flag and
            // activating sets it again, so the flag is written only when
            // neither applies; writing it next to either races the other.
            let state = self.client.device_state(&device);
            if !enable && (DEVICE_PREPARE..=DEVICE_ACTIVATED).contains(&state) {
                self.call(&device, DEVICE_INTERFACE, "Disconnect", vec![], None, Some(AUTHORIZED_TIMEOUT));
            } else if enable && state == DEVICE_DISCONNECTED {
                // "/" lets NetworkManager pick the device's best connection,
                // even one that doesn't autoconnect.
                self.activate_connection("", &device, "");
            } else {
                self.client.set_property(&device, DEVICE_INTERFACE, "Autoconnect", &OwnedValue::from(enable), Some(&self.context), None);
            }
        }
    }

    pub fn create_hotspot(&self) {
        let (device, capabilities) = self.hotspot_device();
        if device.is_empty() {
            self.hotspot_failed.emit(&tr("No Wi-Fi adapter can run a hotspot."));
            return;
        }
        let configuration = HotspotConfiguration::instance();
        let existing = self.client.hotspot_connection();
        let uuid = if existing.is_empty() {
            text::new_uuid()
        } else {
            to_string(self.client.setting(&existing, "connection", "uuid").as_deref())
        };
        let settings = hotspot_settings(&configuration.name(), &uuid, &configuration.password(), capabilities);

        // One profile, kept and updated, rather than a new one each time.
        let weak = self.this.clone();
        if existing.is_empty() {
            self.call(
                MANAGER_PATH,
                MANAGER_INTERFACE,
                "AddAndActivateConnection",
                vec![variant::map_map(&settings), path(&device), path("")],
                Some(Box::new(move |reply: &Reply| {
                    if let Some(handler) = weak.upgrade() {
                        handler.hotspot_request_finished(reply, 1);
                    }
                })),
                Some(AUTHORIZED_TIMEOUT),
            );
            return;
        }
        let profile = existing.clone();
        self.call(
            &existing,
            CONNECTION_INTERFACE,
            "Update",
            vec![variant::map_map(&settings)],
            Some(Box::new(move |reply: &Reply| {
                let Some(handler) = weak.upgrade() else { return };
                if reply.is_err() {
                    handler.hotspot_request_finished(reply, 0);
                    return;
                }
                let weak = handler.this.clone();
                handler.call(
                    MANAGER_PATH,
                    MANAGER_INTERFACE,
                    "ActivateConnection",
                    vec![path(&profile), path(&device), path("")],
                    Some(Box::new(move |reply: &Reply| {
                        if let Some(handler) = weak.upgrade() {
                            handler.hotspot_request_finished(reply, 0);
                        }
                    })),
                    Some(AUTHORIZED_TIMEOUT),
                );
            })),
            Some(AUTHORIZED_TIMEOUT),
        );
    }

    fn hotspot_request_finished(&self, reply: &Reply, active_path_argument: usize) {
        if let Err(error) = reply {
            // Cancelling the administrator password prompt is no failure to
            // report.
            if error.name != "org.freedesktop.NetworkManager.PermissionDenied" {
                self.hotspot_failed.emit(&error.message);
            }
            return;
        }
        let active = reply_path(reply, active_path_argument);
        let state = to_uint(self.client.property(&active, ACTIVE_INTERFACE, "State").as_deref(), 0);
        if state == ACTIVE_ACTIVATED {
            return;
        }
        *self.hotspot_activation.borrow_mut() = active.clone();
        // Its state may have changed, or NetworkManager removed it, before
        // this reply arrived.
        let gone = self.client.ready() && !self.client.has(&active, ACTIVE_INTERFACE);
        if gone || state == ACTIVE_DEACTIVATED || state == ACTIVE_DEACTIVATING {
            self.active_state_changed(&active, ACTIVE_DEACTIVATED);
        }
    }

    pub fn stop_hotspot(&self) {
        self.hotspot_activation.borrow_mut().clear();
        let active = self.hotspot_active_connection();
        if active.is_empty() {
            return;
        }
        self.call(MANAGER_PATH, MANAGER_INTERFACE, "DeactivateConnection", vec![path(&active)], None, Some(AUTHORIZED_TIMEOUT));
    }

    // Runs nmcli; done gets whether it started, then whether it succeeded
    // and its output.
    fn run_nmcli(&self, arguments: Vec<String>, done: NmcliDone) {
        // Finished ones go here, not from their own callback.
        self.processes.borrow_mut().retain(|process| process.is_running());
        let done = Rc::new(RefCell::new(Some(done)));
        let process = Rc::new(Process::new());
        let (weak, finished) = (Rc::downgrade(&process), done.clone());
        process.set_on_finished(move |exit_code, crashed| {
            // Copies: done may start nmcli again, which lets this process go.
            let Some(process) = weak.upgrade() else { return };
            let output = String::from_utf8_lossy(&process.standard_output()).into_owned();
            let error_output = String::from_utf8_lossy(&process.standard_error()).into_owned();
            drop(process);
            let taken = finished.borrow_mut().take();
            if let Some(done) = taken {
                done(true, !crashed && exit_code == 0, &output, &error_output);
            }
        });
        if !process.start("nmcli", &arguments) {
            let taken = done.borrow_mut().take();
            if let Some(done) = taken {
                done(false, false, "", "");
            }
            return;
        }
        self.processes.borrow_mut().push(process);
    }

    /// Adds the VPN a provider's configuration file describes: WireGuard's
    /// .conf, or anything an installed NetworkManager plugin can read, such
    /// as OpenVPN's .ovpn.
    pub fn import_vpn(&self, file: &str) {
        let file_name = Path::new(file).file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
        let small = std::fs::metadata(file).is_ok_and(|metadata| metadata.len() < 1024 * 1024);
        if small {
            if let Ok(content) = std::fs::read(file) {
                let content = String::from_utf8_lossy(&content);
                if vpn::is_wireguard_config(&content) {
                    // The complete base name: everything before the last dot.
                    let name = match file_name.rfind('.') {
                        Some(dot) if dot > 0 => &file_name[..dot],
                        _ => file_name.as_str(),
                    };
                    match vpn::wireguard_profile(&content, name) {
                        Ok(profile) => self.add_private_vpn(profile),
                        Err(message) => self.vpn_add_failed.emit(&message),
                    }
                    return;
                }
            }
        }

        // NetworkManager's own readers, the ones nmcli uses; whichever reads
        // the file first wins.
        let mut plugins = vpn::installed_plugins();
        let suffix = file_name.rfind('.').map(|dot| text::lower(&file_name[dot + 1..])).unwrap_or_default();
        let likely = match suffix.as_str() {
            "ovpn" | "conf" => "openvpn",
            "pcf" => "vpnc",
            _ => "",
        };
        if let Some(found) = plugins.iter().position(|plugin| !likely.is_empty() && plugin == likely) {
            let plugin = plugins.remove(found);
            plugins.insert(0, plugin);
        }
        if plugins.is_empty() {
            self.vpn_add_failed.emit(&tr(
                "No VPN plugin can read this file. Install the one for your VPN, for example network-manager-openvpn for OpenVPN.",
            ));
            return;
        }
        self.import_vpn_as(file, plugins, String::new());
    }

    fn import_vpn_as(&self, file: &str, mut kinds: Vec<String>, error: String) {
        if kinds.is_empty() {
            self.vpn_add_failed.emit(&if error.is_empty() { tr("This file isn't a VPN configuration this system can read.") } else { error });
            return;
        }
        let kind = kinds.remove(0);
        let weak = self.this.clone();
        let file_owned = file.to_owned();
        // A plugin's reader runs in nmcli: NetworkManager offers no way to
        // call it over D-Bus.
        let arguments = ["connection", "import", "type", &kind, "file", file].iter().map(|s| s.to_string()).collect();
        self.run_nmcli(
            arguments,
            Box::new(move |started, succeeded, output, error_output| {
                let Some(handler) = weak.upgrade() else { return };
                if !started {
                    handler.vpn_add_failed.emit(&tr("nmcli, which reads VPN files, is not installed."));
                    return;
                }
                let message = text::trimmed(error_output);
                if succeeded {
                    handler.vpn_added.emit(&find_uuid(output));
                    return;
                }
                handler.import_vpn_as(&file_owned, kinds, if message.is_empty() { error } else { message });
            }),
        );
    }

    pub fn vpn_kinds(&self) -> Vec<vpn::Kind> {
        vpn::manual_kinds()
    }

    /// The form for a kind of VPN, filled from `connection` when one is
    /// edited.
    pub fn vpn_form(&self, kind: &str, connection: &str) -> VpnForm {
        let mut settings = Settings::new();
        let mut short_name = kind.to_owned();
        if !connection.is_empty() {
            settings = self.client.settings(connection);
            short_name = vpn::kind(&self.client, connection);
        }
        let wireguard = short_name == "wireguard";
        let info = settings.get("connection").cloned().unwrap_or_default();
        let never = |family: &str| settings.get(family).is_some_and(|ip| to_bool(value(ip, "never-default"), false));
        let mut form = VpnForm {
            label: vpn::kind_label(&short_name),
            installed: wireguard || vpn::plugin_installed(&format!("org.freedesktop.NetworkManager.{short_name}")),
            package: vpn::package(&short_name),
            name: to_string(value(&info, "id")),
            shared: !connection.is_empty() && to_string_list(value(&info, "permissions")).is_empty(),
            own_network_only: never("ipv4") || never("ipv6"),
            exportable: wireguard || vpn_schema::exportable(&short_name),
            export_patterns: if wireguard { vec!["*.conf".to_owned()] } else { vpn_schema::import_patterns(&short_name) },
            ..VpnForm::default()
        };
        if wireguard {
            form.wireguard = vpn::wireguard_form(&settings);
        } else {
            let data = settings.get("vpn").map(|vpn| to_string_map(value(vpn, "data"))).unwrap_or_default();
            form.fields = vpn_schema::form_fields(&short_name, &data);
        }
        form.kind = short_name;
        form
    }

    fn get_secrets(&self, connection: &str, setting: &str, done: impl FnOnce(&Settings) + 'static) {
        self.call(
            connection,
            CONNECTION_INTERFACE,
            "GetSecrets",
            vec![variant::string(setting)],
            Some(Box::new(move |reply: &Reply| {
                // A profile without secrets of that kind, or one this user
                // may not read them from, gives an error: the form then
                // starts empty.
                done(&bus::value::<Settings>(reply, 0).unwrap_or_default());
            })),
            Some(AUTHORIZED_TIMEOUT),
        );
    }

    /// The secrets a profile keeps; vpn_secrets_loaded answers.
    pub fn load_vpn_secrets(&self, connection: &str) {
        let uuid = to_string(self.client.setting(connection, "connection", "uuid").as_deref());
        let weak = self.this.clone();
        let connection = connection.to_owned();
        if vpn::kind(&self.client, &connection) == "wireguard" {
            let profile = connection.clone();
            self.get_secrets(&profile, "wireguard", move |secrets| {
                let Some(handler) = weak.upgrade() else { return };
                let mut loaded = VpnSecrets::default();
                if let Some(wireguard) = secrets.get("wireguard") {
                    for peer in to_map_list(value(wireguard, "peers")) {
                        if variants::contains(&peer, "preshared-key") {
                            loaded.preshared_keys.insert(to_string(value(&peer, "public-key")), to_string(value(&peer, "preshared-key")));
                        }
                    }
                    loaded.private_key = to_string(value(wireguard, "private-key"));
                }
                handler.vpn_secrets_loaded.emit(&(connection, loaded));
            });
            return;
        }
        // System-owned secrets come from NetworkManager, this user's from
        // the keyring.
        let profile = connection.clone();
        self.get_secrets(&profile, "vpn", move |secrets| {
            let Some(handler) = weak.upgrade() else { return };
            let system = secrets.get("vpn").map(|vpn| to_string_map(value(vpn, "secrets"))).unwrap_or_default();
            if handler.secrets.borrow().is_none() {
                *handler.secrets.borrow_mut() = Some(SecretReader::new());
            }
            let weak = handler.this.clone();
            let reader = handler.secrets.borrow();
            reader.as_ref().unwrap().load(&uuid, "vpn", move |stored| {
                let Some(handler) = weak.upgrade() else { return };
                let mut loaded = VpnSecrets { values: system, ..VpnSecrets::default() };
                for (key, secret) in stored {
                    loaded.values.insert(key.clone(), secret.clone());
                }
                handler.vpn_secrets_loaded.emit(&(connection, loaded));
            });
        });
    }

    fn fail_vpn(&self, adding: bool, message: &str) {
        if adding {
            self.vpn_add_failed.emit(&message.to_owned());
        } else {
            self.vpn_save_failed.emit(&message.to_owned());
        }
    }

    /// Adds the VPN the form describes, or saves it over `connection`.
    /// vpn_added or vpn_saved follows.
    pub fn save_vpn(&self, connection: &str, form: &VpnValues) {
        let adding = connection.is_empty();
        let mut profile = if adding { Settings::new() } else { self.client.settings(connection) };
        let kind = if adding { form.kind.clone() } else { vpn::kind(&self.client, connection) };
        let shared = form.shared;
        let name = text::trimmed(&form.name);

        if kind == "wireguard" {
            let mut wireguard = form.wireguard.clone();
            wireguard.name = form.name.clone();
            match vpn::wireguard_settings(&wireguard, &profile) {
                Ok(settings) => profile = settings,
                Err(error) => return self.fail_vpn(adding, &error),
            }
        } else {
            let mut data = profile.get("vpn").map(|vpn| to_string_map(value(vpn, "data"))).unwrap_or_default();
            let mut secrets = BTreeMap::new();
            // A shared profile's passwords are NetworkManager's to keep, a
            // private one's this user's: a storage choice from the other
            // arrangement moves over.
            let mut storage = form.storage.clone();
            for flags in storage.values_mut() {
                if shared && *flags == SECRET_AGENT_OWNED {
                    *flags = SECRET_SYSTEM_OWNED;
                } else if !shared && *flags == SECRET_SYSTEM_OWNED {
                    *flags = SECRET_AGENT_OWNED;
                }
            }
            if let Err(error) = vpn_schema::apply(&kind, &form.values, &storage, &form.secrets, shared, &mut data, &mut secrets) {
                return self.fail_vpn(adding, &error);
            }
            let info = profile.entry("connection".into()).or_default();
            if adding {
                info.insert("uuid".into(), variant::string(&text::new_uuid()));
                info.insert("type".into(), variant::string("vpn"));
                // Named after the server, as the file imports are named
                // after their file.
                let fallback = vpn_schema::fields(&kind)
                    .into_iter()
                    .find(|field| field.required)
                    .map(|field| data.get(&field.key).cloned().unwrap_or_default())
                    .unwrap_or_default();
                info.insert("id".into(), variant::string(&if fallback.is_empty() { vpn::kind_label(&kind) } else { fallback }));
            }
            let group = profile.entry("vpn".into()).or_default();
            group.insert("service-type".into(), variant::string(&format!("org.freedesktop.NetworkManager.{kind}")));
            group.insert("data".into(), variant::string_map(&data));
            // Without secrets in the update, NetworkManager keeps the stored
            // ones.
            if secrets.is_empty() {
                group.remove("secrets");
            } else {
                group.insert("secrets".into(), variant::string_map(&secrets));
            }
            for family in ["ipv4", "ipv6"] {
                let ip = profile.entry(family.into()).or_default();
                if !variants::contains(ip, "method") {
                    ip.insert("method".into(), variant::string("auto"));
                }
            }
        }

        let info = profile.entry("connection".into()).or_default();
        if !name.is_empty() {
            info.insert("id".into(), variant::string(&name));
        }
        let permissions = if shared { Vec::new() } else { vec![Client::user_permission()] };
        info.insert("permissions".into(), variant::string_list(&permissions));
        for family in ["ipv4", "ipv6"] {
            let ip = profile.entry(family.into()).or_default();
            if form.own_network_only {
                ip.insert("never-default".into(), OwnedValue::from(true));
            } else {
                ip.remove("never-default");
            }
        }

        if adding {
            self.add_private_vpn(profile);
            return;
        }
        let weak = self.this.clone();
        let saved = connection.to_owned();
        self.call(
            connection,
            CONNECTION_INTERFACE,
            "Update",
            vec![variant::map_map(&profile)],
            Some(Box::new(move |reply: &Reply| {
                let Some(handler) = weak.upgrade() else { return };
                match reply {
                    Err(error) => handler.vpn_save_failed.emit(&error.message),
                    Ok(_) => handler.vpn_saved.emit(&saved),
                }
            })),
            Some(AUTHORIZED_TIMEOUT),
        );
    }

    /// Writes the profile as the file its plugin reads, or a wg-quick file.
    pub fn export_vpn(&self, connection: &str, file: &str) {
        let weak = self.this.clone();
        let file = file.to_owned();
        if vpn::kind(&self.client, connection) == "wireguard" {
            let profile = connection.to_owned();
            self.get_secrets(connection, "wireguard", move |secrets| {
                let Some(handler) = weak.upgrade() else { return };
                let mut settings = handler.client.settings(&profile);
                let Some(wireguard) = secrets.get("wireguard").filter(|w| variants::contains(w, "private-key")) else {
                    handler.vpn_export_failed.emit(&tr("The private key can't be read, so the file would be incomplete."));
                    return;
                };
                let group = settings.entry("wireguard".into()).or_default();
                group.insert("private-key".into(), wireguard["private-key"].clone());
                // Peers come with their preshared keys only here.
                if let Some(peers) = wireguard.get("peers") {
                    group.insert("peers".into(), peers.clone());
                }
                // The file holds the private key.
                if danphe_base::file::write_atomically(&file, vpn::wireguard_config(&settings)).is_err() {
                    handler.vpn_export_failed.emit(&tr("The file can't be written."));
                    return;
                }
                let _ = std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600));
                handler.vpn_exported.emit(&file);
            });
            return;
        }
        // The plugin's writer runs in nmcli, like its reader.
        let uuid = to_string(self.client.setting(connection, "connection", "uuid").as_deref());
        let arguments = vec!["connection".into(), "export".into(), "uuid".into(), uuid, file.clone()];
        self.run_nmcli(
            arguments,
            Box::new(move |started, succeeded, _, error_output| {
                let Some(handler) = weak.upgrade() else { return };
                if !started {
                    handler.vpn_export_failed.emit(&tr("nmcli, which writes VPN files, is not installed."));
                    return;
                }
                let message = text::trimmed(error_output);
                if succeeded {
                    handler.vpn_exported.emit(&file);
                } else {
                    handler.vpn_export_failed.emit(&if message.is_empty() { tr("The VPN couldn't be written to a file.") } else { message });
                }
            }),
        );
    }

    /// A profile's addressing as its form shows it.
    pub fn ip_form(&self, connection: &str) -> ip::Form {
        ip::form(&self.client.settings(connection))
    }

    /// The addresses it has while up, for filling in a manual setup.
    pub fn current_addresses(&self, connection: &str) -> ip::Form {
        ip::current_addresses(&self.client, connection)
    }

    /// Saves the form's addressing over the profile and applies it to the
    /// device the profile is up on, without disconnecting. ip_saved or
    /// ip_save_failed follows.
    pub fn save_ip(&self, connection: &str, form: &ip::Form) {
        let (profile, changed) = match ip::settings(form, &self.client.settings(connection)) {
            Ok(result) => result,
            Err(error) => {
                self.ip_save_failed.emit(&(connection.to_owned(), error));
                return;
            }
        };
        if !changed {
            self.ip_saved.emit(&connection.to_owned());
            return;
        }
        // Without secrets in it, an update keeps the ones NetworkManager and
        // the keyring hold.
        let weak = self.this.clone();
        let saved = connection.to_owned();
        self.call(
            connection,
            CONNECTION_INTERFACE,
            "Update",
            vec![variant::map_map(&profile)],
            Some(Box::new(move |reply: &Reply| {
                let Some(handler) = weak.upgrade() else { return };
                if let Err(error) = reply {
                    handler.ip_save_failed.emit(&(saved, error.message.clone()));
                    return;
                }
                handler.ip_saved.emit(&saved);
                handler.reapply(&saved);
            })),
            Some(AUTHORIZED_TIMEOUT),
        );
    }

    // The device takes the new addressing at once, as after saving in the
    // usual editors.
    fn reapply(&self, connection: &str) {
        let active = vpn::active_connection(&self.client, connection);
        let devices = to_string_list(self.client.property(&active, ACTIVE_INTERFACE, "Devices").as_deref());
        let Some(device) = devices.into_iter().next() else { return };
        let weak = self.this.clone();
        let (profile, target) = (connection.to_owned(), device.clone());
        // An empty profile reapplies the saved one; version 0 skips the
        // version check.
        self.call(
            &device,
            DEVICE_INTERFACE,
            "Reapply",
            vec![variant::map_map(&Settings::new()), OwnedValue::from(0u64), OwnedValue::from(0u32)],
            Some(Box::new(move |reply: &Reply| {
                let Err(error) = reply else { return };
                if error.name == "org.freedesktop.NetworkManager.Device.NotActive" {
                    return;
                }
                // What the device can't take while up, it takes on
                // connecting again.
                eprintln!("Cannot reapply the network settings: {}", error.message);
                if let Some(handler) = weak.upgrade() {
                    handler.activate_connection(&profile, &target, "");
                }
            })),
            Some(AUTHORIZED_TIMEOUT),
        );
    }

    fn add_private_vpn(&self, mut profile: Settings) {
        // The VPN is this user's unless the form says otherwise, which needs
        // no administrator password, and comes up only when asked to. A
        // WireGuard profile would otherwise connect the moment it is added,
        // its interface being its own.
        let info = profile.entry("connection".into()).or_default();
        info.insert("autoconnect".into(), OwnedValue::from(false));
        if !variants::contains(info, "permissions") {
            info.insert("permissions".into(), variant::string_list(&[Client::user_permission()]));
        }
        let uuid = to_string(value(info, "uuid"));
        let weak = self.this.clone();
        self.call(
            SETTINGS_PATH,
            SETTINGS_INTERFACE,
            "AddConnection",
            vec![variant::map_map(&profile)],
            Some(Box::new(move |reply: &Reply| {
                let Some(handler) = weak.upgrade() else { return };
                match reply {
                    Err(error) => handler.vpn_add_failed.emit(&error.message),
                    Ok(_) => handler.vpn_added.emit(&uuid),
                }
            })),
            Some(AUTHORIZED_TIMEOUT),
        );
    }

    fn hotspot_active_connection(&self) -> String {
        let hotspot = self.client.hotspot_connection();
        if hotspot.is_empty() {
            return String::new();
        }
        for active in self.client.active_connections() {
            let state = to_uint(self.client.property(&active, ACTIVE_INTERFACE, "State").as_deref(), 0);
            if object_path(self.client.property(&active, ACTIVE_INTERFACE, "Connection").as_deref()) == hotspot
                && (state == ACTIVE_ACTIVATING || state == ACTIVE_ACTIVATED)
            {
                return active;
            }
        }
        String::new()
    }

    // The adapter to run a hotspot on, and its capabilities. An idle adapter
    // that can run an access point is best; one in use gets disconnected.
    fn hotspot_device(&self) -> (String, u32) {
        let mut device = String::new();
        let mut device_capabilities = 0;
        for candidate in self.client.devices() {
            if self.client.device_type(&candidate) != DEVICE_WIFI
                || !to_bool(self.client.property(&candidate, DEVICE_INTERFACE, "Managed").as_deref(), false)
            {
                continue;
            }
            let caps = to_uint(self.client.property(&candidate, WIRELESS_INTERFACE, "WirelessCapabilities").as_deref(), 0);
            if caps & (CAP_AP | CAP_ADHOC) == 0 {
                continue;
            }
            let idle = self.client.active_connection(&candidate).is_empty();
            let better = device.is_empty()
                || (caps & CAP_AP != 0 && device_capabilities & CAP_AP == 0)
                || ((caps & CAP_AP != 0) == (device_capabilities & CAP_AP != 0) && idle && !self.client.active_connection(&device).is_empty());
            if better {
                device = candidate;
                device_capabilities = caps;
            }
        }
        (device, device_capabilities)
    }

    fn update(&self) {
        self.join_scanned();
        let (device, _) = self.hotspot_device();
        let capable = !device.is_empty();
        // Polkit answers "auth" when an administrator password would do; an
        // unread answer doesn't block either.
        let permission = self.client.permission("org.freedesktop.NetworkManager.wifi.share.protected");
        let allowed = to_bool(self.client.manager("WirelessEnabled").as_deref(), false) && permission != "no";
        // The network this adapter is on goes when the hotspot takes it over.
        let active = if capable { self.client.active_connection(&device) } else { String::new() };
        let replaces = if !active.is_empty()
            && object_path(self.client.property(&active, ACTIVE_INTERFACE, "Connection").as_deref()) != self.client.hotspot_connection()
        {
            to_string(self.client.property(&active, ACTIVE_INTERFACE, "Id").as_deref())
        } else {
            String::new()
        };
        if capable != self.hotspot_capable.get() || allowed != self.hotspot_allowed.get() || replaces != *self.hotspot_replaces.borrow() {
            self.hotspot_capable.set(capable);
            self.hotspot_allowed.set(allowed);
            *self.hotspot_replaces.borrow_mut() = replaces;
            self.hotspot_supported_changed.fire();
        }
        let hotspot = !self.hotspot_active_connection().is_empty();
        if hotspot != self.hotspot_active.get() {
            self.hotspot_active.set(hotspot);
            self.hotspot_active_changed.fire();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::find_uuid;

    #[test]
    fn finds_the_uuid_in_nmcli_output() {
        assert_eq!(
            find_uuid("Connection 'work' (3f2504e0-4f89-41d3-9a0c-0305e82c3301) successfully added.\n"),
            "3f2504e0-4f89-41d3-9a0c-0305e82c3301"
        );
        assert_eq!(find_uuid("no uuid here"), "");
        assert_eq!(find_uuid("3F2504E0-4F89-41D3-9A0C-0305E82C3301"), "");
    }
}
