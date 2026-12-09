// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The session's proxy, kept where every proxy client writes it: the
//! system/proxy settings of GLib's settings store (see
//! [`crate::gsettings_keyfile`]). Danphe's Settings and other proxy
//! clients write it there, and everything else derives from it: the
//! variables applications are started with, and the environment of the
//! programs the session's bus and systemd start.

use std::collections::BTreeMap;
use std::ffi::OsStr;

use crate::environment::Environment;
use crate::gsettings_keyfile::{Group, gsettings, keyfile};

const PROXY_GROUP: &str = "system/proxy";

fn server_group(scheme: &str) -> String {
    format!("{PROXY_GROUP}/{scheme}")
}

/// A proxy server.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Server {
    pub host: String,
    pub port: i32,
}

impl Server {
    pub fn new(host: &str, port: i32) -> Self {
        Server { host: host.to_owned(), port }
    }

    pub fn is_valid(&self) -> bool {
        !self.host.is_empty() && self.port > 0 && self.port < 65536
    }

    fn host_port(&self) -> String {
        if self.host.contains(':') && !self.host.starts_with('[') {
            format!("[{}]:{}", self.host, self.port)
        } else {
            format!("{}:{}", self.host, self.port)
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    #[default]
    None,
    Auto,
    Manual,
}

impl Mode {
    fn name(self) -> &'static str {
        match self {
            Mode::None => "none",
            Mode::Auto => "auto",
            Mode::Manual => "manual",
        }
    }

    fn from_name(name: &str) -> Mode {
        match name {
            "auto" => Mode::Auto,
            "manual" => Mode::Manual,
            _ => Mode::None,
        }
    }
}

/// The proxy settings, with the schema's defaults for what isn't set.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProxySettings {
    pub mode: Mode,
    pub autoconfig_url: String,
    pub ignore_hosts: Vec<String>,
    pub http: Server,
    pub https: Server,
    pub ftp: Server,
    pub socks: Server,
    pub http_use_authentication: bool,
    pub http_user: String,
    pub http_password: String,
}

impl Default for ProxySettings {
    fn default() -> Self {
        ProxySettings {
            mode: Mode::None,
            autoconfig_url: String::new(),
            ignore_hosts: ["localhost", "127.0.0.0/8", "::1"].map(str::to_owned).to_vec(),
            http: Server::new("", 8080),
            https: Server::default(),
            ftp: Server::default(),
            socks: Server::default(),
            http_use_authentication: false,
            http_user: String::new(),
            http_password: String::new(),
        }
    }
}

/// Where the session's settings library keeps its settings.
pub fn keyfile_path() -> String {
    gsettings::path()
}

impl ProxySettings {
    pub fn load() -> Self {
        Self::from_keyfile(&keyfile_path())
    }

    pub fn from_keyfile(path: &str) -> Self {
        let groups = keyfile::read(path);
        let empty = Group::new();
        let group = |name: &str| groups.get(name).unwrap_or(&empty);
        let value = |group: &Group, key: &str| group.get(key).cloned().unwrap_or_default();
        let server = |group: &Group, port: i32| Server {
            host: gsettings::to_string(&value(group, "host"), ""),
            port: gsettings::to_int(&value(group, "port"), port),
        };
        let defaults = ProxySettings::default();
        let proxy = group(PROXY_GROUP);
        let http = group(&server_group("http"));
        ProxySettings {
            mode: Mode::from_name(&gsettings::to_string(&value(proxy, "mode"), "")),
            autoconfig_url: gsettings::to_string(&value(proxy, "autoconfig-url"), ""),
            ignore_hosts: gsettings::to_string_list(&value(proxy, "ignore-hosts"), &defaults.ignore_hosts),
            http: server(http, defaults.http.port),
            http_use_authentication: gsettings::to_bool(&value(http, "use-authentication"), false),
            http_user: gsettings::to_string(&value(http, "authentication-user"), ""),
            http_password: gsettings::to_string(&value(http, "authentication-password"), ""),
            https: server(group(&server_group("https")), 0),
            ftp: server(group(&server_group("ftp")), 0),
            socks: server(group(&server_group("socks")), 0),
        }
    }

    /// Writes the mode, the PAC URL and the servers. The hosts it doesn't
    /// apply to and the credentials stay as they are: nothing in Danphe
    /// edits them.
    pub fn save(&self) {
        self.save_to(&keyfile_path());
    }

    pub fn save_to(&self, path: &str) {
        // Servers first: watchers react to the mode, so it lands after what
        // it points at.
        for (scheme, server) in [("http", &self.http), ("https", &self.https), ("ftp", &self.ftp), ("socks", &self.socks)]
        {
            let values: Group = [
                ("host".to_owned(), gsettings::string_value(&server.host)),
                ("port".to_owned(), gsettings::int_value(server.port)),
            ]
            .into();
            keyfile::write_group(path, &server_group(scheme), &values);
        }
        let values: Group = [
            ("mode".to_owned(), gsettings::string_value(self.mode.name())),
            ("autoconfig-url".to_owned(), gsettings::string_value(&self.autoconfig_url)),
        ]
        .into();
        keyfile::write_group(path, PROXY_GROUP, &values);
    }

    /// HTTPS falls back to the HTTP proxy, as the settings library reads
    /// the schema; other schemes fall back to SOCKS.
    pub fn effective_https(&self) -> &Server {
        if self.https.host.is_empty() { &self.http } else { &self.https }
    }

    /// Every variable it sets, in lower and upper case.
    pub fn variables(&self) -> BTreeMap<String, String> {
        variables(self)
    }
}

fn percent_encoded(text: &str) -> String {
    let mut result = String::with_capacity(text.len());
    for &c in text.as_bytes() {
        if c.is_ascii_alphanumeric() || matches!(c, b'-' | b'.' | b'_' | b'~') {
            result.push(c as char);
        } else {
            result.push_str(&format!("%{c:02X}"));
        }
    }
    result
}

const LOWER_NAMES: [&str; 5] = ["http_proxy", "https_proxy", "ftp_proxy", "all_proxy", "no_proxy"];

/// Every variable the proxy owns, each in lower case and then upper case;
/// a launch drops the ones the current mode does not set.
pub fn names() -> Vec<String> {
    LOWER_NAMES.iter().flat_map(|name| [name.to_string(), name.to_ascii_uppercase()]).collect()
}

/// The variables for `settings`, in lower and upper case; none unless the
/// mode is manual and a server is set.
pub fn variables(settings: &ProxySettings) -> BTreeMap<String, String> {
    let mut lower: BTreeMap<&str, String> = BTreeMap::new();
    // A PAC script cannot be expressed as variables, so auto mode starts
    // applications direct.
    if settings.mode != Mode::Manual {
        return BTreeMap::new();
    }

    let mut credentials = String::new();
    if settings.http_use_authentication && !settings.http_user.is_empty() {
        credentials = percent_encoded(&settings.http_user);
        if !settings.http_password.is_empty() {
            credentials.push(':');
            credentials.push_str(&percent_encoded(&settings.http_password));
        }
        credentials.push('@');
    }

    if settings.http.is_valid() {
        lower.insert("http_proxy", format!("http://{credentials}{}", settings.http.host_port()));
    }
    let https = settings.effective_https();
    if https.is_valid() {
        let https_credentials = if *https == settings.http { credentials.as_str() } else { "" };
        lower.insert("https_proxy", format!("http://{https_credentials}{}", https.host_port()));
    }
    if settings.ftp.is_valid() {
        lower.insert("ftp_proxy", format!("http://{}", settings.ftp.host_port()));
    }
    // curl reads a bare socks:// as SOCKS4; proxy clients all speak SOCKS5.
    if settings.socks.is_valid() {
        lower.insert("all_proxy", format!("socks5://{}", settings.socks.host_port()));
    }
    if lower.is_empty() {
        return BTreeMap::new();
    }

    if !settings.ignore_hosts.is_empty() {
        // "*.example.com" is ".example.com" to curl and Go.
        let hosts: Vec<&str> =
            settings.ignore_hosts.iter().map(|host| if host.starts_with("*.") { &host[1..] } else { host }).collect();
        lower.insert("no_proxy", hosts.join(","));
    }

    let mut result = BTreeMap::new();
    for (name, value) in lower {
        result.insert(name.to_ascii_uppercase(), value.clone());
        result.insert(name.to_owned(), value);
    }
    result
}

/// The proxy variables for `settings`, the old ones gone.
pub fn apply_settings(environment: &mut Environment, settings: &ProxySettings) {
    for name in names() {
        environment.remove(OsStr::new(&name));
    }
    for (name, value) in variables(settings) {
        environment.insert(name.into(), value.into());
    }
}

/// The session proxy's variables, read now.
pub fn apply(environment: &mut Environment) {
    apply_settings(environment, &ProxySettings::load());
}
